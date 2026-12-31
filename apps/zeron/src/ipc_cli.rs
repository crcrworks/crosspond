//! `zeron sync` and `zeron quiesce`: the running engine's sync state and the
//! Cloud sleep handshake, over its local IPC.

/// `zeron sync`: dial the running engine's IPC and print per-room sync state.
/// The introspection surface every 2026-08 incident was missing — "is this
/// device's workspace room actually receiving?" as a one-liner.
/// `zeron quiesce`'s exit status when the engine is busy (EX_TEMPFAIL); the
/// edge's sleep workflow reads it (`QUIESCE_BUSY_EXIT`).
const QUIESCE_BUSY_EXIT: i32 = 75;

pub async fn quiesce_cli(ipc_port: u16, data_dir: &std::path::Path) -> anyhow::Result<()> {
    let client = zeron_rpc::connect_ipc(ipc_port, Some(data_dir))
        .await
        .map_err(|e| anyhow::anyhow!("no engine listening on 127.0.0.1:{ipc_port} ({e})"))?;
    let reply = client
        .call(zeron_rpc::methods::QUIESCE_FOR_SLEEP, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("QuiesceForSleep failed: {e}"))?;
    if reply["quiesced"].as_bool() == Some(true) {
        println!("quiesced");
        return Ok(());
    }
    eprintln!(
        "busy: {}",
        reply["busy"].as_str().unwrap_or("the engine is busy")
    );
    std::process::exit(QUIESCE_BUSY_EXIT);
}

pub async fn sync_cli(ipc_port: u16, data_dir: &std::path::Path) -> anyhow::Result<()> {
    let client = zeron_rpc::connect_ipc(ipc_port, Some(data_dir))
        .await
        .map_err(|e| {
            anyhow::anyhow!("no engine listening on 127.0.0.1:{ipc_port} ({e}) — is zeron running?")
        })?;
    let status = client
        .call(zeron_rpc::methods::SYNC_STATUS, serde_json::json!({}))
        .await
        .map_err(|e| anyhow::anyhow!("SyncStatus failed: {e}"))?;
    let now = status.get("nowMs").and_then(|v| v.as_i64()).unwrap_or(0);
    let age = |ms: i64| -> String {
        if ms <= 0 {
            return "never".into();
        }
        let s = (now - ms).max(0) / 1000;
        if s >= 3600 {
            format!("{}h{}m ago", s / 3600, (s % 3600) / 60)
        } else if s >= 60 {
            format!("{}m{}s ago", s / 60, s % 60)
        } else {
            format!("{s}s ago")
        }
    };
    let room_line = |room: Option<&serde_json::Value>| -> String {
        let Some(room) = room else {
            return "no room (dialing or edge-less)".into();
        };
        let get = |k: &str| room.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
        // REJECTED is loud and only shown when nonzero: rejected writes with
        // a fresh-looking room is exactly the latched-session wedge
        // (2026-08-04) this readout previously masked.
        let rejected = get("rejected");
        format!(
            "{} pushed {} · acked {} · rejoins {} probes {} resyncs {} drops {}{}",
            if room.get("connected").and_then(|v| v.as_bool()) == Some(true) {
                "connected ·"
            } else {
                "DISCONNECTED ·"
            },
            age(get("lastPushedMs")),
            age(get("lastAckMs")),
            get("rejoins"),
            get("probes"),
            get("fullResyncs"),
            get("disconnects"),
            if rejected > 0 {
                format!(" REJECTED {rejected}")
            } else {
                String::new()
            },
        )
    };
    println!(
        "Device:    {}",
        status
            .get("deviceId")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
    );
    println!(
        "Workspace: {}",
        room_line(status.get("workspace").filter(|v| !v.is_null()))
    );
    let chats = status
        .get("chats")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if chats.is_empty() {
        println!("Chats:     none open");
    }
    // Chat rooms speak chat2: cursor/head tell "am I caught up?", pending
    // tells "did my writes leave?", resets/rejected are the loud tells.
    let chat_line = |room: Option<&serde_json::Value>| -> String {
        let Some(room) = room else {
            return "no room (dialing or edge-less)".into();
        };
        let get = |k: &str| room.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        let resets = get("serverResets");
        let rejected = get("rejected");
        format!(
            "{} cursor {}/{} · pending {} · rows {} ({}KB) · rejoins {} drops {}{}{}",
            if room.get("connected").and_then(|v| v.as_bool()) == Some(true) {
                "connected ·"
            } else {
                "DISCONNECTED ·"
            },
            get("cursor"),
            get("headSeq"),
            get("pendingPushes"),
            get("rowCount"),
            get("rowBytes") / 1024,
            get("rejoins"),
            get("disconnects"),
            if resets > 0 {
                format!(" RESETS {resets}")
            } else {
                String::new()
            },
            if rejected > 0 {
                format!(" REJECTED {rejected}")
            } else {
                String::new()
            },
        )
    };
    for chat in &chats {
        println!(
            "Chat {}: {}",
            chat.get("chatId")
                .and_then(|v| v.as_str())
                .map(|s| &s[..s.len().min(8)])
                .unwrap_or("?"),
            chat_line(chat.get("room").filter(|v| !v.is_null()))
        );
    }
    Ok(())
}

/// `zeron vm exec|status|stop|reset`: a bot's VM through the running engine.
/// Requires a bot run token file (`ZERON_IPC_TOKEN_FILE`); a person's shell has
/// none and is refused, so human terminal access is out of scope.
pub async fn vm_cli(
    command: zeron_cli::VmCommand,
    default_port: u16,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let has_run_token = std::env::var_os(zeron_rpc::ipc_auth::TOKEN_FILE_ENV)
        .is_some_and(|value| !value.to_string_lossy().trim().is_empty());
    if !has_run_token {
        anyhow::bail!(
            "`zeron vm` is for a bot's own run: no bot run token (`{}`) is set in this shell; human terminal access is not supported",
            zeron_rpc::ipc_auth::TOKEN_FILE_ENV
        );
    }
    let port = std::env::var("ZERON_IPC_PORT")
        .ok()
        .and_then(|port| port.trim().parse::<u16>().ok())
        .unwrap_or(default_port);
    let client = zeron_rpc::connect_ipc_as_agent(port, Some(data_dir))
        .await
        .map_err(|err| {
            anyhow::anyhow!("no engine accepting this bot run token on 127.0.0.1:{port} ({err})")
        })?;
    let isolation = |isolated: bool| {
        if isolated { "isolated" } else { "bot" }
    };
    match command {
        zeron_cli::VmCommand::Exec {
            isolated,
            timeout,
            cwd,
            stdin,
            command,
        } => {
            let line = command.join(" ");
            let mut params = serde_json::json!({
                "action": "exec",
                "command": line,
                "isolation": isolation(isolated),
                "profile": "headless",
            });
            if let Some(timeout) = timeout {
                params["timeoutSecs"] = serde_json::json!(timeout);
            }
            if let Some(cwd) = cwd.filter(|cwd| !cwd.trim().is_empty()) {
                params["cwd"] = serde_json::json!(cwd);
            }
            if let Some(stdin) = stdin {
                params["stdin"] = serde_json::json!(stdin);
            }
            let reply = client
                .call(zeron_rpc::methods::DESKTOP, params)
                .await
                .map_err(|err| anyhow::anyhow!("`zeron vm exec` failed: {err}"))?;
            print!(
                "{}",
                reply
                    .get("stdout")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
            );
            eprint!(
                "{}",
                reply
                    .get("stderr")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
            );
            let code = reply
                .get("exitCode")
                .and_then(|value| value.as_i64())
                .unwrap_or(1) as i32;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        zeron_cli::VmCommand::Status { isolated } => {
            let reply = client
                .call(
                    zeron_rpc::methods::DESKTOP,
                    serde_json::json!({ "action": "status", "isolation": isolation(isolated) }),
                )
                .await
                .map_err(|err| anyhow::anyhow!("`zeron vm status` failed: {err}"))?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(())
        }
        zeron_cli::VmCommand::Stop { isolated } => {
            let reply = client
                .call(
                    zeron_rpc::methods::DESKTOP,
                    serde_json::json!({ "action": "stop", "isolation": isolation(isolated) }),
                )
                .await
                .map_err(|err| anyhow::anyhow!("`zeron vm stop` failed: {err}"))?;
            println!(
                "{}",
                reply
                    .get("owner")
                    .and_then(|value| value.as_str())
                    .unwrap_or("stopped")
            );
            Ok(())
        }
        zeron_cli::VmCommand::Reset => {
            let reply = client
                .call(
                    zeron_rpc::methods::DESKTOP,
                    serde_json::json!({ "action": "reset", "isolation": "bot" }),
                )
                .await
                .map_err(|err| anyhow::anyhow!("`zeron vm reset` failed: {err}"))?;
            println!(
                "{}",
                reply
                    .get("owner")
                    .and_then(|value| value.as_str())
                    .unwrap_or("reset")
            );
            Ok(())
        }
    }
}
