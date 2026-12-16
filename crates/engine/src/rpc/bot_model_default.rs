//! The device's shared bot default on the IPC (issue #85, ADR 0026): since issue
//! #641 the initial value a **new** bot receives when it pins no model, not a
//! live per-turn fallback. Existing bots keep their own bindings.
//!
//! One setting, written by the person's Settings → Bots (or the settings bot,
//! which is its machine-operable half) and copied into a new bot's row at
//! creation. It shared a file with the Model catalog until issue #475 removed
//! the catalog.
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

    /// `GetBotModelDefault {}` → `{backend}`: the device's shared bot default
    /// (the initial value a new unpinned bot receives, issue #641). Read-only,
    /// and the same for every caller.
    pub(super) fn get_bot_model_default(
        &self,
        _params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let backend = self.bot_model_default()?.get();
        RpcReply::value(&serde_json::json!({ "backend": backend }))
    }

    /// `SetBotModelDefault {backend?}` → `{backend}`: set the shared bot default
    /// new unpinned bots start with, or clear it (no `backend`) so the harness's
    /// own default decides again. Existing bots are not touched (issue #641).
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
        // Issue #641: the default is only the initial value for new bots. It is
        // never written over an existing bot's binding or chat rows.
        RpcReply::value(&serde_json::json!({ "backend": saved }))
    }
}
