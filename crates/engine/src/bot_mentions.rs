//! A mention's way back: the turn a bot is handed when someone names it, and
//! the reply it posts into the conversation that named it.
//!
//! Naming `@ada` in a thread is a request to *that conversation*, not to Ada's
//! own. Ada runs where she always runs (her own conversation, with her identity,
//! her memory and her turn queue); what is different is where her answer goes.
//! This module keeps the one row that says so — `bot-mentions.json`, beside
//! `bot-turns.json` — and a supervisor that closes the loop:
//!
//! - [`MentionBots`](crate::rpc) queues the turn and then writes the row, in the
//!   same call, so there is no window in which the bot could answer before the
//!   engine knows where the answer goes; the row carries the turn's id, which is
//!   also the doc message id of the reply.
//! - [`Supervisor`] watches the mentioned bot's conversation for the turn that
//!   the mention started and, when it ends, writes that turn's words into the
//!   naming chat as an attributed `system` entry: `who is speaking` is recorded
//!   in the entry, not implied by a bubble's shape, so the person can see that
//!   this is Ada answering a message they sent somewhere else.
//!
//! Attribution is structural, not cosmetic: the reply row carries the bot's id
//! and name, the mention row carries the handle that was typed, and the
//! transcript shows both. A reply also lands as the chat's last message, so the
//! conversation moves in the sidebar when an answer arrives — as any message
//! does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::doc_host::DocHost;
use crate::workspace_host::WorkspaceHost;

/// How long the supervisor waits between looks when nothing rouses it (tests
/// shorten it).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub tick: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
        }
    }
}

/// How long a reply waits for its turn to be seen running before the row is
/// taken as gone (the bot's conversation was archived or its turn never
/// started). A reply is never posted from a turn nobody ran.
const STALE_TURN: chrono::Duration = chrono::Duration::hours(24);
/// Rows kept: a replied mention is the naming chat's transcript now, and that
/// is the record.
const KEEP_REPLIED: chrono::Duration = chrono::Duration::days(30);

/// One mention on its way back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionRow {
    /// Also the doc message id of the reply that lands in `mention_chat_id`:
    /// one row, one reply, however often it is posted.
    pub id: String,
    pub bot_id: String,
    /// The bot's name as it was when it was named (what the reply is
    /// attributed to, even if the bot is renamed meanwhile).
    pub bot_name: String,
    /// The subbot whose thread produced the words, when the mention named one
    /// (`@ada:implementer`, ADR 0085). The reply stays the parent bot's, with
    /// the subbot said beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_name: Option<String>,
    /// The handle the person typed, without the `@` (what the reply says it
    /// answers).
    pub handle: String,
    /// The conversation that named the bot: where the reply is posted.
    pub mention_chat_id: String,
    /// The bot's own conversation: the turn that produces the reply, and the
    /// transcript it is read from.
    pub bot_chat_id: String,
    /// The turn row queued for the bot ([`crate::bot_turns::Turn::id`]) — the
    /// message id the run carries in the bot's conversation.
    pub turn_id: String,
    pub created_at: DateTime<Utc>,
    /// When the reply was posted. Written in the same change that writes the
    /// reply, so a restart between the two says "posted" rather than posting
    /// twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted_at: Option<DateTime<Utc>>,
}

impl MentionRow {
    /// Posted already: nothing more to do for it.
    pub fn is_done(&self) -> bool {
        self.posted_at.is_some()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    mentions: Vec<MentionRow>,
}

/// The durable store ([`Supervisor`] drains it, the RPC writes it).
#[derive(Clone)]
pub struct BotMentions {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Timing>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A mention to record: the store supplies its id and timestamp.
#[derive(Debug, Clone)]
pub struct NewMention {
    pub bot_id: String,
    pub bot_name: String,
    pub subbot_id: Option<String>,
    pub subbot_name: Option<String>,
    pub handle: String,
    pub mention_chat_id: String,
    pub bot_chat_id: String,
    pub turn_id: String,
}

impl BotMentions {
    /// Open the store under a profile's store root (`bot-mentions.json`). A
    /// file that cannot be read costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("bot-mentions.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "bot mentions couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
                changed: tokio::sync::watch::channel(0).0,
                timing: Mutex::new(Timing::default()),
            }),
        }
    }

    #[doc(hidden)]
    pub fn set_timing(&self, timing: Timing) {
        *lock(&self.inner.timing) = timing;
        self.inner.changed.send_modify(|n| *n += 1);
    }

    pub fn timing(&self) -> Timing {
        *lock(&self.inner.timing)
    }

    /// Record a mention as its turn is queued: the reply has a place to go from
    /// the moment the bot could answer.
    pub fn record(&self, new: NewMention) -> MentionRow {
        self.record_with_id(format!("mention-{}", crate::new_id()), new)
    }

    /// Record a mention under an id chosen before its thread was written
    /// (ADR 0085): the thread row names it, so a thread a mention started
    /// never also queues a `[result for …]` turn, and the mention supervisor
    /// is the one that writes the subbot's answer back.
    pub fn record_with_id(&self, id: String, new: NewMention) -> MentionRow {
        let row = MentionRow {
            id,
            bot_id: new.bot_id,
            bot_name: new.bot_name,
            subbot_id: new.subbot_id,
            subbot_name: new.subbot_name,
            handle: new.handle,
            mention_chat_id: new.mention_chat_id,
            bot_chat_id: new.bot_chat_id,
            turn_id: new.turn_id,
            created_at: Utc::now(),
            posted_at: None,
        };
        self.update(|state| {
            state.mentions.push(row.clone());
            row
        })
    }

    /// Every row, oldest first.
    fn all(&self) -> Vec<MentionRow> {
        lock(&self.inner.state).mentions.clone()
    }

    /// The mentions still waiting for their reply (a test's view, and the
    /// supervisor's).
    pub fn pending(&self) -> Vec<MentionRow> {
        self.all().into_iter().filter(|row| !row.is_done()).collect()
    }

    /// What one conversation was told, newest last — the rows a strip or an
    /// archive would read.
    pub fn of_chat(&self, chat_id: &str) -> Vec<MentionRow> {
        self.all()
            .into_iter()
            .filter(|row| row.mention_chat_id == chat_id)
            .collect()
    }

    #[doc(hidden)]
    pub fn dump(&self) -> Vec<MentionRow> {
        self.all()
    }

    /// Mark the reply posted, in the same call that wrote it.
    fn mark_posted(&self, id: &str) {
        self.update(|state| {
            if let Some(row) = state.mentions.iter_mut().find(|row| row.id == id) {
                row.posted_at = Some(Utc::now());
            }
        });
    }

    /// Drop a row whose mention can never come back (its naming chat or the
    /// bot's conversation is gone): the turn would answer nobody.
    fn drop_row(&self, id: &str) {
        self.update(|state| state.mentions.retain(|row| row.id != id));
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let out = {
            let mut state = lock(&self.inner.state);
            let out = change(&mut state);
            let cutoff = Utc::now() - KEEP_REPLIED;
            state
                .mentions
                .retain(|row| !row.is_done() || row.posted_at.is_some_and(|at| at > cutoff));
            let written = serde_json::to_vec(&*state)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let tmp = self.inner.path.with_extension("json.tmp");
                    std::fs::write(&tmp, bytes)?;
                    std::fs::rename(&tmp, &self.inner.path)
                });
            if let Err(error) = written {
                tracing::error!(%error, "bot mentions weren't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }
}

/// Drains the replies: one task, for the life of the engine.
#[derive(Clone)]
pub(crate) struct Supervisor {
    pub(crate) mentions: BotMentions,
    pub(crate) doc_host: DocHost,
    pub(crate) workspace: WorkspaceHost,
    pub(crate) sessions: crate::sessions::SessionsEngine,
}

impl Supervisor {
    pub(crate) fn spawn(self) {
        let host = self.doc_host.clone();
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        let mut changed = self.mentions.inner.changed.subscribe();
        loop {
            changed.borrow_and_update();
            self.look().await;
            let tick = tokio::time::sleep(self.mentions.timing().tick);
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return },
                () = tick => {}
            }
        }
    }

    /// Post what has come back: for each waiting row, the bot's own turn on the
    /// mention, once that turn has ended.
    async fn look(&self) {
        let rows = self.mentions.pending();
        if rows.is_empty() {
            return;
        }
        let now = Utc::now();
        let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
        for row in rows {
            // The naming conversation has to be there to write into, and the
            // bot's conversation has to be here to have run the turn.
            let mention_chat = match self.workspace.chat(&row.mention_chat_id) {
                Ok(Some(chat)) => chat,
                Ok(None) | Err(_) => {
                    // A deleted chat is nobody's answer (an archived one still
                    // takes it: the person put the conversation away, not the
                    // request they made in it).
                    if self.workspace.chat_deleted(&row.mention_chat_id) {
                        tracing::info!(mention = %row.id, chat = %row.mention_chat_id,
                            "a bot's mention reply dropped: the conversation is gone");
                        self.mentions.drop_row(&row.id);
                    }
                    continue;
                }
            };
            if mention_chat.device_id != self.doc_host.device_id() {
                // The conversation moved to another device: that engine hosts
                // it now, and this one's row would wait forever.
                tracing::info!(mention = %row.id, chat = %row.mention_chat_id,
                    device = %mention_chat.device_id, "a bot's mention reply dropped: the chat moved");
                self.mentions.drop_row(&row.id);
                continue;
            }
            let bot_chat = match self.workspace.chat(&row.bot_chat_id) {
                Ok(Some(chat)) => chat,
                Ok(None) | Err(_) => continue,
            };
            if bot_chat.device_id != self.doc_host.device_id() {
                self.mentions.drop_row(&row.id);
                continue;
            }
            if sessions.iter().any(|s| {
                s.chat_id == row.bot_chat_id && s.device_id == bot_chat.device_id && busy(s, now)
            }) {
                // Still writing: the reply is not there yet.
                continue;
            }
            // Not busy: did the mention's turn run? Its message id is the
            // turn's, so the transcript is the record.
            let Some(entries) = self
                .doc_host
                .open(&row.bot_chat_id)
                .ok()
                .and_then(|handle| handle.doc().read_entries_shared().ok())
            else {
                continue;
            };
            let Some(at) = entries.iter().position(|entry| entry.id == row.turn_id) else {
                // The turn never reached the bot's conversation (its queue was
                // dropped, or the chat was archived before it went): nothing
                // will answer this mention.
                if now.signed_duration_since(row.created_at) > STALE_TURN {
                    tracing::info!(mention = %row.id, "a bot's mention reply dropped: its turn never ran");
                    self.mentions.drop_row(&row.id);
                }
                continue;
            };
            let Some(reply) = reply_after(&entries, at) else {
                // A turn that answered nothing (stopped, or still settling):
                // the reply will come from the transcript once it is written,
                // and a turn that never answers is dropped by the age rule.
                if now.signed_duration_since(row.created_at) > STALE_TURN {
                    self.mentions.drop_row(&row.id);
                }
                continue;
            };
            self.post(&row, &mention_chat, &reply, now);
        }
    }

    /// Write the bot's words into the conversation that named it, attributed,
    /// and move that conversation as any message does.
    fn post(
        &self,
        row: &MentionRow,
        mention_chat: &zeron_proto::Chat,
        reply: &str,
        now: DateTime<Utc>,
    ) {
        let reply = crate::reply_images::rewrite_result_images(
            &self.doc_host,
            &self.workspace,
            &row.bot_chat_id,
            &row.mention_chat_id,
            reply,
        );
        let entry = reply_entry(row, &reply, now.timestamp_millis(), self.doc_host.device_id());
        let handle = match self.doc_host.open(&row.mention_chat_id) {
            Ok(handle) => handle,
            Err(error) => {
                tracing::warn!(mention = %row.id, chat = %row.mention_chat_id, %error,
                    "a bot's mention reply couldn't be written; it stays queued");
                return;
            }
        };
        // Idempotent by id, the way `write_user_message` is: a row that is
        // still unposted may already be in the transcript from a crash after
        // the write and before the mark.
        let already = handle
            .doc()
            .read_entries_shared()
            .is_ok_and(|entries| entries.iter().any(|entry| entry.id == row.id));
        if !already
            && let Err(error) = handle.doc().push_message(&entry)
        {
            tracing::warn!(mention = %row.id, chat = %row.mention_chat_id, %error,
                "a bot's mention reply couldn't be written; it stays queued");
            return;
        }
        // The sidebar's preview, as a message of the person's would: the chat
        // moves when an answer arrives in it, and its unread count follows the
        // reply row just written (issue #811).
        self.workspace.note_message(&mention_chat.id, &reply);
        crate::unread::note_unread(&self.doc_host, &self.workspace, &mention_chat.id);
        // The mention's thread has now reported: hand its row back to the
        // ordinary result path, but mark this answer as already reported so
        // the thread supervisor does not send the same words again. A later
        // follow-up in the child reopens the thread with `result_turn_id`
        // cleared, and its result comes home the ordinary way (ADR 0085).
        if let Some(threads) = self.doc_host.bot_threads()
            && let Some(thread) = threads.of_child(&row.bot_chat_id)
        {
            threads.update_thread(&thread.thread_id, |thread| {
                if thread.mention_id.as_deref() == Some(row.id.as_str()) {
                    thread.mention_id = None;
                    thread.result_turn_id = Some(row.id.clone());
                }
            });
        }
        // Marked with the write it describes: a crash before this line posts
        // the same entry again (the id check above skips it), never a second.
        self.mentions.mark_posted(&row.id);
    }
}

/// The entry a mentioned bot's reply lands in, in the conversation that named
/// it: a `system` row carrying nothing but a [`zeron_doc::MessagePart::BotReply`]
/// seam, so the attribution is in the message itself (who spoke, which handle
/// was typed) and not in the shape of a bubble.
///
/// A `system` entry because nobody in *this* conversation said these words: the
/// text is the bot's, written in the bot's own conversation, and re-writing it
/// as the person's bubble would make the transcript claim they said it. `id` is
/// the mention row's, and [`Supervisor::post`] checks the transcript for it
/// before writing, so a retried post writes one entry
/// (`SessionDoc::push_message` itself appends unconditionally).
pub fn reply_entry(
    row: &MentionRow,
    reply: &str,
    created_at: i64,
    device_id: &str,
) -> zeron_doc::SessionMessageEntry {
    zeron_doc::SessionMessageEntry {
        answers: None,
        speaker_bot_id: None,
        reply_to: None,
        id: row.id.clone(),
        role: zeron_doc::MessageRole::System,
        parts: vec![zeron_doc::MessagePart::BotReply {
            id: row.id.clone(),
            bot_id: row.bot_id.clone(),
            bot_name: row.bot_name.clone(),
            handle: row.handle.clone(),
            subbot_id: row.subbot_id.clone(),
            subbot_name: row.subbot_name.clone(),
            text: reply.to_owned(),
        }],
        created_at,
        device_id: device_id.to_owned(),
        status: Some(zeron_doc::MessageStatus::Complete),
        continuation_of: None,
        duration_ms: None,
    }
}

/// Whether a session row says its chat is writing right now: a turn in flight,
/// or one parked on a question — the same reading the thread supervisor uses,
/// and a stale row (its device went quiet) says nothing rather than "busy".
fn busy(session: &zeron_proto::Session, now: DateTime<Utc>) -> bool {
    if zeron_proto::view::session_stale(session, now) {
        return false;
    }
    matches!(
        session.activity_status(),
        zeron_proto::SessionStatus::Working | zeron_proto::SessionStatus::AwaitingInput
    )
}

/// The bot's own words for the turn that started at `at`: the assistant text it
/// wrote before anything else was sent to that conversation.
///
/// The walk stops at the next person's row. A transcript is a sequence of turns,
/// and the entries after this one belong to the next turn as soon as another
/// message arrives — reading to the end of the chat would hand this mention the
/// words of a *later* turn, which the person would then see attributed to the
/// bot and to the handle they typed (the supervisor's busy check only covers a
/// run that is live at the moment it looks, so a turn that ended in between
/// would otherwise be taken for this one's answer).
pub fn reply_after(
    entries: &[std::sync::Arc<zeron_doc::SessionMessageEntry>],
    at: usize,
) -> Option<String> {
    use zeron_doc::{MessagePart, MessageRole};
    let mut said = String::new();
    let after = entries[at + 1..]
        .iter()
        .take_while(|entry| entry.role != MessageRole::User);
    for entry in after.filter(|e| e.role == MessageRole::Assistant) {
        let mut text: Vec<&str> = Vec::new();
        for part in &entry.parts {
            match part {
                MessagePart::Text { text: t, .. } => text.push(t),
                // (The words after its last tool call are the reply.)
                MessagePart::Tool { .. } => text.clear(),
                _ => {}
            }
        }
        let text = text.join("\n\n").trim().to_owned();
        if !text.is_empty() {
            said = text;
        }
    }
    if said.trim().is_empty() {
        None
    } else {
        Some(said)
    }
}

/// The turn ids a store's rows are waiting on, by mention id (a test's view).
#[doc(hidden)]
pub fn awaiting(rows: &[MentionRow]) -> HashMap<String, String> {
    rows.iter()
        .filter(|row| !row.is_done())
        .map(|row| (row.id.clone(), row.turn_id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reply_row_is_a_system_entry_carrying_who_spoke() {
        let row = MentionRow {
            id: "mention-1".into(),
            bot_id: "ada".into(),
            bot_name: "Ada".into(),
            subbot_id: None,
            subbot_name: None,
            handle: "ada".into(),
            mention_chat_id: "thread".into(),
            bot_chat_id: "ada-chat".into(),
            turn_id: "bot-turn-1".into(),
            created_at: Utc::now(),
            posted_at: None,
        };
        let entry = reply_entry(&row, "the parser is fixed", 1_700_000_000_000, "here");
        assert_eq!(entry.id, "mention-1");
        // Nobody in the naming conversation said it: a system entry, not the
        // person's row.
        assert_eq!(entry.role, zeron_doc::MessageRole::System);
        assert_eq!(entry.created_at, 1_700_000_000_000);
        // Stamped with the device that wrote it, like every other row.
        assert_eq!(entry.device_id, "here");
        match &entry.parts[..] {
            [zeron_doc::MessagePart::BotReply {
                bot_id,
                bot_name,
                handle,
                text,
                ..
            }] => {
                assert_eq!(bot_id, "ada");
                assert_eq!(bot_name, "Ada");
                assert_eq!(handle, "ada");
                assert_eq!(text, "the parser is fixed");
            }
            other => panic!("one botReply part: {other:?}"),
        }
    }

    fn new_mention() -> NewMention {
        NewMention {
            bot_id: "ada".into(),
            bot_name: "Ada".into(),
            subbot_id: None,
            subbot_name: None,
            handle: "ada".into(),
            mention_chat_id: "thread".into(),
            bot_chat_id: "ada-chat".into(),
            turn_id: "bot-turn-1".into(),
        }
    }

    fn entry(id: &str, role: zeron_doc::MessageRole, text: &str) -> std::sync::Arc<zeron_doc::SessionMessageEntry> {
        std::sync::Arc::new(zeron_doc::SessionMessageEntry {
            answers: None,
            speaker_bot_id: None,
            reply_to: None,
            id: id.into(),
            role,
            parts: vec![zeron_doc::MessagePart::Text {
                id: format!("{id}-text"),
                text: text.into(),
            }],
            created_at: 0,
            device_id: "here".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        })
    }

    #[test]
    fn the_reply_is_the_turns_own_words_not_a_later_turns() {
        use zeron_doc::MessageRole::{Assistant, User};
        // A transcript with the mention's turn answered, then a later turn in
        // the same conversation answered too.
        let entries = vec![
            entry("mention-turn", User, "[mention in the pond thread]"),
            entry("a1", Assistant, "done: the mention's answer"),
            entry("later", User, "another question"),
            entry("a2", Assistant, "done: an answer to something else"),
        ];
        assert_eq!(
            reply_after(&entries, 0).as_deref(),
            Some("done: the mention's answer"),
            "the walk stops at the next person's row"
        );
    }

    #[test]
    fn a_turn_still_running_has_no_reply_yet() {
        use zeron_doc::MessageRole::{Assistant, User};
        let entries = vec![
            entry("mention-turn", User, "[mention in the pond thread]"),
            entry("a1", Assistant, "thinking out loud"),
            entry("later", User, "the next thing"),
        ];
        // (The words before the next message are this turn's, but a turn that
        // said nothing yet has no reply to post.)
        assert_eq!(reply_after(&entries, 0).as_deref(), Some("thinking out loud"));
        let unanswered = vec![entry("mention-turn", User, "[mention]")];
        assert_eq!(reply_after(&unanswered, 0), None);
    }

    #[test]
    fn a_mention_is_written_down_as_its_turn_is_queued() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotMentions::open(dir.path());
        let row = store.record(new_mention());
        drop(store);
        let reopened = BotMentions::open(dir.path());
        let kept = reopened.pending();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, row.id);
        assert_eq!(kept[0].mention_chat_id, "thread");
        assert_eq!(kept[0].turn_id, "bot-turn-1");
        assert_eq!(kept[0].handle, "ada");
        assert!(!kept[0].is_done());
    }

    #[test]
    fn a_posted_reply_is_gone_from_the_waiting_list_and_stays_posted() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotMentions::open(dir.path());
        let row = store.record(new_mention());
        store.mark_posted(&row.id);
        assert!(store.pending().is_empty());
        let reopened = BotMentions::open(dir.path());
        assert!(reopened.pending().is_empty(), "posted once, never again");
        assert_eq!(reopened.of_chat("thread").len(), 1);
    }

    #[test]
    fn a_row_that_can_never_be_answered_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotMentions::open(dir.path());
        let row = store.record(new_mention());
        store.drop_row(&row.id);
        assert!(store.dump().is_empty());
        assert!(BotMentions::open(dir.path()).dump().is_empty());
    }

    #[tokio::test]
    async fn a_posted_mention_reply_updates_the_chat_unread_count() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble(
            dir.path(),
            Arc::new(crate::HarnessRegistry::new()),
            crate::HarnessId::Mock,
            None,
        )
        .unwrap();
        let workspace = core.workspace.clone();
        let mention_chat = "thread";
        let bot_chat = "ada-chat";
        workspace
            .create_chat(mention_chat, None, Some(&core.device_id), None, None)
            .unwrap();
        workspace
            .create_chat(bot_chat, None, Some(&core.device_id), None, None)
            .unwrap();
        workspace
            .mark_chat_seen(mention_chat, DateTime::from_timestamp(1, 0).unwrap())
            .unwrap();
        let mentions = BotMentions::open(dir.path());
        let row = mentions.record(new_mention());
        let supervisor = Supervisor {
            mentions,
            doc_host: core.doc_host.clone(),
            workspace: workspace.clone(),
            sessions: core.sessions.clone(),
        };
        let mention_chat_row = supervisor.workspace.chat(mention_chat).unwrap().unwrap();
        supervisor.post(&row, &mention_chat_row, "the parser is fixed", Utc::now());
        let updated = supervisor.workspace.chat(mention_chat).unwrap().unwrap();
        assert_eq!(updated.unread_count, 1);
        assert!(updated.unseen(), "the posted reply is unread until seen");
    }

    #[test]
    fn an_unreadable_store_costs_the_rows_not_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bot-mentions.json"), b"{ not json").unwrap();
        let store = BotMentions::open(dir.path());
        assert!(store.pending().is_empty());
        assert_eq!(store.record(new_mention()).bot_id, "ada");
    }
}
