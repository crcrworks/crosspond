//! Legacy collaboration row shapes (issue #159), kept for one-way migration of
//! pre-rooms `collaborations.json` files and for the old RPC compatibility
//! responses (issue #917, Unit 9). No active engine state uses these rows: a
//! room is an ordinary top-level `Chat` with `Chat.participants` and one shared
//! transcript.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// How many bot turns in a row a collaboration allows without the person
/// saying anything (the circuit breaker of issue #159): past it the thread
/// pauses and the host is told, so two bots cannot talk to each other without
/// bound.
pub const DEFAULT_TURN_BUDGET: u32 = 12;

/// A collaboration thread and its members.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Collaboration {
    pub id: String,
    /// The chat the collaboration speaks in: one shared transcript.
    pub chat_id: String,
    /// The bot that created the thread: it invited the members, integrates the
    /// outcome and may close the thread.
    pub host_bot_id: String,
    /// The host's own conversation, where the circuit breaker tells it the
    /// thread has run long.
    pub host_chat_id: String,
    pub title: String,
    /// What the thread is for, in the host's words (the thread's birth
    /// context).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// The members, the host first, in invitation order.
    pub members: Vec<Member>,
    pub status: CollaborationStatus,
    /// The bot whose turn the chat is about to run. Identity follows the bot,
    /// not the chat (ADR 0036 revises ADR 0008's pinning): the engine reads
    /// this to stamp `ZERON_BOT_ID` for a run in this thread. `None` until the
    /// first turn is addressed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_bot_id: Option<String>,
    /// Bot turns taken since the person last said anything in the thread.
    #[serde(default)]
    pub bot_turns: u32,
    /// The circuit breaker's budget ([`DEFAULT_TURN_BUDGET`], copied in so a
    /// thread's row says what it was held to).
    #[serde(default = "default_budget")]
    pub turn_budget: u32,
    /// The breaker fired: the thread is paused and the host has been told.
    /// While set, no bot turn is queued here.
    #[serde(default)]
    pub paused: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
    /// Who ended the thread: the host bot that closed it. Absent when no bot
    /// did — the person archived or removed the thread's chat (issue #185).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_by: Option<String>,
    /// Why it ended, in the closer's words (or the engine's, for an ending no
    /// bot chose). Carried to the host with the outcome.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub close_reason: String,
    /// The host's own conversation has been handed the outcome (issue #185):
    /// one closing, one report.
    #[serde(default)]
    pub host_told: bool,
    /// What the thread's outcome is *for*, declared by the host when it opened
    /// the thread (issue #303): material it integrates, or the person-facing
    /// answer itself. Only the opener knows which one it is.
    #[serde(default)]
    pub outcome_mode: OutcomeMode,
    /// The thread's last turn ended without handing on: the person stopped it
    /// or the engine settled a turn that went silent (issue #269). It says
    /// which and why, so a thread whose turn died stops reading as running
    /// and the person sees what became of it. Cleared when the thread moves
    /// again — a turn is addressed, a bot speaks, the person writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_failure: Option<TurnFailure>,
}

fn default_budget() -> u32 {
    DEFAULT_TURN_BUDGET
}

/// What a collaboration's outcome is for its host (issue #303). Declared by the
/// host at open time: a guest at close time cannot know what the host meant the
/// work for, and the person reads the outcome either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutcomeMode {
    /// The outcome is material for the host's continuing work: it wakes, reads
    /// it, and tells the person in its own words. The behaviour every thread
    /// had before the mode existed, and the default.
    #[default]
    Input,
    /// The outcome *is* the person-facing answer — a pure delegation, where
    /// the host opened the thread because another bot owns the question. On
    /// close the engine puts the outcome into the host's own conversation as
    /// the host's closing words, attributed to the thread; no host model turn
    /// runs, so the person is not told the same thing twice.
    Passthrough,
}

impl OutcomeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            OutcomeMode::Input => "input",
            OutcomeMode::Passthrough => "passthrough",
        }
    }

    /// Read a mode a model named, in the spelling the tool teaches.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "input" => Some(OutcomeMode::Input),
            "passthrough" => Some(OutcomeMode::Passthrough),
            _ => None,
        }
    }
}

/// How a collaboration's last turn ended without a hand-off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnFailure {
    pub kind: TurnFailureKind,
    /// The bot whose turn it was.
    pub bot_id: String,
    /// Why, in the person's words: what the stop or the settle means.
    pub reason: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnFailureKind {
    /// The person stopped it (`chat.interrupt`): nothing will finish it.
    Stopped,
    /// The engine settled it: no activity past its patience, or the process
    /// that ran it was gone. The thread never hangs in Loading (issue #269).
    Failed,
}

impl TurnFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TurnFailureKind::Stopped => "stopped",
            TurnFailureKind::Failed => "failed",
        }
    }
}

/// One bot in a collaboration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub bot_id: String,
    /// The bot's name when it was invited (an invitation the person reads
    /// still says who was asked, even after a rename).
    pub name: String,
    pub status: MemberStatus,
    pub invited_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_at: Option<DateTime<Utc>>,
}

/// Where a member stands in the thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberStatus {
    /// Asked in; it has not taken a turn yet.
    Invited,
    /// It took a turn: a member for this thread only (invitations are
    /// per-thread, never standing).
    Member,
    /// It said it will not join. The host reads the decline as a turn.
    Declined,
}

impl MemberStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            MemberStatus::Invited => "invited",
            MemberStatus::Member => "member",
            MemberStatus::Declined => "declined",
        }
    }
}

/// Whether a collaboration still takes turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CollaborationStatus {
    Open,
    Closed,
}

impl Collaboration {
    pub fn member(&self, bot_id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.bot_id == bot_id)
    }

    pub fn is_open(&self) -> bool {
        self.status == CollaborationStatus::Open && self.closed_at.is_none()
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread() -> Collaboration {
        let now = Utc::now();
        Collaboration {
            id: "collaboration-1".into(),
            chat_id: "collab-chat".into(),
            host_bot_id: "ada".into(),
            host_chat_id: "ada-chat".into(),
            title: "Fix the pond parser".into(),
            brief: "the fuzz target is red".into(),
            members: vec![
                Member {
                    bot_id: "ada".into(),
                    name: "Ada".into(),
                    status: MemberStatus::Member,
                    invited_at: now,
                    joined_at: Some(now),
                },
                Member {
                    bot_id: "bo".into(),
                    name: "Bo".into(),
                    status: MemberStatus::Invited,
                    invited_at: now,
                    joined_at: None,
                },
            ],
            status: CollaborationStatus::Open,
            speaker_bot_id: None,
            bot_turns: 0,
            turn_budget: DEFAULT_TURN_BUDGET,
            paused: false,
            created_at: now,
            closed_at: None,
            closed_by: None,
            close_reason: String::new(),
            host_told: false,
            outcome_mode: OutcomeMode::Input,
            last_turn_failure: None,
        }
    }

    #[test]
    fn a_row_round_trips_with_its_optional_fields_absent() {
        let row = thread();
        let json = serde_json::to_value(&row).unwrap();
        let back: Collaboration = serde_json::from_value(json).unwrap();
        assert_eq!(back, row);
    }

    #[test]
    fn an_outcome_mode_defaults_to_input_and_round_trips_by_name() {
        let mut passthrough = thread();
        passthrough.outcome_mode = OutcomeMode::Passthrough;
        let json = serde_json::to_string(&passthrough).unwrap();
        assert!(json.contains("\"outcomeMode\":\"passthrough\""), "{json}");
        let back: Collaboration = serde_json::from_str(&json).unwrap();
        assert_eq!(back.outcome_mode, OutcomeMode::Passthrough);
        assert_eq!(OutcomeMode::default(), OutcomeMode::Input);
        assert_eq!(OutcomeMode::parse(" Passthrough "), Some(OutcomeMode::Passthrough));
        assert_eq!(OutcomeMode::parse("bogus"), None);
        assert_eq!(OutcomeMode::Passthrough.as_str(), "passthrough");
        assert_eq!(MemberStatus::Invited.as_str(), "invited");
        assert_eq!(TurnFailureKind::Stopped.as_str(), "stopped");
        assert!(thread().is_open());
    }
}
