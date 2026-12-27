//! Local Vault, for Settings → Vault: what this device's vault holds, how its
//! key is kept, the kill switch, and the audit log.
//!
//! What scripts see / call (all answered by this device's engine; every
//! Local Vault method is local-only, and reveal never crosses IPC peers):
//!   `vault.list`              LocalVaultList { status, records, connections }
//!   `vault.reveal({ id })`    LocalVaultReveal { value } (person-only, in the
//!                             dedicated reveal dialog, audit-logged)
//!   `vault.delete({ id })`    LocalVaultDelete { deleted }
//!   `vault.set_kill_switch({ enabled })`
//!                             LocalVaultSetKillSwitch → the new status
//!   `vault.audit`             LocalVaultAudit { entries }

use serde_json::json;
use zgx_script::{ScriptHost, Value};

use crate::auth::text;
use crate::engine;
use crate::plugins::json_value;

fn outcome(error: &str) -> String {
    engine::outcome(error).to_string()
}

pub fn install(host: &ScriptHost) {
    host.async_action("vault.list", |_| async {
        let reply = engine::get()
            .call("LocalVaultList", json!({}))
            .await
            .map_err(|error| outcome(&error))?;
        Ok(json_value(&reply))
    });
    host.async_action("vault.reveal", |args| {
        let id = args.field("id").map(text).unwrap_or_default();
        {
            let allowed = crate::plugins::preview::refuse("vault.reveal");
            async move {
                allowed?;
                if id.trim().is_empty() {
                    return Err("invalid".into());
                }
                let reply = engine::get()
                    .call("LocalVaultReveal", json!({ "id": id }))
                    .await
                    .map_err(|error| outcome(&error))?;
                Ok(json_value(&reply))
            }
        }
    });
    host.async_action("vault.delete", |args| {
        let id = args.field("id").map(text).unwrap_or_default();
        {
            let allowed = crate::plugins::preview::refuse("vault.delete");
            async move {
                allowed?;
                if id.trim().is_empty() {
                    return Err("invalid".into());
                }
                let reply = engine::get()
                    .call("LocalVaultDelete", json!({ "id": id }))
                    .await
                    .map_err(|error| outcome(&error))?;
                Ok(json_value(&reply))
            }
        }
    });
    host.async_action("vault.set_kill_switch", |args| {
        let enabled = matches!(args.field("enabled"), Some(Value::Bool(true)));
        {
            let allowed = crate::plugins::preview::refuse("vault.set_kill_switch");
            async move {
                allowed?;
                let reply = engine::get()
                    .call("LocalVaultSetKillSwitch", json!({ "enabled": enabled }))
                    .await
                    .map_err(|error| outcome(&error))?;
                Ok(json_value(&reply))
            }
        }
    });
    host.async_action("vault.audit", |_| async {
        let reply = engine::get()
            .call("LocalVaultAudit", json!({}))
            .await
            .map_err(|error| outcome(&error))?;
        Ok(json_value(&reply))
    });
}
