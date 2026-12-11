//! Peer row writes (ADR 0084 §2, slice S2).
//!
//! `ApplyRowWrite {kind, id, set, delete?}` is the one write a peer may ask
//! this engine to make: the row it names must belong to this device. The
//! authority check is the workspace host's, so a peer cannot write a row that
//! belongs to a third device any more than this engine's own UI can.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyRowWriteParams {
    kind: String,
    id: String,
    #[serde(default)]
    set: BTreeMap<String, Value>,
    #[serde(default)]
    delete: bool,
}

impl EngineRpc {
    pub(super) fn apply_row_write(&self, params: Value) -> Result<RpcReply, RpcError> {
        let p: ApplyRowWriteParams = super::parse_params(params)?;
        let fields = self
            .workspace
            .apply_peer_row_write(&p.kind, &p.id, p.set, p.delete)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        RpcReply::value(&json!({
            "ok": true,
            "kind": p.kind,
            "id": p.id,
            "fields": fields,
        }))
    }
}
