//! Durable workflow waits (issue #845): the engine-side watcher that keeps a
//! parked workflow run alive across turns and restarts and wakes its chat when
//! the declared condition resolves.
//!
//! A wait is a row on the workflow ledger ([`zeron_proto::workflow::WorkflowWait`]);
//! this service is the executor that reads the rows, subscribes the shared
//! change-request watch while a wait needs it, matches posted events, enforces
//! the deadline, and closes the row before waking the run's chat exactly once.
//! It carries no provider-specific vocabulary: the CI and change-request kinds
//! read only the provider-neutral [`ChangeRequestSummary`] facts.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::StreamExt;
use tokio_util::sync::CancellationToken;

use zeron_doc::SessionCommandPayload;
use zeron_proto::change_request_assessment::CiState;
use zeron_proto::workflow::{WaitKind, WaitStatus, WorkflowRun, WorkflowWait};
use zeron_proto::{ChangeRequestState, ChangeRequestSummary, CheckoutChangeRequestStatus};

use crate::automations::events::Event;
use crate::change_requests::CheckoutChangeRequests;
use crate::doc_host::DocHost;
use crate::sessions::SessionsEngine;
use crate::workflows::WorkflowStore;

/// The shared wait service: clones all speak for the one supervisor.
#[derive(Clone)]
pub struct WorkflowWaits {
    inner: Arc<Inner>,
}

struct Inner {
    doc_host: DocHost,
    sessions: SessionsEngine,
    change_requests: Mutex<CheckoutChangeRequests>,
    /// The newest observation per wait id: what `workflow_wait status` reads
    /// without forcing a fresh provider call.
    observations: Mutex<HashMap<String, String>>,
    kick: tokio::sync::Notify,
    /// Bumped when the change-request service is swapped so active watch
    /// tasks are restarted against the new one.
    revision: AtomicU64,
    cancel: CancellationToken,
    started: AtomicBool,
    /// Builds the RPC service that finishes an engine-managed publish retry
    /// (issue #911). Absent on a bare host; the watcher then leaves the wait
    /// open for the next boot / manual advance rather than waking blind.
    publish_retry_rpc: Mutex<Option<Arc<dyn Fn() -> Arc<crate::rpc::EngineRpc> + Send + Sync>>>,
}

/// One spawned watcher task, keyed by wait id in the supervisor.
struct Active {
    token: CancellationToken,
    handle: tokio::task::JoinHandle<()>,
    /// The change-request revision this watch was armed for; `None` for a
    /// one-shot publish-retry task that a service swap must not cancel.
    revision: Option<u64>,
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// What one observation of a wait's condition came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Keep watching: the condition is not terminal yet.
    Wait,
    /// Close the wait with this status and one-line evidence.
    Close(WaitStatus, String),
}

impl WorkflowWaits {
    pub fn new(
        doc_host: DocHost,
        sessions: SessionsEngine,
        change_requests: CheckoutChangeRequests,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                doc_host,
                sessions,
                change_requests: Mutex::new(change_requests),
                observations: Mutex::new(HashMap::new()),
                kick: tokio::sync::Notify::new(),
                revision: AtomicU64::new(0),
                cancel: CancellationToken::new(),
                started: AtomicBool::new(false),
                publish_retry_rpc: Mutex::new(None),
            }),
        }
    }

    /// Wire the factory that builds the RPC service which retries a
    /// rate-limited publication when its durable wait is due (issue #911).
    pub fn set_publish_retry_rpc(
        &self,
        factory: Arc<dyn Fn() -> Arc<crate::rpc::EngineRpc> + Send + Sync>,
    ) {
        *self
            .inner
            .publish_retry_rpc
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(factory);
    }

    fn publish_retry_rpc(&self) -> Option<Arc<crate::rpc::EngineRpc>> {
        let factory = self
            .inner
            .publish_retry_rpc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        factory.map(|factory| factory())
    }

    /// Swap the change-request watch service (tests install a scripted lookup
    /// before a wait is declared). Active watches keep the stream they started.
    pub fn set_change_requests(&self, change_requests: CheckoutChangeRequests) {
        *self
            .inner
            .change_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = change_requests;
        self.inner.revision.fetch_add(1, Ordering::AcqRel);
        self.inner.kick.notify_one();
    }

    fn change_requests(&self) -> CheckoutChangeRequests {
        self.inner
            .change_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Start the supervisor once. It runs for the engine's life and re-arms
    /// from the ledger on boot, so a wait open across a restart is watched
    /// again.
    pub fn start(&self) {
        if self.inner.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = self.clone();
        self.inner.doc_host.spawn_worker(async move {
            this.run().await;
        });
    }

    /// The newest observation the watcher has for `wait_id`, if any.
    pub fn observation(&self, wait_id: &str) -> Option<String> {
        self.inner
            .observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(wait_id)
            .cloned()
    }

    fn note_observation(
        &self,
        workflows: &WorkflowStore,
        run_id: &str,
        wait_id: &str,
        observed: &str,
    ) {
        self.inner
            .observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(wait_id.to_string(), observed.to_string());
        if let Err(error) = workflows.observe_wait(run_id, wait_id, observed, Utc::now()) {
            tracing::warn!(run = %run_id, wait = %wait_id, %error,
                "a wait observation could not be recorded");
        }
    }

    async fn run(self) {
        let Some(workflows) = self.inner.doc_host.workflows() else {
            return;
        };
        let mut changed = workflows.watch();
        let mut active: HashMap<String, Active> = HashMap::new();
        let mut chats: HashSet<String> = HashSet::new();
        let _cancel_on_drop = CancelOnDrop(self.inner.cancel.clone());
        loop {
            changed.borrow_and_update();
            let next = self.reconcile(&workflows, &mut active, &mut chats);
            let sleep = next
                .map(|at| {
                    at.signed_duration_since(Utc::now())
                        .to_std()
                        .unwrap_or(Duration::ZERO)
                })
                .unwrap_or(Duration::from_secs(1))
                .clamp(Duration::from_millis(1), Duration::from_secs(1));
            tokio::select! {
                _ = self.inner.cancel.cancelled() => {
                    for (_, task) in active.drain() {
                        task.token.cancel();
                        task.handle.abort();
                    }
                    return;
                }
                () = tokio::time::sleep(sleep) => {}
                _ = self.inner.kick.notified() => {}
                result = changed.changed() => {
                    if result.is_err() {
                        return;
                    }
                }
            }
        }
    }

    /// One pass over the open waits: enforce deadlines and `At` waits, arm a
    /// watcher task for each new change-request wait, disarm tasks whose wait
    /// is no longer open, and refresh changed chats' waiting labels.
    fn reconcile(
        &self,
        workflows: &WorkflowStore,
        active: &mut HashMap<String, Active>,
        chats: &mut HashSet<String>,
    ) -> Option<DateTime<Utc>> {
        let open = workflows.open_waits();
        let open_ids: HashSet<String> = open.iter().map(|(_, wait)| wait.id.clone()).collect();
        let revision = self.inner.revision.load(Ordering::Acquire);
        let stale: Vec<String> = active
            .iter()
            .filter(|(id, task)| {
                !open_ids.contains(*id)
                    || task.handle.is_finished()
                    || task.revision.is_some_and(|armed| armed != revision)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            if let Some(task) = active.remove(&id) {
                task.token.cancel();
                if !task.handle.is_finished() {
                    task.handle.abort();
                }
            }
        }

        let now = Utc::now();
        let mut next: Option<DateTime<Utc>> = None;
        let mut open_chats = HashSet::new();
        for (run, wait) in open {
            if let Some(chat) = &run.chat_id {
                open_chats.insert(chat.clone());
            }
            if wait.kind == WaitKind::PublishRetry {
                if let Some(expires_at) = wait.expires_at {
                    if expires_at <= now {
                        let last = self
                            .observation(&wait.id)
                            .or_else(|| wait.last_observed.clone());
                        let evidence = timeout_evidence(&wait, last.as_deref());
                        self.close_and_wake(
                            workflows,
                            &run.id,
                            &wait.id,
                            WaitStatus::TimedOut,
                            &evidence,
                        );
                        continue;
                    }
                    next = Some(next.map_or(expires_at, |have| have.min(expires_at)));
                }
                match wait.subject.time {
                    Some(at) if at <= now => {
                        if !active.contains_key(&wait.id) {
                            let token = self.inner.cancel.child_token();
                            let this = self.clone();
                            let run_id = run.id.clone();
                            let wait_id = wait.id.clone();
                            let task_token = token.clone();
                            let handle = tokio::spawn(async move {
                                let Some(rpc) = this.publish_retry_rpc() else {
                                    tracing::warn!(run = %run_id, wait = %wait_id,
                                        "a publish retry wait is due but no RPC factory is wired");
                                    return;
                                };
                                tokio::select! {
                                    _ = task_token.cancelled() => {}
                                    result = rpc.retry_publish_wait(&run_id, &wait_id) => {
                                        if let Err(error) = result {
                                            tracing::warn!(run = %run_id, wait = %wait_id,
                                                %error, "a publish retry wait did not run");
                                        }
                                    }
                                }
                            });
                            active.insert(
                                wait.id.clone(),
                                Active {
                                    token,
                                    handle,
                                    revision: None,
                                },
                            );
                        }
                    }
                    Some(at) => next = Some(next.map_or(at, |have| have.min(at))),
                    None => {}
                }
                continue;
            }
            if wait.kind == WaitKind::At {
                match wait.subject.time {
                    Some(at) if at <= now => {
                        let evidence = format!("due at {}", at.to_rfc3339());
                        self.close_and_wake(
                            workflows,
                            &run.id,
                            &wait.id,
                            WaitStatus::Satisfied,
                            &evidence,
                        );
                        continue;
                    }
                    Some(at) => next = Some(next.map_or(at, |have| have.min(at))),
                    None => {}
                }
            }
            if let Some(expires_at) = wait.expires_at {
                if expires_at <= now {
                    let last = self
                        .observation(&wait.id)
                        .or_else(|| wait.last_observed.clone());
                    let evidence = timeout_evidence(&wait, last.as_deref());
                    self.close_and_wake(
                        workflows,
                        &run.id,
                        &wait.id,
                        WaitStatus::TimedOut,
                        &evidence,
                    );
                    continue;
                }
                next = Some(next.map_or(expires_at, |have| have.min(expires_at)));
            }
            if matches!(
                wait.kind,
                WaitKind::ChangeRequestCi | WaitKind::ChangeRequestState
            ) && !active.contains_key(&wait.id)
            {
                let token = self.inner.cancel.child_token();
                let this = self.clone();
                let store = workflows.clone();
                let run_id = run.id.clone();
                let wait_row = wait.clone();
                let task_token = token.clone();
                let handle = tokio::spawn(async move {
                    this.watch_change_request(store, run_id, wait_row, task_token)
                        .await;
                });
                active.insert(
                    wait.id.clone(),
                    Active {
                        token,
                        handle,
                        revision: Some(revision),
                    },
                );
            }
        }

        for chat in chats.difference(&open_chats) {
            self.inner.sessions.refresh_workflow_wait(chat);
        }
        for chat in open_chats.difference(chats) {
            self.inner.sessions.refresh_workflow_wait(chat);
        }
        *chats = open_chats;
        next
    }

    async fn watch_change_request(
        &self,
        workflows: WorkflowStore,
        run_id: String,
        wait: WorkflowWait,
        token: CancellationToken,
    ) {
        let Some(raw_cwd) = wait
            .subject
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
        else {
            self.note_observation(
                &workflows,
                &run_id,
                &wait.id,
                "no checkout path is pinned for the change request watch",
            );
            return;
        };
        // A wait recorded before runs resolved their cwd (or by an older
        // engine) may still name the folder home-relative (`~` or a bot home):
        // resolve it here before git reads the checkout (issue #1004).
        let cwd = match crate::repos::resolve_chat_cwd(
            raw_cwd,
            &self.inner.sessions.scratch_root(),
        ) {
            Ok(cwd) => PathBuf::from(cwd),
            Err(error) => {
                self.note_observation(
                    &workflows,
                    &run_id,
                    &wait.id,
                    &format!(
                        "change request watch unavailable: the wait's checkout `{raw_cwd}` \
                         could not be resolved: {error}"
                    ),
                );
                return;
            }
        };
        let service = self.change_requests();
        let stream = match service
            .watch_for_branch(&cwd, wait.subject.branch.as_deref())
            .await
        {
            Ok(stream) => stream,
            Err(error) => {
                self.note_observation(
                    &workflows,
                    &run_id,
                    &wait.id,
                    &format!("change request watch unavailable: {error}"),
                );
                return;
            }
        };
        tokio::pin!(stream);
        loop {
            tokio::select! {
                _ = token.cancelled() => return,
                item = stream.next() => {
                    let Some(status) = item else {
                        return;
                    };
                    let (observed, verdict) = evaluate_change_request(&wait, &status);
                    self.note_observation(&workflows, &run_id, &wait.id, &observed);
                    if let Verdict::Close(close_status, evidence) = verdict {
                        if self.close_and_wake(
                            &workflows,
                            &run_id,
                            &wait.id,
                            close_status,
                            &evidence,
                        ) {
                            return;
                        }
                    }
                }
            }
        }
    }

    /// Close an open wait and wake the run's chat, once. The ledger's atomic
    /// open→closed transition is the once-guard: a second observer (a
    /// duplicated task, a restart re-arm) gets `None` and does not wake again.
    fn close_and_wake(
        &self,
        workflows: &WorkflowStore,
        run_id: &str,
        wait_id: &str,
        status: WaitStatus,
        evidence: &str,
    ) -> bool {
        let now = Utc::now();
        let closed = match workflows.close_wait(run_id, wait_id, status, evidence, now) {
            Ok(Some((run, wait))) => Some((run, wait)),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(run = %run_id, wait = %wait_id, %error,
                    "a workflow wait could not be closed");
                None
            }
        };
        let Some((run, wait)) = closed else {
            return false;
        };
        if let Some(tasks) = self.inner.doc_host.tasks() {
            match tasks.reconcile_run(&run, crate::tasks::standing_of(&run), Utc::now()) {
                Ok(Some(task)) => tracing::info!(run = %run.id, task = %task.task_id,
                    stage = %run.stage, status = task.status.as_str(),
                    "a task's status followed its closed workflow wait"),
                Ok(None) => {}
                Err(error) => tracing::warn!(run = %run.id, %error,
                    "the task's status did not follow its closed workflow wait"),
            }
        }
        if let Some(chat_id) = run.chat_id.as_deref() {
            self.inner.sessions.refresh_workflow_wait(chat_id);
        }
        self.wake_run_chat(&run, &wait);
        true
    }

    fn wake_run_chat(&self, run: &WorkflowRun, wait: &WorkflowWait) {
        let Some(chat_id) = run.chat_id.clone() else {
            return;
        };
        let prompt = wait_brief(run, wait);
        let Some(request) = self.inner.doc_host.request_from_chat_row(&chat_id, &prompt) else {
            tracing::warn!(run = %run.id, wait = %wait.id, chat = %chat_id,
                "a workflow wait resolved but its run chat could not be woken");
            return;
        };
        let message_id = crate::new_id();
        match self.inner.doc_host.queue_command(
            &chat_id,
            SessionCommandPayload::Run {
                request,
                message_id: message_id.clone(),
            },
        ) {
            Ok(_) => {
                if let Some(threads) = self.inner.doc_host.bot_threads() {
                    threads.reopen(&chat_id, &message_id);
                }
                tracing::info!(run = %run.id, wait = %wait.id, chat = %chat_id,
                    status = wait.status.as_str(), "a workflow wait resolved and woke its chat");
            }
            Err(error) => {
                tracing::warn!(run = %run.id, wait = %wait.id, chat = %chat_id, %error,
                    "a resolved workflow wait could not queue its wake");
            }
        }
    }

    /// Hand one posted automation event to matching open `Event` waits (issue
    /// #845): the engine matches them against the run's subject rather than a
    /// bot automation row, satisfies each match, and wakes with the event
    /// fields as evidence. Returns the wait ids closed.
    pub fn on_event(&self, event: &Event) -> Vec<String> {
        let Some(workflows) = self.inner.doc_host.workflows() else {
            return Vec::new();
        };
        let mut closed = Vec::new();
        for (run, wait) in workflows.open_waits() {
            if wait.kind != WaitKind::Event || !event_matches_wait(&wait, event) {
                continue;
            }
            let evidence = event_evidence(event);
            if self.close_and_wake(
                &workflows,
                &run.id,
                &wait.id,
                WaitStatus::Satisfied,
                &evidence,
            ) {
                closed.push(wait.id);
            }
        }
        closed
    }
}

fn timeout_evidence(wait: &WorkflowWait, last: Option<&str>) -> String {
    match last.filter(|last| !last.trim().is_empty()) {
        Some(last) => format!(
            "wait timed out (expect `{}`); last observed: {last}",
            wait.expect
        ),
        None => format!(
            "wait timed out (expect `{}`); last observed: nothing — the condition did not \
             report (the forge was unreadable or did not answer) before the deadline",
            wait.expect
        ),
    }
}

fn state_label(state: ChangeRequestState) -> &'static str {
    match state {
        ChangeRequestState::Open => "open",
        ChangeRequestState::Closed => "closed",
        ChangeRequestState::Merged => "merged",
    }
}

/// Judge one change-request observation against a wait (issue #845). Pure, so
/// every pin/pass/fail/no-checks case is testable without a provider.
pub(crate) fn evaluate_change_request(
    wait: &WorkflowWait,
    status: &CheckoutChangeRequestStatus,
) -> (String, Verdict) {
    let branch = wait.subject.branch.as_deref().unwrap_or_default();
    let Some(change_request) = status.change_request.as_ref() else {
        return (
            format!("no change request for branch `{branch}`"),
            Verdict::Wait,
        );
    };
    match wait.kind {
        WaitKind::ChangeRequestCi => evaluate_ci(wait, change_request),
        WaitKind::ChangeRequestState => evaluate_state(wait, change_request),
        _ => (String::new(), Verdict::Wait),
    }
}

fn evaluate_ci(wait: &WorkflowWait, change_request: &ChangeRequestSummary) -> (String, Verdict) {
    let head = change_request.head_ref_oid.trim();
    let pinned = wait.subject.head_oid.as_deref().unwrap_or_default().trim();
    let ci = change_request
        .signals
        .as_ref()
        .map(|signals| signals.ci)
        .unwrap_or(CiState::Unknown);
    let head_label = if head.is_empty() {
        "no head reported"
    } else {
        head
    };
    let observed = format!(
        "change request #{} {} · head {head_label} · CI {}",
        change_request.number,
        change_request.url,
        ci.label()
    );
    if !head.is_empty() && !pinned.is_empty() && !head.eq_ignore_ascii_case(pinned) {
        return (
            observed,
            Verdict::Close(
                WaitStatus::Superseded,
                format!(
                    "head changed from {pinned} to {head} for change request #{} ({}); a check on \
                     the old head never satisfies this wait",
                    change_request.number, change_request.url
                ),
            ),
        );
    }
    if head.is_empty() && !pinned.is_empty() {
        return (
            format!(
                "change request #{} reported no head OID; cannot verify pinned head {pinned}",
                change_request.number
            ),
            Verdict::Wait,
        );
    }
    let expect = wait.expect.trim().to_ascii_lowercase();
    let passed = matches!(ci, CiState::Passed);
    let terminal = matches!(ci, CiState::Passed | CiState::Skipped);
    let failed = matches!(ci, CiState::Failed);
    match expect.as_str() {
        "ci-passed" => {
            if passed {
                (
                    observed,
                    Verdict::Close(
                        WaitStatus::Satisfied,
                        format!(
                            "CI passed on {head} for change request #{}: {} ({})",
                            change_request.number,
                            ci.label(),
                            change_request.url
                        ),
                    ),
                )
            } else if failed {
                (
                    observed,
                    Verdict::Close(
                        WaitStatus::Failed,
                        format!(
                            "CI failed on {head} for change request #{}: {} ({})",
                            change_request.number,
                            ci.label(),
                            change_request.url
                        ),
                    ),
                )
            } else {
                (observed, Verdict::Wait)
            }
        }
        "ci-terminal" => {
            if terminal {
                (
                    observed,
                    Verdict::Close(
                        WaitStatus::Satisfied,
                        format!(
                            "CI terminal on {head} for change request #{}: {} ({})",
                            change_request.number,
                            ci.label(),
                            change_request.url
                        ),
                    ),
                )
            } else if failed {
                (
                    observed,
                    Verdict::Close(
                        WaitStatus::Failed,
                        format!(
                            "CI failed on {head} for change request #{}: {} ({})",
                            change_request.number,
                            ci.label(),
                            change_request.url
                        ),
                    ),
                )
            } else {
                (observed, Verdict::Wait)
            }
        }
        "ci-failed" => {
            if failed {
                (
                    observed,
                    Verdict::Close(
                        WaitStatus::Satisfied,
                        format!(
                            "CI failed on {head} for change request #{}: {} ({})",
                            change_request.number,
                            ci.label(),
                            change_request.url
                        ),
                    ),
                )
            } else {
                (observed, Verdict::Wait)
            }
        }
        _ => (observed, Verdict::Wait),
    }
}

fn evaluate_state(wait: &WorkflowWait, change_request: &ChangeRequestSummary) -> (String, Verdict) {
    let head = change_request.head_ref_oid.trim();
    let observed = format!(
        "change request #{} {} · state {} · head {}",
        change_request.number,
        change_request.url,
        state_label(change_request.state),
        if head.is_empty() { "unknown" } else { head }
    );
    match wait.expect.trim().to_ascii_lowercase().as_str() {
        "merged" => match change_request.state {
            ChangeRequestState::Merged => (
                observed,
                Verdict::Close(
                    WaitStatus::Satisfied,
                    format!(
                        "change request #{} merged: {} (head {})",
                        change_request.number, change_request.url, head
                    ),
                ),
            ),
            ChangeRequestState::Closed => (
                observed,
                Verdict::Close(
                    WaitStatus::Failed,
                    format!(
                        "change request #{} closed without merging: {}",
                        change_request.number, change_request.url
                    ),
                ),
            ),
            ChangeRequestState::Open => (observed, Verdict::Wait),
        },
        "closed" => match change_request.state {
            ChangeRequestState::Closed => (
                observed,
                Verdict::Close(
                    WaitStatus::Satisfied,
                    format!(
                        "change request #{} closed: {}",
                        change_request.number, change_request.url
                    ),
                ),
            ),
            _ => (observed, Verdict::Wait),
        },
        _ => (observed, Verdict::Wait),
    }
}

fn event_matches_wait(wait: &WorkflowWait, event: &Event) -> bool {
    if let Some(wanted) = wait
        .subject
        .source
        .as_deref()
        .map(str::trim)
        .filter(|source| !source.is_empty())
        && !wanted.eq_ignore_ascii_case(event.source.as_deref().unwrap_or_default())
    {
        return false;
    }
    wait.subject
        .filters
        .iter()
        .all(|filter| filter.matches(event.value(&filter.field)))
}

fn event_evidence(event: &Event) -> String {
    let mut fields: Vec<(&String, &String)> = event.fields.iter().collect();
    fields.sort();
    let mut line = format!(
        "event{} from {}: {}",
        event
            .id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .map(|id| format!(" {id}"))
            .unwrap_or_default(),
        event.source.as_deref().unwrap_or("unknown"),
        if fields.is_empty() {
            "no fields".to_string()
        } else {
            fields
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    if let Some(first) = event
        .body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
    {
        let body: String = first.chars().take(300).collect();
        line.push_str(&format!(" — {body}"));
    }
    line
}

/// The prompt the resolved wait sends to the run's chat: what was waited on,
/// what the engine observed, and what the stage owes next.
fn wait_brief(run: &WorkflowRun, wait: &WorkflowWait) -> String {
    let template = crate::workflows::template_of(run);
    let missing: Vec<&str> = template
        .produces(&run.stage)
        .iter()
        .map(String::as_str)
        .filter(|name| run.owed_artifact(&run.stage, name).is_none())
        .collect();
    let owed = if missing.is_empty() {
        "nothing — the stage's declared deliverables are already recorded".to_string()
    } else {
        format!("the stage still owes {}", missing.join(", "))
    };
    let advice = match wait.status {
        WaitStatus::Satisfied => {
            "The condition you declared has been met: read `workflow_state`, then continue the \
             procedure from where you parked — do not poll for it again."
        }
        WaitStatus::TimedOut if wait.publish_retry.is_some() => {
            "The rate-limit window outlasted the automatic retry deadline, so the engine stopped \
             retrying. The run stays in this stage with its failed publication row; retry the \
             gate with `advance` once the forge accepts writes, or fix what the refusal names."
        }
        WaitStatus::Failed if wait.publish_retry.is_some() => {
            "The automatic publish retry did not land: the refusal is recorded on the run and \
             its failed publication row names why. Fix the cause, then retry the gate with \
             `advance`."
        }
        WaitStatus::TimedOut => {
            "The wait timed out without the condition being met. Read the last observation, then \
             choose: re-declare with a fresh deadline, escalate, or ask the person what to do."
        }
        WaitStatus::Failed => {
            "This is a failure wake, not a pass: the condition contradicted what you waited for. \
             Read the evidence and the run, then fix the cause (for a failed CI run, loop back to \
             `fix` after a fix, or re-declare the wait on the new head)."
        }
        WaitStatus::Superseded => {
            "The wait was superseded before it resolved (the pinned head moved). Inspect the \
             old/new evidence, then re-declare on the new head if you still need to wait."
        }
        WaitStatus::Cancelled => {
            "The wait was cancelled on the record; nothing is watching it any more."
        }
        WaitStatus::Open => "The wait is still open.",
    };
    format!(
        "Workflow run {} (`{}` workflow) parked in stage `{}` (visit {}) on a durable wait: {}\n\n\
         Wait `{}` ({}, expect `{}`) is now {}: {}\n\
         Last observed: {}\n\n\
         {advice}\n\n\
         Read `workflow_state` for the exact ledger rows (this wait's evidence and last \
         observation, and what the stage owes next: {owed}).",
        run.id,
        run.workflow,
        run.stage,
        run.visit_of(&run.stage),
        wait.reason,
        wait.id,
        wait.kind.as_str(),
        wait.expect,
        wait.status.as_str(),
        wait.evidence.as_deref().unwrap_or("no evidence recorded"),
        wait.last_observed
            .as_deref()
            .unwrap_or("no observation recorded"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use zeron_proto::change_request_assessment::CiState;
    use zeron_proto::workflow::{WaitSubject, WorkflowWait};
    use zeron_proto::{ChangeRequestSignals, ChangeRequestState};

    fn wait(kind: WaitKind, expect: &str, head: Option<&str>) -> WorkflowWait {
        WorkflowWait {
            id: "wait-1".into(),
            stage: "implement".into(),
            visit: 1,
            kind,
            reason: "waiting for CI".into(),
            subject: WaitSubject {
                cwd: Some("/repo".into()),
                branch: Some("feature/x".into()),
                url: None,
                head_oid: head.map(str::to_string),
                time: None,
                source: None,
                filters: Vec::new(),
            },
            expect: expect.into(),
            created_by: None,
            created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            expires_at: None,
            status: WaitStatus::Open,
            satisfied_at: None,
            evidence: None,
            last_observed: None,
            cancelled_reason: None,
            superseded_by: None,
            publish_retry: None,
        }
    }

    fn status(
        head: &str,
        ci: Option<CiState>,
        state: ChangeRequestState,
    ) -> CheckoutChangeRequestStatus {
        CheckoutChangeRequestStatus {
            checkout_id: "co".into(),
            device_id: "dev".into(),
            cwd: "/repo".into(),
            branch: "feature/x".into(),
            change_request: Some(ChangeRequestSummary {
                provider: "generic".into(),
                number: 7,
                title: "Change".into(),
                url: "https://forge.example/pr/7".into(),
                state,
                base_ref: "main".into(),
                head_ref: "feature/x".into(),
                head_ref_oid: head.into(),
                signals: ci.map(|ci| ChangeRequestSignals {
                    review_decision: Default::default(),
                    review_requested_of_viewer: None,
                    ci,
                }),
            }),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn ci_pass_fail_no_checks_and_unknown_are_distinct() {
        let w = wait(WaitKind::ChangeRequestCi, "ci-passed", Some("aaaa"));
        let passed = evaluate_change_request(
            &w,
            &status("aaaa", Some(CiState::Passed), ChangeRequestState::Open),
        );
        assert!(
            matches!(passed.1, Verdict::Close(WaitStatus::Satisfied, ref e) if e.contains("aaaa") && e.contains("CI passed"))
        );

        let failed = evaluate_change_request(
            &w,
            &status("aaaa", Some(CiState::Failed), ChangeRequestState::Open),
        );
        assert!(
            matches!(failed.1, Verdict::Close(WaitStatus::Failed, ref e) if e.contains("CI failed") && e.contains("aaaa"))
        );

        for ci in [
            CiState::NoChecks,
            CiState::Unknown,
            CiState::Pending,
            CiState::Skipped,
        ] {
            let verdict =
                evaluate_change_request(&w, &status("aaaa", Some(ci), ChangeRequestState::Open));
            assert_eq!(verdict.1, Verdict::Wait, "{ci:?} never satisfies ci-passed");
        }
    }

    #[test]
    fn a_head_change_supersedes_before_ci_is_judged() {
        let w = wait(WaitKind::ChangeRequestCi, "ci-passed", Some("aaaa"));
        let (_, verdict) = evaluate_change_request(
            &w,
            &status("bbbb", Some(CiState::Passed), ChangeRequestState::Open),
        );
        match verdict {
            Verdict::Close(WaitStatus::Superseded, evidence) => {
                assert!(
                    evidence.contains("aaaa") && evidence.contains("bbbb"),
                    "{evidence}"
                );
            }
            other => panic!("expected supersede, got {other:?}"),
        }
    }

    #[test]
    fn state_waits_read_merged_and_closed() {
        let merged = wait(WaitKind::ChangeRequestState, "merged", None);
        assert!(matches!(
            evaluate_change_request(&merged, &status("aaaa", None, ChangeRequestState::Merged)).1,
            Verdict::Close(WaitStatus::Satisfied, _)
        ));
        let closed = wait(WaitKind::ChangeRequestState, "closed", None);
        assert!(matches!(
            evaluate_change_request(&closed, &status("aaaa", None, ChangeRequestState::Closed)).1,
            Verdict::Close(WaitStatus::Satisfied, _)
        ));
    }
}
