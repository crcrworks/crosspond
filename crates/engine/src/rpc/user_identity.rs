//! Shared Bot v2 PR 1 local RPC surface for User ID keys, device keys, and
//! device linking. Every method here is in `rpc::local_only`: it touches this
//! device's identity files and is answered only on this device's own local
//! IPC, never forwarded to a peer or an agent.

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zeron_proto::{DeviceGrant, DeviceLinkAnswer, DeviceLinkOffer};
use zeron_rpc::{Caller, RpcError, RpcReply, methods};

use super::EngineRpc;

fn failed(error: impl std::fmt::Display) -> RpcError {
    RpcError::Failed(error.to_string())
}

fn require_local() -> Result<(), RpcError> {
    match zeron_rpc::caller() {
        Caller::Local => Ok(()),
        _ => Err(RpcError::Failed(
            "user identity is only answered on this device's own app".into(),
        )),
    }
}

fn optional_str<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        params
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn parse_wire<T: DeserializeOwned>(value: &Value, what: &str) -> Result<T, RpcError> {
    if let Some(text) = value.as_str() {
        return serde_json::from_str(text)
            .map_err(|error| RpcError::BadParams(format!("{what}: {error}")));
    }
    serde_json::from_value(value.clone())
        .map_err(|error| RpcError::BadParams(format!("{what}: {error}")))
}

fn parse_answer_params(params: &Value) -> Result<DeviceLinkAnswer, RpcError> {
    match params.get("answer") {
        Some(answer) => parse_wire(answer, "answer"),
        None => parse_wire(params, "answer"),
    }
}

fn parse_offer_params(params: &Value) -> Result<DeviceLinkOffer, RpcError> {
    match params.get("offer") {
        Some(offer) => parse_wire(offer, "offer"),
        None => parse_wire(params, "offer"),
    }
}

impl EngineRpc {
    pub(super) fn handle_user_identity(
        &self,
        method: &str,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        require_local()?;
        match method {
            methods::CREATE_USER_ID => {
                let view = self.user_identity.create_user_id().map_err(failed)?;
                RpcReply::value(&json!({
                    "userId": view.user_id,
                    "userPublicKey": view.user_public_key,
                }))
            }
            methods::GET_USER_ID => {
                let view = self.user_identity.get_user_id().map_err(failed)?;
                RpcReply::value(&json!({
                    "userId": view.as_ref().map(|view| &view.user_id),
                    "userPublicKey": view.as_ref().map(|view| &view.user_public_key),
                }))
            }
            methods::CREATE_DEVICE_LINK_OFFER => {
                let device_id = self.doc_host.device_id().to_string();
                let device_name = optional_str(&params, &["deviceName", "name"])
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::local_device_name(&device_id));
                let platform = optional_str(&params, &["platform"])
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::runner::device_platform().to_string());
                let offer = self
                    .user_identity
                    .create_device_link_offer(&device_id, &device_name, &platform)
                    .map_err(failed)?;
                RpcReply::value(&offer)
            }
            methods::APPROVE_DEVICE_LINK_OFFER => {
                let offer = parse_offer_params(&params)?;
                let answer = self
                    .user_identity
                    .approve_device_link_offer(&offer)
                    .map_err(failed)?;
                RpcReply::value(&answer)
            }
            methods::ACCEPT_DEVICE_LINK_ANSWER => {
                let answer = parse_answer_params(&params)?;
                let offer = match params.get("offer") {
                    Some(offer) => Some(parse_wire::<DeviceLinkOffer>(offer, "offer")?),
                    None => self
                        .user_identity
                        .pending_device_link_offer()
                        .map_err(failed)?,
                }
                .ok_or_else(|| {
                    RpcError::Failed("no pending device link offer on this device".into())
                })?;
                let this_device = self.doc_host.device_id();
                if offer.device_id != this_device {
                    return Err(RpcError::Failed(
                        "device link offer is for a different device id than this device".into(),
                    ));
                }
                if answer.grant.device_id != this_device {
                    return Err(RpcError::Failed(
                        "device link answer is for a different device id than this device".into(),
                    ));
                }
                let grant = self
                    .user_identity
                    .accept_device_link_answer(&offer, &answer)
                    .map_err(failed)?;
                // Answer with the grant itself at top level (a DeviceGrant)
                // and also under `grant` for callers that prefer an envelope.
                let grant_value = serde_json::to_value(&grant)
                    .map_err(|error| RpcError::Failed(format!("device grant: {error}")))?;
                let mut object = grant_value.as_object().cloned().unwrap_or_default();
                object.insert("grant".into(), grant_value);
                RpcReply::value(&Value::Object(object))
            }
            methods::LIST_DEVICE_GRANTS => {
                let grants: Vec<DeviceGrant> =
                    self.user_identity.list_device_grants().map_err(failed)?;
                RpcReply::value(&json!({ "grants": grants }))
            }
            _ => Err(RpcError::BadParams(format!(
                "unknown user identity method {method}"
            ))),
        }
    }
}
