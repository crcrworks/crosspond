//! The bot surface: `WatchBots` and the `Bot*` calls.
//!
//! A bot is a registry row plus a home directory of plain markdown on the
//! device that runs it ([`crate::bots`]). This module is the IPC edge of that:
//! creating a bot (row + home + its one conversation), editing its two files,
//! opening its conversation, and pinning its backend.
//!
//! Two rules the code enforces rather than mentions:
//!
//! - **Native parity.** A backend's models and effort levels are whatever that
//!   backend declares. A model or effort level it does not offer is refused
//!   here, named in the error; it is never swapped for another, and nothing is
//!   filled in on the bot's behalf.
//! - **One conversation.** A bot's main conversation is created with the bot
//!   and its id is kept on the row. Opening it is idempotent, so a client that
//!   retries after a dropped reply gets the same chat rather than a second one.

use zeron_proto::{Bot, BotBinding, ChatConfig, ReasoningLevel};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::EngineError;

impl EngineRpc {
    /// The home directory for this device's bots.
    fn bot_store(&self) -> crate::bots::BotStore {
        crate::bots::BotStore::new(self.repos.data_dir())
    }

    /// Build the row for a new bot: its home on this device, its binding, and
    /// the conversation id the caller minted.
    pub(super) fn new_bot(
        &self,
        id: String,
        name: String,
        binding: BotBinding,
        conversation_chat_id: Option<String>,
    ) -> Bot {
        Bot {
            id,
            name,
            device_id: self.doc_host.device_id().to_string(),
            home: None,
            backend: binding,
            conversation_chat_id,
            created_at: chrono::Utc::now(),
            updated_at: None,
            archived_at: None,
        }
    }

    /// Refuse a binding this device's backend does not offer (native parity:
    /// what the backend does not declare stays unknown, and is never swapped
    /// for something else).
    pub(super) async fn check_binding(&self, binding: &BotBinding) -> Result<(), RpcError> {
        let harness = self
            .registry
            .resolve(binding.harness)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        if harness.as_ref().id() != binding.harness {
            return Err(RpcError::Failed(format!(
                "{} is not available on this device",
                binding.harness.as_str()
            )));
        }
        let levels: Vec<ReasoningLevel> = harness.reasoning_levels().to_vec();
        let Some(model_id) = binding.model.as_deref().filter(|m| !m.trim().is_empty()) else {
            // No model pinned: the backend's own default decides, and an
            // effort level is only meaningful next to a pinned model's ladder.
            if let Some(reasoning) = binding.reasoning
                && !levels.is_empty()
                && !levels.contains(&reasoning)
            {
                return Err(RpcError::Failed(format!(
                    "{} does not offer the reasoning level {:?}",
                    binding.harness.as_str(),
                    reasoning
                )));
            }
            return Ok(());
        };
        let models = self
            .registry
            .discover_models(binding.harness)
            .await
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let Some(model) = models.iter().find(|model| model.id == model_id) else {
            return Err(RpcError::Failed(format!(
                "{} does not offer the model {model_id}",
                binding.harness.as_str()
            )));
        };
        if let Some(reasoning) = binding.reasoning
            && !model.reasoning_levels.is_empty()
            && !model.reasoning_levels.contains(&reasoning)
        {
            return Err(RpcError::Failed(format!(
                "{} · {model_id} does not offer the reasoning level {:?}",
                binding.harness.as_str(),
                reasoning
            )));
        }
        Ok(())
    }

    /// The chat config a bot's conversation runs with ([`conversation_config`]),
    /// spelled here for the call sites in this module.
    fn conversation_config(binding: &BotBinding) -> ChatConfig {
        crate::bots::conversation_config(binding)
    }

    /// `WatchBots`: every bot row, current value first.
    pub(super) fn watch_bots(&self) -> RpcReply {
        RpcReply::Stream(super::watch_stream(self.workspace.watch_bots()))
    }

    /// `CreateBot {botId, name, backend, conversationChatId?}` → the row.
    ///
    /// Creates the home directory (`BOTS.md` + `MEMORY.md`), the row, and —
    /// when the caller named one — marks that chat as the bot's conversation
    /// (and points it at the bot's binding). The chat may not exist yet: a
    /// client is free to `createChat` afterwards, and `createChat` then finds
    /// the bot that names it. Idempotent by `botId`: a retried create returns
    /// the existing row, still repairing a conversation named by the retry.
    pub(super) async fn create_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            name: Option<String>,
            backend: BotBinding,
            #[serde(default)]
            conversation_chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        if let Some(existing) = self.workspace.bot(&p.bot_id).map_err(failed)? {
            // A retried create still finishes the job: the conversation the
            // retry names is recorded on the bot row (not only on the chat),
            // whether or not that chat exists yet. The bot has one
            // conversation, so a retry naming a different chat is refused
            // rather than silently leaving two.
            if let Some(chat_id) = p.conversation_chat_id.as_deref()
                && existing.conversation_chat_id.as_deref() != Some(chat_id)
            {
                if let Some(named) = existing.conversation_chat_id.as_deref() {
                    return Err(RpcError::Failed(format!(
                        "bot {} already has the conversation {named}; a bot has one                          conversation — reopen it with OpenBotConversation",
                        existing.id
                    )));
                }
                self.workspace
                    .set_bot_conversation(&existing.id, chat_id)
                    .map_err(failed)?;
                self.attach_conversation(chat_id, &existing)?;
                return RpcReply::value(&self.workspace.bot(&p.bot_id).map_err(failed)?);
            }
            return RpcReply::value(&existing);
        }
        self.check_binding(&p.backend).await?;
        let name = p.name.unwrap_or_else(|| p.bot_id.clone());
        let store = self.bot_store();
        let home = store.ensure_home(&p.bot_id).map_err(failed)?;
        let mut bot = self.new_bot(
            p.bot_id.clone(),
            name,
            p.backend.clone(),
            p.conversation_chat_id.clone(),
        );
        bot.home = Some(home.to_string_lossy().into_owned());
        self.workspace.upsert_bot(&bot).map_err(failed)?;
        if let Some(chat_id) = p.conversation_chat_id.as_deref() {
            self.attach_conversation(chat_id, &bot)?;
        }
        // The home is the row's, and the row is the first publish: read it
        // back so a client sees exactly what every other device will.
        let created = self.workspace.bot(&p.bot_id).map_err(failed)?;
        RpcReply::value(&created.unwrap_or(bot))
    }

    /// Make `chat_id` the bot's main conversation: a chat row carrying `botId`,
    /// configured with the bot's binding.
    ///
    /// A chat that does not exist yet is not an error and not a promise: the
    /// bot row already names it, and `create_chat_hosted` applies the marker
    /// (and the binding) when the client makes that chat.
    fn attach_conversation(&self, chat_id: &str, bot: &Bot) -> Result<(), RpcError> {
        if self.workspace.chat(chat_id).map_err(failed)?.is_none() {
            return Ok(());
        }
        self.workspace.set_chat_bot(chat_id, &bot.id).map_err(failed)?;
        // The bot row is the source of truth for its conversation's backend: a
        // chat that exists already (made by a client before the bot's row
        // landed, or on another device) is pointed at the same binding, so the
        // next turn there runs what the bot says it runs.
        if !self.sessions.turn_in_flight(chat_id) {
            self.workspace
                .set_chat_config(chat_id, &Self::conversation_config(&bot.backend))
                .map_err(failed)?;
        }
        Ok(())
    }

    /// `OpenBotConversation {botId}` → `{chatId, created}`: the bot's one
    /// conversation, made on first open and configured with the bot's binding.
    /// Idempotent — a retry after a dropped reply names the same chat.
    pub(super) fn open_bot_conversation(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        let existing = bot
            .conversation_chat_id
            .as_deref()
            .filter(|chat_id| {
                self.workspace
                    .chat(chat_id)
                    .ok()
                    .flatten()
                    .is_some_and(|chat| !chat.archived)
            });
        let created = existing.is_none();
        // Idempotent: a chat that exists (created before the bot's row, or by
        // another device) still gets the marker and the bot's binding, so a
        // retried open repairs a half-created pair instead of reporting it fine.
        if let Some(chat_id) = existing {
            self.attach_conversation(chat_id, &bot)?;
        }
        let chat_id = match existing {
            Some(chat_id) => chat_id.to_string(),
            None => {
                let chat_id = crate::new_id();
                self.workspace
                    .create_chat_hosted(
                        &chat_id,
                        None,
                        Some(&bot.device_id),
                        Some(&bot.device_id),
                        Some(Self::conversation_config(&bot.backend)),
                        None,
                        None,
                        None,
                    )
                    .map_err(failed)?;
                self.workspace
                    .set_chat_bot(&chat_id, &bot.id)
                    .map_err(failed)?;
                self.workspace
                    .rename_chat(&chat_id, &bot.name)
                    .map_err(failed)?;
                self.workspace
                    .set_bot_conversation(&bot.id, &chat_id)
                    .map_err(failed)?;
                chat_id
            }
        };
        RpcReply::value(&serde_json::json!({ "chatId": chat_id, "created": created }))
    }

    /// `SetBotInstructions {botId, text}` / `SetBotMemory {botId, text}`: write
    /// the home file, so the next turn starts from it.
    pub(super) fn set_bot_file(
        &self,
        params: serde_json::Value,
        name: &str,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            text: String,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        let path = self
            .bot_store()
            .write_file(&bot.id, name, &p.text)
            .map_err(failed)?;
        RpcReply::value(&serde_json::json!({ "path": path.to_string_lossy() }))
    }

    /// `SetBotBinding {botId, backend}`: pin (or clear) the model and effort a
    /// bot runs with, refusing anything the backend does not declare.
    pub(super) async fn set_bot_binding(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            backend: BotBinding,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        self.check_binding(&p.backend).await?;
        self.workspace
            .set_bot_backend(&bot.id, &p.backend)
            .map_err(failed)?;
        // The bot's conversation runs the bot's backend: a change lands on the
        // chat row too, so the next turn there is the new one.
        if let Some(chat_id) = bot.conversation_chat_id.as_deref()
            && self.workspace.chat(chat_id).map_err(failed)?.is_some()
            && !self.sessions.turn_in_flight(chat_id)
        {
            self.workspace
                .set_chat_config(chat_id, &Self::conversation_config(&p.backend))
                .map_err(failed)?;
        }
        let updated = self.workspace.bot(&bot.id).map_err(failed)?;
        RpcReply::value(&updated)
    }

    /// `RenameBot {botId, name}` → the row as it now reads.
    pub(super) fn rename_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            name: String,
        }
        let p: Params = super::parse_params(params)?;
        let name = p.name.trim();
        if name.is_empty() {
            return Err(RpcError::BadParams("a bot needs a name".into()));
        }
        if !self.workspace.rename_bot(&p.bot_id, name).map_err(failed)? {
            return Err(RpcError::Failed(format!("no such bot: {}", p.bot_id)));
        }
        RpcReply::value(&self.workspace.bot(&p.bot_id).map_err(failed)?)
    }

    /// `SetBotArchived {botId, archived}` → the row as it now reads.
    pub(super) fn set_bot_archived(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            archived: bool,
        }
        let p: Params = super::parse_params(params)?;
        if !self
            .workspace
            .set_bot_archived(&p.bot_id, p.archived)
            .map_err(failed)?
        {
            return Err(RpcError::Failed(format!("no such bot: {}", p.bot_id)));
        }
        RpcReply::value(&self.workspace.bot(&p.bot_id).map_err(failed)?)
    }

    /// `DeleteBot {botId}`: tombstone the row. The home directory and the
    /// conversation stay (a chat is never deleted by deleting its bot).
    pub(super) fn delete_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let deleted = self.workspace.delete_bot(&p.bot_id).map_err(failed)?;
        RpcReply::value(&serde_json::json!({ "deleted": deleted }))
    }
}

fn failed(error: EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
