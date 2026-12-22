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
//! Two rules keep that from stepping on anyone (issue #849):
//!
//! - **The engine's copy is identifiable by a content hash.** Its body carries
//!   [`marker`] and the seeded copy records the hash of the body it came from.
//!   An unmodified copy whose shipped body moved is refreshed in place; a copy
//!   the person edited (the marker left intact) is never overwritten and is
//!   surfaced as locally modified / update available; and an ordinary skill of
//!   the same name with no marker is theirs and is never touched.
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
use crate::seeded::{self, Recorded, SeedDecision};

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

/// The hashed marker a fresh seed writes. The body's own hash travels in the
/// comment, so the next seed can tell an untouched copy (H_now == H_old) from
/// a person's edit (H_now != H_old) without guessing.
pub fn hashed_marker(name: &str, hash: &str) -> String {
    format!("<!-- zeron-skill: {name} sha256={hash} -->")
}

/// What one [`seed`] did, so a caller can say it rather than guess.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SeedOutcome {
    /// The skills this call wrote, refreshed or upgraded to a hashed marker.
    pub written: Vec<String>,
    /// Everything left in place (written ones are not here): current,
    /// locally modified, or the person's own file.
    pub kept: Vec<String>,
    /// Kept copies whose body already matches the shipped body.
    pub up_to_date: Vec<String>,
    /// Kept copies that diverged from what was seeded (never overwritten).
    pub locally_modified: Vec<String>,
    /// Locally modified copies whose shipped version also moved.
    pub update_available: Vec<String>,
    /// Kept files with no engine marker: the person's own skill.
    pub person_owned: Vec<String>,
}

impl SeedOutcome {
    /// Whether this call wrote anything or has a local edit to report. A
    /// locally modified file is a notice, not a no-op, even though it was not
    /// overwritten.
    pub fn is_empty(&self) -> bool {
        self.written.is_empty() && self.locally_modified.is_empty()
    }
}

/// Split a skill file into its recorded marker state and its body (the file
/// with the marker line removed, so the marker never counts as an edit).
fn split_marker(text: &str, name: &str) -> (Recorded, String) {
    let prefix = marker(name);
    let mut body = String::with_capacity(text.len());
    let mut recorded = None;
    for line in text.split_inclusive('\n') {
        if recorded.is_none() && line.trim_start().starts_with(&prefix) {
            recorded = Some(marker_hash(line));
            continue;
        }
        body.push_str(line);
    }
    let recorded = match recorded {
        None => Recorded::Absent,
        Some(Some(hash)) => Recorded::Hashed(hash),
        Some(None) => Recorded::Unhashed,
    };
    (recorded, body)
}

/// The `sha256=<hex>` token in a hashed marker line, when present.
fn marker_hash(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("sha256=")?;
    let hash: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    (hash.len() == 64).then_some(hash)
}

/// The shipped skill body with its marker line replaced by a hashed one.
pub fn seeded_skill_text(skill: &BundledSkill) -> String {
    let (_, body) = split_marker(skill.body, skill.name);
    let hash = seeded::content_hash(&body);
    let replacement = hashed_marker(skill.name, &hash);
    let prefix = marker(skill.name);
    let mut out = String::with_capacity(skill.body.len());
    let mut replaced = false;
    for line in skill.body.split_inclusive('\n') {
        if !replaced && line.trim_start().starts_with(&prefix) {
            out.push_str(&replacement);
            if line.ends_with('\n') {
                out.push('\n');
            }
            replaced = true;
        } else {
            out.push_str(line);
        }
    }
    out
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
        let name = skill.name.to_owned();
        let dir = root.join(skill.name);
        let path = dir.join(crate::bot_skills::SKILL_FILE);
        let (_, shipped_body) = split_marker(skill.body, skill.name);
        let seeded_text = seeded_skill_text(skill);
        let current = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(EngineError::Io(error)),
        };
        let Some(current) = current else {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&path, &seeded_text)?;
            outcome.written.push(name);
            continue;
        };
        let (recorded, body) = split_marker(&current, skill.name);
        let classified = seeded::classify(recorded, &body, &shipped_body);
        match classified.decision {
            SeedDecision::PersonOwned => {
                outcome.kept.push(name.clone());
                outcome.person_owned.push(name);
            }
            SeedDecision::Current => {
                if classified.legacy {
                    // An identical legacy-marked copy gets the hashed marker,
                    // so a later engine update can tell it is unmodified.
                    std::fs::create_dir_all(&dir)?;
                    std::fs::write(&path, &seeded_text)?;
                    outcome.written.push(name);
                } else {
                    outcome.kept.push(name.clone());
                    outcome.up_to_date.push(name);
                }
            }
            SeedDecision::AutoUpdate => {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&path, &seeded_text)?;
                outcome.written.push(name);
            }
            SeedDecision::LocallyModified => {
                outcome.kept.push(name.clone());
                outcome.locally_modified.push(name.clone());
                if classified.update_available {
                    outcome.update_available.push(name);
                }
            }
        }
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
                if !outcome.written.is_empty() {
                    tracing::info!(home = %home.display(), skills = ?outcome.written, "bundled skills: seeded into an existing home");
                }
                if !outcome.locally_modified.is_empty() {
                    tracing::warn!(
                        home = %home.display(),
                        skills = ?outcome.locally_modified,
                        update_available = ?outcome.update_available,
                        "bundled skills: kept locally modified copies; update available"
                    );
                }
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

    fn shipped_body(name: &str) -> String {
        split_marker(BROWSER_SKILL, name).1
    }

    fn hashed_copy(name: &str, body: &str) -> String {
        let hash = seeded::content_hash(body);
        format!("{}\n", hashed_marker(name, &hash)).replace("\n", &format!("
{}", body))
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
    fn a_seed_writes_a_missing_skill_with_a_hashed_marker_then_leaves_it_alone() {
        let (_dir, home) = temp_home();
        let first = seed(&home).unwrap();
        assert_eq!(first.written, ["browser"]);
        let path = skill_path(&home, "browser");
        let seeded = std::fs::read_to_string(&path).unwrap();
        assert_eq!(seeded, seeded_skill_text(&BUNDLED[0]));
        assert!(seeded.contains(&hashed_marker("browser", &seeded::content_hash(&shipped_body("browser")))));

        let second = seed(&home).unwrap();
        assert!(second.is_empty());
        assert_eq!(second.kept, ["browser"]);
        assert_eq!(second.up_to_date, ["browser"]);
        assert!(second.locally_modified.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), seeded);
    }

    #[test]
    fn an_unmodified_marked_copy_is_refreshed_when_the_shipped_body_moves() {
        let (_dir, home) = temp_home();
        let path = skill_path(&home, "browser");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // A seeded copy from an older engine (hashed marker records the old body).
        let old_body = shipped_body("browser").replace("# Driving the browser", "# Old driver");
        std::fs::write(&path, hashed_copy("browser", &old_body)).unwrap();
        let outcome = seed(&home).unwrap();
        assert_eq!(outcome.written, ["browser"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), seeded_skill_text(&BUNDLED[0]));
    }

    #[test]
    fn a_locally_edited_marked_copy_is_never_overwritten_and_is_reported() {
        let (_dir, home) = temp_home();
        seed(&home).unwrap();
        let path = skill_path(&home, "browser");
        let seeded = std::fs::read_to_string(&path).unwrap();
        let mine = seeded.replace("# Driving the browser", "# My driver");
        std::fs::write(&path, &mine).unwrap();
        let outcome = seed(&home).unwrap();
        assert!(outcome.written.is_empty(), "{outcome:?}");
        assert_eq!(outcome.kept, ["browser"]);
        assert_eq!(outcome.locally_modified, ["browser"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine, "kept byte-for-byte");
    }

    #[test]
    fn a_legacy_name_only_marker_is_current_when_identical_and_locally_modified_when_diverged() {
        let (_dir, home) = temp_home();
        let path = skill_path(&home, "browser");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // The shipped file still carries the legacy name-only marker line:
        // identical to the shipped body is current, and its marker is upgraded.
        std::fs::write(&path, BROWSER_SKILL).unwrap();
        let outcome = seed(&home).unwrap();
        assert_eq!(outcome.written, ["browser"], "marker upgraded, body unchanged");
        assert_eq!(split_marker(&std::fs::read_to_string(&path).unwrap(), "browser").1, shipped_body("browser"));
        assert!(std::fs::read_to_string(&path).unwrap().contains("sha256="));

        // A diverged legacy-marked file is treated as locally modified, never
        // overwritten on a guess.
        let mine = BROWSER_SKILL.replace("# Driving the browser", "# My own driver");
        std::fs::write(&path, &mine).unwrap();
        let outcome = seed(&home).unwrap();
        assert!(outcome.written.is_empty(), "{outcome:?}");
        assert_eq!(outcome.locally_modified, ["browser"]);
        assert_eq!(outcome.update_available, ["browser"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
    }

    #[test]
    fn a_persons_own_skill_with_no_marker_is_never_touched() {
        let (_dir, home) = temp_home();
        let path = skill_path(&home, "browser");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mine = "---\nname: browser\ndescription: my own\n---\nDo it differently.\n";
        std::fs::write(&path, mine).unwrap();
        let outcome = seed(&home).unwrap();
        assert!(outcome.is_empty());
        assert_eq!(outcome.kept, ["browser"]);
        assert_eq!(outcome.person_owned, ["browser"]);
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
