//! The model registry on the IPC: the purpose labels a thread may be started on
//! (design 3.7.5, issue #33).
//!
//! The registry is a *choice set* over the harness catalog, not a second
//! catalog: an entry names a harness, a model and an effort, all of which must be
//! what this device actually offers — checked at registration with the same
//! `check_binding` a bot's binding goes through — and checked again when a spawn
//! names the entry, because a model can leave a catalog after it was registered.
//! Nothing is guessed and nothing is substituted: a refusal names the entry and
//! what the harness offers instead.
//!
//! **Registration is open to the person and to bots.** An app can drive the
//! same calls a bot's `register_model` tool uses (settings work is delegated to
//! a settings bot and applied in bulk), so this surface is never UI-only. An
//! agent registers shared entries or its own bot's; it cannot create, retune or
//! delete an entry *for another bot*, and the scope of an update is read from
//! the stored entry, not just from the parameter — naming another bot's `id` is
//! refused rather than taking it over. The **settings bot is the exception**
//! (ADR 0022): it arranges every bot's entries, shared or any bot's own, exactly
//! as the person's app does, so the two surfaces' cross-bot scope has a tool
//! behind it.

use zeron_proto::{BotBinding, ModelRegistryEntry};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

impl EngineRpc {
    /// The registry this assembly holds, or why it has none.
    fn model_registry(&self) -> Result<crate::model_registry::ModelRegistry, RpcError> {
        self.doc_host
            .model_registry()
            .ok_or_else(|| RpcError::Failed("this engine has no model registry wired".into()))
    }

    /// The bot whose entry an agent may write, if the caller is one: a bot
    /// arranges models for itself or for everyone (a shared preset), never for
    /// another bot — except the settings bot, which arranges every bot's as the
    /// person's app does (ADR 0022).
    fn registry_scope(&self, named: Option<&str>) -> Result<Option<String>, RpcError> {
        let Some(calling) = super::bot_threads::calling_chat() else {
            // The app, or a peer device: it arranges anything on this device.
            return Ok(named.filter(|id| !id.trim().is_empty()).map(str::to_string));
        };
        if self.settings_writer().is_ok() {
            // The settings bot: the scope it names, or shared, as the app.
            return Ok(named.filter(|id| !id.trim().is_empty()).map(str::to_string));
        }
        let bot = self.bot_conversation(&calling)?;
        match named.filter(|id| !id.trim().is_empty()) {
            Some(id) if id != bot => Err(RpcError::Failed(format!(
                "a bot registers model entries for itself ({bot}) or for everyone (no botId), \
                 not for {id}"
            ))),
            _ => Ok(named.filter(|id| !id.trim().is_empty()).map(str::to_string)),
        }
    }

    /// `ListModelRegistry {}` → `{entries}`: every entry, shared and per-bot, by
    /// label. Read-only, and the same for every caller: what a thread may be
    /// started as is not a secret (the spawn gate is what narrows it).
    pub(super) fn list_model_registry(&self, _params: serde_json::Value) -> Result<RpcReply, RpcError> {
        let entries = self.model_registry()?.list();
        RpcReply::value(&serde_json::json!({ "entries": entries }))
    }

    /// `SetModelRegistryEntry {entry}` → the stored entry.
    ///
    /// `entry` is `{id?, label, botId?, harness, model?, reasoning?}`. A known
    /// `id`, or the same label in the same scope, retunes that entry; otherwise
    /// one is added and the engine mints its id. `model` and `reasoning` are
    /// optional in the same sense a binding's are: absent means *the harness's
    /// own default*, never a guess.
    ///
    /// One label is **reserved**: `default` (in any case or spacing, stored in
    /// that one spelling) is the registry's fallback, not a purpose (issue
    /// #78): a thread started with no purpose, or with one nothing answers,
    /// runs the default of its bot's scope — the bot's own first, then the
    /// shared one. It is one entry like the others, so it is checked the same
    /// way and two scopes hold at most one each.
    ///
    /// Refused by name: an empty label, a harness this device does not run, a
    /// model or effort level that harness does not declare, and (for an agent) a
    /// `botId` that is not its own.
    pub(super) async fn set_model_registry_entry(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            entry: Entry,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Entry {
            #[serde(default)]
            id: Option<String>,
            label: String,
            #[serde(default, alias = "bot")]
            bot_id: Option<String>,
            harness: zeron_proto::HarnessId,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            reasoning: Option<zeron_proto::ReasoningLevel>,
        }
        let p: Params = super::parse_params(params)?;
        // A label is stored as it will be named later, so one that would be
        // shortened is refused rather than stored under a different name.
        let flat = p
            .entry
            .label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if flat.len() > ModelRegistryEntry::MAX_LABEL_BYTES {
            return Err(RpcError::BadParams(format!(
                "a model entry label is at most {} bytes; this one is {}: {flat}",
                ModelRegistryEntry::MAX_LABEL_BYTES,
                flat.len()
            )));
        }
        let label = ModelRegistryEntry::normalized_label(&p.entry.label);
        if label.is_empty() {
            return Err(RpcError::BadParams("a model entry needs a label".into()));
        }
        let bot_id = self.registry_scope(p.entry.bot_id.as_deref())?;
        // The model as written, without blanks: an empty string is *not pinned*,
        // the same reading a binding has.
        let model = p
            .entry
            .model
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty());
        let entry = ModelRegistryEntry {
            id: p.entry.id.unwrap_or_default(),
            label,
            bot_id,
            harness: p.entry.harness,
            model,
            reasoning: p.entry.reasoning,
            created_at: chrono::Utc::now(),
            updated_at: None,
        };
        // Native parity: only what the harness on this device actually offers is
        // registered, so the closed choice set is a verifiable one.
        self.check_binding(&entry.binding()).await?;
        let saved = self.model_registry()?.upsert(entry).map_err(failed)?;
        RpcReply::value(&saved)
    }

    /// `GetBotModelDefault {}` → `{backend}`: the device's shared bot default
    /// (issue #85). Read-only, and the same for every caller: what an unpinned
    /// bot runs is a device setting, not a secret.
    pub(super) fn get_bot_model_default(
        &self,
        _params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let backend = self.model_registry()?.bot_default();
        RpcReply::value(&serde_json::json!({ "backend": backend }))
    }

    /// `SetBotModelDefault {backend?}` → `{backend}`: the shared bot default
    /// an unpinned bot's own conversation runs (issue #85). No `backend`
    /// clears it, and the harness's own default decides again — which is
    /// today's behaviour, unchanged.
    ///
    /// Checked the way a bot's own binding is (`SetBotBinding`, through the
    /// same [`Self::check_binding`]): a harness this device does not run, or a
    /// model or effort level it does not declare, is refused by name, never
    /// swapped for something else.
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
        let saved = self.model_registry()?.set_bot_default(backend);
        RpcReply::value(&serde_json::json!({ "backend": saved }))
    }

    /// `DeleteModelRegistryEntry {entry}` → the entry that went: `entry` names
    /// one by id, a unique id prefix, or its label (in the caller's scope).
    /// Threads already started keep running what they were started on; only a
    /// later spawn naming this entry is refused.
    ///
    /// An agent deletes within its own scope (shared entries, and its own
    /// bot's), naming another bot's refused by name; the settings bot names a
    /// scope as the app does — any bot's, or none for the shared entries.
    pub(super) fn delete_model_registry_entry(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            entry: String,
            #[serde(default, alias = "bot")]
            bot_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        // An agent deletes within its own scope (shared entries, and its own
        // bot's): it cannot name another bot's entry. The settings bot and the
        // app name a scope (`botId`), or none for the shared entries (ADR 0022).
        let named = p.bot_id.filter(|id| !id.trim().is_empty());
        let scope = match super::bot_threads::calling_chat() {
            None => named,
            Some(_) if self.settings_writer().is_ok() => named,
            Some(calling) => {
                let own = self.bot_conversation(&calling)?;
                match named {
                    Some(id) if id != own => {
                        return Err(RpcError::Failed(format!(
                            "a bot deletes the model entries it registered ({own}) or shared \
                             ones, not {id}'s"
                        )))
                    }
                    // Shared entries answer too when this bot has none of that
                    // label, the scope the old own-bot read had.
                    _ => Some(own),
                }
            }
        };
        let removed = self
            .model_registry()?
            .remove(scope.as_deref(), &p.entry)
            .map_err(failed)?;
        RpcReply::value(&removed)
    }
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
