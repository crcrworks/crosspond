//! The harness-side registry of models a person (or a bot) named for a purpose.
//!
//! A bot's own conversation runs the bot's **binding** ([`crate::BotBinding`]),
//! and a thread it starts inherits it — that is the birth-time default (design
//! 3.7.5). The registry is how a thread is given something else: an entry is a
//! free-form **purpose label** ("implementation", "review", "japanese") plus the
//! harness, model and effort it means. The engine does not know what a label
//! means and never infers one; it only checks that what the entry names is
//! something the harness on this device actually offers (the same catalog the
//! composer's picker reads), and refuses the rest by name.
//!
//! **One label is reserved.** [`ModelRegistryEntry::DEFAULT_LABEL`] is not a
//! purpose but the registry's fallback (issue #78): a thread started without a
//! purpose, or with a purpose nothing answers, runs the default entry of its
//! bot's scope — the bot's own default first, then the shared one. It is not a
//! second catalog either: it is one entry like the others, so it goes through
//! the same catalog check, and a default whose model has left the catalog is
//! refused by name rather than swapped for the bot's own binding.
//!
//! Two scopes, because both arrangements are real:
//!
//! - **shared** (`bot_id` absent): a preset defined once and referenced by every
//!   bot on the device — "implementation" means the same thing to all of them.
//! - **one bot's own** (`bot_id` present): that bot's individual arrangement.
//!   It wins over a shared entry with the same label, so a bot can be retuned
//!   without touching what the others run.
//!
//! The registry is a *choice set*, not a second catalog: the catalog (what the
//! harness offers) is the universe, and an entry is one selection from it. A
//! spawn naming something outside the registry is refused rather than guessed,
//! which is what makes the choice verifiable.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{BotBinding, HarnessId, ReasoningLevel};

/// One entry of the registry: a purpose label and what it runs.
///
/// The `id` is the entry's durable identity (the engine mints one when a caller
/// registers by label alone); `label` is what a person and a bot read and what a
/// spawn may name. Both spellings resolve, so a rename in the person's words
/// does not break a caller that keeps the id.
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
    /// one short purpose, not a description.
    pub const MAX_LABEL_BYTES: usize = 60;

    /// The reserved label of the fallback entry (issue #78): what a thread
    /// runs when the spawn named no purpose, or named one nothing answers. Read
    /// in the same normalized sense as any other label — `Default` and
    /// ` default ` are this label too.
    pub const DEFAULT_LABEL: &'static str = "default";

    /// Whether `label` is the reserved default label, in any case or spacing
    /// a person would write it with.
    pub fn is_default_label(label: &str) -> bool {
        label.trim().eq_ignore_ascii_case(Self::DEFAULT_LABEL)
    }

    /// Whether this entry is the scope's default rather than a purpose.
    pub fn is_default(&self) -> bool {
        Self::is_default_label(&self.label)
    }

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
        // The reserved label is stored in one spelling, so the listing and a
        // refusal read the same however it was typed.
        match Self::is_default_label(&out) {
            true => Self::DEFAULT_LABEL.to_string(),
            false => out,
        }
    }

    /// What a spawn naming this entry runs: the bot's binding shape, with the
    /// entry's own harness, model and effort.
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
