//! The harness-side registry of models a person (or a bot) named for a purpose.
//!
//! The registry is the device's **model catalog**: an entry names a harness, a
//! model and an effort, and the engine only checks that what it names is
//! something the harness on this device actually offers (the same catalog the
//! composer's picker reads). It refuses the rest by name.
//!
//! A registry entry no longer routes anything: a thread runs the subbot it was
//! started as (ADR 0046), whose model configuration picks from this catalog. The
//! entry, its label and its scope are the person's saved arrangement, kept for
//! the surfaces that edit and read the catalog; a spawn does not name a label.
//!
//! Two scopes, because both arrangements are real:
//!
//! - **shared** (`bot_id` absent): a preset defined once for every bot on the
//!   device.
//! - **one bot's own** (`bot_id` present): that bot's individual arrangement.
//!   It wins over a shared entry with the same label, so a bot can be retuned
//!   without touching what the others hold.
//!
//! The registry is a *choice set*, not a second catalog: the catalog (what the
//! harness offers) is the universe, and an entry is one selection from it, so
//! what it names is verifiable.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{BotBinding, HarnessId, ReasoningLevel};

/// One entry of the registry: a named model and what it runs.
///
/// The `id` is the entry's durable identity (the engine mints one when a caller
/// registers by label alone); `label` is what a person and a bot read, and what
/// names it when the entry is edited or removed. Both spellings resolve, so a
/// rename in the person's words does not break a caller that keeps the id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRegistryEntry {
    pub id: String,
    /// The purpose, in the person's words. Free-form on purpose: the engine
    /// does not interpret it.
    pub label: String,
    /// The bot this entry is one bot's own arrangement for. Absent on a shared
    /// preset, which every bot may name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub harness: HarnessId,
    /// The model, as the harness declares it. Absent means *the harness's own
    /// default*, which is a real choice ("review on whatever Opus is here
    /// today") rather than a gap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningLevel>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

impl ModelRegistryEntry {
    /// The longest label, in **bytes** (what the file and a refusal can hold):
    /// a short name, not a description.
    pub const MAX_LABEL_BYTES: usize = 60;

    /// The label as stored: trimmed, one line, bounded to
    /// [`Self::MAX_LABEL_BYTES`] bytes on a char boundary.
    pub fn normalized_label(label: &str) -> String {
        let flat = label.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut out = String::new();
        for c in flat.chars() {
            if out.len() + c.len_utf8() > Self::MAX_LABEL_BYTES {
                break;
            }
            out.push(c);
        }
        out
    }

    /// What naming this entry runs: the bot's binding shape, with the entry's
    /// own harness, model and effort.
    pub fn binding(&self) -> BotBinding {
        BotBinding {
            harness: self.harness,
            model: self.model.clone(),
            reasoning: self.reasoning,
        }
    }

    /// Whether `named` (an id, a unique id prefix, or the label, in any case)
    /// is how a caller would name this entry.
    pub fn matches(&self, named: &str) -> bool {
        self.id == named
            || self.id.starts_with(named)
            || self.label.eq_ignore_ascii_case(named)
    }
}
