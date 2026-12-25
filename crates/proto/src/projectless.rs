//! Working folders of chats without a project.
//!
//! Each projectless chat runs in its own folder under [`SCRATCH_ROOT`] on its
//! host (t3code's Scratch project does the same under `~/.t3/scratch`). The
//! cwd is stored home-relative because the creating device can't know the
//! host's home; the host expands it, and creates the folder, when it runs.
//! Chats created before scratch folders store `~` and keep running in the
//! host's home, so their agent sessions (keyed by cwd) still resume.
//!
//! A bot is the exception: its home ([`BOTS_DIR`]) is the bot's one permanent
//! place (design 3.6), so its own conversation and the threads it starts run
//! there instead of in a dated scratch folder — a scratch cwd would evaporate
//! whatever the bot made in a direct conversation.

use chrono::{DateTime, Utc};

/// Home-relative parent of every projectless chat's folder.
pub const SCRATCH_ROOT: &str = "~/.zeron/scratch";

/// Home-relative parent of every bot home (`{data}/bots`, beside the scratch
/// folder): the bot's private folder is its cwd, not a copy of it.
pub const BOTS_DIR: &str = "~/.zeron/bots";

/// The home of the bot whose home-relative folder is `dir` (the bot's
/// `home` field, written by the device that made it).
///
/// `Some` only for a real home: `~/.zeron/bots/<one name>` — a directory of
/// its own, never the shared `bots` parent.
pub fn bot_home_in(dir: &str) -> Option<&str> {
    let dir = dir.trim();
    let rest = dir.strip_prefix(BOTS_DIR)?.strip_prefix('/')?;
    let name = rest.trim_end_matches('/');
    (!name.is_empty() && !name.contains(['/', '\\'])).then(|| dir.trim_end_matches('/'))
}

/// A bot id as a directory name: ids are minted by clients, so the mapping has
/// to be total, harmless (no separators, no `.`/`..`) and one-to-one — two bots
/// that share a directory would read and write each other's `BOTS.md`.
pub fn bot_dir_name(id: &str) -> String {
    if id.is_empty() {
        // No id at all: one fallback home, and ids are never empty in practice.
        return "bot".to_string();
    }
    let mut out = String::with_capacity(id.len());
    for c in id.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_') {
            out.push(c);
        } else {
            out.push('~');
            for byte in (c as u32).to_be_bytes().iter().skip_while(|b| **b == 0) {
                out.push_str(&format!("{byte:02x}"));
            }
            out.push('~');
        }
    }
    out
}

/// The same folder as a chat cwd: home-relative, `~/.zeron/bots/<name>`.
///
/// A row's cwd is stored this way because the creating device cannot know the
/// host's home; the host resolves it under its own data dir
/// (`repos::resolve_chat_cwd`). It is the bot's conversation's cwd and the
/// default cwd of the threads it starts — the home is the working folder.
pub fn bot_home_cwd(bot_id: &str) -> String {
    format!("{BOTS_DIR}/{}", bot_dir_name(bot_id))
}

/// Whether `cwd` is inside a bot home: the home itself or anything the bot
/// made under it.
pub fn is_in_bot_home(cwd: &str) -> bool {
    let cwd = cwd.trim();
    if bot_home_in(cwd).is_some() {
        return true;
    }
    cwd.starts_with(BOTS_DIR)
        && cwd[BOTS_DIR.len()..]
            .strip_prefix('/')
            .is_some_and(|rest| !rest.is_empty())
}

/// The scratch cwd for a new projectless chat: `<date>-<id>`, the id cut to
/// its last 8 letters and digits (the random end of a UUID or ULID).
pub fn scratch_cwd(chat_id: &str, created_at: DateTime<Utc>) -> String {
    let id: Vec<char> = chat_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let id: String = id[id.len().saturating_sub(8)..].iter().collect();
    let date = created_at.format("%Y-%m-%d");
    if id.is_empty() {
        format!("{SCRATCH_ROOT}/{date}")
    } else {
        format!("{SCRATCH_ROOT}/{date}-{id}")
    }
}

/// The legacy projectless cwd: the host's home.
pub fn is_home_cwd(cwd: &str) -> bool {
    matches!(cwd.trim(), "" | "~" | "~/")
}

/// A projectless chat's own folder under [`SCRATCH_ROOT`].
pub fn is_scratch_cwd(cwd: &str) -> bool {
    cwd.trim()
        .strip_prefix(SCRATCH_ROOT)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|name| !name.is_empty() && !name.contains(['/', '\\']))
}

/// Whether a chat with this cwd (and no project) is projectless: no cwd, the
/// host's home, or a scratch folder.
pub fn is_projectless_cwd(cwd: Option<&str>) -> bool {
    cwd.is_none_or(|cwd| is_home_cwd(cwd) || is_scratch_cwd(cwd))
}

/// Which kind of working folder a chat's stored cwd names, before the host
/// resolves it. This is the shared workspace classification for plain sessions
/// and bot chats alike (ADR 0089): the bot overlay only owns [`ChatCwd::BotHome`];
/// every other chat uses the same projectless/workspace rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatCwd {
    /// A bot's home or a folder inside it (`~/.zeron/bots/<name>[/…]`), resolved
    /// beside the scratch root under the host's data dir.
    BotHome,
    /// A projectless plain chat's own folder (`~/.zeron/scratch/<date>-<id>`),
    /// resolved under the host's scratch root.
    Scratch,
    /// The host's home (`~`, `~/`, or empty) — a legacy projectless chat.
    Home,
    /// An explicit workspace folder: a project's `Space` path, a worktree, or
    /// any other expanded folder.
    Folder,
}

impl ChatCwd {
    /// Classify a stored chat cwd without touching the filesystem. Order
    /// matters: a bot home is not a projectless scratch even though both are
    /// home-relative under the data dir.
    pub fn of(cwd: &str) -> Self {
        if is_in_bot_home(cwd) {
            Self::BotHome
        } else if is_scratch_cwd(cwd) {
            Self::Scratch
        } else if is_home_cwd(cwd) {
            Self::Home
        } else {
            Self::Folder
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(date: &str) -> DateTime<Utc> {
        format!("{date}T12:00:00Z").parse().unwrap()
    }

    #[test]
    fn scratch_cwd_names_the_folder_by_date_and_id_tail() {
        assert_eq!(
            scratch_cwd("9f1c2a3b-4d5e-4f60-8a7b-1c2d3e4f5a6b", at("2026-10-11")),
            "~/.zeron/scratch/2026-10-11-3e4f5a6b"
        );
        assert_eq!(
            scratch_cwd("Ab-1", at("2026-01-02")),
            "~/.zeron/scratch/2026-01-02-ab1"
        );
        assert_eq!(
            scratch_cwd("--", at("2026-01-02")),
            "~/.zeron/scratch/2026-01-02"
        );
    }

    #[test]
    fn projectless_cwds() {
        for cwd in ["~", "~/", "", "~/.zeron/scratch/2026-10-11-3e4f5a6b"] {
            assert!(is_projectless_cwd(Some(cwd)), "{cwd}");
        }
        assert!(is_projectless_cwd(None));
        for cwd in [
            "/home/w/dev/zeron",
            "~/dev/zeron",
            "~/.zeron/scratch",
            "~/.zeron/scratch/",
            "~/.zeron/scratch/a/b",
            "~/.zeron/worktrees/x",
            // A bot's home is a folder of its own, not a projectless scratch.
            "~/.zeron/bots/ada",
            "~/.zeron/bots/ada/notes",
            "~/.zeron/bots",
        ] {
            assert!(!is_projectless_cwd(Some(cwd)), "{cwd}");
        }
    }

    #[test]
    fn chat_cwd_classification_separates_bot_homes_from_plain_workspaces() {
        assert_eq!(ChatCwd::of("~/.zeron/bots/ada"), ChatCwd::BotHome);
        assert_eq!(ChatCwd::of("~/.zeron/bots/ada/notes"), ChatCwd::BotHome);
        assert_eq!(ChatCwd::of("~/.zeron/scratch/2026-12-17-abcd1234"), ChatCwd::Scratch);
        for home in ["", "~", "~/"] {
            assert_eq!(ChatCwd::of(home), ChatCwd::Home, "{home:?}");
        }
        for folder in [
            "/home/w/dev/pond",
            "~/dev/pond",
            "~/.zeron/bots",
            "~/.zeron/scratch/a/b",
        ] {
            assert_eq!(ChatCwd::of(folder), ChatCwd::Folder, "{folder}");
        }
    }

    #[test]
    fn a_bot_home_is_the_bots_own_folder() {
        assert_eq!(bot_home_in("~/.zeron/bots/ada"), Some("~/.zeron/bots/ada"));
        assert_eq!(
            bot_home_in(" ~/.zeron/bots/ada/ "),
            Some("~/.zeron/bots/ada")
        );
        // Not a home: the shared parent, a nested folder, another tree.
        for dir in [
            "~/.zeron/bots",
            "~/.zeron/bots/",
            "~/.zeron/bots/ada/notes",
            "~/.zeron/scratch/2026-11-29-abcd1234",
            "~/dev/pond",
            "",
        ] {
            assert_eq!(bot_home_in(dir), None, "{dir}");
        }
        for cwd in [
            "~/.zeron/bots/ada",
            "~/.zeron/bots/ada/notes/today.md",
            "~/.zeron/bots/Ada",
        ] {
            assert!(is_in_bot_home(cwd), "{cwd}");
        }
        for cwd in [
            "~/.zeron/bots",
            "~/.zeron/bots/",
            "~/.zeron/scratch/x",
            "~/.zeron",
            "~/dev/pond",
            "",
            "~",
        ] {
            assert!(!is_in_bot_home(cwd), "{cwd}");
        }
    }
}
