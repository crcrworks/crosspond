//! Presets: a reusable recipe for how a bot is configured (issue #640, phase 2
//! of #634).
//!
//! A preset is a synced registry row. It declares only the things it wants to
//! set — a bot's main model (`backend`), its `threads` setting, and workflow
//! role bindings (including each role's model). Applying a preset overwrites
//! exactly the items it declares and leaves every undeclared item alone; a
//! preview says what would change before anything is written.
//!
//! The Development preset ships with the engine (`bundled`) and is kept as an
//! immutable recipe: a person duplicates it and edits the copy. Plugin-contributed
//! presets are deliberately out of scope for this phase.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{BotBinding, BotThreads, BotToolProfile};

/// The id of the engine-bundled Development preset.
pub const DEVELOPMENT_PRESET_ID: &str = "development";

/// One workflow role a preset declares: which subbot fills it (absent means
/// the bot itself / no identity) and what model the role runs (absent means
/// inherit the layer below).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetRoleBinding {
    /// The role as a template spells it (`implementer`, `reviewer`).
    pub role: String,
    /// The subbot that fills it, by id or name (resolved against the bot the
    /// preset is applied to). Absent or empty means no named subbot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_id: Option<String>,
    /// What the role runs, when the preset sets a model for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<BotBinding>,
}

impl PresetRoleBinding {
    /// Whether this entry declares at least one fact.
    pub fn declares_anything(&self) -> bool {
        self.subbot_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
            || self.model.is_some()
    }
}

/// A saved preset recipe, stored as a synced registry row (kind `presets`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub id: String,
    pub name: String,
    /// One line describing what the recipe is for. Absent when none was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The bot's main model. Absent means the preset does not declare it, so
    /// applying the preset leaves the bot's backend untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BotBinding>,
    /// The bot's Threads setting (model binding + read-only clamp). Absent
    /// means the preset does not declare it and leaves the bot's setting alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<BotThreads>,
    /// Optional zeron MCP tool categories this preset enables (issue #659).
    /// Absent leaves the target bot's tool profile untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_profile: Option<BotToolProfile>,
    /// Workflow role bindings the preset declares. Roles not listed here are
    /// left untouched when the preset is applied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<PresetRoleBinding>,
    /// True for a preset that ships with the engine: read-only as a recipe,
    /// duplicated to make an editable copy.
    #[serde(default)]
    pub bundled: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

impl Preset {
    /// Whether the recipe declares anything at all.
    pub fn declares_anything(&self) -> bool {
        self.backend.is_some()
            || self.threads.is_some()
            || self.tool_profile.is_some()
            || !self.roles.is_empty()
    }
}

/// The presets the engine ships as initial recipes. Development binds the two
/// roles of the bundled workflow to the conventional `implementer` and
/// `reviewer` subbot names; a person duplicates it to point them elsewhere or
/// to pin models for a bot.
pub fn bundled_presets(created_at: DateTime<Utc>) -> Vec<Preset> {
    vec![Preset {
        id: DEVELOPMENT_PRESET_ID.to_string(),
        name: "Development".to_string(),
        description: Some(
            "The Development recipe: implement with the implementer subbot and review with the reviewer subbot."
                .to_string(),
        ),
        backend: None,
        threads: None,
        tool_profile: None,
        roles: vec![
            PresetRoleBinding {
                role: "implementer".to_string(),
                subbot_id: Some("implementer".to_string()),
                model: None,
            },
            PresetRoleBinding {
                role: "reviewer".to_string(),
                subbot_id: Some("reviewer".to_string()),
                model: None,
            },
        ],
        bundled: true,
        created_at,
        updated_at: None,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_development_preset_declares_its_two_roles() {
        let presets = bundled_presets(Utc::now());
        let development = presets
            .iter()
            .find(|preset| preset.id == DEVELOPMENT_PRESET_ID)
            .expect("bundled development preset");
        assert!(development.bundled);
        let roles: Vec<&str> = development
            .roles
            .iter()
            .map(|binding| binding.role.as_str())
            .collect();
        assert_eq!(roles, vec!["implementer", "reviewer"]);
        assert!(development.backend.is_none());
        assert!(development.threads.is_none());
    }
}
