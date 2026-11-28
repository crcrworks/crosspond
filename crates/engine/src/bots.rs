//! Bots: the persistent identity layer above sessions.
//!
//! A bot is a row in the workspace registry ([`zeron_proto::Bot`]) plus a home
//! directory of plain markdown on the device that runs its turns. Nothing here
//! touches the database: `BOTS.md` (how the bot behaves) and `MEMORY.md` (what
//! it durably knows) are ordinary files a person can edit with any editor, and
//! the next turn reads whatever is there.
//!
//! Two separations are load-bearing, and both are stated to the agent in the
//! prompt this module assembles (see [`BotStore::prompt`]):
//!
//! - `BOTS.md` is the bot's own behaviour. A conversation the bot *spawns*
//!   (a worker thread) inherits the knowledge in `MEMORY.md` and the
//!   workspace, never the coordination rules — otherwise every worker would
//!   start answering the person as the bot.
//! - Progress, task ids and commit hashes belong in threads and git, not in
//!   `MEMORY.md`; the memory file holds durable knowledge.
//!
//! Prompt assembly is deliberately the engine's, not a backend's: a driver
//! translates protocol, it does not decide who the agent is (the same reason
//! `zeron_proto::invocation::harness_prompt` exists).

use std::path::{Path, PathBuf};

use zeron_proto::Bot;

use crate::EngineError;

/// The bot's behavioural instructions (not inherited by threads it spawns).
pub const INSTRUCTIONS_FILE: &str = "BOTS.md";
/// The bot's durable knowledge (inherited by threads it spawns).
pub const MEMORY_FILE: &str = "MEMORY.md";

/// What a fresh `BOTS.md` says: a description of the file, nothing invented
/// about the bot itself.
const INSTRUCTIONS_TEMPLATE: &str = "\
# Instructions

How this bot behaves. Written by its person and by the bot itself.
Replace this text with what the bot should do.
";

/// What a fresh `MEMORY.md` says: the discipline, not a memory.
const MEMORY_TEMPLATE: &str = "\
# Memory

Durable knowledge this bot carries between turns: people, projects,
decisions, how things work here.

- Keep it by topic, and rewrite a topic rather than appending to it.
- Replace outdated facts; delete status lines once they are settled.
- Never put progress, task ids or commit hashes here — those live in threads
  and git.
";

/// The home directories of the bots this device runs.
#[derive(Clone, Debug)]
pub struct BotStore {
    root: PathBuf,
}

impl BotStore {
    /// `{data_dir}/bots`: device-local, like the repos registry — a bot's home
    /// is a folder on the machine that runs it, and the row points at it.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("bots"),
        }
    }

    /// Where all bot homes live.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The home directory of `bot_id` (whether or not it exists yet).
    pub fn home(&self, bot_id: &str) -> PathBuf {
        self.root.join(sanitize(bot_id))
    }

    /// The home directory, created with a starter `BOTS.md` / `MEMORY.md` when
    /// absent. Idempotent: an existing file is never overwritten, so a bot's
    /// instructions survive a restart, an update, or a re-created row.
    pub fn ensure_home(&self, bot_id: &str) -> Result<PathBuf, EngineError> {
        let home = self.home(bot_id);
        std::fs::create_dir_all(&home)?;
        for (name, template) in [
            (INSTRUCTIONS_FILE, INSTRUCTIONS_TEMPLATE),
            (MEMORY_FILE, MEMORY_TEMPLATE),
        ] {
            let path = home.join(name);
            if !path.exists() {
                std::fs::write(&path, template)?;
            }
        }
        Ok(home)
    }

    /// One of the bot's home files. A missing file reads as its empty
    /// template's meaning (an empty string): a person who deletes `BOTS.md`
    /// gets a bot with no extra instructions, not an error.
    pub fn read_file(&self, bot_id: &str, name: &str) -> Result<String, EngineError> {
        let path = self.home(bot_id).join(file_name(name)?);
        match std::fs::read_to_string(&path) {
            Ok(contents) => Ok(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(EngineError::Io(error)),
        }
    }

    /// Write one of the bot's home files, creating the home when needed.
    pub fn write_file(
        &self,
        bot_id: &str,
        name: &str,
        contents: &str,
    ) -> Result<PathBuf, EngineError> {
        let name = file_name(name)?;
        let home = self.ensure_home(bot_id)?;
        let path = home.join(name);
        std::fs::write(&path, contents)?;
        Ok(path)
    }

    /// The prompt a bot's turn starts with: who it is, its own instructions
    /// (only in its own conversation), how its memory works, and what counts
    /// as speaking versus thinking.
    ///
    /// `main_conversation` distinguishes the bot's own conversation — where it
    /// is the one talking — from a thread it spawned, which inherits the
    /// knowledge but not the coordination rules.
    pub fn prompt(&self, bot: &Bot, main_conversation: bool) -> String {
        let name = bot.name.trim();
        let name = if name.is_empty() { bot.id.as_str() } else { name };
        let home = self.home(&bot.id);
        let memory = self.read_file(&bot.id, MEMORY_FILE).unwrap_or_default();
        let mut out = String::new();
        out.push_str(&format!("You are {name}, a Crosspond bot.\n"));
        if main_conversation {
            out.push_str(
                "This is your own conversation with your person: you are the one they are \
                 talking to.\n",
            );
        } else {
            out.push_str(
                "This is a thread you started, so its work is yours, but the conversation \
                 belongs to the thread — report back rather than holding it.\n",
            );
        }
        if main_conversation {
            let instructions = self
                .read_file(&bot.id, INSTRUCTIONS_FILE)
                .unwrap_or_default();
            if !instructions.trim().is_empty() {
                out.push_str(&format!(
                    "\n## Your instructions\n\n{}\n",
                    instructions.trim()
                ));
            }
        }
        if !memory.trim().is_empty() {
            out.push_str(&format!("\n## Your memory\n\n{}\n", memory.trim()));
        }
        out.push_str(&format!(
            "\n## Memory\n\n\
             Your durable knowledge lives in `{memory_path}`. Add what a future turn would \
             need to know; keep it by topic and rewrite rather than append. Progress, task ids \
             and commit hashes do not go there — they live in threads and git.\n",
            memory_path = home.join(MEMORY_FILE).display(),
        ));
        out.push_str(&format!(
            "\n## Answering\n\n\
             Anything you write outside your message to the person is a private scratchpad: \
             they read your answer, not your working notes. Answer from the result, briefly.\n\
             Your instructions are in `{instructions_path}` and your memory in `{memory_path}`; \
             edit them when they should change.\n",
            instructions_path = home.join(INSTRUCTIONS_FILE).display(),
            memory_path = home.join(MEMORY_FILE).display(),
        ));
        out
    }
}

/// The home file a caller may name: the two markdown files, nothing else (no
/// paths, no traversal).
fn file_name(name: &str) -> Result<&'static str, EngineError> {
    match name {
        INSTRUCTIONS_FILE => Ok(INSTRUCTIONS_FILE),
        MEMORY_FILE => Ok(MEMORY_FILE),
        other => Err(EngineError::Other(format!(
            "no such bot file: {other} (expected {INSTRUCTIONS_FILE} or {MEMORY_FILE})"
        ))),
    }
}

/// A bot id as a directory name: ids are minted by clients, so keep the
/// mapping total and harmless (no separators, no `.`/`..`).
fn sanitize(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| {
            // No dots: an id is a directory name, and `.`/`..` must not be one.
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    match cleaned.trim_matches(['.', '-', '_']) {
        "" => "bot".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use zeron_proto::{BotBinding, HarnessId};

    fn bot(id: &str) -> Bot {
        Bot {
            id: id.into(),
            name: "Ada".into(),
            device_id: "dev".into(),
            home: None,
            backend: BotBinding {
                harness: HarnessId::Mock,
                model: None,
                reasoning: None,
            },
            conversation_chat_id: None,
            created_at: Utc::now(),
            updated_at: None,
            archived_at: None,
        }
    }

    #[test]
    fn a_home_is_created_once_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::new(dir.path());
        let home = store.ensure_home("ada").unwrap();
        assert!(home.join(INSTRUCTIONS_FILE).exists());
        store
            .write_file("ada", INSTRUCTIONS_FILE, "be terse")
            .unwrap();
        store.ensure_home("ada").unwrap();
        assert_eq!(
            store.read_file("ada", INSTRUCTIONS_FILE).unwrap(),
            "be terse"
        );
    }

    #[test]
    fn only_the_two_home_files_are_nameable() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::new(dir.path());
        assert!(store.read_file("ada", "../ipc-token").is_err());
        assert!(store.write_file("ada", "notes.md", "x").is_err());
    }

    #[test]
    fn a_worker_thread_gets_the_knowledge_without_the_rules() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::new(dir.path());
        store.ensure_home("ada").unwrap();
        store.write_file("ada", INSTRUCTIONS_FILE, "always answer in haiku").unwrap();
        store.write_file("ada", MEMORY_FILE, "the repo lives in ~/dev/pond").unwrap();
        let bot = bot("ada");

        let main = store.prompt(&bot, true);
        assert!(main.starts_with("You are Ada, a Crosspond bot."));
        assert!(main.contains("always answer in haiku"));
        assert!(main.contains("the repo lives in ~/dev/pond"));
        assert!(main.contains("private scratchpad"));

        let worker = store.prompt(&bot, false);
        assert!(!worker.contains("always answer in haiku"));
        assert!(worker.contains("the repo lives in ~/dev/pond"));
    }

    #[test]
    fn ids_cannot_escape_the_bots_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::new(dir.path());
        let escaped = store.home("../../etc");
        assert!(escaped.starts_with(store.root()));
        assert_eq!(escaped.parent(), Some(store.root()));
        assert!(!escaped.to_string_lossy().contains(".."));
        assert_eq!(store.home(".."), store.root().join("bot"));
    }
}
