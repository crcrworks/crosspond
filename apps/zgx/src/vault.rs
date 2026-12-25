//! Local Vault, for Settings → Vault: what this device's vault holds, how its
//! key is kept, the kill switch, and the audit log.
//!
//! What scripts see / call (all answered by this device's engine; every
//! Local Vault method is local-only, and reveal never crosses IPC peers):
//!   `vault.list`              LocalVaultList { status, records, connections }
//!   `vault.reveal({ id })`    LocalVaultReveal { value } (person-only, in the
//!                             dedicated reveal dialog, audit-logged)
//!   `vault.delete({ id })`    LocalVaultDelete { deleted }
//!   `vault.delete_connection({ id })`
//!                             LocalVaultDeleteConnection { deleted }
//!   `vault.set_kill_switch({ enabled })`
//!                             LocalVaultSetKillSwitch → the new status
//!   `vault.audit`             LocalVaultAudit { entries }
//!   `vault.pending_fills`     BrowserLoginPending { requests } — metadata only
//!   `vault.approve_fill({ requestId, connectionId?, cancel? })`
//!                             BrowserLoginApprove { requestId, outcome }
//!   `vault.save_connection({ service, … })`  VaultConnectionSave (Settings)
//!   `vault.oauth_start({ … })`                VaultOAuthStart (Settings)
//!   `vault.oauth_complete({ state, code })`   VaultOAuthComplete (Settings)
//!   `vault.plugin_allow / plugin_revoke / plugin_connections`
//!   `vault.action_get / action_confirm` — one-time external-action confirmation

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
    host.async_action("vault.delete_connection", |args| {
        let id = args.field("id").map(text).unwrap_or_default();
        {
            let allowed = crate::plugins::preview::refuse("vault.delete_connection");
            async move {
                allowed?;
                if id.trim().is_empty() {
                    return Err("invalid".into());
                }
                let reply = engine::get()
                    .call("LocalVaultDeleteConnection", json!({ "id": id }))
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
    host.async_action("vault.pending_fills", |_| async {
        let reply = engine::get()
            .call("BrowserLoginPending", json!({}))
            .await
            .map_err(|error| outcome(&error))?;
        Ok(json_value(&reply))
    });
    host.async_action("vault.approve_fill", |args| {
        let request_id = args.field("requestId").map(text).unwrap_or_default();
        let connection_id = args
            .field("connectionId")
            .map(text)
            .filter(|v| !v.trim().is_empty());
        let cancel = matches!(args.field("cancel"), Some(Value::Bool(true)));
        let allowed = crate::plugins::preview::refuse("vault.approve_fill");
        async move {
            allowed?;
            if request_id.trim().is_empty() {
                return Err("invalid".into());
            }
            let mut params = json!({ "requestId": request_id, "cancel": cancel });
            if let Some(connection_id) = connection_id {
                params["connectionId"] = json!(connection_id);
            }
            let reply = engine::get()
                .call("BrowserLoginApprove", params)
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.save_connection", |args| {
        let params = crate::plugins::value_json(&args);
        let allowed = crate::plugins::preview::refuse("vault.save_connection");
        async move {
            allowed?;
            let reply = engine::get()
                .call("VaultConnectionSave", params)
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.oauth_start", |args| {
        let params = crate::plugins::value_json(&args);
        let allowed = crate::plugins::preview::refuse("vault.oauth_start");
        async move {
            allowed?;
            let reply = engine::get()
                .call("VaultOAuthStart", params)
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.oauth_complete", |args| {
        let state = args.field("state").map(text).unwrap_or_default();
        let code = args.field("code").map(text).unwrap_or_default();
        let allowed = crate::plugins::preview::refuse("vault.oauth_complete");
        async move {
            allowed?;
            if state.trim().is_empty() || code.trim().is_empty() {
                return Err("invalid".into());
            }
            let reply = engine::get()
                .call("VaultOAuthComplete", json!({ "state": state, "code": code }))
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.plugin_connections", |args| {
        let plugin_id = args.field("pluginId").map(text).unwrap_or_default();
        async move {
            if plugin_id.trim().is_empty() {
                return Err("invalid".into());
            }
            let reply = engine::get()
                .call("PluginVaultConnections", json!({ "pluginId": plugin_id }))
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.plugin_allow", |args| {
        let plugin_id = args.field("pluginId").map(text).unwrap_or_default();
        let connection_id = args.field("connectionId").map(text).unwrap_or_default();
        let actions: Vec<String> = args
            .field("actions")
            .map(|v| v.list().iter().map(text).collect())
            .unwrap_or_default();
        let allowed = crate::plugins::preview::refuse("vault.plugin_allow");
        async move {
            allowed?;
            if plugin_id.trim().is_empty() || connection_id.trim().is_empty() {
                return Err("invalid".into());
            }
            let reply = engine::get()
                .call(
                    "PluginVaultAllow",
                    json!({
                        "pluginId": plugin_id,
                        "connectionId": connection_id,
                        "actions": actions,
                    }),
                )
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.plugin_revoke", |args| {
        let plugin_id = args.field("pluginId").map(text).unwrap_or_default();
        let connection_id = args.field("connectionId").map(text).unwrap_or_default();
        let allowed = crate::plugins::preview::refuse("vault.plugin_revoke");
        async move {
            allowed?;
            if plugin_id.trim().is_empty() || connection_id.trim().is_empty() {
                return Err("invalid".into());
            }
            let reply = engine::get()
                .call(
                    "PluginVaultRevoke",
                    json!({ "pluginId": plugin_id, "connectionId": connection_id }),
                )
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.action_get", |args| {
        let confirmation_id = args.field("confirmationId").map(text).unwrap_or_default();
        async move {
            if confirmation_id.trim().is_empty() {
                return Err("invalid".into());
            }
            let reply = engine::get()
                .call("VaultActionGet", json!({ "confirmationId": confirmation_id }))
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
    host.async_action("vault.action_confirm", |args| {
        let confirmation_id = args.field("confirmationId").map(text).unwrap_or_default();
        let allow = matches!(args.field("allow"), Some(Value::Bool(true)));
        let allowed = crate::plugins::preview::refuse("vault.action_confirm");
        async move {
            allowed?;
            if confirmation_id.trim().is_empty() {
                return Err("invalid".into());
            }
            let reply = engine::get()
                .call(
                    "VaultActionConfirm",
                    json!({ "confirmationId": confirmation_id, "allow": allow }),
                )
                .await
                .map_err(|error| outcome(&error))?;
            Ok(json_value(&reply))
        }
    });
}
