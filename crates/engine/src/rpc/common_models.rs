//! The device-wide **common** Decision Model and Title Model (Settings → Bot).
//!
//! These are the one values every bot on this device uses: a checked
//! `BotBinding` stored beside the other device preferences in
//! `harness-prefs.json`. They replace the per-bot controls in the settings
//! surface without deleting the old `Bot.decisionModel` / `Bot.titleModel`
//! fields: while a common value is unset, an existing per-bot value is still
//! honored read-through, so older rows and peers keep behaving as they did.
//! Setting a common value wins for every bot; clearing it returns to that
//! legacy value and then the existing fallback chain.
//!
//! Every binding is checked exactly as a bot's own (`SetBotBinding`): a harness
//! this device does not run, or a model or effort level it does not declare,
//! is refused by name, never swapped for something else.

use zeron_proto::BotBinding;
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetModelParams {
    #[serde(default, alias = "backend")]
    model: Option<BotBinding>,
    #[serde(default, alias = "clear")]
    clear_model: bool,
}

/// Read the params of either common-model setter, refusing the contradictory
/// "name a model and clear it" call the per-bot setters refuse too.
fn parse_set(params: serde_json::Value) -> Result<SetModelParams, RpcError> {
    let p: SetModelParams = super::parse_params(params)?;
    if p.model.is_some() && p.clear_model {
        return Err(RpcError::BadParams(
            "model and clearModel say two things: name the model, or take it away, not both".into(),
        ));
    }
    Ok(p)
}

impl EngineRpc {
    /// `GetDecisionModel {}` → `{model}`: the device-wide Decision Model every
    /// bot's workflow judged stages decide with, or null when unset.
    pub(super) fn get_decision_model(
        &self,
        _params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        RpcReply::value(&serde_json::json!({
            "model": self.registry.decision_model(),
        }))
    }

    /// `SetDecisionModel {model?, clearModel?}` → `{model}`: set or clear the
    /// device-wide Decision Model. Omitted model and `clearModel: false` reads
    /// it back unchanged, as the per-bot setter does.
    pub(super) async fn set_decision_model(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let p = parse_set(params)?;
        if let Some(model) = p.model.as_ref() {
            self.check_decision_binding(model).await?;
        }
        let model = match (&p.model, p.clear_model) {
            (Some(model), _) => Some(model.clone()),
            (None, true) => None,
            (None, false) => self.registry.decision_model(),
        };
        let saved = self.registry.set_decision_model(model);
        RpcReply::value(&serde_json::json!({ "model": saved }))
    }

    /// `GetTitleModel {}` → `{model}`: the device-wide Title Model every bot's
    /// automatic chat titles use, or null when unset.
    pub(super) fn get_title_model(&self, _params: serde_json::Value) -> Result<RpcReply, RpcError> {
        RpcReply::value(&serde_json::json!({
            "model": self.registry.title_model(),
        }))
    }

    /// `SetTitleModel {model?, clearModel?}` → `{model}`: set or clear the
    /// device-wide Title Model. Omitted model and `clearModel: false` reads it
    /// back unchanged.
    pub(super) async fn set_title_model(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let p = parse_set(params)?;
        if let Some(model) = p.model.as_ref() {
            self.check_binding(model).await?;
        }
        let model = match (&p.model, p.clear_model) {
            (Some(model), _) => Some(model.clone()),
            (None, true) => None,
            (None, false) => self.registry.title_model(),
        };
        let saved = self.registry.set_title_model(model);
        RpcReply::value(&serde_json::json!({ "model": saved }))
    }
}
