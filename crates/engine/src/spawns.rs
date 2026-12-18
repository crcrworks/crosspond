//! The target's durable accept state for a remote spawn (ADR 0084 §3.5,
//! slice S4).
//!
//! Under `{store root}/spawns/<spawnId>/` the target keeps the intent, the
//! whole bundle (bytes and hashes, so a replay never needs the parent), and a
//! `claim` created with `create_new`. The `spawnReceipts` row is the completion
//! marker; there is no separate "done" state. At assembly every claim without
//! a receipt is replayed in the fixed order — identity, chat, queue, receipt —
//! before the command drain starts.
//!
//! Each step checks its own pre-state, so either crash window in the design
//! closes: a replay applies the same files, `create_chat_hosted` is idempotent,
//! the queue skips an entry with the intent's `message_id`, and the receipt row
//! is keyed by `spawnId`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use chrono::Utc;
use zeron_proto::spawn::{SpawnBundle, SpawnIntent, SpawnReceipt};

use crate::EngineError;
use crate::doc_host::DocHost;
use crate::spawn_identity::SpawnIdentities;
use crate::workspace_host::WorkspaceHost;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the test hook stops the handler, so a crash window is exercised rather
/// than argued (ADR 0084 §2's spike, tests 6 and 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum SpawnFailpoint {
    AfterClaim,
    AfterIdentity,
    AfterQueue,
    AfterReceipt,
}

impl SpawnFailpoint {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "afterClaim" => Some(Self::AfterClaim),
            "afterIdentity" => Some(Self::AfterIdentity),
            "afterQueue" => Some(Self::AfterQueue),
            "afterReceipt" => Some(Self::AfterReceipt),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Failpoints {
    by_spawn: HashMap<String, SpawnFailpoint>,
    next: Option<SpawnFailpoint>,
}

fn failpoints() -> &'static Mutex<Failpoints> {
    static FAILPOINTS: OnceLock<Mutex<Failpoints>> = OnceLock::new();
    FAILPOINTS.get_or_init(|| Mutex::new(Failpoints::default()))
}

/// Stop the accept of `spawn_id` after one step. `#[doc(hidden)]`, compiled
/// always, and it does nothing unless set.
#[doc(hidden)]
pub fn set_spawn_failpoint(spawn_id: &str, point: &str) {
    if let Some(point) = SpawnFailpoint::parse(point) {
        lock(failpoints())
            .by_spawn
            .insert(spawn_id.to_owned(), point);
    }
}

/// Stop the next accept, whatever its spawn id: the mesh test mints ids in the
/// spawn call, so it cannot name one first.
#[doc(hidden)]
pub fn set_spawn_failpoint_next(point: &str) {
    if let Some(point) = SpawnFailpoint::parse(point) {
        lock(failpoints()).next = Some(point);
    }
}

#[doc(hidden)]
pub fn clear_spawn_failpoints() {
    *lock(failpoints()) = Failpoints::default();
}

/// Take the failpoint only when it names this step: a later window's hook must
/// not be consumed by an earlier check.
fn take_failpoint(spawn_id: &str, wanted: SpawnFailpoint) -> bool {
    let mut points = lock(failpoints());
    if points.by_spawn.get(spawn_id) == Some(&wanted) {
        points.by_spawn.remove(spawn_id);
        return true;
    }
    if points.next == Some(wanted) {
        points.next = None;
        return true;
    }
    false
}

/// The target's spawn directory, its in-process locks, and recovery.
#[derive(Clone)]
pub struct Spawns {
    inner: Arc<Store>,
}

struct Store {
    root: PathBuf,
    data_dir: PathBuf,
    device_id: String,
    /// One lock per spawn id: recovery and a duplicate RPC serialize, so a
    /// duplicate arriving while recovery replays waits rather than racing it.
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The identity records this device holds (S5), read at boot and written
    /// when a copy verifies.
    identities: SpawnIdentities,
    /// This device's managed MCP servers, when it has them: what says whether
    /// the intent's attached servers exist here.
    mcp: Mutex<Option<Arc<crate::mcp_servers::McpServers>>>,
}

impl Spawns {
    pub fn open(store_root: &Path, data_dir: &Path, device_id: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Store {
                root: store_root.join("spawns"),
                data_dir: data_dir.to_path_buf(),
                device_id: device_id.into(),
                locks: Mutex::new(HashMap::new()),
                identities: SpawnIdentities::open(store_root),
                mcp: Mutex::new(None),
            }),
        }
    }

    /// Wire this device's MCP servers, so an accept can name the ones it does
    /// not have rather than dropping them silently.
    pub fn set_mcp_servers(&self, mcp: Arc<crate::mcp_servers::McpServers>) {
        *lock(&self.inner.mcp) = Some(mcp);
    }

    /// The identity records on disk, for boot assembly.
    pub fn identities(&self) -> Vec<crate::spawn_identity::SpawnIdentity> {
        self.inner.identities.all()
    }

    fn lock_for(&self, spawn_id: &str) -> Arc<Mutex<()>> {
        lock(&self.inner.locks)
            .entry(spawn_id.to_owned())
            .or_default()
            .clone()
    }

    fn dir(&self, spawn_id: &str) -> PathBuf {
        self.inner.root.join(spawn_id)
    }

    /// Where a thread's identity copy lives on this device. A subbot whose
    /// home is already on this target needs no copy: its own folder is the
    /// thread's home.
    fn thread_home(&self, intent: &SpawnIntent) -> PathBuf {
        if let Some(subbot) = intent
            .subbot
            .as_ref()
            .filter(|subbot| !subbot.is_worker())
            .filter(|subbot| subbot.device_id == self.inner.device_id)
        {
            return self.inner.data_dir.join("bots").join(&subbot.id);
        }
        let owner = intent
            .subbot
            .as_ref()
            .filter(|subbot| !subbot.is_worker())
            .map(|subbot| subbot.id.as_str())
            .unwrap_or(intent.bot_id.as_str());
        self.inner
            .data_dir
            .join("bots")
            .join(owner)
            .join("spawns")
            .join(&intent.spawn_id)
    }

    /// The receipt already written for `spawn_id`, if the target has one.
    pub fn receipt(
        &self,
        workspace: &WorkspaceHost,
        spawn_id: &str,
    ) -> Result<Option<SpawnReceipt>, EngineError> {
        workspace.spawn_receipt(spawn_id)
    }

    /// Persist the intent and bundle, claim the spawn, and run the accept steps
    /// in order. `refusals` are target-side checks made before the call (a
    /// missing harness, for instance): a non-empty list is a refused receipt,
    /// never a run.
    pub fn accept(
        &self,
        workspace: &WorkspaceHost,
        doc_host: &DocHost,
        intent: &SpawnIntent,
        bundle: &SpawnBundle,
        refusals: Vec<String>,
    ) -> Result<SpawnReceipt, EngineError> {
        let lock = self.lock_for(&intent.spawn_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(receipt) = workspace.spawn_receipt(&intent.spawn_id)? {
            return Ok(receipt);
        }
        self.persist(intent, bundle)?;
        if !self.has_claim(&intent.spawn_id) {
            if Utc::now() >= intent.deadline {
                return self.write_receipt(
                    workspace,
                    intent,
                    false,
                    None,
                    Some("the target received the intent after its deadline".into()),
                    false,
                );
            }
            self.claim(&intent.spawn_id)?;
        }
        if !refusals.is_empty() {
            return self.write_receipt(
                workspace,
                intent,
                false,
                None,
                Some(refusals.join("; ")),
                false,
            );
        }
        self.resume(workspace, doc_host, intent, Some(bundle), true)
    }

    /// Refuse an intent before any accept work: persisted so a duplicate gets
    /// the same answer, with a receipt that names the reason.
    pub fn refuse(
        &self,
        workspace: &WorkspaceHost,
        intent: &SpawnIntent,
        bundle: &SpawnBundle,
        reason: String,
    ) -> Result<SpawnReceipt, EngineError> {
        let lock = self.lock_for(&intent.spawn_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(receipt) = workspace.spawn_receipt(&intent.spawn_id)? {
            return Ok(receipt);
        }
        self.persist(intent, bundle)?;
        self.write_receipt(workspace, intent, false, None, Some(reason), false)
    }

    /// Replay every claim without a receipt. Runs at assembly, before the
    /// command drain.
    pub fn recover(&self, workspace: &WorkspaceHost, doc_host: &DocHost) {
        // Every identity this device recorded, before the claims: a completed
        // spawn's run must read its copy on the first turn after a restart.
        for identity in self.inner.identities.all() {
            doc_host.remember_spawn_identity(identity);
        }
        let Ok(entries) = std::fs::read_dir(&self.inner.root) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let spawn_id = entry.file_name().to_string_lossy().into_owned();
            if !self.has_claim(&spawn_id) {
                continue;
            }
            let Some(intent) = self.read_intent(&spawn_id) else {
                tracing::warn!(%spawn_id, "a spawn claim has no readable intent; leaving it");
                continue;
            };
            // A completed claim still needs its identity on later turns.
            doc_host.remember_spawn_identity(self.identity_for(&intent));
            match workspace.spawn_receipt(&spawn_id) {
                Ok(Some(_)) => continue,
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%spawn_id, %error, "reading a spawn receipt failed");
                    continue;
                }
            }
            let lock = self.lock_for(&spawn_id);
            let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(workspace.spawn_receipt(&spawn_id), Ok(Some(_))) {
                continue;
            }
            match self.resume(workspace, doc_host, &intent, None, false) {
                Ok(receipt) => tracing::info!(
                    %spawn_id,
                    accepted = receipt.accepted,
                    "a spawn claim was completed by boot recovery"
                ),
                Err(error) => {
                    tracing::error!(%spawn_id, %error, "spawn recovery failed; the claim stays")
                }
            }
        }
    }

    fn resume(
        &self,
        workspace: &WorkspaceHost,
        doc_host: &DocHost,
        intent: &SpawnIntent,
        supplied: Option<&SpawnBundle>,
        with_failpoints: bool,
    ) -> Result<SpawnReceipt, EngineError> {
        let chat_id = format!("thread-{}", intent.spawn_id);
        let queued = self.brief_already_queued(doc_host, &chat_id, &intent.message_id);
        // The deadline decides only the window before the queue exists. A run
        // already durable is accepted even late: a refusal there would be a
        // lie.
        if !queued && Utc::now() >= intent.deadline {
            return self.write_receipt(
                workspace,
                intent,
                false,
                None,
                Some("the spawn was not started before its deadline".into()),
                false,
            );
        }
        if with_failpoints && take_failpoint(&intent.spawn_id, SpawnFailpoint::AfterClaim) {
            return Err(EngineError::Other(
                "spawn failpoint: after the claim".into(),
            ));
        }

        // Identity first: a run must never start without it.
        let bundle = match supplied.cloned() {
            Some(bundle) => bundle,
            None => match self.read_bundle(&intent.spawn_id) {
                Some(bundle) => bundle,
                None => {
                    return self.write_receipt(
                        workspace,
                        intent,
                        false,
                        None,
                        Some("the spawn bundle is missing on the target".into()),
                        false,
                    );
                }
            },
        };
        let home = self.thread_home(intent);
        // The identity record: the one the first accept wrote when a replay
        // has it (its `takenAt` and problems stay stable), else one taken now.
        let recorded = self.inner.identities.read(&intent.spawn_id);
        let problems = recorded
            .as_ref()
            .map(|identity| identity.problems.clone())
            .unwrap_or_else(|| self.problems_for(intent));
        let taken_at = recorded
            .as_ref()
            .map(|identity| identity.taken_at)
            .unwrap_or_else(Utc::now);
        let identity = crate::spawn_identity::SpawnIdentity {
            chat_id: chat_id.clone(),
            spawn_id: intent.spawn_id.clone(),
            bot: intent.identity.clone(),
            subbot: intent.subbot.clone(),
            home: home.to_string_lossy().into_owned(),
            source_home: intent.identity.home.clone(),
            taken_at,
            problems: problems.clone(),
        };
        doc_host.remember_spawn_identity(identity.clone());
        if let Err(problem) = crate::spawn_bundle::apply(&home, &bundle) {
            return self.write_receipt(
                workspace,
                intent,
                false,
                None,
                Some(format!("the spawn bundle did not verify: {problem}")),
                false,
            );
        }
        if let Err(error) = self.inner.identities.write(&identity) {
            // The copy is on disk and the run can start; the record is what a
            // later turn reads, so a failure to write it is loud.
            tracing::error!(spawn_id = %intent.spawn_id, %error, "writing the spawn identity failed");
        }
        if with_failpoints && take_failpoint(&intent.spawn_id, SpawnFailpoint::AfterIdentity) {
            return Err(EngineError::Other(
                "spawn failpoint: after the identity copy".into(),
            ));
        }

        // The chat row, authored here because the target hosts it. Its folder
        // is the copy a thread without a project works in — never the parent's
        // home path the intent carried — and the checkout when it has one.
        let chat_cwd = match intent.space {
            Some(_) => intent.cwd.clone(),
            None => Some(home.to_string_lossy().into_owned()),
        };
        if workspace.chat(&chat_id)?.is_none() {
            let space_id = intent.space.as_ref().map(|space| space.id.clone());
            let config = crate::bots::conversation_config(&intent.binding);
            workspace
                .create_chat_hosted(
                    &chat_id,
                    space_id.as_deref(),
                    Some(&self.inner.device_id),
                    Some(&self.inner.device_id),
                    Some(config),
                    chat_cwd,
                    Some(intent.parent_chat_id.clone()),
                    Some(zeron_proto::ChildKind::Subagent),
                )
                .map_err(|error| EngineError::Other(error.to_string()))?;
            workspace.set_chat_bot(&chat_id, &intent.bot_id)?;
            if let Some(subbot) = intent.subbot.as_ref().filter(|subbot| !subbot.is_worker()) {
                workspace.set_chat_subbot(&chat_id, Some(&subbot.id))?;
            }
            workspace.rename_chat(&chat_id, &intent.title)?;
        }

        // The one Run, under the intent's message id. A replay finds it and
        // does not queue a second.
        if !self.brief_already_queued(doc_host, &chat_id, &intent.message_id) {
            // One appended note, with the target's own facts: the machine, when
            // the copy was taken, and what this machine does not have.
            let note =
                crate::spawn_bundle::thread_note(&self.inner.device_id, &taken_at, &problems);
            let message = crate::spawn_bundle::with_thread_note(&intent.first_message, &note);
            let Some(mut request) = doc_host.request_from_chat_row(&chat_id, &message) else {
                return self.write_receipt(
                    workspace,
                    intent,
                    false,
                    None,
                    Some("the child chat has no run configuration".into()),
                    false,
                );
            };
            // A placed project thread gets its own worktree on the target too,
            // cut at drain time like a local one. An explicit `worktree` arrives
            // as a linked checkout in `intent.cwd` and is reused as-is; the
            // project's own folder (no explicit worktree) is only the source.
            if let Some(space) = &intent.space {
                let repo = Path::new(&space.path);
                let existing_worktree =
                    crate::workspace_host::linked_worktree_root(Path::new(&request.cwd))
                        .is_some_and(|root| {
                            same_file::is_same_file(&root, repo).unwrap_or(false)
                        });
                if !existing_worktree && repo.join(".git").exists() {
                    request.worktree = Some(zeron_proto::WorktreeSpec {
                        repo_path: space.path.clone(),
                        base: "HEAD".into(),
                        space_id: Some(space.id.clone()),
                    });
                }
            }
            doc_host
                .queue_command(
                    &chat_id,
                    zeron_doc::SessionCommandPayload::Run {
                        request,
                        message_id: intent.message_id.clone(),
                    },
                )
                .map_err(|error| EngineError::Other(error.to_string()))?;
        }
        if with_failpoints && take_failpoint(&intent.spawn_id, SpawnFailpoint::AfterQueue) {
            return Err(EngineError::Other(
                "spawn failpoint: after the queue".into(),
            ));
        }

        let receipt = self.write_receipt(workspace, intent, true, Some(chat_id), None, false)?;
        if with_failpoints && take_failpoint(&intent.spawn_id, SpawnFailpoint::AfterReceipt) {
            return Err(EngineError::Other(
                "spawn failpoint: after the receipt was written".into(),
            ));
        }
        Ok(receipt)
    }

    fn brief_already_queued(&self, doc_host: &DocHost, chat_id: &str, message_id: &str) -> bool {
        doc_host
            .open(chat_id)
            .ok()
            .and_then(|handle| handle.doc().read_commands().ok())
            .is_some_and(|commands| {
                commands.iter().any(|command| {
                    matches!(&command.payload,
                        zeron_doc::SessionCommandPayload::Run { message_id: id, .. }
                            if id == message_id)
                })
            })
    }

    fn persist(&self, intent: &SpawnIntent, bundle: &SpawnBundle) -> Result<(), EngineError> {
        let dir = self.dir(&intent.spawn_id);
        std::fs::create_dir_all(&dir)?;
        write_atomic(
            &dir.join("intent.json"),
            &serde_json::to_vec(intent).map_err(std::io::Error::other)?,
        )?;
        write_atomic(
            &dir.join("bundle.json"),
            &serde_json::to_vec(bundle).map_err(std::io::Error::other)?,
        )?;
        Ok(())
    }

    fn claim(&self, spawn_id: &str) -> Result<(), EngineError> {
        let dir = self.dir(spawn_id);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("claim");
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn has_claim(&self, spawn_id: &str) -> bool {
        self.dir(spawn_id).join("claim").exists()
    }

    fn read_intent(&self, spawn_id: &str) -> Option<SpawnIntent> {
        let bytes = std::fs::read(self.dir(spawn_id).join("intent.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn read_bundle(&self, spawn_id: &str) -> Option<SpawnBundle> {
        let bytes = std::fs::read(self.dir(spawn_id).join("bundle.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    #[allow(clippy::too_many_arguments)]
    fn write_receipt(
        &self,
        workspace: &WorkspaceHost,
        intent: &SpawnIntent,
        accepted: bool,
        child_chat_id: Option<String>,
        refusal: Option<String>,
        _late: bool,
    ) -> Result<SpawnReceipt, EngineError> {
        let receipt = SpawnReceipt {
            spawn_id: intent.spawn_id.clone(),
            parent_device: intent.parent_device.clone(),
            target_device: self.inner.device_id.clone(),
            accepted,
            child_chat_id,
            thread_home: accepted.then(|| self.thread_home(intent).to_string_lossy().into_owned()),
            refusal,
            problems: self.problems_for(intent),
            accepted_at: accepted.then(Utc::now),
        };
        workspace.upsert_spawn_receipt(&receipt)?;
        Ok(receipt)
    }

    /// The identity record to hold in memory at boot: the one on disk when the
    /// accept wrote it, else one derived from the intent (the same identity the
    /// accept would have written, with the intent's own birth time).
    fn identity_for(&self, intent: &SpawnIntent) -> crate::spawn_identity::SpawnIdentity {
        if let Some(identity) = self.inner.identities.read(&intent.spawn_id) {
            return identity;
        }
        crate::spawn_identity::SpawnIdentity {
            chat_id: format!("thread-{}", intent.spawn_id),
            spawn_id: intent.spawn_id.clone(),
            bot: intent.identity.clone(),
            subbot: intent.subbot.clone(),
            home: self.thread_home(intent).to_string_lossy().into_owned(),
            source_home: intent.identity.home.clone(),
            taken_at: intent.created_at,
            problems: self.problems_for(intent),
        }
    }

    /// The identity's MCP servers that this device does not have, and anything
    /// the parent already flagged: the receipt's `problems`, and the thread
    /// note's list. Named, never dropped silently.
    fn problems_for(&self, intent: &SpawnIntent) -> Vec<String> {
        let mut problems = intent.bundle.problems.clone();
        let effective = match intent.subbot.as_ref() {
            Some(subbot) if !subbot.is_worker() => {
                crate::subbots::effective_bot(Some(subbot), &intent.identity)
                    .unwrap_or_else(|_| intent.identity.clone())
            }
            _ => intent.identity.clone(),
        };
        let known: std::collections::HashSet<String> = lock(&self.inner.mcp)
            .as_ref()
            .map(|mcp| {
                mcp.snapshot()
                    .servers
                    .into_iter()
                    .map(|server| server.id)
                    .collect()
            })
            .unwrap_or_default();
        for id in &effective.mcp_servers {
            if !known.contains(id) {
                problems.push(format!(
                    "the MCP server `{id}` is not on `{}`",
                    self.inner.device_id
                ));
            }
        }
        problems
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}
