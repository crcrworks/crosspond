//! What the `zeron` app/CLI and the `zeron-engine` background engine share
//! that needs the engine: its env-resolved configuration, the allocator, the
//! MCP bridge agents run, the background engine's entry point, and the
//! subcommands that run the engine's code here (`zeron_cli::EngineCommand`).
//! The command line itself, paths, logging and the rest are `zeron_cli`'s.

#[cfg(target_os = "macos")]
pub mod allocator;
pub mod auth_cli;
pub mod background;
pub mod engine_commands;
pub mod ipc_cli;
pub mod mcp_cli;
pub mod plugin_cli;

pub use engine_commands::run_engine_command;
pub use zeron_cli::{
    DEFAULT_EDGE_URL, DEFAULT_WORKOS_CLIENT_ID, edge_url_from_env, init_logging,
    long_running_setup, open_log_file, paths, workos_client_id_from_env,
};

/// mimalloc, macOS only: libmalloc never returns the streaming churn's
/// high-water pages, so transient allocation became permanent RSS
/// (docs/memory-plan.md §1). Pinned to mimalloc v2 in the workspace manifest —
/// the crate's default v3 has the same pathology (churn retained as permanent
/// RSS, ~6x glibc's growth on identical workloads, no idle recovery). Linux
/// measured flat on glibc, so it keeps the system allocator. Its regions are
/// tagged as heap, not GPU memory ([`allocator`]).
#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: allocator::Allocator = allocator::Allocator;

/// The env-resolved engine configuration shared by `headless`, `login`,
/// `logout`, and `status` — one resolution so the CLI auth commands always
/// operate on the exact session the daemon will load.
pub fn engine_config_from_env() -> zeron_engine::EngineConfig {
    // (Every way an engine starts here resolves its configuration first.)
    #[cfg(target_os = "macos")]
    zeron_engine::heap::set_trim(allocator::trim);
    // Dev-mode bearer (no WorkOS): an explicit token enables sync.
    let edge_token = std::env::var("ZERON_EDGE_TOKEN").ok();
    zeron_engine::EngineConfig {
        data_dir: paths::data_dir(),
        edge_url: edge_url_from_env(),
        ipc_port: zeron_cli::ipc_port_from_env(),
        default_harness: harness_from_env(),
        // WorkOS mode: the signed-in session's org wins; ZERON_ORG_ID (dev
        // default "dev-org") scopes the workspace room otherwise.
        org_id: std::env::var("ZERON_ORG_ID").ok(),
        // Real auth against production by default; see
        // `workos_client_id_from_env` for the dev-mode escape hatches.
        workos_client_id: workos_client_id_from_env(&edge_token),
        edge_token,
        direct: direct_serve_from_env(),
        // A device that works *through* a host rather than serving one
        // (issue #436 §3): the interface's Settings → Devices keeps the list,
        // and this is the string it would dial if one were named here.
        direct_host: direct_host_from_env(),
        direct_hosts_file: std::env::var("ZERON_DIRECT_HOSTS_FILE")
            .ok()
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from),
    }
}

/// `ZERON_DIRECT_HOST`: the `crosspond-sync://…` string this engine dials
/// instead of the edge. Unset, the engine reads the host its own book marks
/// active (`<data dir>/direct-hosts.json`, written by `ActivateDirectHost`),
/// so switching hosts needs no environment at all.
fn direct_host_from_env() -> Option<String> {
    std::env::var("ZERON_DIRECT_HOST")
        .ok()
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty())
}

/// Direct sync (ADR 0038), opt-in: `ZERON_DIRECT_SYNC=1` (or an explicit
/// `ZERON_DIRECT_SYNC_PORT`) makes this engine serve the sync rooms itself.
///
/// - `ZERON_DIRECT_SYNC_HOST` is the address a pairing string advertises. Unset
///   with Tailscale up, the host advertises its MagicDNS name; unset with no
///   tailnet, this machine's name (issue #436 §4 — never `gethostname`, never
///   `"Local"`).
/// - `ZERON_DIRECT_SYNC_BIND` is where it listens, which is independent of the
///   advertised name (issue #436 §3): `tailnet` (the tailnet address plus
///   loopback), `loopback`, or an explicit IP — including `0.0.0.0`, which is
///   an operator's deliberate choice and not a default.
fn direct_serve_from_env() -> Option<zeron_engine::DirectServeConfig> {
    let enabled = match std::env::var("ZERON_DIRECT_SYNC") {
        Ok(value) => !(value == "0" || value.eq_ignore_ascii_case("false")),
        Err(_) => std::env::var_os("ZERON_DIRECT_SYNC_PORT").is_some(),
    };
    if !enabled {
        return None;
    }
    let port = std::env::var("ZERON_DIRECT_SYNC_PORT")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(zeron_engine::DirectServeConfig::DEFAULT_PORT);
    let configured_host = std::env::var("ZERON_DIRECT_SYNC_HOST")
        .ok()
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty());
    // Discovery is on unless an operator set the advertised name themselves:
    // that setting means "advertise exactly this", not "also ask Tailscale".
    let discover_tailscale = configured_host.is_none()
        && std::env::var("ZERON_DIRECT_SYNC_TAILSCALE")
            .map(|value| !(value == "0" || value.eq_ignore_ascii_case("false")))
            .unwrap_or(true);
    let mut config = zeron_engine::DirectServeConfig::new(port)
        .with_discover_tailscale(discover_tailscale)
        .with_bind(direct_bind_from_env(discover_tailscale));
    if let Some(host) = configured_host {
        config = config.with_host(host);
    }
    Some(config)
}

/// `ZERON_DIRECT_SYNC_BIND`: the escape hatch (issue #436 §3). Defaults to the
/// tailnet address when discovery says a tailnet is up, loopback otherwise —
/// never `0.0.0.0`, which a listener that advertises a host name used to take
/// without anyone asking for it.
fn direct_bind_from_env(discover_tailscale: bool) -> zeron_engine::DirectBind {
    match std::env::var("ZERON_DIRECT_SYNC_BIND")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .as_deref()
    {
        Some("loopback") => zeron_engine::DirectBind::Loopback,
        Some("tailnet") => zeron_engine::DirectBind::Tailnet,
        Some("all") | Some("any") => {
            zeron_engine::DirectBind::Address(std::net::IpAddr::V4(
                std::net::Ipv4Addr::UNSPECIFIED,
            ))
        }
        Some(address) => match address.parse() {
            Ok(address) => zeron_engine::DirectBind::Address(address),
            Err(_) => {
                tracing::warn!(
                    %address,
                    "ZERON_DIRECT_SYNC_BIND is not an IP; listening on loopback"
                );
                zeron_engine::DirectBind::Loopback
            }
        },
        None if discover_tailscale && tailnet_is_up() => zeron_engine::DirectBind::Tailnet,
        None => zeron_engine::DirectBind::Loopback,
    }
}

fn tailnet_is_up() -> bool {
    zeron_sync::tailscale::read_status()
        .map(|status| status.is_running())
        .unwrap_or(false)
}

/// `ZERON_HARNESS` (kebab-case id) picks the default harness for chats without a
/// config row and for anything a fresh profile seeds with — `mock` powers the
/// e2e smoke; with nothing set the engine's fallback is `claude-code`, which a
/// fresh profile only keeps when this device actually has it (the settings bot
/// seeds onto an installed harness instead: `settings_bot::seed_harness`).
pub fn harness_from_env() -> zeron_engine::HarnessId {
    match std::env::var("ZERON_HARNESS").as_deref().map(str::trim) {
        Ok("mock") => zeron_engine::HarnessId::Mock,
        Ok("codex") => zeron_engine::HarnessId::Codex,
        Ok("cursor") => zeron_engine::HarnessId::Cursor,
        Ok("devin") => zeron_engine::HarnessId::Devin,
        Ok("grok") => zeron_engine::HarnessId::Grok,
        Ok("hermes") => zeron_engine::HarnessId::Hermes,
        Ok("pi") => zeron_engine::HarnessId::Pi,
        Ok("antigravity") => zeron_engine::HarnessId::Antigravity,
        Ok("muse") => zeron_engine::HarnessId::Muse,
        _ => zeron_engine::HarnessId::ClaudeCode,
    }
}

/// `zeron mcp`: one bridge per agent session, and it only relays — stdio
/// requests out to the engine over IPC and replies back. Two workers keep a
/// burst of parallel tool calls (large replies to encode) close to per-core
/// speed without a worker per core in every agent's bridge.
pub fn run_mcp() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut config = zeron_mcp::McpConfig::from_env();
    // The engine's IPC bearer lives in its data dir (the injected
    // ZERON_IPC_TOKEN_FILE wins when present).
    config.data_dir.get_or_insert_with(paths::data_dir);
    runtime.block_on(zeron_mcp::run(config))
}
