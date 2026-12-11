//! The target's `AcceptSpawnIntent` (ADR 0084 §3.5, slice S4).
//!
//! One call carries the intent and its whole bundle. The target persists both,
//! claims the spawn id, applies the identity copy, creates the child chat,
//! queues the one `Run`, writes the `spawnReceipts` row, and only then answers.
//! A duplicate of the same `spawnId` returns the stored receipt; a claim whose
//! receipt does not exist yet is resumed by the same code path boot recovery
//! uses.

use serde::Deserialize;
use serde_json::Value;
use zeron_proto::spawn::{SpawnBundle, SpawnIntent};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcceptSpawnParams {
    intent: SpawnIntent,
    bundle: SpawnBundle,
}

impl EngineRpc {
    pub(super) fn accept_spawn_intent(&self, params: Value) -> Result<RpcReply, RpcError> {
        let p: AcceptSpawnParams = super::parse_params(params)?;
        let Some(spawns) = self.doc_host.spawns() else {
            return Err(RpcError::Failed(
                "this engine has no spawn store: it cannot accept a remote spawn".into(),
            ));
        };
        // Target-side checks are refusals, not silence: the bot reads the
        // reason in the spawn's error. A harness this device does not offer is
        // the first one the design names, and the wording is the design's:
        // "build-machine does not run `<harness>`" (S7).
        let mut refusals = Vec::new();
        if self.registry.resolve(p.intent.binding.harness).is_err() {
            refusals.push(format!(
                "{} does not run `{}`",
                self.doc_host.device_id(),
                p.intent.binding.harness.as_str()
            ));
        }
        if let Some(space) = &p.intent.space
            && !std::path::Path::new(&space.path).exists()
        {
            refusals.push(format!(
                "{} has no checkout of the project {} ({})",
                self.doc_host.device_id(),
                space.name,
                space.path
            ));
        }
        let receipt = if refusals.is_empty() {
            spawns.accept(
                &self.workspace,
                &self.doc_host,
                &p.intent,
                &p.bundle,
                Vec::new(),
            )
        } else {
            spawns.refuse(&self.workspace, &p.intent, &p.bundle, refusals.join("; "))
        }
        .map_err(|error| RpcError::Failed(error.to_string()))?;
        RpcReply::value(&receipt)
    }
}
