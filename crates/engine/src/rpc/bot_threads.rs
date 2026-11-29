//! A bot's child threads on the IPC: `SpawnBotThread` and `ListBotThreads`.
//!
//! A bot starts a thread **as itself**, from its own conversation. The agent
//! token reaches both methods (they are in [`zeron_rpc::agent_allowed`],
//! because `create_thread` has to be callable from the run that is the bot),
//! and what makes that safe is the engine's gate here: for an agent caller the
//! `botId` is overwritten with the bot whose conversation is calling, so an
//! agent can never start a thread as another bot, and the child's binding is
//! that bot's — never one a caller picked.
//!
//! "The bot whose conversation is calling" is the engine's own reading, the
//! same one a run's identity uses ([`crate::sessions`]'s
//! `bot_of_conversation`): the chat must *be* `bot.conversation_chat_id`, not
//! merely carry the bot's id. A child
//! thread carries it too (that is how it gets the bot's identity and memory),
//! and a child starting a grandchild would be a different model from the one
//! this feature is — so a child chat, a side chat and an archived bot's chat
//! are all refused by name, in both methods.
//!
//! That division is ADR 0006 §4's: the *engine* writes the row, sends the brief
//! and closes the loop with a `[result for …]` turn (the model only asks), and
//! what it accepts is the engine's shape (a bot, a brief, a title), not a chat
//! config: nothing here lets a caller pick a wider access than the bot's.
//!
//! Two limits are enforced by name rather than silently trimmed: how many
//! threads one bot turn started, and how many of one bot's threads run at once.
//! Both are small on purpose (writing is single-threaded where it matters); a
//! bot that wants more is told why not, and the person can raise nothing here
//! because more of the same does not help.

use chrono::Utc;
use zeron_proto::bot_thread::{BotThread, BotThreadStatus, FANOUT_PER_TURN, OPEN_PER_BOT, derived_title};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

impl EngineRpc {
    /// `SpawnBotThread {botId, brief, title?}` → the thread row.
    ///
    /// Writes the row (durable), makes the child chat on the bot's device with
    /// the bot's conversation as its parent and the bot's binding as its
    /// config, and answers. The first message is the supervisor's
    /// ([`crate::bot_threads::Supervisor`]): a crash between the two leaves a
    /// row whose brief is sent by the next boot, exactly once.
    pub(super) fn spawn_bot_thread(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            brief: String,
            #[serde(default)]
            title: Option<String>,
            #[serde(default, alias = "chatId")]
            parent_chat_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        // An agent starts a thread as the bot whose conversation it is running
        // in, never as another bot (the token names the chat; this is the
        // engine's own reading of it, not something the caller asserts). The
        // app names the bot itself, as it does for every other bot call.
        if let Some(calling) = calling_chat() {
            let bot = self.bot_conversation(&calling)?;
            p.bot_id = Some(bot);
            p.parent_chat_id = Some(calling);
        }
        if p.brief.trim().is_empty() {
            return Err(RpcError::BadParams("a thread needs a brief".into()));
        }
        let bot_id = p
            .bot_id
            .ok_or_else(|| RpcError::BadParams("a thread needs a botId".into()))?;
        let bot = self
            .workspace
            .bot(&bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it starts no threads",
                bot.id
            )));
        }
        let Some(threads) = self.doc_host.bot_threads() else {
            return Err(RpcError::Failed("the bot thread store is not wired here".into()));
        };
        // The bot's conversation, where the result goes and whose folder the
        // thread inherits.
        let parent_chat_id = match p.parent_chat_id.or_else(|| bot.conversation_chat_id.clone()) {
            Some(chat_id) => chat_id,
            None => return Err(RpcError::Failed(format!(
                "bot {} has no conversation to report to — open it first (OpenBotConversation)",
                bot.id
            ))),
        };
        let parent = self
            .workspace
            .chat(&parent_chat_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {parent_chat_id}")))?;
        if parent.bot_id.as_deref() != Some(bot.id.as_str()) {
            return Err(RpcError::Failed(format!(
                "chat {parent_chat_id} is not {}'s conversation",
                bot.id
            )));
        }
        if parent.device_id != self.doc_host.device_id() {
            return Err(RpcError::Failed(format!(
                "bot {} runs on {} — start its threads there",
                bot.id, parent.device_id
            )));
        }
        // The cohort: this turn of the bot's conversation.
        let parent_turn_id = crate::delegation::current_turn(&self.doc_host, &parent_chat_id);
        let in_turn = threads.of_turn(&parent_turn_id);
        if in_turn >= FANOUT_PER_TURN {
            return Err(RpcError::Failed(format!(
                "this turn already started {in_turn} threads (the limit is {FANOUT_PER_TURN}): do this one yourself, or start it in your next turn"
            )));
        }
        let open = threads.open_of_bot(&bot.id);
        if open >= OPEN_PER_BOT {
            return Err(RpcError::Failed(format!(
                "{} already has {open} threads running (the limit is {OPEN_PER_BOT}): wait for one to come back before starting another",
                bot.name.trim()
            )));
        }
        let title = p
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(|title| title.chars().take(120).collect::<String>())
            .unwrap_or_else(|| derived_title(&p.brief));
        let child_chat_id = crate::new_id();
        // The child is the bot's: its binding is the child's config (native
        // parity: a model the backend does not offer is refused when the run
        // starts, not guessed at), its folder is the conversation's, and its
        // parent is the conversation so the tree reads where it came from.
        let config = crate::bots::conversation_config(&bot.backend);
        self.workspace
            .create_chat_hosted(
                &child_chat_id,
                parent.space_id.as_deref(),
                Some(&parent.device_id),
                Some(&parent.device_id),
                Some(config),
                parent.cwd.clone(),
                Some(parent_chat_id.clone()),
                Some(zeron_proto::ChildKind::Subagent),
            )
            .map_err(failed)?;
        self.workspace
            .set_chat_bot(&child_chat_id, &bot.id)
            .map_err(failed)?;
        self.workspace
            .rename_chat(&child_chat_id, &title)
            .map_err(failed)?;
        let now = Utc::now();
        let thread = threads.insert(BotThread {
            thread_id: crate::new_id(),
            bot_id: bot.id.clone(),
            parent_chat_id: parent_chat_id.clone(),
            parent_turn_id,
            child_chat_id: child_chat_id.clone(),
            device_id: parent.device_id.clone(),
            title,
            brief: p.brief,
            harness: bot.backend.harness,
            model: bot.backend.model.clone(),
            status: BotThreadStatus::Queued,
            // The message the supervisor sends under: its id is the transcript's
            // record that the brief went out, so a restart sends it once.
            message_id: crate::new_id(),
            sent_at: None,
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
        });
        RpcReply::value(&thread)
    }

    /// `ListBotThreads {botId?, chatId?}` → `{threads}`: what a bot started —
    /// the composer's tray rows for a conversation's running children (ADR
    /// 0013), and the archive of what came back. An agent reads its own
    /// conversation's threads, whether it asked by `botId` or by `chatId`.
    pub(super) fn list_bot_threads(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
        }
        let Some(threads) = self.doc_host.bot_threads() else {
            return RpcReply::value(&serde_json::json!({ "threads": [] }));
        };
        let mut p: Params = super::parse_params(params)?;
        // An agent reads the threads of the conversation it is running in:
        // what it asked by `botId` or `chatId` is replaced by its own chat, so
        // it can see no other bot's work and gets no empty answer for asking
        // about itself in a form this engine does not take. A chat that is not
        // the bot's own conversation reads nothing, and is told why.
        if let Some(calling) = calling_chat() {
            self.bot_conversation(&calling)?;
            p.chat_id = Some(calling);
            p.bot_id = None;
        }
        let listed: Vec<BotThread> = match (p.chat_id.as_deref(), p.bot_id.as_deref()) {
            (Some(chat_id), _) => threads.of_parent(chat_id),
            (None, Some(bot_id)) => threads.of_bot(bot_id),
            (None, None) => Vec::new(),
        };
        RpcReply::value(&serde_json::json!({ "threads": listed }))
    }
}

impl EngineRpc {
    /// The bot whose **own conversation** `chat_id` is, for an agent caller.
    ///
    /// The same reading a run's identity applies
    /// (`crate::sessions::Sessions::bot_of_conversation`): the chat must name
    /// the bot *and*
    /// be that bot's `conversation_chat_id`. A child thread carries the bot's id
    /// so it can run as the bot, but it is not the conversation this feature
    /// hands work out of — and it is not the place a result comes back to. So a
    /// child (or a side chat, or a chat of an archived bot) is refused by name
    /// rather than quietly treated as the bot talking.
    pub(super) fn bot_conversation(&self, chat_id: &str) -> Result<String, RpcError> {
        let chat = self.workspace.chat(chat_id).map_err(failed)?;
        let Some(chat) = chat else {
            return Err(RpcError::Failed(format!("no such chat: {chat_id}")));
        };
        let bot = match chat.bot_id.as_deref() {
            Some(bot_id) => self.workspace.bot(bot_id).map_err(failed)?,
            None => None,
        };
        match bot {
            Some(bot) if bot.is_archived() => Err(RpcError::Failed(format!(
                "bot {} is archived: it starts no threads",
                bot.id
            ))),
            Some(bot) if bot.conversation_chat_id.as_deref() == Some(chat_id) => Ok(bot.id),
            Some(bot) => Err(RpcError::Failed(format!(
                "chat {chat_id} is not {}'s conversation: a thread starts work from the bot's \
                 own conversation, and a child thread cannot start one",
                bot.id
            ))),
            None => Err(RpcError::Failed(format!(
                "Threads belong to a bot: chat {chat_id} isn't a bot's conversation"
            ))),
        }
    }
}

/// The chat an agent caller is running in, if the caller is one.
pub(super) fn calling_chat() -> Option<String> {
    match zeron_rpc::caller() {
        zeron_rpc::Caller::Agent { chat } => chat,
        // The app and a peer device name the bot themselves, as they do for
        // every other bot call: the gate here is about an agent's own run.
        zeron_rpc::Caller::Local | zeron_rpc::Caller::Peer { .. } => None,
    }
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
