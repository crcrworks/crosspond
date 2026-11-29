//! The shared skill library: definitions kept once, attached per bot (ADR 0023).
//!
//! A skill is a folder with a `SKILL.md` in it — the cross-agent convention
//! every harness already reads. A bot's *private* skills live in its own home
//! (`<home>/.agents/skills/<name>`), which is where the bot works. A skill that
//! several bots should share is defined once, in this device's library
//! (`{data}/skills/<id>/SKILL.md`), and a bot is attached to it by id: the
//! **definition** is the library's, the **activation** is the bot's row.
//!
//! The types here are the read side of that library. Attachment itself is the
//! bot's (`Bot::skills`); nothing in a shared skill is a secret.

use serde::{Deserialize, Serialize};

/// The longest a shared skill id may be (it is a directory name and, on a
/// bot's row, a list entry).
pub const MAX_SHARED_SKILL_ID: usize = 64;

/// Whether `id` can name a shared skill: one path segment, no control
/// characters, and starting with a letter or digit — so an id can never climb
/// out of the library folder (`../x`), hide (`…`), or collide with a hidden
/// file.
pub fn valid_shared_skill_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SHARED_SKILL_ID
        && id
            .chars()
            .next()
            .is_some_and(|first| first.is_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !id.contains('/')
        && !id.contains('\\')
}

/// One entry of this device's shared skill library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedSkill {
    /// The directory name under `{data}/skills`, and the name a harness sees
    /// the skill by when a bot has it attached.
    pub id: String,
    /// The `name:` its frontmatter declares (the library id, when it declares
    /// none).
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Absolute path of its `SKILL.md` on this device.
    pub path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_id_is_one_safe_path_segment() {
        for good in ["review", "site-copy", "a1_2.b"] {
            assert!(valid_shared_skill_id(good), "{good}");
        }
        for bad in ["", "..", ".hidden", "../escape", "a/b", "two words", "-lead"] {
            assert!(!valid_shared_skill_id(bad), "{bad}");
        }
        assert!(!valid_shared_skill_id(&"x".repeat(MAX_SHARED_SKILL_ID + 1)));
    }
}
