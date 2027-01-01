//! A bot's own Dashboard script (issue #425, Phase 2).
//!
//! Each bot's home may carry one `dashboard.luau` — a Luau program that builds
//! an ordinary `ui.*` tree out of the bot's own data, exactly as a visual's
//! script does. It is **not** a plugin: it is the bot's file, in the bot's own
//! home, shown only inside that bot's Dashboard, and it runs in the app's
//! visual sandbox (`crates/visual`), which it cannot escape.
//!
//! This module is the engine's half, and the engine's half is deliberately
//! small:
//!
//! - **read** the file, from the home of the device that holds it, and **stamp**
//!   it (a checksum of its bytes) so the app can tell one revision from the
//!   next;
//! - **say what is wrong with it** rather than throwing: a file over the
//!   sandbox's size, bytes that are not text, a script that does not compile
//!   (checked here so the app is told before it loads anything), each named
//!   with its reason, like `WorkflowTemplates::rejected`;
//! - **watch** the bots' root so a bot that rewrites its file has the new one
//!   reach every Dashboard showing it, with no restart and no second store.
//!
//! A missing file is `state: "missing"`, which is the ordinary case: the
//! Dashboard draws its own default then. `stamp` is what hot reload turns on —
//! the app holds the script it was given with its stamp, and a stamp it has not
//! seen replaces it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::watch;

use zeron_proto::Bot;

/// The file a bot's home may carry to draw its own Dashboard.
pub const DASHBOARD_FILE: &str = "dashboard.luau";

/// The largest script the sandbox accepts (`crates/visual`'s own cap): a
/// Dashboard is a tree of nodes, not a program with a corpus in it.
pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;

/// What the engine has of one bot's Dashboard script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDashboard {
    pub bot_id: String,
    /// `missing` (no file — the default Dashboard draws), `ready`, or
    /// `broken` (there, and unusable, with `error` saying why).
    pub state: &'static str,
    /// A checksum of the bytes, empty when there is no file: the app reloads
    /// the script when this changes.
    pub stamp: String,
    /// The script itself, when it is ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Why it is not usable, in words the person can act on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The file the engine read, for a person who wants to open it.
    pub file: String,
}

impl BotDashboard {
    fn missing(bot_id: &str, file: &Path) -> Self {
        Self {
            bot_id: bot_id.to_string(),
            state: "missing",
            stamp: String::new(),
            source: None,
            error: None,
            file: file.to_string_lossy().into_owned(),
        }
    }

    /// Whether there is a usable script to draw.
    pub fn is_ready(&self) -> bool {
        self.state == "ready"
    }
}

/// Every bot's Dashboard script, read from the bots' root, and the watch that
/// says when one of them changed.
#[derive(Clone)]
pub struct BotDashboards {
    root: PathBuf,
    changed: watch::Sender<u64>,
    /// The live registration, held so the watch outlives the call that made
    /// it (dropping it would stop delivery).
    watching: Arc<Mutex<Option<crate::fs_watch::FsWatch>>>,
}

impl BotDashboards {
    /// `{data_dir}/bots`, the same root the bot homes live under.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("bots"),
            changed: watch::channel(0).0,
            watching: Arc::default(),
        }
    }

    /// The root the homes are under.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The file of one bot's home (whether or not it exists).
    pub fn file_of(&self, bot_id: &str) -> PathBuf {
        self.root
            .join(crate::bots::home_dir_name(bot_id))
            .join(DASHBOARD_FILE)
    }

    /// Read `bot_id`'s script from `home` (the row's home when it names one,
    /// the store's folder otherwise).
    pub fn read(&self, bot_id: &str, home: &Path) -> BotDashboard {
        read(bot_id, &home.join(DASHBOARD_FILE))
    }

    /// Read every bot's script, as `ListBotDashboards` answers.
    pub fn read_all<'a>(&self, bots: impl IntoIterator<Item = &'a Bot>) -> Vec<BotDashboard> {
        bots.into_iter().map(|bot| self.of(bot)).collect()
    }

    /// One row's script: its own `home` when the row names one, else the
    /// folder the store would give it.
    pub fn of(&self, bot: &Bot) -> BotDashboard {
        let home = bot
            .home
            .as_deref()
            .filter(|home| !home.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.root.join(crate::bots::home_dir_name(&bot.id)));
        self.read(&bot.id, &home)
    }

    /// A receiver that changes whenever any home's file may have: the watch a
    /// `WatchBotDashboard` stream waits on.
    pub fn changed(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Count a change now (a file written by something the watch cannot see,
    /// and the tests' way to drive a reload).
    pub fn touch(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Watch the bots' root, so a rewritten script reaches every Dashboard
    /// showing it. Idempotent, and no-op when the watch cannot be installed.
    pub fn watch(&self) {
        let mut held = self
            .watching
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.is_some() {
            return;
        }
        let _ = std::fs::create_dir_all(&self.root);
        let changed = self.changed.clone();
        // (Recursive: a script is `bots/<id>/dashboard.luau`, two levels under
        // the root. The memory index already watches this same root, so the
        // hub's routing shares one OS watch rather than adding a second.)
        *held = Some(crate::fs_watch::FsWatchHub::global().watch(
            &self.root,
            notify::RecursiveMode::Recursive,
            move |event: &notify::Event| {
                // (A rescan is the hub saying the watch just went live, or that
                // events may have been lost: either way a script written in
                // that gap is read again. A real change is one file's edit, and
                // a burst of them is one read.)
                if !is_real_change(event) && !event.need_rescan() {
                    return;
                }
                changed.send_modify(|n| *n = n.wrapping_add(1));
            },
        ));
    }
}

/// A change to a file, not only the rescan a watch sends as it goes live (which
/// would make one false stamp for every registration).
fn is_real_change(event: &notify::Event) -> bool {
    matches!(
        event.kind,
        notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)
    )
}

/// Read and check one script.
fn read(bot_id: &str, file: &Path) -> BotDashboard {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return BotDashboard::missing(bot_id, file);
        }
        Err(error) => {
            return BotDashboard {
                bot_id: bot_id.to_string(),
                state: "broken",
                stamp: String::new(),
                source: None,
                error: Some(format!("{} could not be read: {error}", file.display())),
                file: file.to_string_lossy().into_owned(),
            };
        }
    };
    let stamp = checksum(&bytes);
    let broken = |why: String| BotDashboard {
        bot_id: bot_id.to_string(),
        state: "broken",
        stamp: stamp.clone(),
        source: None,
        error: Some(why),
        file: file.to_string_lossy().into_owned(),
    };
    if bytes.len() > MAX_SCRIPT_BYTES {
        return broken(format!(
            "{} is {} KB, over the {} KB a Dashboard script may be",
            file.display(),
            bytes.len() / 1024,
            MAX_SCRIPT_BYTES / 1024
        ));
    }
    let source = match String::from_utf8(bytes) {
        Ok(source) => source,
        Err(_) => return broken(format!("{} is not text", file.display())),
    };
    if source.trim().is_empty() {
        return broken(format!("{} is empty", file.display()));
    }
    // A syntax error is named here, before any app loads it: the file's line
    // and message, so the person (or the bot) can fix the one thing wrong.
    if let Err(error) = zeron_visual::compile(&source) {
        return broken(format!(
            "{} does not compile: {}",
            file.display(),
            error.message
        ));
    }
    BotDashboard {
        bot_id: bot_id.to_string(),
        state: "ready",
        stamp,
        source: Some(source),
        error: None,
        file: file.to_string_lossy().into_owned(),
    }
}

/// A short, stable checksum of a script's bytes (FNV-1a, 64-bit): the stamp is
/// compared for equality, never for order, so it needs no cryptographic
/// strength — only that a different script reads differently.
fn checksum(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{}-{:016x}", bytes.len(), hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(home: &Path, body: &str) -> PathBuf {
        std::fs::create_dir_all(home).unwrap();
        let file = home.join(DASHBOARD_FILE);
        std::fs::write(&file, body).unwrap();
        file
    }

    #[test]
    fn a_home_with_no_script_is_missing_not_broken() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotDashboards::new(dir.path());
        let row = store.read("umi", &dir.path().join("bots/umi"));
        assert_eq!(row.state, "missing");
        assert!(row.stamp.is_empty());
        assert_eq!(row.error, None);
        assert!(row.file.ends_with("dashboard.luau"));
    }

    #[test]
    fn a_script_that_loads_is_ready_with_a_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots/umi");
        write(&home, "return function() return ui.text 'hi' end");
        let store = BotDashboards::new(dir.path());
        let row = store.read("umi", &home);
        assert_eq!(row.state, "ready", "{row:?}");
        assert!(row.source.unwrap().contains("ui.text"));
        assert!(row.stamp.contains('-'));
    }

    #[test]
    fn a_script_that_does_not_compile_names_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots/umi");
        write(&home, "return function( end");
        let store = BotDashboards::new(dir.path());
        let row = store.read("umi", &home);
        assert_eq!(row.state, "broken");
        let error = row.error.unwrap();
        assert!(error.contains("does not compile"), "{error}");
        assert!(error.contains("dashboard.luau"), "{error}");
        assert!(row.source.is_none(), "a broken file serves no script");
    }

    #[test]
    fn an_empty_or_oversized_file_is_broken_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots/umi");
        let store = BotDashboards::new(dir.path());
        write(&home, "   \n");
        assert!(store.read("umi", &home).error.unwrap().contains("empty"));
        let big = "x".repeat(MAX_SCRIPT_BYTES + 1);
        write(&home, &big);
        assert!(store.read("umi", &home).error.unwrap().contains("KB"));
    }

    #[test]
    fn a_rewritten_script_has_another_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots/umi");
        let store = BotDashboards::new(dir.path());
        write(&home, "return function() return ui.text 'one' end");
        let first = store.read("umi", &home);
        write(&home, "return function() return ui.text 'two' end");
        let second = store.read("umi", &home);
        assert_eq!(first.state, "ready");
        assert_eq!(second.state, "ready");
        assert_ne!(
            first.stamp, second.stamp,
            "a changed script changes its stamp"
        );
        // (The same bytes are the same script again.)
        write(&home, "return function() return ui.text 'one' end");
        assert_eq!(store.read("umi", &home).stamp, first.stamp);
    }

    #[test]
    fn every_bot_is_read_from_its_own_home() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotDashboards::new(dir.path());
        let umi = dir.path().join("bots/umi");
        write(&umi, "return function() return ui.text 'umi' end");
        let sora_home = dir.path().join("elsewhere/sora");
        let mut sora = Bot {
            id: "sora".into(),
            name: "Sora".into(),
            device_id: "mac".into(),
            home: Some(sora_home.to_string_lossy().into_owned()),
            backend: zeron_proto::BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: None,
                reasoning: None,
            },
            conversation_chat_id: None,
            projects: Vec::new(),
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            thread_limits: Default::default(),
            threads: Default::default(),
            decision_model: None,
            title_model: None,
            send_mode: None,
            tool_profile: Default::default(),
            development_workflow: true,
            created_at: chrono::Utc::now(),
            updated_at: None,
            archived_at: None,
        };
        let rows = store.read_all([&sora]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, "missing", "a row's own home is what is read");
        sora.home = None;
        std::fs::create_dir_all(dir.path().join("bots/sora")).unwrap();
        assert_eq!(store.read_all([&sora])[0].state, "missing");
        assert!(store.file_of("umi").ends_with("bots/umi/dashboard.luau"));
    }

    #[test]
    fn the_stamp_is_a_checksum_of_the_bytes() {
        assert_eq!(checksum(b"abc"), checksum(b"abc"));
        assert_ne!(checksum(b"abc"), checksum(b"abd"));
        assert!(checksum(b"abc").starts_with("3-"), "{}", checksum(b"abc"));
        assert_eq!(checksum(b""), "0-cbf29ce484222325", "the FNV offset basis");
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[tokio::test]
    async fn a_rewritten_script_reaches_the_watch() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotDashboards::new(dir.path());
        let home = dir.path().join("bots/umi");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(DASHBOARD_FILE),
            "return function() return ui.text 'one' end",
        )
        .unwrap();
        let mut changed = store.changed();
        store.watch();
        // (The hub installs the OS watch on its own worker: a moment passes
        // before an event can arrive. Wait for the registration.)
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        changed.borrow_and_update();
        std::fs::write(
            home.join(DASHBOARD_FILE),
            "return function() return ui.text 'two' end",
        )
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if changed.changed().await.is_err() {
                    return;
                }
                break;
            }
        })
        .await
        .expect("a change reached the watch");
    }
}
