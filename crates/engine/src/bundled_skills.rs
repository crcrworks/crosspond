//! The skills the engine itself ships: `SKILL.md` files under a bot's home,
//! refreshed from the engine's own copy.
//!
//! A shared skill is defined once in this device's library and attached per bot
//! (ADR 0023); a *bundled* skill is not a person's definition at all — it is
//! the engine teaching a tool it owns, the way `settings_bot` teaches its own
//! tools. It is written into `<home>/.agents/skills/<name>/SKILL.md`, the
//! folder every production harness already scans, so a harness that injects
//! skill descriptions into its prompt (Pi, Claude Code, Codex) finds it with no
//! new mechanism, and a person reading the home sees how the bot was told to
//! use the tool.
//!
//! Two rules keep that from stepping on anyone:
//!
//! - **The engine's copy is identifiable.** Its body carries
//!   [`marker`], so a later engine may refresh a file it wrote — a shipped
//!   sentence that no longer matches the tool is worse than none — and an
//!   ordinary skill of the same name, written by a person or a bot, has no
//!   marker and is never touched.
//! - **Deleting the file does not silence the skill for good.** This is
//!   engine-owned text, not the person's procedure: a later seed writes it
//!   back. A person who wants different words for this tool writes a skill
//!   under another name, which the harness offers beside this one.
//!
//! A thread that runs in a project checkout does not see the bot's home in its
//! skill discovery (ADR 0023's consequence), which is why the bot's prompt
//! names the file by absolute path where the browser is offered
//! ([`crate::bots::browser_skill_note`]). Discovery is the harness's; the
//! pointer is the engine's, and it needs neither.

use std::path::{Path, PathBuf};

use crate::EngineError;
use crate::bots::BotStore;

/// The shipped browser skill. It says how to work the tool; the tool's own
/// description stays the contract, so this file is the loop and the habits
/// around it, never a second copy of the declaration.
pub const BROWSER_SKILL: &str = include_str!("../skills/browser/SKILL.md");

/// One skill the engine ships: the directory name a harness sees it by and the
/// `SKILL.md` the seed writes.
pub struct BundledSkill {
    pub name: &'static str,
    pub body: &'static str,
}

/// The bundled skills, in the order they are written.
pub const BUNDLED: &[BundledSkill] = &[BundledSkill {
    name: "browser",
    body: BROWSER_SKILL,
}];

/// The comment line that marks a file as the engine's, so a seed may rewrite it
/// and must leave an unmarked file of the same name alone.
pub fn marker(name: &str) -> String {
    format!("<!-- zeron-skill: {name} ")
}

/// What one [`seed`] did, so a caller can say it rather than guess.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SeedOutcome {
    /// The skills this call wrote or refreshed.
    pub written: Vec<String>,
    /// The ones already in place, or a person's file the seed must not touch.
    pub kept: Vec<String>,
}

impl SeedOutcome {
    pub fn is_empty(&self) -> bool {
        self.written.is_empty()
    }
}

/// Write (or refresh) the bundled skills under `home`'s `.agents/skills`.
///
/// Never creates the home: a home that is not there is not a bot's working
/// folder yet, and the caller that makes one seeds it once it is. Failing to
/// write is returned, not swallowed — the callers log it and carry on, the way
/// the workflow seed does.
pub fn seed(home: &Path) -> Result<SeedOutcome, EngineError> {
    let root = home.join(crate::bot_skills::SKILLS_DIR);
    let mut outcome = SeedOutcome::default();
    for skill in BUNDLED {
        let dir = root.join(skill.name);
        let path = dir.join(crate::bot_skills::SKILL_FILE);
        match std::fs::read_to_string(&path) {
            Ok(current) if !current.contains(&marker(skill.name)) => {
                // Someone's own skill of this name: theirs, marker or no engine.
                outcome.kept.push(skill.name.to_owned());
                continue;
            }
            Ok(current) if current == skill.body => {
                outcome.kept.push(skill.name.to_owned());
                continue;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(EngineError::Io(error)),
        }
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&path, skill.body)?;
        outcome.written.push(skill.name.to_owned());
    }
    Ok(outcome)
}

/// Seed the homes this device holds, including ones made before a skill was
/// shipped. The per-home paths are [`BotStore::ensure_home`] (where a home is
/// made) and the per-turn [`crate::sessions::SessionsEngine::sync_bot_skills`]
/// (a run's identity, which a boot walk cannot know); this walk is the one that
/// reaches a home nobody writes to — the ordinary life of a bot.
///
/// Never creates a home and never fails: one unreadable folder does not stop
/// the rest. A home that already has everything is not reported.
pub fn seed_for_bots(
    store: &BotStore,
    bots: &[zeron_proto::Bot],
    subbots: &[zeron_proto::Subbot],
) -> Vec<PathBuf> {
    let mut written = Vec::new();
    let mut seed = |home: PathBuf| {
        if !home.is_dir() {
            return;
        }
        match seed(&home) {
            Ok(outcome) if !outcome.is_empty() => {
                tracing::info!(home = %home.display(), skills = ?outcome.written, "bundled skills: seeded into an existing home");
                written.push(home);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(home = %home.display(), %error, "bundled skills: could not seed")
            }
        }
    };
    for bot in bots {
        seed(store.home(&bot.id));
    }
    // A subbot has a bot-shaped home of its own; the worker's is its parent
    // bot's, already walked above.
    for subbot in subbots.iter().filter(|subbot| !subbot.is_worker()) {
        seed(store.home(&subbot.id));
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        (dir, home)
    }

    fn skill_path(home: &Path, name: &str) -> PathBuf {
        home.join(crate::bot_skills::SKILLS_DIR)
            .join(name)
            .join(crate::bot_skills::SKILL_FILE)
    }

    #[test]
    fn the_shipped_browser_skill_has_frontmatter_a_harness_reads() {
        let skill = BUNDLED
            .iter()
            .find(|skill| skill.name == "browser")
            .unwrap();
        assert!(
            skill.body.starts_with("---\nname: browser\n"),
            "frontmatter first"
        );
        assert!(
            skill.body.contains("\ndescription: "),
            "a description is what a prompt lists"
        );
        assert!(
            skill.body.contains(&marker("browser")),
            "the engine's own copy is identifiable"
        );
        assert!(
            skill.body.contains("stale"),
            "the loop's recovery is the reason the skill exists"
        );
    }

    #[test]
    fn a_seed_writes_a_missing_skill_and_then_leaves_it_alone() {
        let (_dir, home) = temp_home();
        let first = seed(&home).unwrap();
        assert_eq!(first.written, ["browser"]);
        let path = skill_path(&home, "browser");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), BROWSER_SKILL);

        let second = seed(&home).unwrap();
        assert!(second.is_empty());
        assert_eq!(second.kept, ["browser"]);
    }

    #[test]
    fn a_marked_copy_is_refreshed_but_a_persons_skill_is_not() {
        let (_dir, home) = temp_home();
        seed(&home).unwrap();
        let path = skill_path(&home, "browser");
        // An older engine's copy (still marked) is refreshed.
        std::fs::write(
            &path,
            format!(
                "---\nname: browser\n---\n\n{}\nold text\n",
                marker("browser")
            ),
        )
        .unwrap();
        let outcome = seed(&home).unwrap();
        assert_eq!(outcome.written, ["browser"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), BROWSER_SKILL);

        // A person's own file has no marker and is theirs.
        let mine = "---\nname: browser\ndescription: my own\n---\nDo it differently.\n";
        std::fs::write(&path, mine).unwrap();
        let outcome = seed(&home).unwrap();
        assert!(outcome.is_empty());
        assert_eq!(outcome.kept, ["browser"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
    }

    #[test]
    fn a_deleted_bundled_skill_comes_back_because_the_engine_owns_it() {
        let (_dir, home) = temp_home();
        seed(&home).unwrap();
        let path = skill_path(&home, "browser");
        std::fs::remove_file(&path).unwrap();
        let outcome = seed(&home).unwrap();
        assert_eq!(outcome.written, ["browser"]);
        assert!(path.is_file());
    }
}
