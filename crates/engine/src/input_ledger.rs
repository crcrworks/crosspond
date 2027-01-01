//! Durable ledger of input/approval requests and "Always allow" grants
//! (issue #745).
//!
//! The run bridge used to keep a request only in an in-memory oneshot map:
//! when the run ended or the engine restarted, the request vanished even
//! though the transcript still showed it. This ledger is the durable record
//! — pending, resolved, expired, cancelled, who answered and when — that the
//! transcript's `MessagePart::Input` is kept in step with.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use zeron_proto::{
    InputActor, InputGrant, InputGrantSpec, InputRequestMetadata, InputRequestRecord,
    InputRequestStatus, InputTarget, UserInputAnswer, UserInputKind, UserInputQuestion,
};

/// A pending request nobody answered expires after a day: long enough for a
/// delayed approval or an engine restart, short enough that abandoned rows
/// do not accumulate forever.
pub const DEFAULT_INPUT_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// The default lifetime of an "Always allow" grant when the person does not
/// pick one explicitly, and the longest expiry a grant may name.
pub const DEFAULT_GRANT_TTL_MS: i64 = 24 * 60 * 60 * 1000;
pub const MAX_GRANT_TTL_MS: i64 = 90 * 24 * 60 * 60 * 1000;
/// Resolved rows kept for audit; older ones are pruned.
const KEEP_RESOLVED: usize = 2_000;
const KEEP_GRANTS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerError {
    NotFound,
    AlreadyResolved(InputRequestStatus),
    RequiresHuman,
    SelfApproval,
    GrantNotHuman,
    InvalidGrant(String),
    Io(String),
}

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LedgerError::NotFound => write!(f, "no pending input request"),
            LedgerError::AlreadyResolved(status) => {
                write!(f, "input request is already {}", status.as_str())
            }
            LedgerError::RequiresHuman => {
                write!(f, "this request requires a person's answer")
            }
            LedgerError::SelfApproval => {
                write!(f, "a request's own chat or bot cannot resolve it")
            }
            LedgerError::GrantNotHuman => {
                write!(f, "only a person may issue an always-allow grant")
            }
            LedgerError::InvalidGrant(why) => write!(f, "invalid grant: {why}"),
            LedgerError::Io(why) => write!(f, "the input ledger could not be saved: {why}"),
        }
    }
}

impl std::error::Error for LedgerError {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    requests: Vec<InputRequestRecord>,
    grants: Vec<InputGrant>,
    /// Rows that expired in the latest ledger operation, for callers that can
    /// sync the transcript / release live resolvers. Not persisted.
    #[serde(skip)]
    expired_events: Vec<InputRequestRecord>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
}

/// The durable input/approval ledger. Every successful mutation is on disk
/// before the method returns; a failed write leaves the in-memory state as it
/// was.
#[derive(Clone)]
pub struct InputLedger {
    inner: Arc<Store>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl InputLedger {
    /// Open the ledger under a profile's store root.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("input-requests.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "input ledger couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
            }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    fn write(&self, state: &State) -> Result<(), LedgerError> {
        let path = &self.inner.path;
        if path.as_os_str() == ":memory:" {
            return Ok(());
        }
        let written = serde_json::to_vec(state)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, path)
            });
        written.map_err(|error| {
            tracing::error!(%error, "input ledger wasn't saved");
            LedgerError::Io(error.to_string())
        })
    }

    fn update<T>(
        &self,
        now_ms: i64,
        change: impl FnOnce(&mut State) -> Result<T, LedgerError>,
    ) -> Result<T, LedgerError> {
        let mut state = lock(&self.inner.state);
        let mut next = state.clone();
        expire_in(&mut next, now_ms);
        let out = change(&mut next)?;
        prune(&mut next);
        self.write(&next)?;
        *state = next;
        Ok(out)
    }

    /// Expire every pending request past its deadline and return the rows
    /// that expired (including rows another read already marked expired but
    /// has not handed to a caller yet), so the caller can sync their transcript
    /// cards and release any live run waiting on them. A call that changes
    /// nothing writes nothing.
    pub fn expire(&self, now_ms: i64) -> Result<Vec<InputRequestRecord>, LedgerError> {
        let mut state = lock(&self.inner.state);
        let mut next = state.clone();
        expire_in(&mut next, now_ms);
        if next.expired_events.is_empty() {
            return Ok(Vec::new());
        }
        let events = std::mem::take(&mut next.expired_events);
        self.write(&next)?;
        *state = next;
        Ok(events)
    }

    /// Register a new request. Returns the stored row and, when an active
    /// human-issued grant covers it, the answers that auto-resolved it.
    pub fn register(
        &self,
        mut record: InputRequestRecord,
        now_ms: i64,
    ) -> Result<(InputRequestRecord, Option<Vec<UserInputAnswer>>), LedgerError> {
        if record.id.trim().is_empty() {
            record.id = uuid::Uuid::new_v4().to_string();
        }
        if record.created_at == 0 {
            record.created_at = now_ms;
        }
        if record.expires_at.is_none() {
            record.expires_at = record
                .metadata
                .expires_at
                .or(Some(record.created_at + DEFAULT_INPUT_TTL_MS));
        }
        if record.question.is_empty() {
            if let Some(q) = record.questions.first() {
                record.question = q.question.clone();
                if record.header.is_empty() {
                    record.header = q.header.clone();
                }
                if record.options.is_empty() {
                    record.options = q.options.clone();
                }
            }
        }
        if record.title.is_empty() {
            record.title = record
                .metadata
                .title
                .clone()
                .unwrap_or_else(|| record.header.clone());
        }
        let auto = {
            let state = lock(&self.inner.state);
            active_grant(&state, &record, now_ms).cloned()
        };
        let auto_hit = auto.is_some();
        let mut auto_answers = None;
        if let Some(grant) = auto {
            let answers = allow_answers(&record);
            record.status = InputRequestStatus::Approved;
            record.answers = Some(answers.clone());
            record.answered_by = Some(grant.created_by.clone());
            record.answered_at = Some(now_ms);
            record.grant_id = Some(grant.id.clone());
            auto_answers = Some(answers);
        }
        let saved = self.update(now_ms, move |state| {
            // A duplicate registration is idempotent: return the existing row.
            if let Some(existing) = state.requests.iter().find(|r| r.id == record.id) {
                return Ok(existing.clone());
            }
            state.requests.push(record.clone());
            Ok(record)
        })?;
        Ok((saved, if auto_hit { Some(auto_answers.unwrap_or_default()) } else { None }))
    }

    pub fn get(&self, id: &str, now_ms: i64) -> Result<Option<InputRequestRecord>, LedgerError> {
        let mut state = lock(&self.inner.state);
        if expire_in(&mut state, now_ms) {
            let snapshot = state.clone();
            drop(state);
            self.write(&snapshot)?;
            return Ok(snapshot.requests.iter().find(|r| r.id == id).cloned());
        }
        Ok(state.requests.iter().find(|r| r.id == id).cloned())
    }

    /// Expire stale pending rows and return every request optionally scoped
    /// to `scope` (empty set = all) and pending-only by default.
    pub fn list(
        &self,
        scope: Option<&HashSet<String>>,
        pending_only: bool,
        now_ms: i64,
    ) -> Result<Vec<InputRequestRecord>, LedgerError> {
        let mut state = lock(&self.inner.state);
        let expired = expire_in(&mut state, now_ms);
        if expired {
            let snapshot = state.clone();
            drop(state);
            self.write(&snapshot)?;
            state = lock(&self.inner.state);
        }
        let out: Vec<InputRequestRecord> = state
            .requests
            .iter()
            .filter(|r| !pending_only || r.status.is_pending())
            .filter(|r| {
                if let Some(scope) = scope {
                    scope.is_empty() || scope.contains(&r.chat_id)
                } else {
                    true
                }
            })
            .cloned()
            .collect();
        Ok(out)
    }

    /// Every row visible from `chat_id`: its own plus all descendants when
    /// `descendants` contains their ids (the caller computes the tree from the
    /// workspace rows, so this stays independent of the registry).
    pub fn pending_for(
        &self,
        chat_ids: &HashSet<String>,
        now_ms: i64,
    ) -> Result<Vec<InputRequestRecord>, LedgerError> {
        self.list(Some(chat_ids), true, now_ms)
    }

    /// Whether a workflow run/stage/kind already has a pending request (so a
    /// repeated refusal or escalation does not mint duplicate cards).
    pub fn pending_consumer(
        &self,
        run_id: &str,
        stage: Option<&str>,
        kind: UserInputKind,
        now_ms: i64,
    ) -> Result<Option<InputRequestRecord>, LedgerError> {
        let rows = self.list(None, true, now_ms)?;
        Ok(rows.into_iter().find(|r| {
            r.kind == kind
                && r.metadata
                    .consumer
                    .as_ref()
                    .and_then(|c| c.get("workflowRunId"))
                    .and_then(|v| v.as_str())
                    == Some(run_id)
                && stage.is_none_or(|stage| {
                    r.metadata
                        .consumer
                        .as_ref()
                        .and_then(|c| c.get("stage"))
                        .and_then(|v| v.as_str())
                        == Some(stage)
                })
        }))
    }

    /// Resolve a pending request exactly once. Enforces the person-only and
    /// self-approval rules on the ledger itself, records who answered and
    /// when, classifies approve/deny/answer/close, and optionally writes an
    /// "Always allow" grant (only for a human caller, bounded and revocable).
    pub fn resolve(
        &self,
        id: &str,
        answers: Vec<UserInputAnswer>,
        actor: InputActor,
        grant: Option<InputGrantSpec>,
        now_ms: i64,
    ) -> Result<InputRequestRecord, LedgerError> {
        let wants_grant = grant.as_ref().is_some_and(InputGrantSpec::is_always);
        if wants_grant && !actor.is_human() {
            return Err(LedgerError::GrantNotHuman);
        }
        let id = id.to_string();
        let mut created_grant = None;
        let record = self.update(now_ms, |state| {
            let Some(index) = state.requests.iter().position(|r| r.id == id) else {
                return Err(LedgerError::NotFound);
            };
            let row = &state.requests[index];
            if !row.status.is_pending() {
                return Err(LedgerError::AlreadyResolved(row.status));
            }
            if row.requires_human && !actor.is_human() {
                return Err(LedgerError::RequiresHuman);
            }
            // Structural self-approval guard: a request's source chat (or its
            // bot) can never resolve it, even when it is not marked
            // requires_human. A person has no chat id and always passes.
            if let Some(chat) = actor.chat_id.as_deref() {
                let source = row.metadata.source_chat_id.as_deref();
                if chat == row.chat_id
                    || source == Some(chat)
                    || row.parent_chat_id.as_deref() == Some(chat)
                {
                    return Err(LedgerError::SelfApproval);
                }
            }
            let status = classify(row.kind, &answers);
            let mut updated = row.clone();
            updated.status = status;
            updated.answers = Some(answers.clone());
            updated.answered_by = Some(actor.clone());
            updated.answered_at = Some(now_ms);
            if wants_grant && status == InputRequestStatus::Approved {
                let spec = grant.as_ref().expect("checked above");
                let target_key = spec
                    .target_key
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| target_key(row));
                if target_key.trim().is_empty() {
                    return Err(LedgerError::InvalidGrant(
                        "a grant needs a target to match".into(),
                    ));
                }
                let expires_at = spec.expires_at.unwrap_or(now_ms + DEFAULT_GRANT_TTL_MS);
                if expires_at <= now_ms {
                    return Err(LedgerError::InvalidGrant(
                        "a grant's expiry has to be in the future".into(),
                    ));
                }
                if expires_at > now_ms + MAX_GRANT_TTL_MS {
                    return Err(LedgerError::InvalidGrant(
                        "a grant may last at most 90 days".into(),
                    ));
                }
                if row.kind != UserInputKind::Approval {
                    return Err(LedgerError::InvalidGrant(
                        "only tool/command approvals can carry an always-allow grant".into(),
                    ));
                }
                let grant_row = InputGrant {
                    id: format!("grant-{}", uuid::Uuid::new_v4()),
                    kind: row.kind,
                    target_key,
                    chat_id: Some(row.chat_id.clone()),
                    bot_id: row.bot_id.clone(),
                    created_by: actor.clone(),
                    created_at: now_ms,
                    expires_at,
                    revoked_at: None,
                };
                updated.grant_id = Some(grant_row.id.clone());
                created_grant = Some(grant_row);
            }
            state.requests[index] = updated.clone();
            Ok(updated)
        })?;
        if let Some(grant_row) = created_grant {
            let _ = self.update(now_ms, move |state| {
                state.grants.push(grant_row);
                Ok(())
            })?;
        }
        Ok(record)
    }

    /// Update the recorded answer of a row already answered for a
    /// privileged command (e.g. from "running" to its exit status/output).
    /// Keeps the row answered and never accepts a non-answered row.
    pub fn update_answered(
        &self,
        id: &str,
        answers: Vec<UserInputAnswer>,
        now_ms: i64,
    ) -> Result<InputRequestRecord, LedgerError> {
        self.update(now_ms, |state| {
            let Some(row) = state.requests.iter_mut().find(|r| r.id == id) else {
                return Err(LedgerError::NotFound);
            };
            if row.status != InputRequestStatus::Answered {
                return Err(LedgerError::AlreadyResolved(row.status));
            }
            row.answers = Some(answers);
            row.answered_at = Some(now_ms);
            Ok(row.clone())
        })
    }

    /// Cancel a still-pending request (run ended, chat archived, user closed).
    pub fn cancel(
        &self,
        id: &str,
        actor: InputActor,
        now_ms: i64,
    ) -> Result<InputRequestRecord, LedgerError> {
        self.update(now_ms, |state| {
            let Some(row) = state.requests.iter_mut().find(|r| r.id == id) else {
                return Err(LedgerError::NotFound);
            };
            if !row.status.is_pending() {
                return Err(LedgerError::AlreadyResolved(row.status));
            }
            row.status = InputRequestStatus::Cancelled;
            row.answers = Some(Vec::new());
            row.answered_by = Some(actor);
            row.answered_at = Some(now_ms);
            Ok(row.clone())
        })
    }

    /// Cancel every still-pending request issued by a run (the run ended
    /// normally; a crashed run never reaches here, so its row stays pending
    /// across a restart).
    pub fn cancel_for_run(
        &self,
        chat_id: &str,
        run_id: &str,
        actor: InputActor,
        now_ms: i64,
    ) -> Result<Vec<InputRequestRecord>, LedgerError> {
        self.update(now_ms, |state| {
            let mut out = Vec::new();
            for row in state.requests.iter_mut() {
                if row.chat_id == chat_id
                    && row.run_id.as_deref() == Some(run_id)
                    && row.status.is_pending()
                {
                    row.status = InputRequestStatus::Cancelled;
                    row.answers = Some(Vec::new());
                    row.answered_by = Some(actor.clone());
                    row.answered_at = Some(now_ms);
                    out.push(row.clone());
                }
            }
            Ok(out)
        })
    }

    /// Cancel pending requests of a chat that was archived/deleted, so a dead
    /// conversation never leaves cards waiting forever.
    pub fn cancel_for_chat(
        &self,
        chat_id: &str,
        actor: InputActor,
        now_ms: i64,
    ) -> Result<Vec<InputRequestRecord>, LedgerError> {
        self.update(now_ms, |state| {
            let mut out = Vec::new();
            for row in state.requests.iter_mut() {
                if row.chat_id == chat_id && row.status.is_pending() {
                    row.status = InputRequestStatus::Cancelled;
                    row.answers = Some(Vec::new());
                    row.answered_by = Some(actor.clone());
                    row.answered_at = Some(now_ms);
                    out.push(row.clone());
                }
            }
            Ok(out)
        })
    }

    /// Mark a row resolved by a route outside the card (e.g. the sidebar's
    /// `RecordWorkflowVerdict`), keeping the transcript and ledger in step.
    pub fn close_external(
        &self,
        id: &str,
        status: InputRequestStatus,
        answers: Vec<UserInputAnswer>,
        actor: InputActor,
        now_ms: i64,
    ) -> Result<InputRequestRecord, LedgerError> {
        self.update(now_ms, |state| {
            let Some(row) = state.requests.iter_mut().find(|r| r.id == id) else {
                return Err(LedgerError::NotFound);
            };
            if !row.status.is_pending() {
                return Err(LedgerError::AlreadyResolved(row.status));
            }
            row.status = status;
            row.answers = Some(answers);
            row.answered_by = Some(actor);
            row.answered_at = Some(now_ms);
            Ok(row.clone())
        })
    }

    /// Every grant, including revoked/expired ones (a management view).
    pub fn grants(&self, now_ms: i64) -> Result<Vec<InputGrant>, LedgerError> {
        self.update(now_ms, |_| Ok(()))?;
        Ok(lock(&self.inner.state).grants.clone())
    }

    pub fn active_grants(&self, now_ms: i64) -> Result<Vec<InputGrant>, LedgerError> {
        Ok(self
            .grants(now_ms)?
            .into_iter()
            .filter(|g| g.is_active(now_ms))
            .collect())
    }

    /// Revoke a grant. Idempotent: a second revoke returns the row as it is.
    pub fn revoke_grant(&self, id: &str, now_ms: i64) -> Result<InputGrant, LedgerError> {
        self.update(now_ms, |state| {
            let Some(grant) = state.grants.iter_mut().find(|g| g.id == id) else {
                return Err(LedgerError::NotFound);
            };
            if grant.revoked_at.is_none() {
                grant.revoked_at = Some(now_ms);
            }
            Ok(grant.clone())
        })
    }

    /// Test/constructor helper: an empty in-memory ledger that never touches
    /// disk (the path is a temporary, never-written name).
    pub fn memory() -> Self {
        Self {
            inner: Arc::new(Store {
                path: PathBuf::from(":memory:"),
                state: Mutex::new(State::default()),
            }),
        }
    }
}

fn prune(state: &mut State) {
    let resolved = state
        .requests
        .iter()
        .filter(|r| !r.status.is_pending())
        .count();
    if resolved > KEEP_RESOLVED {
        let mut drop_count = resolved - KEEP_RESOLVED;
        state.requests.retain(|r| {
            if drop_count > 0 && !r.status.is_pending() {
                drop_count -= 1;
                false
            } else {
                true
            }
        });
    }
    if state.grants.len() > KEEP_GRANTS {
        let excess = state.grants.len() - KEEP_GRANTS;
        state.grants.drain(..excess);
    }
}

fn expire_in(state: &mut State, now_ms: i64) -> bool {
    let mut expired = Vec::new();
    for row in state.requests.iter_mut() {
        if row.status.is_pending()
            && row
                .expires_at
                .or(row.metadata.expires_at)
                .is_some_and(|at| at <= now_ms)
        {
            row.status = InputRequestStatus::Expired;
            row.answers = Some(Vec::new());
            row.answered_by = Some(InputActor::system());
            row.answered_at = Some(now_ms);
            expired.push(row.clone());
        }
    }
    let changed = !expired.is_empty();
    state.expired_events.extend(expired);
    changed
}

/// The stable key a grant matches on: the explicit target id, else the
/// command/subject, else the question itself for legacy approvals.
pub fn target_key(record: &InputRequestRecord) -> String {
    record
        .metadata
        .target
        .as_ref()
        .and_then(|t| t.id.clone())
        .or_else(|| record.metadata.command.clone())
        .or_else(|| record.metadata.target.as_ref().and_then(|t| t.label.clone()))
        .unwrap_or_else(|| record.question.clone())
        .trim()
        .to_string()
}

fn active_grant<'a>(
    state: &'a State,
    record: &InputRequestRecord,
    now_ms: i64,
) -> Option<&'a InputGrant> {
    if record.kind != UserInputKind::Approval {
        return None;
    }
    let key = target_key(record);
    state.grants.iter().rev().find(|grant| {
        grant.is_active(now_ms)
            && grant.kind == record.kind
            && grant.target_key == key
            && grant
                .chat_id
                .as_deref()
                .is_none_or(|chat| chat == record.chat_id || record.parent_chat_id.as_deref() == Some(chat))
            && grant
                .bot_id
                .as_deref()
                .is_none_or(|bot| record.bot_id.as_deref() == Some(bot))
    })
}

/// The answers that approve a record: the offered option the harness/consumer
/// understands (`Yes` for a yes/no approval), falling back to the first
/// approve action's label for a request with custom options.
pub fn allow_answers(record: &InputRequestRecord) -> Vec<UserInputAnswer> {
    let label = record
        .options
        .iter()
        .find(|o| {
            o.eq_ignore_ascii_case("Yes")
                || o.eq_ignore_ascii_case("Approve")
                || o.eq_ignore_ascii_case("Allow")
                || o.eq_ignore_ascii_case("Advance")
        })
        .cloned()
        .or_else(|| {
            record
                .metadata
                .actions
                .iter()
                .find(|a| {
                    a.decision
                        .as_deref()
                        .is_some_and(|d| matches!(d, "approve" | "advance"))
                })
                .map(|a| a.label.clone())
        })
        .unwrap_or_else(|| "Yes".into());
    record
        .questions
        .iter()
        .map(|q| UserInputAnswer {
            question_id: q.id.clone(),
            labels: vec![label.clone()],
        })
        .collect()
}

/// Classify answers as the ledger status: an empty answer closes the request
/// unanswered (cancelled), an approval's yes approves and its no denies, and
/// any other answer is a plain answered question.
pub fn classify(kind: UserInputKind, answers: &[UserInputAnswer]) -> InputRequestStatus {
    if answers.is_empty() {
        return InputRequestStatus::Cancelled;
    }
    let labels: Vec<String> = answers
        .iter()
        .flat_map(|a| a.labels.iter())
        .map(|l| l.trim().to_ascii_lowercase())
        .collect();
    if kind.is_approval() {
        let deny = labels.iter().any(|l| {
            matches!(
                l.as_str(),
                "no" | "deny" | "denied" | "reject" | "decline" | "loopback" | "loop_back"
            )
        });
        if deny {
            return InputRequestStatus::Denied;
        }
        let approve = labels.iter().any(|l| {
            matches!(
                l.as_str(),
                "yes" | "approve" | "approved" | "allow" | "advance" | "force_advance" | "once"
            )
        });
        if approve {
            return InputRequestStatus::Approved;
        }
        // A named workflow word (e.g. `escalate`) or free text is an answer,
        // not a denial.
        return InputRequestStatus::Answered;
    }
    InputRequestStatus::Answered
}

/// The decision word carried by answers' labels, when they name one.
pub fn decision_label(record: &InputRequestRecord, answers: &[UserInputAnswer]) -> Option<String> {
    let labels: Vec<&str> = answers
        .iter()
        .flat_map(|a| a.labels.iter().map(String::as_str))
        .collect();
    for action in &record.metadata.actions {
        if labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case(&action.label) || label.eq_ignore_ascii_case(&action.id))
        {
            if let Some(decision) = action.decision.as_deref() {
                return Some(decision.to_string());
            }
        }
    }
    labels.first().map(|l| l.to_string())
}

/// Fill a question's metadata with the request source and defaults, so a
/// transcript part carries enough to render and audit it on its own.
pub fn stamp_questions(
    questions: &mut [UserInputQuestion],
    source: &InputRequestMetadata,
) {
    for q in questions.iter_mut() {
        let m = q.metadata.get_or_insert_with(InputRequestMetadata::default);
        if m.source_chat_id.is_none() {
            m.source_chat_id = source.source_chat_id.clone();
        }
        if m.source_run_id.is_none() {
            m.source_run_id = source.source_run_id.clone();
        }
        if m.source_bot_id.is_none() {
            m.source_bot_id = source.source_bot_id.clone();
        }
        if m.parent_chat_id.is_none() {
            m.parent_chat_id = source.parent_chat_id.clone();
        }
        if !m.requires_human && q.kind.requires_human_by_default() {
            m.requires_human = true;
        }
        if m.expires_at.is_none() {
            m.expires_at = source.expires_at;
        }
    }
}

/// Build the ledger record for a set of questions.
pub fn record_from_questions(
    id: String,
    chat_id: String,
    run_id: Option<String>,
    parent_chat_id: Option<String>,
    bot_id: Option<String>,
    questions: Vec<UserInputQuestion>,
    created_at: i64,
) -> InputRequestRecord {
    let first = questions.first().cloned().unwrap_or_default();
    let kind = questions
        .iter()
        .map(|q| q.kind)
        .find(|k| *k != UserInputKind::Question)
        .unwrap_or(first.kind);
    let metadata = first
        .metadata
        .clone()
        .unwrap_or_else(|| InputRequestMetadata {
            source_chat_id: Some(chat_id.clone()),
            source_run_id: run_id.clone(),
            parent_chat_id: parent_chat_id.clone(),
            source_bot_id: bot_id.clone(),
            requires_human: kind.requires_human_by_default(),
            ..Default::default()
        });
    let requires_human = metadata.requires_human
        || questions.iter().any(|q| q.requires_human())
        || kind.requires_human_by_default();
    let target = metadata.target.clone().or_else(|| {
        metadata
            .command
            .as_ref()
            .map(|c| InputTarget::new("command", c.clone()))
    });
    InputRequestRecord {
        id,
        chat_id,
        run_id: run_id.clone(),
        parent_chat_id: parent_chat_id.clone(),
        bot_id: bot_id.clone(),
        kind,
        header: first.header.clone(),
        question: first.question.clone(),
        title: metadata
            .title
            .clone()
            .unwrap_or_else(|| first.header.clone()),
        options: first.options.clone(),
        questions,
        requires_human,
        metadata: InputRequestMetadata {
            source_chat_id: metadata
                .source_chat_id
                .or_else(|| first.metadata.as_ref().and_then(|m| m.source_chat_id.clone())),
            source_run_id: metadata.source_run_id.or(run_id.clone()),
            source_bot_id: metadata.source_bot_id.or(bot_id.clone()),
            parent_chat_id: metadata.parent_chat_id.or(parent_chat_id.clone()),
            target,
            ..metadata
        },
        status: InputRequestStatus::Pending,
        answers: None,
        answered_by: None,
        answered_at: None,
        expires_at: {
            let exp = first.metadata.as_ref().and_then(|m| m.expires_at);
            exp
        },
        grant_id: None,
        created_at,
    }
}

/// Every chat id in `chat_id`'s subtree (the chat itself and all descendants,
/// any depth), given the workspace rows' parent links.
pub fn subtree(chat_id: &str, rows: &[(String, Option<String>)]) -> HashSet<String> {
    let mut out = HashSet::new();
    out.insert(chat_id.to_string());
    let mut grew = true;
    while grew {
        grew = false;
        for (id, parent) in rows {
            if !out.contains(id)
                && parent
                    .as_deref()
                    .is_some_and(|parent| out.contains(parent))
            {
                out.insert(id.clone());
                grew = true;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_proto::{InputAction, InputRequestMetadata, UserInputQuestion};

    fn approval(id: &str, chat: &str) -> InputRequestRecord {
        let mut q = UserInputQuestion {
            id: "q1".into(),
            header: "Approve command".into(),
            question: "Run `cargo test`?".into(),
            options: vec!["Yes".into(), "No".into()],
            kind: UserInputKind::Approval,
            ..Default::default()
        };
        q.metadata = Some(InputRequestMetadata {
            requires_human: true,
            target: Some(InputTarget::new("command", "cargo test")),
            actions: vec![
                InputAction::new("allow_once", "Allow once", "approve"),
                InputAction::new("deny", "Deny", "deny"),
            ],
            ..Default::default()
        });
        record_from_questions(
            id.into(),
            chat.into(),
            Some("run-1".into()),
            None,
            Some("bot-1".into()),
            vec![q],
            1,
        )
    }

    #[test]
    fn requires_human_refuses_agents_and_records_the_person() {
        let ledger = InputLedger::memory();
        ledger.register(approval("r1", "chat-a"), 10).unwrap();
        assert_eq!(
            ledger.resolve(
                "r1",
                vec![UserInputAnswer { question_id: "q1".into(), labels: vec!["Yes".into()] }],
                InputActor::agent(Some("chat-a".into())),
                None,
                20
            ),
            Err(LedgerError::RequiresHuman)
        );
        let row = ledger
            .resolve(
                "r1",
                vec![UserInputAnswer { question_id: "q1".into(), labels: vec!["No".into()] }],
                InputActor::human(Some("dev".into()), "app"),
                None,
                20,
            )
            .unwrap();
        assert_eq!(row.status, InputRequestStatus::Denied);
        assert_eq!(row.answered_by, Some(InputActor::human(Some("dev".into()), "app")));
        assert_eq!(row.answered_at, Some(20));
        // A second answer is refused by the ledger.
        assert!(matches!(
            ledger.resolve("r1", vec![], InputActor::human(None, "app"), None, 30),
            Err(LedgerError::AlreadyResolved(InputRequestStatus::Denied))
        ));
    }

    #[test]
    fn cancelling_a_human_workflow_card_closes_it_and_refuses_late_answers() {
        let ledger = InputLedger::memory();
        let mut q = UserInputQuestion {
            id: "q1".into(),
            header: "Approve workflow completion".into(),
            question: "Approve finishing this workflow?".into(),
            options: vec!["Yes".into(), "No".into()],
            kind: UserInputKind::WorkflowConfirm,
            ..Default::default()
        };
        q.metadata = Some(InputRequestMetadata {
            requires_human: true,
            ..Default::default()
        });
        let row = record_from_questions(
            "wf-card".into(),
            "child".into(),
            Some("run-9".into()),
            Some("parent".into()),
            Some("bot-1".into()),
            vec![q],
            1,
        );
        ledger.register(row, 10).unwrap();
        assert_eq!(
            ledger.resolve(
                "wf-card",
                vec![UserInputAnswer {
                    question_id: "q1".into(),
                    labels: vec!["Yes".into()]
                }],
                InputActor::agent(Some("agent-chat".into())),
                None,
                20
            ),
            Err(LedgerError::RequiresHuman),
            "the guard still refuses an agent before cancellation"
        );
        let cancelled = ledger.cancel("wf-card", InputActor::system(), 20).unwrap();
        assert_eq!(cancelled.status, InputRequestStatus::Cancelled);
        assert!(cancelled.requires_human, "the row keeps its guard");
        assert!(matches!(
            ledger.resolve(
                "wf-card",
                vec![UserInputAnswer {
                    question_id: "q1".into(),
                    labels: vec!["Yes".into()]
                }],
                InputActor::human(Some("dev".into()), "app"),
                None,
                30
            ),
            Err(LedgerError::AlreadyResolved(InputRequestStatus::Cancelled))
        ));
    }

    #[test]
    fn self_approval_is_refused_even_without_requires_human() {
        let ledger = InputLedger::memory();
        let mut row = approval("r1", "chat-a");
        row.requires_human = false;
        ledger.register(row, 10).unwrap();
        assert_eq!(
            ledger.resolve(
                "r1",
                vec![UserInputAnswer { question_id: "q1".into(), labels: vec!["Yes".into()] }],
                InputActor::agent(Some("chat-a".into())),
                None,
                20
            ),
            Err(LedgerError::SelfApproval)
        );
    }

    #[test]
    fn always_allow_is_human_only_bounded_and_reused() {
        let ledger = InputLedger::memory();
        ledger.register(approval("r1", "chat-a"), 10).unwrap();
        let answers = vec![UserInputAnswer { question_id: "q1".into(), labels: vec!["Yes".into()] }];
        assert_eq!(
            ledger.resolve(
                "r1",
                answers.clone(),
                InputActor::agent(Some("chat-b".into())),
                Some(InputGrantSpec { scope: Some("always".into()), ..Default::default() }),
                20
            ),
            Err(LedgerError::GrantNotHuman)
        );
        let grant = ledger
            .resolve(
                "r1",
                answers,
                InputActor::human(None, "app"),
                Some(InputGrantSpec {
                    scope: Some("always".into()),
                    target_key: None,
                    expires_at: Some(1000),
                }),
                20,
            )
            .unwrap();
        assert!(grant.grant_id.is_some());
        assert_eq!(ledger.active_grants(20).unwrap().len(), 1);
        // A matching later request auto-approves from the grant.
        let (auto, auto_answers) = ledger.register(approval("r2", "chat-a"), 30).unwrap();
        assert_eq!(auto.status, InputRequestStatus::Approved);
        let auto_answers = auto_answers.expect("auto answers");
        assert_eq!(auto_answers[0].labels, ["Yes"]);
        assert_eq!(auto.grant_id, grant.grant_id);
        // Revoking it stops the next match from auto-approving.
        let id = grant.grant_id.unwrap();
        ledger.revoke_grant(&id, 40).unwrap();
        let (later, none) = ledger.register(approval("r3", "chat-a"), 50).unwrap();
        assert_eq!(later.status, InputRequestStatus::Pending);
        assert!(none.is_none());
    }

    #[test]
    fn pending_requests_expire_and_are_kept_as_expired_not_pending() {
        let ledger = InputLedger::memory();
        ledger.register(approval("r1", "chat-a"), 10).unwrap();
        let pending = ledger.list(None, true, 10 + DEFAULT_INPUT_TTL_MS + 1).unwrap();
        assert!(pending.is_empty());
        let all = ledger.list(None, false, 10 + DEFAULT_INPUT_TTL_MS + 1).unwrap();
        assert_eq!(all[0].status, InputRequestStatus::Expired);
        assert!(matches!(
            ledger.resolve("r1", vec![], InputActor::human(None, "app"), None, 10 + DEFAULT_INPUT_TTL_MS + 2),
            Err(LedgerError::AlreadyResolved(InputRequestStatus::Expired))
        ));
    }

    #[test]
    fn subtree_walks_grandchildren_and_scopes_listing() {
        let rows = vec![
            ("parent".to_string(), None),
            ("child".to_string(), Some("parent".to_string())),
            ("grandchild".to_string(), Some("child".to_string())),
            ("other".to_string(), None),
        ];
        let scope = subtree("parent", &rows);
        assert!(scope.contains("grandchild") && !scope.contains("other"));
        let ledger = InputLedger::memory();
        ledger.register(approval("r1", "grandchild"), 10).unwrap();
        ledger.register(approval("r2", "other"), 10).unwrap();
        let found = ledger.pending_for(&scope, 20).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].chat_id, "grandchild");
    }
}
