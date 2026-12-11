//! The device's shared bot default on the IPC (issue #85, ADR 0026): what a bot
//! whose own binding pins no model runs in its own conversation.
//!
//! One setting, read by every turn that resolves an unpinned binding and written
//! by the person's Settings → Bots (or the settings bot, which is its
//! machine-operable half). It shared a file with the Model catalog until issue
//! #475 removed the catalog; the setting itself is unchanged.
//!
//! Checked the way a bot's own binding is (`SetBotBinding`, through the same
//! [`super::EngineRpc::check_binding`]): a harness this device does not run, or a
//! model or effort level it does not declare, is refused by name, never swapped
//! for something else.

use zeron_proto::BotBinding;
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

impl EngineRpc {
    /// The store this assembly holds, or why it has none.
    fn bot_model_default(&self) -> Result<crate::bot_model_default::BotModelDefault, RpcError> {
        self.doc_host
            .bot_model_default()
            .ok_or_else(|| RpcError::Failed("this engine has no bot model default wired".into()))
    }

    /// `GetBotModelDefault {}` → `{backend}`: the device's shared bot default.
    /// Read-only, and the same for every caller: what an unpinned bot runs is a
    /// device setting, not a secret.
    pub(super) fn get_bot_model_default(
        &self,
        _params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let backend = self.bot_model_default()?.get();
        RpcReply::value(&serde_json::json!({ "backend": backend }))
    }

    /// `SetBotModelDefault {backend?}` → `{backend}`: set the shared bot default
    /// an unpinned bot's own conversation runs, or clear it (no `backend`) so
    /// the harness's own default decides again.
    pub(super) async fn set_bot_model_default(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            backend: Option<BotBinding>,
        }
        let p: Params = super::parse_params(params)?;
        let backend = match p.backend {
            Some(mut backend) => {
                // An empty model is *not pinned*, the reading a binding has.
                backend.model = backend
                    .model
                    .map(|model| model.trim().to_string())
                    .filter(|model| !model.is_empty());
                self.check_binding(&backend).await?;
                Some(backend)
            }
            None => None,
        };
        let saved = self.bot_model_default()?.set(backend);
        // Every unpinned bot chat's row is repointed at what its turns now
        // resolve (issue #85): the reader of a row — the composer, a thread
        // born from the chat — must not show a model the turn replaced. A chat
        // that pinned one of its own is left alone. (A bot has no single
        // conversation to repoint since issue #425's Phase 3, so this walks the
        // chats.)
        if let Ok(bots) = self.workspace.read_bots()
            && let Ok(chats) = self.workspace.read_chats()
        {
            for bot in bots {
                // (A bot that pins a model keeps it; only what the default
                // reaches is repointed, in both directions — setting and
                // clearing.)
                if bot.backend.model.is_some() {
                    continue;
                }
                let config = crate::bots::conversation_config(&self.conversation_binding_for(&bot));
                for chat in chats
                    .iter()
                    .filter(|chat| chat.is_bot_user_chat_of(&bot) && !chat.archived)
                {
                    if self.sessions.turn_in_flight(&chat.id) {
                        continue;
                    }
                    let _ = self.workspace.set_chat_config(&chat.id, &config);
                }
            }
        }
        RpcReply::value(&serde_json::json!({ "backend": saved }))
    }
}
