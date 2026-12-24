//! Presets: a reusable recipe for how a bot is configured (issue #640, phase 2
//! of #634).
//!
//! A preset is a synced registry row. It declares only the things it wants to
//! set — a bot's main model (`backend`), its `threads` setting, and workflow
//! role bindings (including each role's model). Applying a preset overwrites
//! exactly the items it declares and leaves every undeclared item alone; a
//! preview says what would change before anything is written.
//!
//! The **Default** preset ships with the engine and is the one every new bot is
//! born from (issue #1081). It is editable: what it declares is what a new bot
//! starts with, and a person changes it here rather than duplicating a copy.
//! (It was the read-only `Development` recipe until #1081, and the retirement
//! of that row is in [`DEFAULT_PRESET_ID`]'s note.) Plugin-contributed presets
//! are deliberately out of scope for this phase.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{BotBinding, BotThreads, BotToolProfile};

/// The id of the engine-seeded **Default** preset: the recipe every new bot is
/// born from unless the caller names another one (issue #1081).
pub const DEFAULT_PRESET_ID: &str = "default";

/// The id the Default preset was seeded under before issue #1081, when it was a
/// read-only `Development` recipe. A workspace that still has it gets the row
/// retired once by [`crate::bundled_presets`]'s caller-side migration, so the
/// id says what the recipe now is.
pub const RETIRED_DEVELOPMENT_PRESET_ID: &str = "development";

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
    /// Authority only: the Default preset the engine seeds is `bundled` so a
    /// listing can call it the engine's own — it is **editable** since issue
    /// #1081 (an edit re-asserts the row like any other preset's), and it is
    /// never deleted: it is what a new bot is born from.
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

/// The preset the engine ships as the initial recipe: **Default**, which every
/// new bot is born from (issue #1081).
///
/// It ships declaring nothing: a new bot's binding is the caller's (or this
/// device's shared bot default), its threads setting and tool profile are a new
/// bot's own, and its workflow roles stay the account's seeds (issue #641).
/// That is what every new bot already started with, so the Default preset is
/// the one recipe a person edits to change it — a model every new bot runs, a
/// Threads setting, role bindings — rather than a block of declarations a fresh
/// install has to carry.
///
/// (A workspace that had the read-only `Development` recipe gets its
/// declarations moved onto this row, role bindings included; that is the
/// migration's job, not the seed's.)
pub fn bundled_presets(created_at: DateTime<Utc>) -> Vec<Preset> {
    vec![Preset {
        id: DEFAULT_PRESET_ID.to_string(),
        name: "Default".to_string(),
        description: Some(
            "The Default recipe: what every new bot starts with. A bot is born from what this declares; undeclared items stay the bot's own."
                .to_string(),
        ),
        backend: None,
        threads: None,
        tool_profile: None,
        roles: Vec::new(),
        bundled: true,
        created_at,
        updated_at: None,
    }]
}

/// The Default preset as the engine carries it, before a workspace has one.
/// Used where a bot is created against a workspace whose row is missing (a
/// profile written by a version that had no presets): a bot is never born from
/// nothing, so this stands in until the row is seeded.
pub fn default_preset(created_at: DateTime<Utc>) -> Preset {
    bundled_presets(created_at)
        .into_iter()
        .next()
        .expect("the engine ships exactly one bundled preset")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_preset_is_an_empty_editable_recipe() {
        let presets = bundled_presets(Utc::now());
        assert_eq!(presets.len(), 1, "the engine ships one recipe");
        let default = presets
            .iter()
            .find(|preset| preset.id == DEFAULT_PRESET_ID)
            .expect("the Default preset");
        assert_eq!(default.name, "Default");
        assert!(default.bundled, "it is the engine's own row");
        // A fresh install's Default declares nothing: a new bot starts exactly
        // as it did before there was a preset, and the person adds the items
        // they want every new bot to have (issue #1081).
        assert!(!default.declares_anything(), "{default:?}");
        assert!(default.roles.is_empty(), "{default:?}");
        // The retired recipe's id is not seeded: one Default, not a Development
        // beside it.
        assert!(
            !presets
                .iter()
                .any(|preset| preset.id == RETIRED_DEVELOPMENT_PRESET_ID)
        );
    }

    #[test]
    fn the_default_preset_stands_in_before_a_workspace_seeds_one() {
        let default = default_preset(Utc::now());
        assert_eq!(default.id, DEFAULT_PRESET_ID);
        assert!(default.bundled);
    }
}
