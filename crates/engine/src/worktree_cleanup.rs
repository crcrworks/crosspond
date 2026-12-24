//! Automatic cleanup of managed git worktrees (issue #1038).
//!
//! A worktree is eligible only after every chat that references it is gone in
//! practice: archived (or deleted), or without any open bot thread or unfinished
//! workflow run and idle for at least [`DEFAULT_IDLE`]. Shared worktrees are
//! therefore protected by checking all referencing chats, never just the chat
//! that was archived.
//!
//! The cleanup is language-agnostic: a clean worktree (no uncommitted changes
//! and no non-ignored untracked files) is removed while its branch is kept; a
//! dirty worktree stays, and only gitignored files (`git clean -fdX`) are
//! removed. Stale worktree registrations whose directories vanished are pruned.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use zeron_proto::Chat;

use crate::bot_threads::BotThreads;
use crate::repos::Repos;
use crate::workflows::WorkflowStore;
use crate::workspace_host::WorkspaceHost;

/// Default idle window for a non-archived chat referencing a worktree.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Serializes archive cleanups and the background sweep so two passes never
/// race the same worktree.
static CLEANUP_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    /// Managed worktrees considered by this pass.
    pub examined: usize,
    /// Clean worktrees whose directories were removed (branches kept).
    pub removed: Vec<PathBuf>,
    /// Dirty worktrees whose gitignored files were cleaned.
    pub cleaned_ignored: Vec<PathBuf>,
    /// Worktrees kept because a reference or recent activity still protects them.
    pub kept: Vec<PathBuf>,
    /// Repositories on which `git worktree prune --expire now` ran successfully.
    pub pruned_repos: usize,
}

impl CleanupReport {
    pub fn changed(&self) -> bool {
        !self.removed.is_empty() || !self.cleaned_ignored.is_empty()
    }
}

struct References {
    chats: Vec<Chat>,
    busy_chats: HashSet<String>,
    busy_paths: Vec<PathBuf>,
}

/// Run the cleanup rule over every managed worktree under this device's
/// worktree root. `idle` is how long a live (non-archived) chat must have been
/// idle; production uses [`DEFAULT_IDLE`].
pub async fn sweep(
    workspace: &WorkspaceHost,
    bot_threads: Option<&BotThreads>,
    workflows: Option<&WorkflowStore>,
    repos: &Repos,
    now: DateTime<Utc>,
    idle: Duration,
) -> CleanupReport {
    let _guard = CLEANUP_LOCK.lock().await;
    let mut report = CleanupReport::default();
    let references = collect_references(workspace, bot_threads, workflows);

    let candidates = managed_worktrees(repos);
    let mut roots: Vec<PathBuf> = candidates
        .iter()
        .filter_map(|path| crate::workspace_host::linked_worktree_root(path).map(PathBuf::from))
        .collect();
    for path in candidates {
        report.examined += 1;
        if can_clean(&path, references.chats.iter(), &references, now, idle) {
            apply(&path, repos, &mut report).await;
        } else {
            report.kept.push(path);
        }
    }
    report.pruned_repos = prune_stale(repos, workspace, &mut roots).await;
    report
}

/// Apply the same rule to the worktree a just-archived chat points at. Other
/// referencing chats are still consulted, so archiving one chat of a shared
/// worktree keeps it alive for its live siblings.
pub async fn cleanup_after_archive(
    workspace: &WorkspaceHost,
    bot_threads: Option<&BotThreads>,
    workflows: Option<&WorkflowStore>,
    repos: &Repos,
    chat_id: &str,
    now: DateTime<Utc>,
    idle: Duration,
) -> CleanupReport {
    let _guard = CLEANUP_LOCK.lock().await;
    let mut report = CleanupReport::default();
    let references = collect_references(workspace, bot_threads, workflows);

    let candidate = workspace
        .chat(chat_id)
        .ok()
        .flatten()
        .and_then(|chat| chat.cwd)
        .map(PathBuf::from)
        .filter(|path| repos.is_managed_worktree_path(path) && path.exists());

    let mut roots: Vec<PathBuf> = candidate
        .as_ref()
        .and_then(|path| crate::workspace_host::linked_worktree_root(path))
        .map(PathBuf::from)
        .into_iter()
        .collect();
    if let Some(path) = candidate {
        report.examined = 1;
        if can_clean(&path, references.chats.iter(), &references, now, idle) {
            apply(&path, repos, &mut report).await;
        } else {
            report.kept.push(path);
        }
    }
    report.pruned_repos = prune_stale(repos, workspace, &mut roots).await;
    report
}

/// Every managed worktree directory under this device's worktree root.
pub fn managed_worktrees(repos: &Repos) -> Vec<PathBuf> {
    let root = repos.worktrees_root();
    let Ok(repos_dirs) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for repo_dir in repos_dirs.flatten() {
        let repo_path = repo_dir.path();
        if !repo_path.is_dir() {
            continue;
        }
        let Ok(worktree_dirs) = std::fs::read_dir(&repo_path) else {
            continue;
        };
        for entry in worktree_dirs.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if crate::workspace_host::linked_worktree_root(&path).is_some() {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn collect_references(
    workspace: &WorkspaceHost,
    bot_threads: Option<&BotThreads>,
    workflows: Option<&WorkflowStore>,
) -> References {
    let device_id = workspace.device_id().to_string();
    let chats: Vec<Chat> = workspace
        .read_chats()
        .unwrap_or_default()
        .into_iter()
        .filter(|chat| chat.device_id == device_id)
        .collect();
    let mut busy_chats = HashSet::new();
    let mut busy_paths = Vec::new();

    if let Some(threads) = bot_threads {
        for thread in threads.pending_dump() {
            if thread.is_open() {
                busy_chats.insert(thread.child_chat_id.clone());
                busy_chats.insert(thread.parent_chat_id.clone());
            }
        }
    }
    if let Some(store) = workflows {
        for run in store.open_all() {
            if let Some(chat_id) = run.chat_id.as_deref() {
                busy_chats.insert(chat_id.to_string());
            }
            for thread in &run.threads {
                busy_chats.insert(thread.chat_id.clone());
            }
            if let Some(cwd) = run.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty()) {
                busy_paths.push(PathBuf::from(cwd));
            }
            for fanout in &run.fanouts {
                for child in &fanout.children {
                    busy_chats.insert(child.chat_id.clone());
                    if let Some(cwd) = child.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty()) {
                        busy_paths.push(PathBuf::from(cwd));
                    }
                }
            }
        }
    }
    References {
        chats,
        busy_chats,
        busy_paths,
    }
}

fn can_clean<'a>(
    path: &Path,
    chats: impl Iterator<Item = &'a Chat>,
    references: &References,
    now: DateTime<Utc>,
    idle: Duration,
) -> bool {
    let key = path_key(path);
    if references
        .busy_paths
        .iter()
        .any(|busy| path_key(busy) == key)
    {
        return false;
    }
    for chat in chats {
        let Some(cwd) = chat.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty()) else {
            continue;
        };
        if path_key(Path::new(cwd)) != key {
            continue;
        }
        if references.busy_chats.contains(&chat.id) {
            return false;
        }
        if chat.archived {
            continue;
        }
        if !is_idle(chat, now, idle) {
            return false;
        }
    }
    true
}

fn activity_of(chat: &Chat) -> DateTime<Utc> {
    let mut latest = chat.last_message_at.unwrap_or(chat.created_at);
    if let Some(at) = chat
        .source_context
        .as_ref()
        .map(|context| context.observed_at)
    {
        latest = latest.max(at);
    }
    latest
}

fn is_idle(chat: &Chat, now: DateTime<Utc>, idle: Duration) -> bool {
    let idle = chrono::Duration::seconds(idle.as_secs().min(i64::MAX as u64) as i64);
    now.signed_duration_since(activity_of(chat)) >= idle
}

async fn apply(path: &Path, repos: &Repos, report: &mut CleanupReport) {
    let Some(repo_path) = crate::workspace_host::linked_worktree_root(path) else {
        report.kept.push(path.to_path_buf());
        return;
    };
    let repo_path = PathBuf::from(repo_path);
    let dirty = match repos.worktree_dirty(path).await {
        Ok(dirty) => dirty,
        Err(error) => {
            tracing::warn!(worktree = %path.display(), error = %error,
                "worktree cleanup skipped: git status failed");
            report.kept.push(path.to_path_buf());
            return;
        }
    };
    if dirty {
        match repos.clean_ignored_worktree(path).await {
            Ok(_) => {
                tracing::info!(worktree = %path.display(),
                    "worktree cleanup kept uncommitted work and removed gitignored files");
                report.cleaned_ignored.push(path.to_path_buf());
            }
            Err(error) => {
                tracing::warn!(worktree = %path.display(), error = %error,
                    "worktree cleanup could not remove gitignored files");
                report.kept.push(path.to_path_buf());
            }
        }
        return;
    }
    match repos.delete_worktree(&repo_path, path).await {
        Ok(()) if !path.exists() => {
            tracing::info!(worktree = %path.display(),
                "worktree cleanup removed a clean worktree and kept its branch");
            report.removed.push(path.to_path_buf());
            if let Some(parent) = path.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        Ok(()) => {
            tracing::warn!(worktree = %path.display(),
                "worktree cleanup could not remove the worktree directory");
            report.kept.push(path.to_path_buf());
        }
        Err(error) => {
            tracing::warn!(worktree = %path.display(), error = %error,
                "worktree cleanup failed to remove the worktree");
            report.kept.push(path.to_path_buf());
        }
    }
}

async fn prune_stale(repos: &Repos, workspace: &WorkspaceHost, extra: &mut Vec<PathBuf>) -> usize {
    let mut candidates: HashSet<PathBuf> = repos
        .known_repo_paths()
        .into_iter()
        .chain(repos.known_worktree_repo_paths())
        .collect();
    for space in workspace.read_spaces().unwrap_or_default() {
        if space.device_id == workspace.device_id() {
            candidates.insert(PathBuf::from(space.path));
        }
    }
    let clone_dir = repos.data_dir().join("repos");
    if let Ok(entries) = std::fs::read_dir(&clone_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                candidates.insert(path);
            }
        }
    }
    for path in extra.iter() {
        candidates.insert(path.clone());
    }
    let mut pruned = 0;
    let mut sorted: Vec<PathBuf> = candidates.into_iter().collect();
    sorted.sort();
    for repo in sorted {
        if !repo.exists() {
            continue;
        }
        if repos.prune_worktrees(&repo).await {
            pruned += 1;
        }
    }
    pruned
}

fn path_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
            break;
        };
        tail.push(name);
        if !existing.pop() {
            break;
        }
    }
    let mut base = std::fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    base
}
