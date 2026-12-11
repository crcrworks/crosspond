//! Automations: "when condition X occurs, wake bot B with prompt P".
//!
//! One entity covers the three triggers a person thinks of as different things
//! — a recurring report, a one-shot reminder, an event from outside — because
//! the hard parts are the same for all three: durability, missed-slot
//! recovery, dedupe and delivery (issue #31). What differs is lifecycle data
//! only, so it lives in [`Trigger`]:
//!
//! ```text
//! recurring  every day 7:00 (cron + timezone)
//! once       one datetime, and the automation deletes itself after it runs
//! event      a webhook's fields, matched against declarative filters
//! ```
//!
//! An automation is **only a firing device**: firing is an enqueue onto the
//! existing bot turn queue ([`zeron_proto::TurnLabel::Automation`]) or a child
//! thread of the bot ([`crate::automation::ExecutionThread`]), and the
//! obligation to deliver results stays the bot's. [`AutomationRun`] is the
//! evidence: one execution, with the reason it fired folded into it as facts
//! (the slot it covers, the events that arrived, what the last successful run
//! covered) rather than left for the model to guess.
//!
//! Everything here is wire data ([`crate::capabilities`]-style additive
//! fields), so an older reader ignores what it does not know.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// How late a slot may still count as on time. Beyond it, the automation's
/// [`WhenMissed`] policy decides what happens to the slot.
pub const MISSED_GRACE_MINUTES: i64 = 15;

/// What an automation does about a slot it was not awake for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum WhenMissed {
    /// Let the slot go: the next one fires at its own time.
    #[default]
    Skip,
    /// Fire once, late, and say what the last successful run covered so the
    /// run can cover everything since.
    CatchUp,
}

/// Where a run's work is read from (issue #425's Phase 3).
///
/// A run always executes in the background, as a turn of the bot's: the bot has
/// no conversation that is its default address, so nothing here names one. What
/// this chooses is whether that work is *surfaced* to the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum AutomationSurface {
    /// The default: the run is recorded on the Bot Dashboard (its status, its
    /// thread and its result on the automation's run ledger) and no chat moves.
    #[default]
    Dashboard,
    /// Surfaced in the chat that made the automation: its card lives there and
    /// its result is posted there, so the person reads the run in the chat the
    /// work belongs to.
    Chat,
}

impl AutomationSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Chat => "chat",
        }
    }

    /// Read a surface a caller wrote, including the words this field carried
    /// before it existed (`main` surfaced in the conversation, `child` ran as a
    /// thread and reached no chat): a row written by an older build keeps the
    /// behaviour it had.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_lowercase().as_str() {
            "dashboard" | "background" | "child" => Some(Self::Dashboard),
            "chat" | "main" | "conversation" => Some(Self::Chat),
            _ => None,
        }
    }
}

/// Decode `surface` leniently, accepting the `thread` values it replaced: an
/// unknown word (a newer peer's), or a non-string, reads as the default rather
/// than refusing the row.
pub fn lenient_surface<'de, D>(deserializer: D) -> Result<AutomationSurface, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .and_then(AutomationSurface::parse)
        .unwrap_or_default())
}

/// One declarative filter over an event's fields. Every filter an automation
/// declares must match for the event to fire it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFilter {
    /// The field to read (`from`, `subject`, `body`, …).
    pub field: String,
    /// The whole value, when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is: Option<String>,
    /// A substring, case-insensitive, when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
}

impl EventFilter {
    pub fn matches(&self, value: Option<&str>) -> bool {
        let Some(value) = value else {
            return false;
        };
        if let Some(wanted) = self.is.as_deref() {
            return value == wanted;
        }
        if let Some(needle) = self.contains.as_deref() {
            return value.to_lowercase().contains(&needle.to_lowercase());
        }
        // A filter that says nothing matches anything the field has.
        true
    }
}

/// What wakes the bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Trigger {
    /// A cron expression in an IANA timezone (`every day 7:00`).
    #[serde(rename_all = "camelCase")]
    Recurring { cron: String, timezone: String },
    /// One datetime, then the automation deletes itself.
    #[serde(rename_all = "camelCase")]
    Once {
        at: DateTime<Utc>,
        /// The zone the person said it in, kept for the list's words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    /// An event from outside (a webhook, a service): fires when every filter
    /// matches. No filters fires on every event it is handed.
    #[serde(rename_all = "camelCase")]
    Event {
        /// The intake this automation listens on, by name (`mail`, `ci`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        filters: Vec<EventFilter>,
    },
}

/// The trigger's kind, for a switch that needn't destructure it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TriggerKind {
    Recurring,
    Once,
    Event,
}

impl Trigger {
    pub fn kind(&self) -> TriggerKind {
        match self {
            Self::Recurring { .. } => TriggerKind::Recurring,
            Self::Once { .. } => TriggerKind::Once,
            Self::Event { .. } => TriggerKind::Event,
        }
    }

    /// The whole trigger as the list says it in words ("every day at 7:00",
    /// "once on 12/1 8:00", "when mail from Ada arrives").
    pub fn summary(&self) -> String {
        match self {
            Self::Recurring { cron, timezone } => {
                match describe_cron(cron) {
                    Some(words) => format!("{words} ({timezone})"),
                    None => format!("cron {cron} ({timezone})"),
                }
            }
            Self::Once { at, timezone } => {
                let zone = timezone.clone().unwrap_or_else(|| "UTC".to_string());
                format!("once on {} ({zone})", at.format("%Y-%m-%d %H:%M"))
            }
            Self::Event { source, filters } => {
                let source = source.as_deref().unwrap_or("an event");
                if filters.is_empty() {
                    return format!("when {source} arrives");
                }
                let parts: Vec<String> = filters
                    .iter()
                    .map(|filter| {
                        if let Some(is) = filter.is.as_deref() {
                            format!("{} is {is}", filter.field)
                        } else if let Some(contains) = filter.contains.as_deref() {
                            format!("{} contains {contains}", filter.field)
                        } else {
                            format!("{} is set", filter.field)
                        }
                    })
                    .collect();
                format!("when {source}: {}", parts.join(" and "))
            }
        }
    }
}

/// The words for a cron expression, for the handful of shapes a person writes
/// by hand. `None` for anything else (the list then shows the expression).
pub fn describe_cron(cron: &str) -> Option<String> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }
    let [minute, hour, dom, month, dow] = fields.as_slice() else {
        return None;
    };
    let (minute, hour, dom, month, dow) = (*minute, *hour, *dom, *month, *dow);
    let plain_minute = minute.parse::<u32>().ok();
    let plain_hour = hour.parse::<u32>().ok();
    let every_hour = minute.strip_prefix("*/").and_then(|n| n.parse::<u32>().ok());
    if dom == "*" && month == "*" && dow == "*" {
        if let (Some(h), Some(m)) = (plain_hour, plain_minute) {
            return Some(format!("every day at {h:02}:{m:02}"));
        }
        if plain_hour.is_some() {
            return Some(format!("every hour at :{minute}"));
        }
        if let Some(n) = every_hour {
            return Some(format!("every {n} minutes"));
        }
    }
    if dom == "*" && month == "*" {
        if let (Some(h), Some(m)) = (plain_hour, plain_minute) {
            return Some(format!("every {dow} at {h:02}:{m:02}"));
        }
    }
    None
}

/// Active, put away by the person, held by the away guard, or blocked by
/// something only a person (or a restart) can clear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomationStatus {
    Active,
    Paused,
    /// The person has not written in a while: automations wait for them.
    Held,
    /// A restart's settle has not resolved, or the bot is gone: nothing fires
    /// until it does.
    Blocked,
}

impl AutomationStatus {
    pub fn is_firing(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// The ledger row: what fires, when, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    pub id: String,
    /// The bot it wakes: a bot's automations wake that bot, always.
    pub bot_id: String,
    /// What the person calls it ("morning report"). Bot-facing only.
    pub name: String,
    /// The conversation it was made in — one of the bot's chats (issue #268).
    /// Its card lives there, and with [`Surface::Chat`](AutomationSurface) its
    /// runs report there; `None` is a row made before that anchor existed, or
    /// one made from the Dashboard with no chat to belong to, and a chat that
    /// is gone, archived or on another device is read the same way: nothing to
    /// surface in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// The goal, written for the bot's future self.
    pub prompt: String,
    pub trigger: Trigger,
    #[serde(default)]
    pub when_missed: WhenMissed,
    /// Where the run is read from: the Bot Dashboard (the default), or the
    /// chat that made it. `thread` is what this field was called while a bot
    /// had a main conversation; a row written then reads as it behaved.
    #[serde(default, alias = "thread", deserialize_with = "lenient_surface")]
    pub surface: AutomationSurface,
    /// Fire even while the person is away (the away guard would hold it).
    #[serde(default)]
    pub keep_running: bool,
    /// A run's model, when it should differ from the bot's binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// The device whose engine fires it (the bot's, at creation).
    pub device_id: String,
    /// Paused by the person: it stays, and fires nothing.
    #[serde(default)]
    pub paused: bool,
    /// The slot the next run covers, kept across restarts so a restart never
    /// fires one twice. `None` once a one-shot has fired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at: Option<DateTime<Utc>>,
    /// When the last run for a slot was created, and when a run last finished
    /// successfully — the fact a catch-up run is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Automation {
    /// What the sidebar and the list say of it. The away guard's `held` and a
    /// restart's `blocked` are the caller's reading (see `AutomationStore`);
    /// this is the row's own part.
    pub fn status(&self) -> AutomationStatus {
        if self.paused {
            AutomationStatus::Paused
        } else {
            AutomationStatus::Active
        }
    }

    /// Whether the row's trigger has anything left to fire.
    pub fn is_finished(&self) -> bool {
        self.trigger.kind() == TriggerKind::Once && self.next_due_at.is_none()
    }
}

/// One execution: the evidence of what fired, why, and how it went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomationRunStatus {
    /// Due, and not started yet (the bot was busy, or the engine just booted).
    Pending,
    /// Started: a child thread is working, or the bot's turn is running.
    Running,
    Completed,
    Failed,
    /// A settle closed it: the engine stopped while it ran, and nothing held it
    /// afterwards.
    Closed,
    /// A slot the `whenMissed` policy let go.
    Skipped,
}

impl AutomationRunStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Running)
    }

    pub fn is_settled(self) -> bool {
        !self.is_open()
    }
}

/// One execution of an automation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRun {
    pub id: String,
    pub automation_id: String,
    pub bot_id: String,
    /// The bot's conversation the run belongs to (where a result goes).
    pub chat_id: String,
    pub status: AutomationRunStatus,
    /// Why it fired, as facts: the slot it covers, the events folded into it,
    /// and — for a catch-up — when the last successful run finished.
    pub reason: String,
    /// The slot this run covers (`None` for an event's run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    /// The child thread that did the work (`thread = child`), so the list can
    /// open it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_chat_id: Option<String>,
    /// The turn queued for it (`thread = main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Whether the bot's conversation has heard about it (its result turn, or
    /// the one-shot's "ran" card).
    #[serde(default)]
    pub delivered: bool,
    /// A one-line outcome for the list's last-run column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trigger_says_itself_in_words() {
        let daily = Trigger::Recurring {
            cron: "0 7 * * *".into(),
            timezone: "Asia/Tokyo".into(),
        };
        assert_eq!(daily.summary(), "every day at 07:00 (Asia/Tokyo)");
        let event = Trigger::Event {
            source: Some("mail".into()),
            filters: vec![EventFilter {
                field: "from".into(),
                is: None,
                contains: Some("ada".into()),
            }],
        };
        assert_eq!(event.summary(), "when mail: from contains ada");
        assert_eq!(event.kind(), TriggerKind::Event);
    }

    #[test]
    fn filters_match_by_exact_value_or_substring() {
        let exact = EventFilter {
            field: "subject".into(),
            is: Some("deploy".into()),
            contains: None,
        };
        assert!(exact.matches(Some("deploy")));
        assert!(!exact.matches(Some("deploy now")));
        assert!(!exact.matches(None));
        let contains = EventFilter {
            field: "subject".into(),
            is: None,
            contains: Some("FAIL".into()),
        };
        assert!(contains.matches(Some("the build failed")));
        assert!(!contains.matches(Some("all green")));
    }

    #[test]
    fn a_paused_row_is_paused_and_a_fired_one_shot_has_nothing_left() {
        let at = Utc::now();
        let row = Automation {
            id: "a1".into(),
            bot_id: "ada".into(),
            name: "remind me".into(),
            chat_id: None,
            prompt: "remind the person".into(),
            trigger: Trigger::Once { at, timezone: None },
            when_missed: WhenMissed::CatchUp,
            surface: AutomationSurface::Chat,
            keep_running: false,
            model: None,
            reasoning: None,
            device_id: "d1".into(),
            paused: true,
            next_due_at: Some(at),
            last_fired_at: None,
            last_success_at: None,
            created_at: at,
            updated_at: at,
        };
        assert_eq!(row.status(), AutomationStatus::Paused);
        assert!(!row.is_finished());
        let mut fired = row.clone();
        fired.paused = false;
        fired.next_due_at = None;
        assert!(fired.is_finished());
        assert!(fired.status().is_firing());
    }
}
