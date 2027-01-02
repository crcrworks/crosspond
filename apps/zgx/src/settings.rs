//! Settings' calls (ui/screens/settings): the account's profile and its
//! organization on the edge, as the account (src/auth.rs's bearer), and this
//! Mac's settings the engine keeps (commit credit, where worktrees go, which
//! model names threads). Each rejects with an outcome word as its `message`
//! (offline, signed_out, refused, invalid, self, not_found, rate_limited,
//! failed).
//!
//!   account.me                          { first_name, last_name, name, email,
//!                                         title?, avatar? }
//!   account.rename(name)                the same, renamed
//!   account.set_title(title)            the same, its title set ("" clears it)
//!   account.photo_size({ path })        { w, h }: a picture's size, to crop it
//!   account.set_photo({ path, x, y, side }) the square at x, y (pixels) cut
//!                                       from the picture, made 512 at most,
//!                                       as your photo: the profile
//!   account.remove_photo                the profile, without one
//!   account.upload_image({ path, x, y, side })
//!                                       an image of yours for something of
//!                                       yours (a project's icon): the square
//!                                       cut as a photo's, 256 at most, kept
//!                                       by the edge; its https URL
//!   account.delete_image({ url })       one of those, gone (true), when it
//!                                       is the edge's and yours
//!   account.photo_file({ url })         a photo's local copy (a script's
//!                                       `ui.image` takes files only): fetched
//!                                       once, kept by the URL's hash; nil if
//!                                       it can't be had
//!   account.delete({ confirm })         the account deleted by the engine
//!                                       (`DeleteAccount`, your address typed
//!                                       back; it answers {ok, error?}). Refused
//!                                       step_up_required until
//!                                       you've just signed in again (R16: no
//!                                       local agent can delete it), last_admin
//!                                       while you're the only admin of an org
//!                                       others are in, busy, try_again
//!   account.delete_signed_in({ confirm }) the same after signing in again: the
//!                                       engine's sign-in page (`StepUp`) opened
//!                                       in the browser, then the deletion
//!                                       retried until it lands; cancelled
//!                                       (account.cancel_step_up), timed_out
//!   account.cancel_step_up              stops waiting for that sign-in
//!   account.signing_keys                { keys = { { key, fingerprint,
//!                                         device_name, this_device,
//!                                         created_at, revoked_at? } },
//!                                         new_keys = { key } }: the keys the
//!                                         account's devices sign plugins and
//!                                         templates with (the engine's
//!                                         `PluginSigningKey`; times in seconds),
//!                                         and those added on other devices
//!                                         since this one last looked
//!   account.revoke_key(key)             one of them revoked
//!   account.members(organization_id)    { { id, name, email, role, you,
//!                                         avatar?, username?, joined_at? } }
//!   account.remove_member({ organization_id, id })
//!   account.set_role({ organization_id, id, role })
//!   account.invitations(organization_id) { { id, email, state, expires_at,
//!                                         created_at } }
//!   account.revoke_invite({ organization_id, id })
//!   account.resend_invite({ organization_id, id })
//!   account.rename_org({ organization_id, name })
//!   settings.engine({ method, params })  one of the engine's settings
//!                                         methods (ENGINE_METHODS), its answer
//!   settings.direct_sync                this host's direct-sync pairing
//!                                         string (ADR 0038), read-only
//!   settings.set_direct_sync({ enabled } | { kind })
//!                                         persist the direct-sync ON/OFF
//!                                         toggle (issue #626) or connection
//!                                         kind: "local" | "tailscale" (#650)
//!   settings.direct_sync_qr             that string as QR modules, for a
//!                                         phone to scan: { width, rows }
//!   notifications.get / .set({ desktop?, background_only?, agent_updates? })
//!                                       the banners the engine posts
//!   sound.play(kind)                    a chime: done, request, attention
//!   wallpaper.keep({ path })            a new chat's background image: a
//!                                       copy of the picked file kept in the
//!                                       engine's data folder (the shipping
//!                                       app's managed copy), checked to
//!                                       decode first: { path, name, w, h }
//!   wallpaper.forget({ path })          a copy `keep` made, removed (nothing
//!                                       outside that folder is touched)
//!
//! An id here is a membership's or an invitation's: no account's id reaches
//! the scripts.

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

use crate::auth::text;
use crate::engine;
use crate::plugins::{json_value, value_json};

type Outcome = &'static str;

/// The engine's methods Settings may call: this Mac's own settings.
const ENGINE_METHODS: &[&str] = &[
    // Shared Bot v2 (PR 7): create a Shared Bot, invite and accept invitations,
    // and revoke a member's whole membership (device revoke is separate).
    "CreateSharedBot",
    "SharedBotInvite",
    "AcceptSharedBotInvite",
    "RevokeSharedBotMember",
    "RevokeSharedBotMemberDevice",
    "ApproveSharedBotMemberDevice",
    "LinkSharedBotDevice",
    "ListSharedBotMemberDevices",
    // Shared Bot v2 (PR 1): this device's User ID, device-link offer/answer,
    // and accepted device grants. Local app only.
    "CreateUserId",
    "GetUserId",
    "CreateDeviceLinkOffer",
    "ApproveDeviceLinkOffer",
    "AcceptDeviceLinkAnswer",
    "ListDeviceGrants",
    // Shared Bot v2 (PR 3): owner-only room management.
    "CreateSharedRoom",
    "UpdateSharedRoom",
    "SetSharedRoomArchived",
    // Shared Bot v1 (PR 5): explicit post/confirm, the device-local outbox,
    // and linking a local bot. The engine owns redaction and provenance.
    "PreviewSharedMessage",
    "EnqueueSharedOutboxItem",
    "ListSharedOutbox",
    "FlushSharedOutbox",
    "DiscardSharedOutboxItem",
    "SubmitSharedMessage",
    // Shared Bot v2 (PR 4): shared memory edit proposals.
    "SubmitSharedMemoryProposal",
    "DeclineSharedMemoryProposal",
    "WithdrawSharedMemoryProposal",
    "LinkSharedBot",
    "UnlinkSharedBot",
    "SendSharedMessageToLocalBot",
    // Shared Bot v1 (PR 6): owner-only shared memory diff preview/approval,
    // retained revision rollback, and provenance-quoted use in a local bot.
    "PreviewSharedMemoryEdit",
    "ApplySharedMemoryEdit",
    "RollbackSharedMemoryEntry",
    "SendSharedMemoryEntryToLocalBot",
    "GetCommitCredit",
    "SetCommitCredit",
    "GetWorktreeSettings",
    "SetWorktreeSettings",
    // The thread limits for bots (issue #406): this device's defaults, under
    // each bot's own overrides.
    "GetThreadLimits",
    "SetThreadLimits",
    // How a message sent while a turn runs is delivered (issue #428): this
    // device's default for plain chats, and what a bot with no choice of its
    // own follows.
    "GetSendMode",
    "SetSendMode",
    "GetTitleSettings",
    "SetTitleSettings",
    "GetNativeSubagents",
    "SetNativeSubagents",
    "GetCodeMode",
    "SetCodeMode",
    // Which agents run with only Crosspond's MCP servers (their own hidden).
    "GetZeronMcpOnly",
    "SetZeronMcpOnly",
    // Whether this device's agents delegate in the background.
    "GetAsyncDelegation",
    "SetAsyncDelegation",
    // "Keep Crosspond running after you quit" (src/quit_prompt.rs).
    "GetBackgroundSettings",
    "SetBackgroundSettings",
    // Whether this window has the keys: banners set to "only when in the
    // background" hold while it does.
    "SetViewportFocus",
    // This host's direct-sync pairing string, for Settings → Devices (ADR
    // 0038): read-only, answered by this device's own engine. The string is a
    // credential — the page masks it, and it never goes to a log.
    "GetDirectSync",
    "SetDirectSyncEnabled",
    "SetDirectSyncKind",
    // Direct sync's other half (issue #436): the devices this host lets in and
    // the pairing asks waiting for a person, the hosts this device paired with
    // (and which one it works through), the tailnet's discovery sweep, and what
    // a pasted pairing string claims.
    "ListDirectDevices",
    "ResolveDirectDevice",
    "ScanDirectHosts",
    "ValidateDirectPairing",
    "ListDirectHosts",
    "AddDirectHost",
    "EnrollDirectPeer",
    "ActivateDirectHost",
    "DeactivateDirectHost",
    "RemoveDirectHost",
];

pub fn install(_cx: &mut WindowContext, host: &ScriptHost) {
    // This device's plugin/template signing key and the keys it knows, taken
    // from the engine. A key is a key: there is no account around it any
    // more, and a package is verified by its own signature (ADR 0083,
    // issue #436 phase 4). The edge's profile, organizations, members,
    // invitations, photos and account deletion went with it.
    host.async_action("account.signing_keys", |_| {
        let allowed = crate::plugins::preview::refuse("account.signing_keys");
        async move {
        allowed?;
        let answer = engine::get()
            .call("PluginSigningKey", json!({ "keys": true }))
            .await
            .map_err(|error| engine::outcome(&error))?;
        Ok(json_value(&signing_keys(&answer)))
        }
    });
    host.async_action("account.revoke_key", |key| {
        let key = text(&key);
        {
            let allowed = crate::plugins::preview::refuse("account.revoke_key");
            async move {
            allowed?;
            if key.trim().is_empty() {
                return Err("invalid".into());
            }
            engine::get()
                .call("PluginSigningKey", json!({ "revoke": key }))
                .await
                .map(|_| Value::Bool(true))
                .map_err(|error| engine::outcome(&error).into())
            }
        }
    });
    host.async_action("notifications.get", |_| async {
        // None yet: the engine's defaults (all on). There but unreadable:
        // said, not answered with defaults that aren't what it holds.
        let prefs = match ui_settings_path().map(|path| read_settings_at(&path)) {
            Some(Ok(Some(prefs))) => prefs,
            Some(Ok(None)) => json!({}),
            Some(Err(())) | None => return Err("failed".to_string()),
        };
        let flag = |key: &str| Value::Bool(prefs[key].as_bool().unwrap_or(true));
        Ok(Value::record([
            ("desktop", flag(BANNERS)),
            ("background_only", flag(BACKGROUND_ONLY)),
            ("agent_updates", flag(AGENT_UPDATES)),
        ]))
    });
    host.async_action("notifications.set", |args| {
        let mut changes = serde_json::Map::new();
        for (field, key) in [
            ("desktop", BANNERS),
            ("background_only", BACKGROUND_ONLY),
            ("agent_updates", AGENT_UPDATES),
        ] {
            if let Some(Value::Bool(on)) = args.field(field) {
                changes.insert(key.into(), Json::Bool(*on));
            }
        }
        async move {
            write_ui_settings(changes)
                .map(|()| Value::Nil)
                .map_err(|()| "failed".to_string())
        }
    });
    // A session's chime, the shipping app's own: "done", "request" (an
    // agent waiting on you) or "attention" (failed, or the connection gone).
    host.action("sound.play", |kind| {
        let data: &'static [u8] = match text(&kind).as_str() {
            "done" => SOUND_DONE,
            "request" => SOUND_REQUEST,
            "attention" => SOUND_ATTENTION,
            _ => return,
        };
        std::thread::spawn(move || play(data));
    });
    // A new chat's background image, as the shipping app keeps it
    // (settings.rs `install_new_thread_composer_background`): a copy of its
    // own, so moving or deleting the original leaves the wallpaper as it is.
    host.async_action("wallpaper.keep", |args| {
        let path = args.field("path").map(text).unwrap_or_default();
        async move {
            if !std::path::Path::new(&path).is_absolute() {
                return Err("invalid".to_string());
            }
            let dir = engine::data_dir().ok_or("failed")?.join(WALLPAPER_DIR);
            let kept = off_thread(move || keep_wallpaper(&path, &dir, screen_pixels()))
                .await
                .ok_or("failed")??;
            Ok(Value::record([
                ("path", Value::from(kept.path.as_str())),
                ("name", Value::from(kept.name.as_str())),
                ("w", Value::from(kept.w as f64)),
                ("h", Value::from(kept.h as f64)),
            ]))
        }
    });
    host.action("wallpaper.forget", |args| {
        let path = args.field("path").map(text).unwrap_or_default();
        if let Some(dir) = engine::data_dir() {
            forget_wallpaper(&path, &dir.join(WALLPAPER_DIR));
        }
    });
    crate::quit_prompt::install(host);
    host.async_action("settings.engine", |args| {
        let method = args.field("method").map(text).unwrap_or_default();
        let params = args.field("params").map(value_json).unwrap_or(json!({}));
        async move {
            if !ENGINE_METHODS.contains(&method.as_str()) {
                return Err("refused".into());
            }
            let params = if params.is_object() {
                params
            } else {
                json!({})
            };
            engine::get()
                .call(&method, params)
                .await
                // (A send mode written here is what the next send reads: the
                // composer's own copy is refreshed rather than left to a
                // restart — issue #428.)
                .map(|answer| {
                    if method == "SetSendMode" {
                        crate::chat::send_mode_changed();
                    }
                    json_value(&answer)
                })
                .map_err(|error| {
                    // An engine too old for the method: said as what to do.
                    if error.to_ascii_lowercase().contains("unknown method") {
                        "outdated".into()
                    } else {
                        engine::outcome(&error).into()
                    }
                })
        }
    });
    // Settings → Devices: this host's direct-sync string (ADR 0038), the same
    // one `<data dir>/direct/pairing.txt` holds, and never this page's own
    // reading of that file: the engine knows the host it advertises. Read-only.
    host.async_action("settings.direct_sync", |_| {
        let allowed = crate::plugins::preview::refuse("settings.direct_sync");
        async move {
            allowed?;
            direct_sync().await.map(|status| json_value(&status))
        }
    });
    // The same string as a QR code (issue #531), for a phone to scan instead
    // of pasting it: `{ width, rows }`, each row a string of "1" (dark) and
    // "0". Asked for only while the page shows the code, built here rather
    // than in the script so no QR encoder rides in the window, and never
    // written to a file: the string is a credential.
    host.async_action("settings.direct_sync_qr", |_| {
        let allowed = crate::plugins::preview::refuse("settings.direct_sync_qr");
        async move {
            allowed?;
            let status = direct_sync().await?;
            let pairing = status
                .get("pairing")
                .and_then(Json::as_str)
                .ok_or_else(|| "off".to_string())?;
            pairing_qr(pairing).map(|qr| json_value(&qr))
        }
    });
    // Settings → Devices' direct-sync ON/OFF toggle (issue #626) and
    // connection kind (issue #650): persist the explicit choice; the
    // listener picks it up on the restart the page asks for right after. An
    // explicit environment setting still wins.
    host.async_action("settings.set_direct_sync", |args| {
        let allowed = crate::plugins::preview::refuse("settings.set_direct_sync");
        let enabled = match args.field("enabled") {
            Some(Value::Bool(enabled)) => Some(*enabled),
            _ => None,
        };
        let kind = args
            .field("kind")
            .map(text)
            .map(|kind| kind.trim().to_owned())
            .filter(|kind| !kind.is_empty());
        async move {
            allowed?;
            let (method, params) = match (enabled, kind) {
                (Some(enabled), None) => ("SetDirectSyncEnabled", json!({ "enabled": enabled })),
                (None, Some(kind)) => ("SetDirectSyncKind", json!({ "kind": kind })),
                _ => return Err("invalid".to_string()),
            };
            engine::get()
                .call(method, params)
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    install_direct_sync(host);
}

/// The words an engine too old for a method (or away) is answered with, so a
/// page says what to do instead of "failed".
fn engine_word(error: &str) -> String {
    if error.to_ascii_lowercase().contains("unknown method") {
        "outdated".into()
    } else {
        engine::outcome(error).into()
    }
}

/// Settings → Devices' direct-sync calls (ADR 0038, ADR 0077, issue #436):
/// this device's own engine answers all of them, `method` a key of
/// [`ENGINE_METHODS`], `params` its arguments. Registered once so the page
/// has one promise per action rather than one Rust closure per method.
fn install_direct_sync(host: &ScriptHost) {
    // The host's side: the devices this machine lets in, and the pairing asks
    // waiting for a person (issue #436 §4). The list never carries a bearer.
    host.async_action("settings.direct_devices", |_| {
        let allowed = crate::plugins::preview::refuse("settings.direct_devices");
        async move {
            allowed?;
            engine::get()
                .call("ListDirectDevices", json!({}))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    // A person's decision on the host: approve (`{requestId, approve: true}`)
    // or refuse one ask, or revoke one paired device (`{deviceId}`).
    host.async_action("settings.resolve_direct_device", |args| {
        let allowed = crate::plugins::preview::refuse("settings.resolve_direct_device");
        let id = args.field("id").map(text).unwrap_or_default();
        // (`approve` absent is a revoke; a request id with `approve: false`
        // is a refusal. The page says which of the three it is asking.)
        let kind = args.field("kind").map(text).unwrap_or_default();
        async move {
            allowed?;
            if id.trim().is_empty() {
                return Err("invalid".to_string());
            }
            let params = match kind.as_str() {
                "approve" => json!({ "requestId": id, "approve": true }),
                "refuse" => json!({ "requestId": id, "approve": false }),
                _ => json!({ "deviceId": id }),
            };
            engine::get()
                .call("ResolveDirectDevice", params)
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    // The device's side: the hosts this machine paired with, which one it
    // works through, and the discovery sweep and paste validation that fill
    // the list (issue #436 §2, §3).
    host.async_action("settings.direct_hosts", |_| {
        let allowed = crate::plugins::preview::refuse("settings.direct_hosts");
        async move {
            allowed?;
            engine::get()
                .call("ListDirectHosts", json!({}))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    host.async_action("settings.direct_discover", |_| {
        let allowed = crate::plugins::preview::refuse("settings.direct_discover");
        async move {
            allowed?;
            engine::get()
                .call("ScanDirectHosts", json!({}))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    host.async_action("settings.direct_validate", |args| {
        let allowed = crate::plugins::preview::refuse("settings.direct_validate");
        let pairing = args.field("pairing").map(text).unwrap_or_default();
        async move {
            allowed?;
            if pairing.trim().is_empty() {
                return Err("invalid".to_string());
            }
            engine::get()
                .call("ValidateDirectPairing", json!({ "pairing": pairing }))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    host.async_action("settings.add_direct_host", |args| {
        let allowed = crate::plugins::preview::refuse("settings.add_direct_host");
        let pairing = args.field("pairing").map(text).unwrap_or_default();
        let name = args.field("name").map(text).filter(|n| !n.trim().is_empty());
        let platform = args.field("platform").map(text).filter(|p| !p.trim().is_empty());
        async move {
            allowed?;
            if pairing.trim().is_empty() {
                return Err("invalid".to_string());
            }
            let mut params = json!({ "pairing": pairing });
            if let Some(name) = name {
                params["name"] = Json::String(name);
            }
            if let Some(platform) = platform {
                params["platform"] = Json::String(platform);
            }
            engine::get()
                .call("AddDirectHost", params)
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    host.async_action("settings.enroll_direct_peer", |args| {
        let allowed = crate::plugins::preview::refuse("settings.enroll_direct_peer");
        let id = args.field("id").map(text).unwrap_or_default();
        async move {
            allowed?;
            if id.trim().is_empty() {
                return Err("invalid".to_string());
            }
            engine::get()
                .call("EnrollDirectPeer", json!({ "id": id }))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    host.async_action("settings.activate_direct_host", |args| {
        let allowed = crate::plugins::preview::refuse("settings.activate_direct_host");
        let id = args.field("id").map(text).unwrap_or_default();
        async move {
            allowed?;
            if id.trim().is_empty() {
                return Err("invalid".to_string());
            }
            engine::get()
                .call("ActivateDirectHost", json!({ "id": id }))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    host.async_action("settings.deactivate_direct_host", |_| {
        let allowed = crate::plugins::preview::refuse("settings.deactivate_direct_host");
        async move {
            allowed?;
            engine::get()
                .call("DeactivateDirectHost", json!({}))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
    host.async_action("settings.remove_direct_host", |args| {
        let allowed = crate::plugins::preview::refuse("settings.remove_direct_host");
        let id = args.field("id").map(text).unwrap_or_default();
        async move {
            allowed?;
            if id.trim().is_empty() {
                return Err("invalid".to_string());
            }
            engine::get()
                .call("RemoveDirectHost", json!({ "id": id }))
                .await
                .map(|answer| json_value(&answer))
                .map_err(|error| engine_word(&error))
        }
    });
}

/// This device's own answer to `GetDirectSync`, with an engine too old for it
/// said as `outdated` (the page's word for "update").
async fn direct_sync() -> Result<Json, String> {
    engine::get()
        .call("GetDirectSync", json!({}))
        .await
        .map_err(|error| engine_word(&error))
}

/// A pairing string as QR modules: `{ width, rows }`, each row `width`
/// characters of `1` (dark) and `0`. Error correction M holds the string at a
/// size a phone scans from a laptop screen; the version follows the host's
/// name, and a string no version holds is `invalid` (never a partial code).
fn pairing_qr(pairing: &str) -> Result<Json, String> {
    let code = qrcode::QrCode::with_error_correction_level(pairing.as_bytes(), qrcode::EcLevel::M)
        .map_err(|_| "invalid".to_string())?;
    let width = code.width();
    let rows: Vec<String> = code
        .to_colors()
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(|module| {
                    if *module == qrcode::Color::Dark {
                        '1'
                    } else {
                        '0'
                    }
                })
                .collect()
        })
        .collect();
    Ok(json!({ "width": width, "rows": rows }))
}

/// The largest background image taken.
const WALLPAPER_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Where the kept copies are, in the engine's data folder.
const WALLPAPER_DIR: &str = "new-chat-backgrounds";

/// A background image kept: its copy, the original's name, its size in pixels.
#[derive(Debug)]
struct KeptWallpaper {
    path: String,
    name: String,
    w: u32,
    h: u32,
}

/// The largest screen here, in pixels (its current mode's, not its
/// points): what a background needs to cover at most. None where it can't
/// be asked.
fn screen_pixels() -> Option<(u32, u32)> {
    #[cfg(target_os = "macos")]
    {
        use core_graphics::display::CGDisplay;
        let ids = CGDisplay::active_displays().ok()?;
        ids.into_iter()
            .filter_map(|id| CGDisplay::new(id).display_mode())
            .map(|mode| (mode.pixel_width() as u32, mode.pixel_height() as u32))
            .max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// The size a `w` by `h` picture is kept at to cover a `screen` (both
/// ways, any shape of window inside it), or none when it's no larger than
/// that already.
fn kept_size(w: u32, h: u32, screen: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let (sw, sh) = screen?;
    let scale = (sw as f64 / w.max(1) as f64).max(sh as f64 / h.max(1) as f64);
    (scale < 1.).then(|| {
        (
            ((w as f64 * scale).ceil() as u32).max(1),
            ((h as f64 * scale).ceil() as u32).max(1),
        )
    })
}

/// `path` copied into `dir` under a name of its own (a new name each time,
/// so nothing cached under the old one shows), once it decodes as a
/// picture: written beside it, then moved into place. A picture larger than
/// it takes to cover `screen` is kept at that size (a PNG), so the window
/// never holds more of it than it can show.
fn keep_wallpaper(
    path: &str,
    dir: &std::path::Path,
    screen: Option<(u32, u32)>,
) -> Result<KeptWallpaper, String> {
    let source = std::path::Path::new(path);
    let meta = std::fs::metadata(source).map_err(|_| "not_found".to_string())?;
    if meta.len() > WALLPAPER_MAX_BYTES {
        return Err("invalid".into());
    }
    let bytes = std::fs::read(source).map_err(|_| "failed".to_string())?;
    let image = zgx_gpu::assets::decode_image(&bytes).map_err(|_| "invalid".to_string())?;
    let (mut w, mut h) = (image.width(), image.height());
    std::fs::create_dir_all(dir).map_err(|_| "failed".to_string())?;
    let mut ext = source
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("png")
        .to_ascii_lowercase();
    let mut bytes = bytes;
    if let Some((nw, nh)) = kept_size(w, h, screen) {
        let full = image::RgbaImage::from_raw(w, h, image.pixels().to_vec()).ok_or("invalid")?;
        let small = image::imageops::resize(&full, nw, nh, image::imageops::FilterType::CatmullRom);
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, nw, nh);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .and_then(|mut w| w.write_image_data(small.as_raw()))
                .map_err(|_| "failed".to_string())?;
        }
        (bytes, w, h, ext) = (png, nw, nh, "png".to_string());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let target = dir.join(format!("new-chat-{stamp:x}-{}.{ext}", std::process::id()));
    let temp = target.with_extension(format!("{ext}.tmp"));
    if std::fs::write(&temp, &bytes)
        .and_then(|()| zeron_fs::rename_replacing(&temp, &target))
        .is_err()
    {
        let _ = std::fs::remove_file(&temp);
        return Err("failed".into());
    }
    let name = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(KeptWallpaper {
        path: target.to_string_lossy().into_owned(),
        name,
        w,
        h,
    })
}

/// `keep_wallpaper` for another module's test: its path and size.
#[cfg(test)]
pub(crate) fn keep_wallpaper_for_tests(
    path: &str,
    dir: &std::path::Path,
    screen: Option<(u32, u32)>,
) -> (String, u32, u32) {
    let kept = keep_wallpaper(path, dir, screen).unwrap();
    (kept.path, kept.w, kept.h)
}

/// A copy `keep_wallpaper` made, removed: only a file directly in `dir`.
fn forget_wallpaper(path: &str, dir: &std::path::Path) {
    let path = std::path::Path::new(path);
    if path.parent() == Some(dir) && path.is_file() {
        let _ = std::fs::remove_file(path);
    }
}

/// `work` on a thread of its own, its answer awaited here (None only if it
/// panicked), as images.rs's.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, mut rx) = zgx::task::latest();
    std::thread::spawn(move || {
        tx.send(work());
    });
    rx.recv().await
}

const BANNERS: &str = "notificationsEnabled";
const BACKGROUND_ONLY: &str = "notificationsBackgroundOnly";
const AGENT_UPDATES: &str = "agentUpdateNotifications";

static SOUND_DONE: &[u8] = include_bytes!("../sounds/done.wav");
static SOUND_REQUEST: &[u8] = include_bytes!("../sounds/request.wav");
static SOUND_ATTENTION: &[u8] = include_bytes!("../sounds/attention.wav");

/// The engine's `ui-settings.json` (the shipping app's file, in the engine's
/// data folder), or none.
fn ui_settings_path() -> Option<std::path::PathBuf> {
    engine::get()
        .ipc_endpoint()
        .map(|(_, dir)| dir.join("ui-settings.json"))
}

/// The file as it stands: `None` when there is none yet; an error when it
/// is there but isn't a JSON object (or can't be read), so a write never
/// replaces the shipping app's settings with ours alone.
fn read_settings_at(path: &std::path::Path) -> Result<Option<Json>, ()> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    match serde_json::from_slice::<Json>(&bytes) {
        Ok(value) if value.is_object() => Ok(Some(value)),
        _ => Err(()),
    }
}

/// `changes` merged into the file, every other key kept as it was; written
/// whole to a file of its own beside it (unique to this write), then moved
/// over it. A file that can't be read as settings is left alone.
fn write_ui_settings(changes: serde_json::Map<String, Json>) -> Result<(), ()> {
    write_settings_at(&ui_settings_path().ok_or(())?, changes)
}

fn write_settings_at(
    path: &std::path::Path,
    changes: serde_json::Map<String, Json>,
) -> Result<(), ()> {
    let mut prefs = read_settings_at(path)?.unwrap_or_else(|| json!({}));
    let object = prefs.as_object_mut().ok_or(())?;
    for (key, value) in changes {
        object.insert(key, value);
    }
    let bytes = serde_json::to_vec_pretty(&prefs).map_err(|_| ())?;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let next = path.with_extension(format!("json.zgx-{}-{id}", std::process::id()));
    std::fs::write(&next, bytes).map_err(|_| ())?;
    zeron_fs::rename_replacing(&next, path).map_err(|_| {
        let _ = std::fs::remove_file(&next);
    })
}

/// A chime, from a file of its own that goes once it has played: on macOS
/// through the System Sound server (src/system_sound.rs says why not
/// `afplay`), on Linux through `paplay`; on Windows, `PlaySound` straight
/// from memory. It returns once the sound has played.
pub fn play(data: &[u8]) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
        // SAFETY: with SND_MEMORY the first argument is the WAV's bytes,
        // which `data` keeps alive for the whole (synchronous) play.
        unsafe {
            PlaySoundW(
                data.as_ptr().cast(),
                std::ptr::null_mut(),
                SND_MEMORY | SND_SYNC | SND_NODEFAULT,
            )
        };
    }
    #[cfg(not(windows))]
    play_file(data);
}

#[cfg(not(windows))]
fn play_file(data: &[u8]) {
    let Some(path) = sound_file(data) else {
        return;
    };
    #[cfg(target_os = "macos")]
    if let Err(error) = crate::system_sound::play_file(&path) {
        eprintln!("zeron-zgx: sound: {error}");
    }
    #[cfg(not(target_os = "macos"))]
    let _ = std::process::Command::new("paplay")
        .arg(&path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let _ = std::fs::remove_file(&path);
}

/// `data` in a temp file of its own, named for this process.
#[cfg(not(windows))]
fn sound_file(data: &[u8]) -> Option<std::path::PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("zeron-zgx-sound-{}-{id}.wav", std::process::id()));
    std::fs::write(&path, data).ok()?;
    Some(path)
}

/// `/auth/orgs/{organization_id}/{kind}/{id}[/{then}]`.
fn signing_keys(answer: &Json) -> Json {
    let seconds = |ms: &Json| ms.as_f64().map_or(Json::Null, |ms| json!(ms / 1000.0));
    let keys: Vec<Json> = answer["keys"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    let mut row = snake(row);
                    row["created_at"] = seconds(&row["created_at"]);
                    row["revoked_at"] = seconds(&row["revoked_at"]);
                    row
                })
                .collect()
        })
        .unwrap_or_default();
    let new_keys: Vec<Json> = answer["new_keys"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["key"].as_str().map(|key| json!(key)))
                .collect()
        })
        .unwrap_or_default();
    json!({ "keys": keys, "new_keys": new_keys })
}

/// An object's keys in snake_case (`joinedAt` → `joined_at`), one level.
fn snake(item: &Json) -> Json {
    let Some(map) = item.as_object() else {
        return item.clone();
    };
    let mut out = serde_json::Map::new();
    for (key, value) in map {
        let mut name = String::with_capacity(key.len() + 2);
        for c in key.chars() {
            if c.is_ascii_uppercase() {
                name.push('_');
                name.push(c.to_ascii_lowercase());
            } else {
                name.push(c);
            }
        }
        out.insert(name, value.clone());
    }
    Json::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_string_becomes_qr_modules_a_phone_can_scan() {
        // The host's real shape: a tailnet name, a long bearer and a pin.
        let pairing = format!(
            "crosspond-sync://mac-studio.example.ts.net:47821?token={}&pin={}",
            "a".repeat(64),
            "b".repeat(64)
        );
        let qr = pairing_qr(&pairing).unwrap();
        let width = qr["width"].as_u64().unwrap() as usize;
        let rows: Vec<&str> = qr["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row.as_str().unwrap())
            .collect();
        // Square, one character a module, and every row the same width.
        assert_eq!(rows.len(), width);
        assert!(rows.iter().all(|row| row.len() == width));
        assert!(rows.iter().all(|row| row.bytes().all(|b| b == b'0' || b == b'1')));
        // The three finder patterns: a 7-module square, dark at the corner,
        // light inside it.
        for (x, y) in [(0, 0), (width - 7, 0), (0, width - 7)] {
            let at = |dx: usize, dy: usize| rows[y + dy].as_bytes()[x + dx] == b'1';
            assert!(at(0, 0) && at(6, 0) && at(0, 6) && at(6, 6), "a finder's ring");
            assert!(!at(1, 1) && !at(5, 5), "a finder's light gap");
            assert!(at(3, 3), "a finder's centre");
        }
    }

    // Registering is everything short of sounding: the System Sound server
    // opens and accepts every sound zgx plays, from the file it's played
    // from. (A test can't listen for it.)
    #[cfg(target_os = "macos")]
    #[test]
    fn every_sound_registers_with_the_system_sound_server() {
        for data in [
            SOUND_DONE,
            SOUND_REQUEST,
            SOUND_ATTENTION,
            crate::appshots::SOUND,
        ] {
            let path = sound_file(data).expect("write the sound");
            let registered = crate::system_sound::register(&path);
            let _ = std::fs::remove_file(&path);
            registered.expect("the sound server should take the sound");
        }
    }

    // Sounds a chime, the app's own way, for checking by hand who holds the
    // audio assertion: `log stream --process runningboardd` should name
    // systemsoundserverd, not this process. Returns once it has played and
    // its file is gone.
    #[test]
    #[ignore = "plays a sound"]
    fn a_chime_plays_and_its_file_goes() {
        let before = std::time::Instant::now();
        play(SOUND_DONE);
        eprintln!("played in {} ms", before.elapsed().as_millis());
        #[cfg(not(windows))]
        {
            let prefix = format!("zeron-zgx-sound-{}-", std::process::id());
            let left = std::fs::read_dir(std::env::temp_dir())
                .unwrap()
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with(&prefix));
            assert!(!left, "the chime's file should be gone");
        }
    }

    #[test]
    fn signing_keys_read_as_the_scripts_do() {
        let answer = json!({
            "key": "k1",
            "registered": true,
            "new_keys": [{ "key": "k2", "fingerprint": "bbbb", "deviceId": "d2", "createdAt": 2000 }],
            "keys": [
                { "key": "k1", "fingerprint": "aaaa", "deviceId": "d1", "createdAt": 1000, "revokedAt": null, "this_device": true, "device_name": "Mac" },
                { "key": "k3", "fingerprint": "cccc", "deviceId": "d3", "createdAt": 3000, "revokedAt": 4000, "this_device": false, "device_name": "dev" },
            ],
        });
        let read = signing_keys(&answer);
        assert_eq!(read["new_keys"], json!(["k2"]));
        assert_eq!(read["keys"][0]["this_device"], true);
        assert_eq!(read["keys"][0]["created_at"], 1.0);
        assert_eq!(read["keys"][0]["revoked_at"], Json::Null);
        assert_eq!(read["keys"][1]["revoked_at"], 4.0);
        assert_eq!(read["keys"][1]["device_name"], "dev");
        assert_eq!(read["keys"][1]["device_id"], "d3");
    }

    #[test]
    fn keys_read_as_the_scripts_do() {
        let item = snake(&json!({ "joinedAt": "2026-10-31", "id": "om_1", "expiresAt": 1 }));
        assert_eq!(
            item,
            json!({ "joined_at": "2026-10-31", "id": "om_1", "expires_at": 1 })
        );
    }

    #[test]
    fn a_settings_file_keeps_its_other_keys_and_a_broken_one_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("zgx-ui-settings-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui-settings.json");
        let mut changes = serde_json::Map::new();
        changes.insert("notificationsEnabled".into(), Json::Bool(false));
        // None yet: made, with ours.
        write_settings_at(&path, changes.clone()).unwrap();
        assert_eq!(
            read_settings_at(&path).unwrap(),
            Some(json!({ "notificationsEnabled": false }))
        );
        // The shipping app's keys stay.
        std::fs::write(&path, r#"{"theme":"dark","notificationsEnabled":true}"#).unwrap();
        write_settings_at(&path, changes.clone()).unwrap();
        assert_eq!(
            read_settings_at(&path).unwrap(),
            Some(json!({ "theme": "dark", "notificationsEnabled": false }))
        );
        // Not settings (half written, or another shape): refused, untouched.
        std::fs::write(&path, "{\"theme\": ").unwrap();
        assert!(write_settings_at(&path, changes.clone()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"theme\": ");
        std::fs::write(&path, "[1, 2]").unwrap();
        assert!(write_settings_at(&path, changes).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1, 2]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_background_image_is_kept_as_a_copy_and_forgotten_only_there() {
        let dir = std::env::temp_dir().join(format!("zgx-wallpaper-test-{}", std::process::id()));
        let kept_dir = dir.join("kept");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Orange.PNG");
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 200, 90);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[230, 100, 25, 255].repeat(200 * 90))
                .unwrap();
        }
        std::fs::write(&path, &png).unwrap();
        let kept = keep_wallpaper(path.to_str().unwrap(), &kept_dir, None).unwrap();
        assert_eq!(
            (kept.name.as_str(), kept.w, kept.h),
            ("Orange.PNG", 200, 90)
        );
        assert!(kept.path.ends_with(".png") && kept.path.starts_with(kept_dir.to_str().unwrap()));
        assert_eq!(std::fs::read(&kept.path).unwrap(), png);
        // Not a picture, or not there: refused, nothing kept.
        std::fs::write(dir.join("notes.txt"), "hello").unwrap();
        assert_eq!(
            keep_wallpaper(dir.join("notes.txt").to_str().unwrap(), &kept_dir, None).unwrap_err(),
            "invalid"
        );
        assert_eq!(
            keep_wallpaper(dir.join("gone.png").to_str().unwrap(), &kept_dir, None).unwrap_err(),
            "not_found"
        );
        assert_eq!(std::fs::read_dir(&kept_dir).unwrap().count(), 1);
        // Larger than the screen needs: kept just covering it, as a PNG.
        let small = keep_wallpaper(path.to_str().unwrap(), &kept_dir, Some((100, 30))).unwrap();
        assert_eq!((small.w, small.h), (100, 45), "200 × 90 covering 100 × 30");
        assert!(small.path.ends_with(".png"));
        let shrunk = zgx_gpu::assets::decode_image(&std::fs::read(&small.path).unwrap()).unwrap();
        assert_eq!((shrunk.width(), shrunk.height()), (100, 45));
        assert_eq!(
            &shrunk.pixels()[..4],
            &[230, 100, 25, 255],
            "its colours kept"
        );
        forget_wallpaper(&small.path, &kept_dir);
        // No larger than it: kept as it is.
        assert_eq!(kept_size(200, 90, Some((400, 300))), None);
        assert_eq!(
            kept_size(4000, 3000, Some((3456, 2234))),
            Some((3456, 2592))
        );
        // Forgetting touches only a kept copy: the original stays.
        forget_wallpaper(path.to_str().unwrap(), &kept_dir);
        assert!(path.is_file());
        forget_wallpaper(&kept.path, &kept_dir);
        assert!(!std::path::Path::new(&kept.path).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

}

