//! A collaboration thread: one shared transcript, several bot members, and the
//! person — where two bots work on one piece of work instead of writing into
//! each other's own conversations (issue #159).
//!
//! The model is OpenBot's channels, applied to Crosspond's existing pieces: a
//! collaboration is a *chat* (its own transcript, its own row in the thread
//! list, archived when closed), the bots in it keep their own identity, and a
//! turn is addressed to exactly one of them. [`Collaboration`] is the row that
//! says who is in the thread, who hosts it, whose turn it is to speak, and how
//! many bot turns have gone by without the person saying anything.
//!
//! It is device-local, beside `bot-turns.json`: a collaboration's turns are
//! delivered where its chat is hosted, exactly like every other bot turn (ADR
//! 0005, 0008).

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

    /// A member that may be spoken to: invited or joined (a declined one is
    /// not, and the host is never spoken to as a guest).
    pub fn speaks(&self, bot_id: &str) -> bool {
        self.member(bot_id)
            .is_some_and(|member| member.status != MemberStatus::Declined)
    }

    pub fn is_open(&self) -> bool {
        self.status == CollaborationStatus::Open && self.closed_at.is_none()
    }

    /// The bots the thread's turns may address, as `(id, name)`, oldest first.
    pub fn addressable(&self) -> Vec<(String, String)> {
        self.members
            .iter()
            .filter(|member| member.status != MemberStatus::Declined)
            .map(|member| (member.bot_id.clone(), member.name.clone()))
            .collect()
    }
}

/// The etiquette the engine appends to a member's prompt while it works in a
/// collaboration thread: what the thread is, who is in it, and the one rule
/// that makes addressing structural rather than polite.
pub fn prompt(collaboration: &Collaboration, bot_id: &str) -> String {
    let host = collaboration
        .members
        .iter()
        .find(|member| member.bot_id == collaboration.host_bot_id)
        .map(|member| member.name.as_str())
        .unwrap_or(collaboration.host_bot_id.as_str());
    let mut others: Vec<String> = collaboration
        .members
        .iter()
        .filter(|member| member.bot_id != bot_id)
        .map(|member| {
            let mut line = format!("- {} (`{}`)", member.name, member.bot_id);
            if member.status == MemberStatus::Declined {
                line.push_str(" — declined this thread");
            }
            line
        })
        .collect();
    others.sort();
    let others = if others.is_empty() {
        "- nobody else yet".to_string()
    } else {
        others.join("\n")
    };
    let is_host = collaboration.host_bot_id == bot_id;
    format!(
        "## Collaboration thread\n\n\
         You are working in a collaboration thread called \"{title}\", a shared \
         conversation with other bots and the person. The thread is not anyone's \
         own conversation: what you say here stays here, nothing is copied into \
         your conversation, and the others read it as it is written.\n\n\
         Host: {host}{yours}\n\
         Members:\n{others}\n\n\
         How a turn works here:\n\
         - A turn is addressed to exactly one bot. You run with your own identity \
         (your memory, skills and model) even though the chat is shared.\n\
         - What you say is your turn's own final message, exactly as in any other \
         chat: write the report, the finding or the answer as normal output and stop \
         there. A closing line announcing what you did is one more bubble the person \
         reads, so leave it out.\n\
         - To hand the work to another member, call `collaboration_say` and name that \
         member. The call is the hand-off, not the message: pass `text` only for a \
         short note the member must read as addressed words, and normally leave it \
         out — it reads what you said above, in this thread. Only a named addressee \
         wakes a bot, so nothing here turns into a bot-to-bot storm.\n\
         - A turn that carries the label and no words under it is a hand-off: that \
         member addressed you and its own words are the message just before it. Take \
         the turn, do the work, and answer in your own final message.\n\
         - An invitation arrives as `[invitation from …]`. Take your turn when you \
         are woken; the first turn you take joins you to the thread. If you will not \
         join, call `collaboration_decline` — the host is told as a turn, never by \
         silence.\n\
         - The person can read and write here. A message they send without naming \
         anyone is for the host.\n\
         - Closing the thread is the host's: say how it ended here first, then call \
         `collaboration_close` with the reason. {closing}\n\
         - After {budget} bot turns in a row without the person, the thread pauses and \
         the host is told: do not try to keep it going.\n\n\
         Work with several bots, or with the person following along, happens here: \
         this thread is the shared surface for what genuinely involves more than \
         one bot — shared context, coordination, a discussion they read as it \
         happens — and what is said here is read by all of them. Handing a job to \
         one bot is not this: that bot does it in a chat of its own, and the \
         delegating bot reaches it with `message_bot` (`chat`), which is where the \
         answer comes back. A person naming a bot in a chat is neither: that is a \
         mention, and the bot answers it in that chat.\n",
        title = collaboration.title,
        host = host,
        yours = if is_host { " (you)" } else { "" },
        others = others,
        budget = collaboration.turn_budget,
        closing = match collaboration.outcome_mode {
            OutcomeMode::Input => {
                "Closing wakes your own conversation with the thread's last words and how it \
                 ended, so the report to the person happens where they are reading — they do \
                 not watch this thread."
            }
            OutcomeMode::Passthrough => {
                "This thread's outcome is the person-facing answer: closing publishes your last \
                 words to them in your own conversation as they are, and no further turn of \
                 yours runs there. Say what it settled here, and stop — do not plan a second \
                 telling."
            }
        },
    )
}

/// The label a declined invitation reaches the host as, naming the bot.
pub fn decline_body(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        "no reason given".to_string()
    } else {
        reason.to_string()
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
    fn a_prompt_names_the_host_the_members_and_the_budget() {
        let text = prompt(&thread(), "bo");
        assert!(text.contains("Fix the pond parser"), "{text}");
        assert!(text.contains("Host: Ada"), "{text}");
        assert!(text.contains("`ada`"), "{text}");
        assert!(text.contains("collaboration_say"), "{text}");
        assert!(text.contains("collaboration_decline"), "{text}");
        assert!(text.contains(&DEFAULT_TURN_BUDGET.to_string()), "{text}");
        // The host reads itself named as host; a guest does not.
        assert!(!prompt(&thread(), "bo").contains("Host: Ada (you)"));
        assert!(prompt(&thread(), "ada").contains("Host: Ada (you)"));
    }

    /// Issue #254: the turn's final text is what the thread reads, and the
    /// addressing tool is the hand-off — the prompt has to say it, or a bot
    /// keeps writing its report twice (once with the tool, once as a closing
    /// line) exactly as a live collaboration showed.
    #[test]
    fn a_prompt_says_the_final_message_is_the_utterance_and_the_call_is_the_hand_off() {
        let text = prompt(&thread(), "bo");
        assert!(
            text.contains("your turn's own final message"),
            "the prompt names the utterance: {text}"
        );
        assert!(
            text.contains("closing line") && text.contains("leave it out"),
            "the prompt says not to narrate the close: {text}"
        );
        // `text` is the optional addressed note, never the report.
        assert!(
            text.contains("pass `text` only for a short note"),
            "the prompt makes `text` the exception: {text}"
        );
        // A turn whose label carries no words is a hand-off the member reads
        // from the sender's own message above it.
        assert!(
            text.contains("no words under it is a hand-off"),
            "the prompt explains an empty addressed turn: {text}"
        );
        assert!(!text.contains("Write your words with the tool"), "{text}");
    }

    /// Issue #273: a question the person is involved in is not mail, so the
    /// Issue #470: a collaboration thread is the surface for several bots and
    /// the person, not the transport for one bot's job; that bot works in a chat
    /// of its own, reached with `message_bot`.
    #[test]
    fn a_prompt_keeps_the_thread_for_several_bots_not_one_job() {
        let text = prompt(&thread(), "bo");
        assert!(
            text.contains("shared surface for what genuinely involves more than"),
            "the prompt says what the thread is for: {text}"
        );
        assert!(
            text.contains("Handing a job to one bot is not this"),
            "a one-bot job is not this: {text}"
        );
        assert!(
            text.contains("`message_bot` (`chat`)"),
            "the delegating bot reaches the chat with message_bot: {text}"
        );
        assert!(
            !text.contains("collaboration thread is the default"),
            "the thread is no longer the default transport: {text}"
        );
    }

    #[test]
    fn a_declined_member_is_not_addressable() {
        let mut thread = thread();
        thread.members[1].status = MemberStatus::Declined;
        assert_eq!(thread.addressable().len(), 1);
        assert!(!thread.speaks("bo"));
        assert!(thread.speaks("ada"));
        let text = prompt(&thread, "ada");
        assert!(text.contains("declined this thread"), "{text}");
    }

    #[test]
    fn a_row_round_trips_with_its_optional_fields_absent() {
        let mut thread = thread();
        thread.speaker_bot_id = None;
        thread.closed_at = None;
        let json = serde_json::to_value(&thread).unwrap();
        assert!(json.get("speakerBotId").is_none(), "{json}");
        assert!(json.get("closedAt").is_none(), "{json}");
        // A row written before the budget existed reads with the default.
        let mut older = json.clone();
        older.as_object_mut().unwrap().remove("turnBudget");
        let read: Collaboration = serde_json::from_value(older).unwrap();
        assert_eq!(read.turn_budget, DEFAULT_TURN_BUDGET);
        assert_eq!(read, thread);
    }

    /// Issue #303: the outcome's role is the host's declaration, so a row from
    /// before the mode existed reads as `input` — the behaviour it was written
    /// under — and a mode the caller names is read in the tool's spelling.
    #[test]
    fn an_outcome_mode_defaults_to_input_and_round_trips_by_name() {
        let mut thread = thread();
        let mut older = serde_json::to_value(&thread).unwrap();
        older.as_object_mut().unwrap().remove("outcomeMode");
        let read: Collaboration = serde_json::from_value(older).unwrap();
        assert_eq!(read.outcome_mode, OutcomeMode::Input);
        thread.outcome_mode = OutcomeMode::Passthrough;
        let json = serde_json::to_value(&thread).unwrap();
        assert_eq!(json["outcomeMode"], "passthrough");
        assert_eq!(
            serde_json::from_value::<Collaboration>(json).unwrap().outcome_mode,
            OutcomeMode::Passthrough
        );
        assert_eq!(OutcomeMode::parse(" Passthrough "), Some(OutcomeMode::Passthrough));
        assert_eq!(OutcomeMode::parse("input"), Some(OutcomeMode::Input));
        assert_eq!(OutcomeMode::parse("relay"), None);
        assert_eq!(OutcomeMode::default(), OutcomeMode::Input);
    }

    /// The closing rule tells the host what its own close does: with a
    /// passthrough outcome there is no report to write afterwards (issue #303),
    /// and an input one still wakes the host conversation.
    #[test]
    fn a_prompt_says_what_closing_does_in_this_thread() {
        let input = prompt(&thread(), "ada");
        assert!(input.contains("Closing wakes your own conversation"), "{input}");
        let mut passthrough = thread();
        passthrough.outcome_mode = OutcomeMode::Passthrough;
        let text = prompt(&passthrough, "ada");
        assert!(text.contains("This thread's outcome is the person-facing answer"), "{text}");
        assert!(text.contains("no further turn of"), "{text}");
        assert!(!text.contains("Closing wakes your own conversation"), "{text}");
    }
}
