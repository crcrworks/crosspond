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

use base64::Engine as _;
use chrono::Utc;
use sha2::{Digest, Sha256};
use zeron_proto::spawn::{
    BundleFile, BundleManifest, SPAWN_BUNDLE_MAX_BYTES, SPAWN_BUNDLE_MAX_FILES,
    SPAWN_FILE_MAX_BYTES, SpawnBundle, SpawnIntent, SpawnReceipt,
};

use crate::EngineError;
use crate::doc_host::DocHost;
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
}

impl Spawns {
    pub fn open(store_root: &Path, data_dir: &Path, device_id: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Store {
                root: store_root.join("spawns"),
                data_dir: data_dir.to_path_buf(),
                device_id: device_id.into(),
                locks: Mutex::new(HashMap::new()),
            }),
        }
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

    fn thread_home(&self, intent: &SpawnIntent) -> PathBuf {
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
            doc_host.remember_spawn_identity(
                &format!("thread-{spawn_id}"),
                intent.identity.clone(),
                intent.subbot.clone(),
            );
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
        doc_host.remember_spawn_identity(&chat_id, intent.identity.clone(), intent.subbot.clone());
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
        if let Err(problem) = self.apply_identity(&home, &bundle) {
            return self.write_receipt(
                workspace,
                intent,
                false,
                None,
                Some(format!("the spawn bundle did not verify: {problem}")),
                false,
            );
        }
        if with_failpoints && take_failpoint(&intent.spawn_id, SpawnFailpoint::AfterIdentity) {
            return Err(EngineError::Other(
                "spawn failpoint: after the identity copy".into(),
            ));
        }

        // The chat row, authored here because the target hosts it.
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
                    intent.cwd.clone(),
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
            let Some(request) = doc_host.request_from_chat_row(&chat_id, &intent.first_message)
            else {
                return self.write_receipt(
                    workspace,
                    intent,
                    false,
                    None,
                    Some("the child chat has no run configuration".into()),
                    false,
                );
            };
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

    /// Verify the manifest and every hash, then write the files into the
    /// thread-scoped home. Re-running it re-verifies and overwrites the same
    /// paths, so it is the idempotent first accept step.
    fn apply_identity(&self, home: &Path, bundle: &SpawnBundle) -> Result<(), String> {
        verify_bundle(bundle)?;
        std::fs::create_dir_all(home).map_err(|error| error.to_string())?;
        for file in &bundle.files {
            let relative = safe_relative(&file.path)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&file.bytes)
                .map_err(|error| format!("{} is not base64: {error}", file.path))?;
            if bytes.len() > SPAWN_FILE_MAX_BYTES {
                return Err(format!(
                    "{} is {} bytes; the limit is {} KiB",
                    file.path,
                    bytes.len(),
                    SPAWN_FILE_MAX_BYTES / 1024
                ));
            }
            if sha256_hex(&bytes) != file.sha256 {
                return Err(format!("{} failed its hash", file.path));
            }
            let path = home.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
        }
        Ok(())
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
            problems: intent.bundle.problems.clone(),
            accepted_at: accepted.then(Utc::now),
        };
        workspace.upsert_spawn_receipt(&receipt)?;
        Ok(receipt)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// A home-relative path with no escape: no absolute, no `..`, no empty part.
fn safe_relative(path: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(format!("{path} is absolute"));
    }
    let mut safe = PathBuf::new();
    for part in candidate.components() {
        match part {
            std::path::Component::Normal(part) => safe.push(part),
            _ => return Err(format!("{path} leaves the thread home")),
        }
    }
    if safe.as_os_str().is_empty() {
        return Err("a bundle file has an empty path".into());
    }
    Ok(safe)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn digest_of(files: &[BundleFile]) -> String {
    let mut hasher = Sha256::new();
    let mut sorted: Vec<&BundleFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    for file in sorted {
        hasher.update(file.path.as_bytes());
        hasher.update([0]);
        hasher.update(file.sha256.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

fn verify_bundle(bundle: &SpawnBundle) -> Result<(), String> {
    let manifest = &bundle.manifest;
    if bundle.files.len() > SPAWN_BUNDLE_MAX_FILES {
        return Err(format!(
            "the bundle holds {} files; the limit is {SPAWN_BUNDLE_MAX_FILES}",
            bundle.files.len()
        ));
    }
    let mut total: usize = 0;
    for file in &bundle.files {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&file.bytes)
            .map_err(|error| format!("{} is not base64: {error}", file.path))?;
        if bytes.len() > SPAWN_FILE_MAX_BYTES {
            return Err(format!(
                "{} is {} bytes; the limit is {} KiB",
                file.path,
                bytes.len(),
                SPAWN_FILE_MAX_BYTES / 1024
            ));
        }
        total += bytes.len();
        if sha256_hex(&bytes) != file.sha256 {
            return Err(format!("{} failed its hash", file.path));
        }
    }
    if total > SPAWN_BUNDLE_MAX_BYTES {
        return Err(format!(
            "the bundle is {} bytes; the limit is {} MiB",
            total,
            SPAWN_BUNDLE_MAX_BYTES / (1024 * 1024)
        ));
    }
    if total as u64 != manifest.bytes
        || bundle.files.len() != manifest.files
        || digest_of(&bundle.files) != manifest.digest
    {
        return Err("the bundle manifest does not match its files".into());
    }
    Ok(())
}

/// Compose the identity bundle from a bot's home (S4's minimal allow-list:
/// `BOTS.md`, `MEMORY.md`, `memory/**/*.md`, and the private `skills/` and
/// `workflows/` files; S5 owns the full composition and the MCP problems).
pub fn compose_bundle(home: &Path) -> Result<SpawnBundle, String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for name in ["BOTS.md", "MEMORY.md"] {
        let path = home.join(name);
        if path.is_file() {
            paths.push(path);
        }
    }
    for folder in ["memory", "skills", "workflows"] {
        collect_files(&home.join(folder), &mut paths)?;
    }
    let mut files: Vec<BundleFile> = Vec::new();
    let mut total: usize = 0;
    for path in paths {
        if files.len() >= SPAWN_BUNDLE_MAX_FILES {
            return Err(format!(
                "the bundle holds more than {SPAWN_BUNDLE_MAX_FILES} files"
            ));
        }
        let relative = path
            .strip_prefix(home)
            .map_err(|_| format!("{} is outside the home", path.display()))?
            .to_string_lossy()
            .into_owned();
        let bytes = std::fs::read(&path).map_err(|error| format!("{relative}: {error}"))?;
        if bytes.len() > SPAWN_FILE_MAX_BYTES {
            return Err(format!(
                "{relative} is {} KiB; a bundle file may be at most {} KiB",
                bytes.len() / 1024,
                SPAWN_FILE_MAX_BYTES / 1024
            ));
        }
        total += bytes.len();
        if total > SPAWN_BUNDLE_MAX_BYTES {
            return Err(format!(
                "the bundle is over {} MiB",
                SPAWN_BUNDLE_MAX_BYTES / (1024 * 1024)
            ));
        }
        files.push(BundleFile {
            path: relative,
            sha256: sha256_hex(&bytes),
            bytes: base64::engine::general_purpose::STANDARD.encode(bytes),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let manifest = BundleManifest {
        digest: digest_of(&files),
        bytes: total as u64,
        files: files.len(),
        problems: Vec::new(),
    };
    Ok(SpawnBundle { manifest, files })
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_files(&path, out)?;
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
    Ok(())
}
