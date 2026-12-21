//! Reply expectations on the IPC (issue #79): the durable waits under
//! bot-to-bot questions — who is reading them, who may end them, and how.
//!
//! The ledger itself is [`crate::reply_expectations`]; this is the gate in
//! front of it. Three rules decide it:
//!
//! - **An agent works as the bot whose conversation is calling.** It reads the
//!   waits *its own conversation* is holding, declines only a question that was
//!   put to it (its conversation is the recipient), and cancels only a wait of
//!   its own. A chat that is not a bot's own conversation has no identity here
//!   and is refused by name.
//!
//! In a collaboration thread both bots call from the *same* chat, so the chat
//! no longer tells them apart: the identity is the member whose turn it is
//! (issue #159), and every check below compares the asking/answering *bot* as
//! well as the chat.
//! - **The app reads every row.** That is what the sender's waiting surface
//!   shows, and what a person asks when they want to know who is waiting on
//!   whom.
//! - **Nothing here sends mail.** Closing a wait is a state change; the
//!   `[declined by …]` turn a decline owes the asking bot is queued here, as the
//!   same durable turn every other wake is.

use chrono::Utc;
use zeron_proto::TurnLabel;
use zeron_proto::reply_expectation::{ReplyExpectation, ReplyResolution};
use zeron_rpc::{RpcError, RpcReply};

use crate::bot_turns::NewTurn;

use super::EngineRpc;

impl EngineRpc {
    /// `ListReplyExpectations {chatId?, includeClosed?, limit?}` →
    /// `{expectations}`: the waits a conversation is holding, or every wait for
    /// the app, newest first.
    pub(super) fn list_reply_expectations(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            include_closed: bool,
            #[serde(default)]
            limit: Option<usize>,
        }
        let Some(store) = self.doc_host.reply_expectations() else {
            return RpcReply::value(&serde_json::json!({ "expectations": [] }));
        };
        let mut p: Params = super::parse_params(params)?;
        // An agent reads what its own conversation is waiting on, whatever it
        // named: one bot cannot inventory another's waits. The chat is the
        // scope — rows are keyed by the asking *conversation* — and the bot is
        // the identity check.
        //
        // A collaboration thread is the exception, and it is what a shared
        // transcript means: every member reads every turn there, so the waits
        // the thread is holding are all of them, whoever asked (issue #159).
        let mut caller_bot = None;
        if let Some(calling) = super::bot_threads::calling_chat() {
            let shared = self
                .workspace
                .chat(&calling)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.is_explicit_room());
            if !shared {
                caller_bot = Some(self.caller_bot(&calling)?.id);
            }
            p.chat_id = Some(calling);
        }
        let mut rows: Vec<ReplyExpectation> = match p.chat_id.as_deref() {
            Some(chat_id) => store.of_chat(chat_id),
            None => store.all(),
        };
        if let Some(bot) = caller_bot.as_deref() {
            rows.retain(|row| row.sender_bot_id == bot);
        }
        rows.retain(|row| p.include_closed || row.is_open());
        rows.sort_by_key(|row| (row.created_at, row.id.clone()));
        rows.reverse();
        let limit = p.limit.unwrap_or(200).clamp(1, 500);
        rows.truncate(limit);
        RpcReply::value(&serde_json::json!({ "expectations": rows }))
    }

    /// `DeclineReply {expectationId, reason?, fromChatId?}` → the row.
    ///
    /// The bot that was asked says it will not answer, in its own words. The
    /// wait closes as `declined` (never as an answer), and the asking bot is
    /// told with one `[declined by …]` turn — silence would leave it guessing,
    /// which is the ambiguity this whole ledger exists to remove.
    pub(super) fn decline_reply(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            expectation_id: String,
            #[serde(default)]
            reason: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller_chat = self.caller_chat(p.from_chat_id)?;
        let caller = self.caller_bot(&caller_chat)?;
        let store = self.reply_expectation_store()?;
        let row = self.resolve_reply_expectation(&p.expectation_id)?;
        if row.recipient_bot_id != caller.id {
            return Err(RpcError::Failed(format!(
                "reply expectation {} was put to another conversation; only the bot it asked can \
                 decline it",
                row.id
            )));
        }
        let closed = store
            .close(
                &row.id,
                ReplyResolution::Declined,
                p.reason.clone(),
                None,
                Utc::now(),
            )
            .map_err(RpcError::Failed)?;
        let row = closed.row().clone();
        let mut told = false;
        if closed.changed() {
            told = self.tell_declined(&row)?;
        }
        tracing::info!(expectation = %row.id, bot = %row.sender_bot_id,
            "a reply expectation was declined");
        RpcReply::value(&serde_json::json!({
            "expectation": row,
            "alreadyClosed": !closed.changed(),
            "senderTold": told,
        }))
    }

    /// `CancelReply {expectationId, fromChatId?}` → the row: the asking bot no
    /// longer needs the answer. The recipient is not told — the wait is the
    /// sender's, and nothing was owed to the other bot.
    pub(super) fn cancel_reply(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            expectation_id: String,
            #[serde(default)]
            from_chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller_chat = self.caller_chat(p.from_chat_id)?;
        let caller = self.caller_bot(&caller_chat)?;
        let store = self.reply_expectation_store()?;
        let row = self.resolve_reply_expectation(&p.expectation_id)?;
        if row.sender_bot_id != caller.id {
            return Err(RpcError::Failed(format!(
                "reply expectation {} belongs to another conversation; only the bot that asked can \
                 cancel it",
                row.id
            )));
        }
        let closed = store
            .close(&row.id, ReplyResolution::Cancelled, None, None, Utc::now())
            .map_err(RpcError::Failed)?;
        tracing::info!(expectation = %row.id, bot = %row.sender_bot_id,
            "a reply expectation was cancelled");
        RpcReply::value(&serde_json::json!({
            "expectation": closed.row(),
            "alreadyClosed": !closed.changed(),
        }))
    }

    fn reply_expectation_store(
        &self,
    ) -> Result<crate::reply_expectations::ReplyExpectationStore, RpcError> {
        self.doc_host.reply_expectations().ok_or_else(|| {
            RpcError::Failed("the reply-expectation ledger is not wired here".into())
        })
    }

    /// The wait an answer from `sender_chat` to `question_bot` closes, resolved
    /// *before* the answer is queued: naming a wait that is not there fails the
    /// call while nothing has been delivered (a model that retries on the error
    /// would otherwise send the answer twice).
    ///
    /// Named: exactly that row (a whole id, or a unique prefix — an ambiguous
    /// prefix is refused, as it is for decline and cancel), and it must be a
    /// question from the bot being answered, delivered to this conversation.
    /// Unnamed: the one open wait between this conversation and that bot; two
    /// is ambiguous, and guessing would close the wrong one, so nothing is
    /// closed.
    ///
    /// Matched by the *bot*, not by the chat it asked from (issue #180): a bot
    /// the person talks to in more than one chat asks from whichever it read
    /// the mail in, and the answer goes back to that chat — which the row
    /// names ([`ReplyExpectation::sender_chat_id`]), so the caller reads it
    /// from here rather than guessing the conversation.
    pub(super) fn reply_wait(
        &self,
        named: Option<&str>,
        sender_chat: &str,
        answerer_bot_id: &str,
        question_bot: &str,
    ) -> Result<Option<ReplyExpectation>, RpcError> {
        let Some(store) = self.doc_host.reply_expectations() else {
            return Ok(None);
        };
        let Some(named) = named else {
            let mut fits: Vec<ReplyExpectation> = store
                .open_for_recipient_chat(sender_chat)
                .into_iter()
                .filter(|row| row.sender_bot_id == question_bot)
                .collect();
            if fits.is_empty() {
                // A room-model wait is answered in the shared room even when
                // the old caller speaks from the bot's own conversation: match
                // the pair of bots when the chat id has moved to the room.
                fits = store
                    .open_all()
                    .into_iter()
                    .filter(|row| {
                        row.sender_bot_id == question_bot
                            && row.recipient_bot_id == answerer_bot_id
                    })
                    .collect();
            }
            return Ok(match fits.as_slice() {
                [one] => Some(one.clone()),
                _ => None,
            });
        };
        let row = self.resolve_reply_expectation(named)?;
        let chat_matches = row.recipient_chat_id == sender_chat;
        let bot_matches = row.recipient_bot_id == answerer_bot_id;
        if row.sender_bot_id != question_bot || (!chat_matches && !bot_matches) {
            return Err(RpcError::Failed(format!(
                "reply expectation {} is not a question from that bot to this conversation",
                row.id
            )));
        }
        Ok(Some(row))
    }

    /// One expectation by id, or a unique id prefix.
    fn resolve_reply_expectation(&self, named: &str) -> Result<ReplyExpectation, RpcError> {
        let store = self.reply_expectation_store()?;
        let named = named.trim();
        if named.is_empty() {
            return Err(RpcError::BadParams(
                "a reply expectation needs its id (the turn that asked names it)".into(),
            ));
        }
        if let Some(row) = store.get(named) {
            return Ok(row);
        }
        let fits: Vec<ReplyExpectation> = store
            .all()
            .into_iter()
            .filter(|row| row.id.starts_with(named))
            .collect();
        match fits.as_slice() {
            [one] => Ok(one.clone()),
            [] => Err(RpcError::Failed(format!(
                "no such reply expectation: {named}"
            ))),
            several => Err(RpcError::BadParams(format!(
                "{named} fits {} reply expectations: {} — name one by its whole id",
                several.len(),
                several
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// The conversation a caller is acting from: the agent's own chat (pinned by
    /// the engine), or the one this device's app named.
    fn caller_chat(&self, from_chat_id: Option<String>) -> Result<String, RpcError> {
        match super::bot_threads::calling_chat() {
            Some(chat) => Ok(chat),
            None => from_chat_id
                .filter(|chat| !chat.trim().is_empty())
                .ok_or_else(|| {
                    RpcError::BadParams(
                        "fromChatId names the bot's conversation that is calling".into(),
                    )
                }),
        }
    }

    /// The bot a calling chat speaks as: its own conversation's bot, or the
    /// member whose turn it is in a collaboration thread (issue #159). The
    /// second is what keeps two members of one shared chat apart — the chat
    /// id alone cannot.
    fn caller_bot(&self, chat_id: &str) -> Result<zeron_proto::Bot, RpcError> {
        if let Some(bot) = super::bot_threads::calling_bot()
            .and_then(|id| self.workspace.bot(&id).map_err(|e| RpcError::Failed(e.to_string())).ok().flatten())
        {
            return Ok(bot);
        }
        if let Some(bot) = self.doc_host.run_speaker(chat_id) {
            return Ok(bot);
        }
        let id = self.bot_conversation(chat_id)?;
        self.workspace
            .bot(&id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {id}")))
    }

    /// The wait an answer in a collaboration thread closes (issue #159):
    /// named, or the one open question from the answering member's addressee to
    /// it. Both sides of a collaboration row carry the shared chat, so the two
    /// bot ids are what name a pair there.
    pub(super) fn collaboration_reply_wait(
        &self,
        named: Option<&str>,
        answerer: &str,
        asker: &str,
        chat_id: &str,
    ) -> Result<Option<ReplyExpectation>, RpcError> {
        let Some(store) = self.doc_host.reply_expectations() else {
            return Ok(None);
        };
        let in_pair = |row: &ReplyExpectation| {
            row.sender_chat_id == chat_id
                && row.recipient_chat_id == chat_id
                && row.sender_bot_id == asker
                && row.recipient_bot_id == answerer
        };
        let Some(named) = named else {
            let mut open: Vec<ReplyExpectation> = store.all().into_iter().filter(|row| row.is_open() && in_pair(row)).collect();
            return match open.len() {
                0 => Ok(None),
                1 => Ok(open.pop()),
                _ => Err(RpcError::BadParams(format!(
                    "{} open questions from that member — name the one you are answering with \
                     `expectationId`",
                    open.len()
                ))),
            };
        };
        let row = self.resolve_reply_expectation(named)?;
        if !in_pair(&row) {
            return Err(RpcError::Failed(format!(
                "reply expectation {} is not that member's open question to you in this thread",
                row.id
            )));
        }
        Ok(Some(row))
    }

    /// One `[declined by …]` turn in the asking bot's conversation. `false`
    /// when that conversation is not here to take it: the ledger row is still
    /// the truth, and the sender's surface shows it.
    fn tell_declined(&self, row: &ReplyExpectation) -> Result<bool, RpcError> {
        let Some(turns) = self.doc_host.bot_turns() else {
            return Ok(false);
        };
        let reachable = self
            .workspace
            .chat(&row.sender_chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .is_some_and(|chat| !chat.archived && chat.device_id == self.doc_host.device_id());
        if !reachable {
            return Ok(false);
        }
        let name = self
            .workspace
            .bot(&row.recipient_bot_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .map(|bot| {
                let name = bot.name.trim();
                if name.is_empty() {
                    bot.id
                } else {
                    name.to_string()
                }
            })
            .unwrap_or_else(|| row.recipient_bot_id.clone());
        let reason = row
            .closing
            .as_ref()
            .and_then(|closing| closing.note.clone())
            .unwrap_or_else(|| "It will not answer this one.".to_string());
        turns.enqueue(NewTurn::plain(
            row.sender_bot_id.clone(),
            row.sender_chat_id.clone(),
            TurnLabel::Declined { from: name },
            reason,
        ));
        Ok(true)
    }
}
