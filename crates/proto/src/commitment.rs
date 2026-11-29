//! Commitments: a durable obligation a bot still owes.
//!
//! The product rule is that bots do not make bare promises: future work becomes
//! an automation, a thread, a task or a decision whenever one of those fits
//! ([`crate::automation`], ADR 0006, ADR 0017). A commitment is the thin state
//! underneath that rule (issue #63): who owes what, what it depends on, when it
//! should be looked at, and how it was closed. It is not a second work
//! architecture — it is the safety net that lets unattended operation notice an
//! obligation nothing else is closing.
//!
//! Three things decide the shape:
//!
//! - **Durable truth is the engine's.** The row below is written to a ledger
//!   file, not inferred from a transcript or from the model's memory.
//! - **Waiting on a person is not the same as work in flight.** [`CommitmentStatus`]
//!   keeps `waitingUser` distinct from `pending`/`inProgress`, so the watchdog's
//!   behaviour (and a later sidepane's words) can differ.
//! - **A reference is data.** [`CommitmentRef`] names the object an obligation
//!   belongs to (a thread, an automation, a task, a chat, a turn, a message, or
//!   something outside Crosspond) as a typed value the engine can read, never as
//!   text scraped back out of the conversation.
//!
//! The watchdog wakes the owning bot with a compact `[owed]` turn
//! ([`crate::bot_turn::TurnLabel::Owed`]); it never performs the promised work
//! itself, and it never wakes a bot that is already working on it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The default next-check when a caller names none: far enough out that a
/// fresh obligation is not nagged about at once, close enough that a forgotten
/// one comes back the same working day.
pub const DEFAULT_CHECK_MINUTES: i64 = 60;

/// Where an obligation stands. Open: `pending` (nobody working yet),
/// `in_progress` (work is happening) and `waiting_user` (the bot cannot move
/// without the person). Closed: `done` and `cancelled`, each with a
/// [`CommitmentClosing`] that says how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommitmentStatus {
    Pending,
    InProgress,
    /// The bot is blocked on a person's answer: the watchdog honours this
    /// separately from work in flight.
    WaitingUser,
    Done,
    Cancelled,
}

impl CommitmentStatus {
    /// Whether the obligation still exists (the watchdog's and a sidepane's
    /// "open" set).
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress | Self::WaitingUser)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "inProgress",
            Self::WaitingUser => "waitingUser",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    /// Read a status a caller wrote (`pending`, `in_progress`, `in-progress`,
    /// `waitingUser`, …). `None` when it is not one of the five.
    pub fn parse(text: &str) -> Option<Self> {
        let normalized: String = text
            .trim()
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .flat_map(char::to_lowercase)
            .collect();
        match normalized.as_str() {
            "pending" | "open" => Some(Self::Pending),
            "inprogress" | "working" => Some(Self::InProgress),
            "waitinguser" | "waiting" | "blocked" => Some(Self::WaitingUser),
            "done" | "completed" => Some(Self::Done),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// How a closed commitment was resolved. The three words every reader of the
/// ledger can rely on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommitmentResolution {
    /// The promised thing was done.
    Done,
    /// It will not be done, and that is the answer.
    Cancelled,
    /// Another object now carries it (an automation, a thread, a task).
    Superseded,
}

impl CommitmentResolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "done" | "completed" | "resolved" => Some(Self::Done),
            "cancelled" | "canceled" | "dropped" => Some(Self::Cancelled),
            "superseded" | "handed_off" | "handed-off" | "handedoff" => Some(Self::Superseded),
            _ => None,
        }
    }

    /// The status a close leaves the row in.
    pub fn status(self) -> CommitmentStatus {
        match self {
            Self::Done => CommitmentStatus::Done,
            Self::Cancelled | Self::Superseded => CommitmentStatus::Cancelled,
        }
    }
}

/// A typed pointer to the object an obligation belongs to, when one exists.
/// The engine reads these (the watchdog checks a referenced chat for live
/// work); no reader has to parse them out of prose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CommitmentRef {
    /// A thread of the bot's ([`crate::bot_thread::BotThread`]).
    #[serde(rename_all = "camelCase")]
    Thread {
        thread_id: String,
        /// The thread's chat, when the caller knows it: what the watchdog reads
        /// for live work without a second lookup.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_id: Option<String>,
    },
    /// One of the bot's automations ([`crate::automation::Automation`]).
    #[serde(rename_all = "camelCase")]
    Automation { automation_id: String },
    /// A delegated task ([`crate::delegation::DelegatedTask`]).
    #[serde(rename_all = "camelCase")]
    Task {
        task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_id: Option<String>,
    },
    /// A conversation (a person's, or the bot's own).
    #[serde(rename_all = "camelCase")]
    Chat { chat_id: String },
    /// One turn of a conversation.
    #[serde(rename_all = "camelCase")]
    Turn { chat_id: String, turn_id: String },
    /// One message in a conversation.
    #[serde(rename_all = "camelCase")]
    Message {
        chat_id: String,
        message_id: String,
    },
    /// Something outside Crosspond (a pull request, an inbox thread): a
    /// reference the engine stores and does not open.
    #[serde(rename_all = "camelCase")]
    External {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        reference: String,
    },
}

impl CommitmentRef {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Thread { .. } => "thread",
            Self::Automation { .. } => "automation",
            Self::Task { .. } => "task",
            Self::Chat { .. } => "chat",
            Self::Turn { .. } => "turn",
            Self::Message { .. } => "message",
            Self::External { .. } => "external",
        }
    }

    /// The id the reference names (a thread's, an automation's, a turn's …).
    pub fn reference(&self) -> &str {
        match self {
            Self::Thread { thread_id, .. } => thread_id,
            Self::Automation { automation_id } => automation_id,
            Self::Task { task_id, .. } => task_id,
            Self::Chat { chat_id } => chat_id,
            Self::Turn { turn_id, .. } => turn_id,
            Self::Message { message_id, .. } => message_id,
            Self::External { reference, .. } => reference,
        }
    }

    /// The chat this reference lives in, when it has one: what the watchdog
    /// reads for live owner activity.
    pub fn chat_id(&self) -> Option<&str> {
        match self {
            Self::Thread { chat_id, .. } | Self::Task { chat_id, .. } => chat_id.as_deref(),
            Self::Turn { chat_id, .. }
            | Self::Message { chat_id, .. }
            | Self::Chat { chat_id } => Some(chat_id),
            Self::Automation { .. } | Self::External { .. } => None,
        }
    }

    /// The reference in one phrase (`thread thr_1`, `automation morning report`).
    pub fn summary(&self) -> String {
        match self {
            Self::External {
                source: Some(source),
                reference,
            } => format!("{source} {reference}"),
            _ => format!("{} {}", self.kind(), self.reference()),
        }
    }
}

/// What the watchdog has done about this obligation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitmentWake {
    /// How many `[owed]` turns this obligation has raised.
    #[serde(default)]
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wake_at: Option<DateTime<Utc>>,
    /// The turn the last wake queued: while it is still on the durable queue
    /// (or its chat is working) the watchdog does not queue another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wake_turn_id: Option<String>,
}

/// How (and when) a commitment was closed — the audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitmentClosing {
    pub resolution: CommitmentResolution,
    /// Why, in the closer's words, when it said any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: DateTime<Utc>,
}

/// The ledger row: one obligation, owed by one bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commitment {
    pub id: String,
    /// The bot that owes it: only that bot (and the app) may change it.
    pub bot_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub status: CommitmentStatus,
    /// The conversation it was raised from, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_chat_id: Option<String>,
    /// The thread it was raised in, when that was not a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_thread_id: Option<String>,
    /// When the watchdog should look at it next. Advanced by each wake, so an
    /// unattended obligation is re-raised on a bounded cadence rather than on
    /// every tick.
    pub check_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<CommitmentRef>,
    /// Set once `status` is closed (`done`/`cancelled`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing: Option<CommitmentClosing>,
    #[serde(default)]
    pub wake: CommitmentWake,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Commitment {
    pub fn is_open(&self) -> bool {
        self.status.is_open()
    }

    /// Due for a look: still owed, and its check time has come.
    pub fn is_due(&self, now: DateTime<Utc>) -> bool {
        self.is_open() && self.check_at <= now
    }

    /// The chats whose live work counts as somebody already closing this: the
    /// bot's own conversation (read by the caller), the chat it was raised
    /// from, and every reference that names one.
    pub fn chat_ids(&self) -> Vec<&str> {
        let mut chats = Vec::new();
        if let Some(chat) = self.source_chat_id.as_deref() {
            chats.push(chat);
        }
        for reference in &self.refs {
            if let Some(chat) = reference.chat_id()
                && !chats.contains(&chat)
            {
                chats.push(chat);
            }
        }
        chats
    }

    /// The obligation in one line (`pending · send the report · owed until …`).
    pub fn summary(&self) -> String {
        format!("{} · {}", self.status.as_str(), self.title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn row() -> Commitment {
        let at = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        Commitment {
            id: "commitment-1".into(),
            bot_id: "ada".into(),
            title: "send the report".into(),
            description: "the weekly numbers".into(),
            status: CommitmentStatus::Pending,
            source_chat_id: Some("ada-chat".into()),
            source_thread_id: None,
            check_at: at,
            refs: vec![CommitmentRef::Thread {
                thread_id: "thr_1".into(),
                chat_id: Some("child-chat".into()),
            }],
            closing: None,
            wake: CommitmentWake::default(),
            created_at: at,
            updated_at: at,
        }
    }

    #[test]
    fn statuses_are_five_and_waiting_on_a_person_is_its_own() {
        assert!(CommitmentStatus::Pending.is_open());
        assert!(CommitmentStatus::InProgress.is_open());
        assert!(CommitmentStatus::WaitingUser.is_open());
        assert!(!CommitmentStatus::Done.is_open());
        assert!(!CommitmentStatus::Cancelled.is_open());
        // The wire names are the words a reader sees.
        assert_eq!(
            serde_json::to_value(CommitmentStatus::WaitingUser).unwrap(),
            serde_json::json!("waitingUser")
        );
        for status in [
            CommitmentStatus::Pending,
            CommitmentStatus::InProgress,
            CommitmentStatus::WaitingUser,
            CommitmentStatus::Done,
            CommitmentStatus::Cancelled,
        ] {
            assert_eq!(CommitmentStatus::parse(status.as_str()), Some(status));
            let wire = serde_json::to_value(status).unwrap();
            assert_eq!(CommitmentStatus::parse(wire.as_str().unwrap()), Some(status));
        }
        assert_eq!(CommitmentStatus::parse("in_progress"), Some(CommitmentStatus::InProgress));
        assert_eq!(CommitmentStatus::parse("napping"), None);
    }

    #[test]
    fn a_resolution_says_how_a_close_leaves_the_row() {
        assert_eq!(
            CommitmentResolution::Done.status(),
            CommitmentStatus::Done
        );
        assert_eq!(
            CommitmentResolution::Superseded.status(),
            CommitmentStatus::Cancelled
        );
        assert_eq!(
            CommitmentResolution::parse("superceded"),
            None,
            "the vocabulary is closed: a typo is refused, not guessed"
        );
        assert_eq!(
            CommitmentResolution::parse("superseded"),
            Some(CommitmentResolution::Superseded)
        );
    }

    #[test]
    fn a_reference_is_typed_data_and_names_its_chat() {
        let wire = serde_json::to_value(CommitmentRef::Thread {
            thread_id: "thr_1".into(),
            chat_id: Some("child".into()),
        })
        .unwrap();
        assert_eq!(
            wire,
            serde_json::json!({ "kind": "thread", "threadId": "thr_1", "chatId": "child" })
        );
        let back: CommitmentRef = serde_json::from_value(wire).unwrap();
        assert_eq!(back.kind(), "thread");
        assert_eq!(back.reference(), "thr_1");
        assert_eq!(back.chat_id(), Some("child"));
        assert_eq!(back.summary(), "thread thr_1");
        let external = CommitmentRef::External {
            source: Some("github".into()),
            reference: "#63".into(),
        };
        assert_eq!(external.chat_id(), None);
        assert_eq!(external.summary(), "github #63");
    }

    #[test]
    fn a_row_is_due_only_while_open_and_past_its_check() {
        let at = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let open = row();
        assert!(open.is_due(at));
        assert!(!open.is_due(at - chrono::Duration::minutes(1)));
        assert_eq!(open.chat_ids(), vec!["ada-chat", "child-chat"]);
        let mut done = row();
        done.status = CommitmentStatus::Done;
        assert!(!done.is_due(at + chrono::Duration::days(1)));
    }

    #[test]
    fn a_ledger_row_round_trips_through_json() {
        let mut row = row();
        row.wake = CommitmentWake {
            count: 2,
            last_wake_at: Some(row.check_at),
            last_wake_turn_id: Some("bot-turn-1".into()),
        };
        row.refs.push(CommitmentRef::Automation {
            automation_id: "automation-1".into(),
        });
        let bytes = serde_json::to_vec(&row).unwrap();
        let back: Commitment = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, row);
        assert_eq!(back.summary(), "pending · send the report");
    }
}
