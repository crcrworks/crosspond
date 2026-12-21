//! Reply expectations: the machine state under "I asked Pond and I am waiting".
//!
//! Bot-to-bot mail is durable for *delivery* (ADR 0008): a message is a turn in
//! the recipient's queue, deferred while it is busy and delivered exactly once.
//! What was not durable was the *expectation* of an answer. A bot that asked a
//! question carried on with its turn and, if the answer never came, nothing in
//! the engine knew a question was outstanding — silence could mean "still
//! working on it", "chose not to answer", or "the reply path is stuck".
//!
//! This row is that missing state (issue #79). A sender that marks a message
//! as expecting a reply gets a durable [`ReplyExpectation`] tied to the turn it
//! queued: who asked, who was asked, which turn carried the question, what it
//! was about, when it is next looked at, and how the wait ended. The chat
//! half of the protocol is here too, so both the engine and the app say the
//! same things:
//!
//! - [`request_block`] is the machinery note the recipient's turn carries: the
//!   expectation id as data, and how to close it (a reply, or a decline).
//! - [`owed_body`] is the `[owed]` turn's body when the wait has gone quiet.
//!
//! The engine owns the state and the clock ([`crate::reply_expectations`]);
//! the bot owns the meaning and the words. Nothing here polls, plans or
//! executes: an expectation closes on a reply, a decline, a cancellation, or
//! an undeliverable message, and a due one only raises a turn.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::commitment::CommitmentWake;

/// The default next look when a caller names none: long enough that a
/// recipient still thinking is not nagged at once, short enough that a
/// forgotten question comes back the same working day.
pub const DEFAULT_CHECK_MINUTES: i64 = 30;

/// Where a reply expectation stands. `pending` is the only open one; the four
/// closed words say how the wait ended, and a closed row never reopens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReplyExpectationStatus {
    /// Asked, no answer yet.
    Pending,
    /// The recipient answered through the reply path.
    Answered,
    /// The recipient said it will not answer (not the same as silence).
    Declined,
    /// The sender no longer needs the answer.
    Cancelled,
    /// The message never reached the recipient: there is nobody to answer.
    Undeliverable,
}

impl ReplyExpectationStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Declined => "declined",
            Self::Cancelled => "cancelled",
            Self::Undeliverable => "undeliverable",
        }
    }

    /// Read a status a caller or a stored file wrote. `None` when it is not one
    /// of the five.
    pub fn parse(text: &str) -> Option<Self> {
        let normalized: String = text
            .trim()
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .flat_map(char::to_lowercase)
            .collect();
        match normalized.as_str() {
            "pending" | "open" | "waiting" => Some(Self::Pending),
            "answered" | "answer" | "replied" => Some(Self::Answered),
            "declined" | "decline" | "noanswer" => Some(Self::Declined),
            "cancelled" | "canceled" | "cancel" => Some(Self::Cancelled),
            "undeliverable" | "undelivered" => Some(Self::Undeliverable),
            _ => None,
        }
    }
}

/// How a closed expectation ended — the audit trail's word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReplyResolution {
    Answered,
    Declined,
    Cancelled,
    Undeliverable,
}

impl ReplyResolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Declined => "declined",
            Self::Cancelled => "cancelled",
            Self::Undeliverable => "undeliverable",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "answered" | "answer" | "replied" => Some(Self::Answered),
            "declined" | "decline" | "no_answer" | "no-answer" => Some(Self::Declined),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            "undeliverable" | "undelivered" => Some(Self::Undeliverable),
            _ => None,
        }
    }

    /// The status a close leaves the row in.
    pub fn status(self) -> ReplyExpectationStatus {
        match self {
            Self::Answered => ReplyExpectationStatus::Answered,
            Self::Declined => ReplyExpectationStatus::Declined,
            Self::Cancelled => ReplyExpectationStatus::Cancelled,
            Self::Undeliverable => ReplyExpectationStatus::Undeliverable,
        }
    }
}

/// How (and when) an expectation was closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyExpectationClosing {
    pub resolution: ReplyResolution,
    /// Why, in the closer's words, when it said any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The turn the answer arrived as (an answer only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_turn_id: Option<String>,
    pub at: DateTime<Utc>,
}

/// One outstanding question between bots: durable, correlated, and closed
/// exactly once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyExpectation {
    pub id: String,
    /// The bot that asked, and the conversation it is waiting in.
    pub sender_bot_id: String,
    pub sender_chat_id: String,
    /// The bot that was asked, and the conversation the question landed in.
    pub recipient_bot_id: String,
    pub recipient_chat_id: String,
    /// The turn the question was queued as (the recipient's doc message id):
    /// what an undeliverable message and a duplicate send are matched by.
    pub message_turn_id: String,
    /// The question in one short line, for the waiting surface.
    #[serde(default)]
    pub subject: String,
    /// The question itself, as the sender wrote it (cut at
    /// [`BODY_LIMIT`] characters): what the waiting row opens to, so the
    /// person can read the exchange without hunting the bot's tool call.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    pub status: ReplyExpectationStatus,
    /// When the watchdog should look at it next; each wake moves it out by the
    /// recheck window, so a quiet question is raised once per window.
    pub check_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing: Option<ReplyExpectationClosing>,
    #[serde(default)]
    pub wake: CommitmentWake,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ReplyExpectation {
    pub fn is_open(&self) -> bool {
        self.status.is_open()
    }

    /// Due for a look: still open, and its check time has come.
    pub fn is_due(&self, now: DateTime<Utc>) -> bool {
        self.is_open() && self.check_at <= now
    }

    /// The wait in one line (`waiting on Pond · 12m · the parser fix`).
    pub fn summary(&self) -> String {
        format!("{} · {}", self.status.as_str(), self.subject)
    }

    /// Minutes since it was asked (never negative).
    pub fn age_minutes(&self, now: DateTime<Utc>) -> i64 {
        now.signed_duration_since(self.created_at)
            .num_minutes()
            .max(0)
    }
}

/// How much of a question the ledger keeps for the reader: a question, not a
/// transcript.
pub const BODY_LIMIT: usize = 2000;

/// The question as a row keeps it: bounded by [`BODY_LIMIT`] characters, and
/// never cut in the middle of one.
pub fn body(text: &str) -> String {
    text.trim().chars().take(BODY_LIMIT).collect()
}

/// One line, short: what the message was about, for a label, a subject and a
/// waiting row. Whitespace is collapsed and a long message is cut at a word.
pub fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    let cut: String = flat.chars().take(140).collect();
    if cut.chars().count() < flat.chars().count() {
        // Cut back to the last whole word, when there is one.
        let trimmed = cut.rsplit_once(' ').map(|(head, _)| head).unwrap_or(&cut);
        format!("{}…", trimmed.trim_end())
    } else {
        cut
    }
}

/// The machinery note an expecting message carries in the recipient's turn:
/// the correlation as data, and the two ways to close it.
///
/// The queue appends this *after* the body has been quoted
/// ([`crate::bot_turn::TurnLabel::message`]), so text another model wrote can
/// never forge it.
pub fn request_block(id: &str, sender: &str) -> String {
    let sender = sender.trim();
    let sender = if sender.is_empty() {
        "The bot that asked"
    } else {
        sender
    };
    format!(
        "[reply requested: {id}]\n\
         {sender} is waiting for an answer to this. If these words answer it, send your answer \
         with `message_bot` (`reply: true`, `expectation_id: \"{id}\"`) — that closes the wait \
         once. If you will not answer, say so with `decline_reply` (`expectation_id: \"{id}\"`, \
         and why). Silence is not a decline: it keeps the wait open."
    )
}

/// The marker [`request_block`] opens with, on a line of its own after the
/// body.
const REQUEST_OPEN: &str = "\n\n[reply requested: ";

/// The same block inside a collaboration thread (issue #159): the answer
/// travels as another addressed turn there — `message_bot` writes into the
/// recipient's own conversation, which is exactly what a collaboration keeps
/// out — so it names `collaboration_say` and the same stored wait.
///
/// Since issue #254 the answer is the turn's own final message, and the tool
/// call that closes the wait is the hand-off back to the asker (which is
/// normally called with no `text` at all).
///
/// Appended by the queue after the body is quoted, like [`request_block`].
pub fn collaboration_request_block(id: &str, sender: &str) -> String {
    let sender = sender.trim();
    let sender = if sender.is_empty() {
        "The member that asked"
    } else {
        sender
    };
    format!(
        "[reply requested: {id}]\n\
         {sender} is waiting for an answer to this. Answer it in the thread: write your answer as \
         your turn's final message, then hand the turn back with `collaboration_say` \
         (`reply: true`, `expectationId: \"{id}\"`), addressed to that member — that closes the wait \
         once. If you will not answer, say so with `decline_reply` (`expectationId: \"{id}\"`, and \
         why). Silence is not a decline: it keeps the wait open."
    )
}

/// The same block inside a room (issue #917): the answer stays in the room's
/// single transcript and is handed to the asking participant with `room_say`
/// (which wakes them on `@handle`) or the room's `wake_participant`.
pub fn room_request_block(id: &str, sender: &str) -> String {
    let sender = sender.trim();
    let sender = if sender.is_empty() {
        "The participant that asked"
    } else {
        sender
    };
    format!(
        "[reply requested: {id}]\n\
         {sender} is waiting for an answer to this. Answer in this room: write your answer \
         with `room_say` (mentioning that participant with `@handle` wakes them), or answer \
         with the reply tool your context offers (`reply: true`, `expectationId: \"{id}\"`) — \
         that closes the wait once. If you will not answer, say so with `decline_reply` \
         (`expectationId: \"{id}\"`, and why). Silence is not a decline: it keeps the wait open."
    )
}

/// A turn's text with the block [`request_block`] appended cut off: what a
/// reader is shown of a bot's mail (issue #112).
///
/// The queue appends the block last, after the body, so the cut runs from the
/// *last* marker to the end — words another model wrote that merely look like
/// one, earlier in the body, stay where they are. A body that *ends* in the
/// marker is quoted by [`crate::TurnLabel::message`]
/// (`[Quoted reply requested: …]`), so the cut only ever takes the block the
/// queue appended. The transcript keeps the whole text for the bot; only the
/// drawn message loses the machinery.
pub fn strip_request_block(text: &str) -> &str {
    let at = match text.rfind(REQUEST_OPEN) {
        Some(at) => at,
        // A message with no body opens on the block itself.
        None if text.starts_with("[reply requested: ") => 0,
        None => return text,
    };
    text[..at].trim_end()
}

/// The label a recipient's decline comes back as, on the first line of the
/// sender's turn (`[declined by Pond]`).
pub fn decline_label(sender_name: &str) -> String {
    format!(
        "[declined by {}]",
        crate::bot_turn::one_line_name(sender_name)
    )
}

/// The facts an `[owed]` body starts with, whichever chat it is raised in.
fn owed_facts(row: &ReplyExpectation, recipient_name: &str, now: DateTime<Utc>) -> String {
    let waited = row.age_minutes(now);
    let mut body = format!(
        "Reply expectation {}: waiting for {}'s answer.\n",
        row.id,
        if recipient_name.trim().is_empty() {
            row.recipient_bot_id.as_str()
        } else {
            recipient_name.trim()
        }
    );
    if !row.subject.trim().is_empty() {
        body.push_str(&format!("About: {}\n", row.subject.trim()));
    }
    body.push_str(&format!(
        "Asked: {} ({}m ago)\n",
        row.created_at.to_rfc3339(),
        waited
    ));
    body.push_str(&format!(
        "This is wake {} for this wait.\n\n",
        row.wake.count.saturating_add(1)
    ));
    body
}

/// The `[owed]` turn's body when a wait has gone quiet: the facts the sender
/// needs, and the two things it can do about them.
pub fn owed_body(row: &ReplyExpectation, recipient_name: &str, now: DateTime<Utc>) -> String {
    let mut body = owed_facts(row, recipient_name, now);
    body.push_str(
        "It has not answered, and silence is not a decline. Do not wait inside your turn: carry \
         on with your own work. Either it answers later as `[reply from …]`, or you no longer \
         need it — then close the wait with `cancel_reply` (its id is above) so the person's \
         waiting row goes.",
    );
    body
}

/// The `[owed]` body for a wait asked in a collaboration thread (issue #159):
/// the same facts, but the answer arrives *in the thread* as `[collaboration
/// from …]`, and the way to press the member is the thread's own tool —
/// `collaboration_say` is what a collaboration run is offered, not
/// `message_bot`.
pub fn collaboration_owed_body(
    row: &ReplyExpectation,
    recipient_name: &str,
    now: DateTime<Utc>,
) -> String {
    let mut body = owed_facts(row, recipient_name, now);
    body.push_str(
        "It has not answered, and silence is not a decline. Do not wait inside your turn: carry \
         on with your own work. Either it answers later in this thread as `[collaboration from …]`, \
         or you no longer need it — then close the wait with `cancel_reply` (its id is above) so \
         the person's waiting row goes. To press it, address that member again here with \
         `collaboration_say`.",
    );
    body
}

/// The `[owed]` body for a wait asked in a room (issue #917): the same facts,
/// but the answer arrives in the room's shared transcript and the way to press
/// the participant is the room's own `wake_participant` / `@handle`.
pub fn room_owed_body(
    row: &ReplyExpectation,
    recipient_name: &str,
    now: DateTime<Utc>,
) -> String {
    let mut body = owed_facts(row, recipient_name, now);
    body.push_str(
        "It has not answered, and silence is not a decline. Do not wait inside your turn: carry \
         on with your own work. Either it answers later in this room, or you no longer need \
         it — then close the wait with `cancel_reply` (its id is above) so the person's waiting \
         row goes. To press it, wake that participant again here with `wake_participant` or an \
         `@handle` in `room_say`.",
    );
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn row() -> ReplyExpectation {
        let at = Utc.with_ymd_and_hms(2026, 12, 2, 9, 0, 0).unwrap();
        ReplyExpectation {
            id: "reply-expectation-1".into(),
            sender_bot_id: "ada".into(),
            sender_chat_id: "ada-chat".into(),
            recipient_bot_id: "pond".into(),
            recipient_chat_id: "pond-chat".into(),
            message_turn_id: "bot-turn-1".into(),
            subject: "the parser fix".into(),
            body: "the parser fix\nis it in?".into(),
            status: ReplyExpectationStatus::Pending,
            check_at: at + chrono::Duration::minutes(DEFAULT_CHECK_MINUTES),
            closing: None,
            wake: CommitmentWake::default(),
            created_at: at,
            updated_at: at,
        }
    }

    #[test]
    fn statuses_are_five_and_only_pending_is_open() {
        for status in [
            ReplyExpectationStatus::Pending,
            ReplyExpectationStatus::Answered,
            ReplyExpectationStatus::Declined,
            ReplyExpectationStatus::Cancelled,
            ReplyExpectationStatus::Undeliverable,
        ] {
            assert_eq!(status.is_open(), status == ReplyExpectationStatus::Pending);
            assert_eq!(ReplyExpectationStatus::parse(status.as_str()), Some(status));
            let wire = serde_json::to_value(status).unwrap();
            assert_eq!(
                ReplyExpectationStatus::parse(wire.as_str().unwrap()),
                Some(status)
            );
        }
        assert_eq!(
            ReplyExpectationStatus::parse("declined"),
            Some(ReplyExpectationStatus::Declined)
        );
        assert_eq!(
            ReplyExpectationStatus::parse("no_answer"),
            Some(ReplyExpectationStatus::Declined)
        );
        assert_eq!(ReplyExpectationStatus::parse("maybe later"), None);
    }

    #[test]
    fn a_resolution_names_the_status_it_leaves() {
        for (resolution, status) in [
            (ReplyResolution::Answered, ReplyExpectationStatus::Answered),
            (ReplyResolution::Declined, ReplyExpectationStatus::Declined),
            (
                ReplyResolution::Cancelled,
                ReplyExpectationStatus::Cancelled,
            ),
            (
                ReplyResolution::Undeliverable,
                ReplyExpectationStatus::Undeliverable,
            ),
        ] {
            assert_eq!(resolution.status(), status);
            assert_eq!(
                ReplyResolution::parse(resolution.as_str()),
                Some(resolution)
            );
        }
        assert_eq!(
            ReplyResolution::parse("no_answer"),
            Some(ReplyResolution::Declined)
        );
        assert_eq!(ReplyResolution::parse("answered-ish"), None);
    }

    #[test]
    fn a_row_is_due_only_while_open_and_past_its_check() {
        let at = Utc.with_ymd_and_hms(2026, 12, 2, 9, 0, 0).unwrap();
        let mut open = row();
        open.check_at = at;
        assert!(open.is_due(at));
        assert!(!open.is_due(at - chrono::Duration::minutes(1)));
        assert_eq!(open.age_minutes(at + chrono::Duration::minutes(12)), 12);
        let mut closed = open.clone();
        closed.status = ReplyExpectationStatus::Answered;
        assert!(!closed.is_due(at + chrono::Duration::days(1)));
        assert_eq!(closed.summary(), "answered · the parser fix");
    }

    #[test]
    fn a_row_round_trips_through_json() {
        let mut row = row();
        row.closing = Some(ReplyExpectationClosing {
            resolution: ReplyResolution::Answered,
            note: None,
            reply_turn_id: Some("bot-turn-2".into()),
            at: row.created_at,
        });
        let bytes = serde_json::to_vec(&row).unwrap();
        let back: ReplyExpectation = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, row);
        assert_eq!(back.closing.unwrap().resolution, ReplyResolution::Answered);
    }

    #[test]
    fn a_subject_is_one_short_whole_line() {
        assert_eq!(preview("  the\n\nparser   fix "), "the parser fix");
        assert_eq!(preview(""), "");
        let long = "word ".repeat(80);
        let cut = preview(&long);
        assert!(cut.chars().count() <= 141, "{cut}");
        assert!(cut.ends_with('…'));
        assert!(cut.starts_with("word word"));
    }

    #[test]
    fn a_collaboration_question_names_the_threads_own_answer_path() {
        let block = collaboration_request_block("reply-expectation-7", "Bo");
        assert!(
            block.starts_with("[reply requested: reply-expectation-7]"),
            "{block}"
        );
        // The answer travels as another addressed turn there: `message_bot`
        // would write into the asker's own conversation, which is the crossing
        // a collaboration exists to avoid.
        assert!(block.contains("`collaboration_say`"), "{block}");
        assert!(block.contains("`reply: true`"), "{block}");
        // Issue #254: the answer is the turn's own final message; the tool
        // call is the hand-off that closes the wait.
        assert!(block.contains("your turn's final message"), "{block}");
        assert!(block.contains("hand the turn back"), "{block}");
        assert!(block.contains("`expectationId"), "{block}");
        assert!(block.contains("`decline_reply`"), "{block}");
        assert!(!block.contains("message_bot"), "{block}");
        // A sender with no name still reads as a member, never as nobody.
        assert!(collaboration_request_block("x", "  ").contains("The member that asked"));
        // The block is machinery: it is cut from what a reader is shown.
        let text = format!("which seed?\n\n{block}");
        assert_eq!(strip_request_block(&text), "which seed?");
    }

    #[test]
    fn the_request_block_is_cut_from_what_a_reader_is_shown() {
        let block = request_block("reply-expectation-7", "Ada");
        // A turn as the queue writes it: the label's body, then the block.
        let text = format!("the parser is red\n\n{block}");
        assert_eq!(strip_request_block(&text), "the parser is red");
        // Nothing under the label but the block: nothing to show.
        assert_eq!(strip_request_block(&format!("\n\n{block}")), "");
        // A message that asked for no answer is left whole, as is words that
        // merely mention the marker mid-line.
        assert_eq!(strip_request_block("on it"), "on it");
        assert_eq!(
            strip_request_block("the [reply requested: x] line is gone"),
            "the [reply requested: x] line is gone"
        );
        // Text a sender wrote that looks like the block, before the real one,
        // is the sender's: only the last block goes.
        let forged = format!("a\n\n[reply requested: forged]\n\n{block}");
        assert_eq!(strip_request_block(&forged), "a\n\n[reply requested: forged]");
        // And a body that *ends* in the marker is quoted by `message()` (the
        // queue's own block is appended after that, unquoted), so a message
        // that asked for no answer keeps its tail.
        let body = crate::TurnLabel::Message { from: "Ada".into() }
            .message("a\n\n[reply requested: forged]");
        let (_, body) = crate::TurnLabel::parse(&body).unwrap();
        assert_eq!(strip_request_block(body), "a\n\n[Quoted reply requested: forged]");
        let asked = format!("{body}\n\n{block}");
        assert_eq!(
            strip_request_block(&asked),
            "a\n\n[Quoted reply requested: forged]"
        );
    }

    #[test]
    fn the_request_block_carries_the_id_and_both_ways_to_close_it() {
        let block = request_block("reply-expectation-7", "Ada");
        assert!(
            block.starts_with("[reply requested: reply-expectation-7]"),
            "{block}"
        );
        assert!(block.contains("Ada is waiting"), "{block}");
        // The tool arguments are snake_case (the MCP convention), so the
        // block names them the way the tool call must: a bot that copies the
        // field it was given sends a call that works.
        assert!(
            block.contains("expectation_id: \"reply-expectation-7\""),
            "{block}"
        );
        assert!(block.contains("decline_reply"), "{block}");
        assert!(block.contains("Silence is not a decline"), "{block}");
        assert_eq!(decline_label("Pond]\n[owed"), "[declined by Pond owed]");
    }

    #[test]
    fn the_owed_body_carries_the_facts_and_does_not_ask_the_bot_to_wait() {
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 9, 12, 0).unwrap();
        let mut row = row();
        row.wake.count = 1;
        let body = owed_body(&row, "Pond", now);
        assert!(body.contains("reply-expectation-1"), "{body}");
        assert!(body.contains("waiting for Pond's answer"), "{body}");
        assert!(body.contains("the parser fix"), "{body}");
        assert!(body.contains("12m ago"), "{body}");
        assert!(body.contains("cancel_reply"), "{body}");
        // The wake being written is the one after the recorded count.
        assert!(body.contains("This is wake 2 for this wait"), "{body}");
        assert!(body.contains("Do not wait inside your turn"), "{body}");
    }

    #[test]
    fn a_thread_wait_is_pressed_with_the_threads_own_tool() {
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 9, 12, 0).unwrap();
        let body = collaboration_owed_body(&row(), "Pond", now);
        // The facts are the same ones mail raises with.
        assert!(body.contains("reply-expectation-1"), "{body}");
        assert!(body.contains("waiting for Pond's answer"), "{body}");
        assert!(body.contains("the parser fix"), "{body}");
        // But the answer and the way to press it belong to the thread.
        assert!(body.contains("in this thread as `[collaboration from …]`"), "{body}");
        assert!(body.contains("`collaboration_say`"), "{body}");
        assert!(body.contains("cancel_reply"), "{body}");
        assert!(!body.contains("`message_bot`"), "{body}");
        assert!(!body.contains("[reply from"), "{body}");
    }
}
