//! Who is on the tailnet, and is this machine one of the hosts? (issue #436)
//!
//! The direct transport does not care how a `host:port` was learned (issue
//! #436 §1): a pasted pairing string and a discovered peer both end at
//! [`crate::direct::Pairing`]. This module is the second provider — it reads
//! `tailscale status --json` and turns the peers into candidates another
//! Crosspond device can ask "are you a host?".
//!
//! Two platform facts shape the code:
//!
//! - The CLI is not in one place. Linux and Windows have `tailscale` in
//!   `PATH`; a macOS Standalone install links it at `/usr/local/bin/tailscale`,
//!   and the App Store build keeps it inside the app bundle. Launching that
//!   bundle's binary from a script starts the GUI unless
//!   `TAILSCALE_BE_CLI=1` is in its environment, so every macOS call sets it.
//! - iOS and Android have no CLI at all, so a phone is never a host. Reading
//!   the status there is simply "no discovery provider", not an error.
//!
//! `BackendState` decides everything: anything but `Running` (logged out, not
//! installed, the daemon still starting) means no discovery, and no other
//! dial path is affected.

use std::path::PathBuf;
use std::process::Command;

use serde::Deserialize;

/// Environment variable that keeps the macOS App Store build's binary from
/// launching the GUI instead of answering as a CLI.
pub const BE_CLI_ENV: &str = "TAILSCALE_BE_CLI";

/// A peer (or this machine) as `tailscale status --json` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscalePeer {
    /// `Self.DNSName` / `Peer[].DNSName`, trailing dot removed. MagicDNS
    /// names end in `.ts.net`; an unconfigured tailnet may report `""`.
    pub dns_name: String,
    /// `Self.HostName` / `Peer[].HostName` — the machine's own short name.
    pub host_name: String,
    /// `Self.TailscaleIPs` / `Peer[].TailscaleIPs` — IPv4 first when present.
    pub addresses: Vec<String>,
    /// `Peer[].OS` (`macOS`, `linux`, `windows`, `iOS`, `android`); `None`
    /// for `Self` when the status does not say.
    pub os: Option<String>,
    /// `Peer[].Online`; `Self` is always online when its backend runs.
    pub online: bool,
    /// This machine, not a peer.
    pub is_self: bool,
}

impl TailscalePeer {
    /// The best name to *dial*: MagicDNS first, then the short host name,
    /// then the first address. Discovery can only hand over something the
    /// dialer resolves; an empty tailnet gives an empty string.
    pub fn dial_host(&self) -> String {
        if !self.dns_name.is_empty() {
            return self.dns_name.clone();
        }
        if !self.host_name.is_empty() {
            return self.host_name.clone();
        }
        self.addresses.first().cloned().unwrap_or_default()
    }

    /// The name a person reads: the short host name, else MagicDNS.
    pub fn display_name(&self) -> String {
        if !self.host_name.is_empty() {
            return self.host_name.clone();
        }
        self.dns_name.trim_end_matches(".ts.net").to_owned()
    }

    /// Whether this platform can run Crosspond as a host (a phone cannot:
    /// no CLI, no listener — ADR 0038 keeps it a client).
    pub fn can_be_host(&self) -> bool {
        match self.os.as_deref() {
            Some(os) => !os.eq_ignore_ascii_case("ios") && !os.eq_ignore_ascii_case("android"),
            // `Self`'s OS is not always reported; the caller that built it
            // from `Self` passes the platform it already knows it runs on.
            None => true,
        }
    }
}

/// This machine's view of its tailnet, when the backend is up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleStatus {
    /// The daemon's `BackendState`, verbatim (`Running`, `NeedsLogin`, …).
    pub backend_state: String,
    /// This machine.
    pub this_device: Option<TailscalePeer>,
    /// Every peer, self excluded.
    pub peers: Vec<TailscalePeer>,
}

impl TailscaleStatus {
    pub fn is_running(&self) -> bool {
        self.backend_state.eq_ignore_ascii_case("Running")
    }

    /// Peers a Crosspond host could plausibly be on: online, and on an OS
    /// that can host.
    pub fn host_candidates(&self) -> Vec<&TailscalePeer> {
        self.peers
            .iter()
            .filter(|peer| peer.online && peer.can_be_host())
            .collect()
    }

    /// The host a discovery record should dial for `self`: its MagicDNS name
    /// (issue #436 §4 makes that the address, while the display name stays
    /// the machine name).
    pub fn advertise_host(&self) -> Option<String> {
        let this = self.this_device.as_ref()?;
        let host = this.dial_host();
        (!host.is_empty()).then_some(host)
    }
}

/// Why `tailscale status` could not be read. Discovery treats every variant
/// as "no provider", so none of them may fail a caller that can still reach a
/// host another way.
#[derive(Debug, thiserror::Error)]
pub enum TailscaleError {
    #[error("the tailscale CLI is not installed")]
    NotInstalled,
    #[error("tailscale status failed: {0}")]
    Command(String),
    #[error("tailscale status is not JSON: {0}")]
    Parse(String),
}

/// `tailscale status --json`, read through the CLI this platform has.
pub fn read_status() -> Result<TailscaleStatus, TailscaleError> {
    let cli = find_cli().ok_or(TailscaleError::NotInstalled)?;
    read_status_with(&cli)
}

/// Read the status through one explicit binary (tests, and a caller that
/// knows where its install put it).
pub fn read_status_with(cli: &std::path::Path) -> Result<TailscaleStatus, TailscaleError> {
    let mut command = Command::new(cli);
    command.args(["status", "--json"]);
    // Without this, the App Store build's bundled binary starts the GUI and
    // never answers: it is set on every call, on every platform, because a
    // non-App-Store `tailscale` ignores it.
    command.env(BE_CLI_ENV, "1");
    let output = command
        .output()
        .map_err(|error| TailscaleError::Command(error.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(TailscaleError::Command(format!(
            "{}: {}",
            output.status,
            stderr.trim()
        )));
    }
    parse_status(&output.stdout)
}

/// Where this platform's `tailscale` lives, if it has one.
///
/// Linux/Windows: `PATH`. macOS Standalone: the installer's symlink. macOS
/// App Store: the binary inside the app bundle (never in `PATH`).
/// iOS/Android: none — the app has no CLI.
pub fn find_cli() -> Option<PathBuf> {
    if let Some(from_path) = which("tailscale") {
        return Some(from_path);
    }
    known_macos_paths().into_iter().find(|candidate| candidate.is_file())
}

/// The paths a macOS install uses, in the order worth trying. Empty off
/// macOS so a Linux `PATH` miss stays a miss.
fn known_macos_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            // Standalone app's CLI integration.
            PathBuf::from("/usr/local/bin/tailscale"),
            // App Store build: the binary a script must not launch as a GUI.
            PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
        ]
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// A minimal `PATH` lookup (no `which` crate: one name, one platform rule).
fn which(name: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        let path = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path) {
            for suffix in ["exe", "cmd", "bat"] {
                let candidate = dir.join(format!("{name}.{suffix}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        return None;
    }
    // iOS/Android have no subprocess CLI at all; asking only wastes a spawn.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    return None;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| is_executable(candidate))
    }
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

/// The JSON shape this module reads, and no more: `tailscale status --json`
/// carries a large, version-dependent document, and only these fields decide
/// anything here.
#[derive(Debug, Deserialize)]
struct RawStatus {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self", default)]
    this_device: Option<RawPeer>,
    #[serde(rename = "Peer", default)]
    peers: std::collections::HashMap<String, RawPeer>,
}

#[derive(Debug, Deserialize)]
struct RawPeer {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "HostName", default)]
    host_name: String,
    #[serde(rename = "TailscaleIPs", default)]
    addresses: Vec<String>,
    #[serde(rename = "OS", default)]
    os: Option<String>,
    #[serde(rename = "Online", default)]
    online: bool,
}

fn parse_status(bytes: &[u8]) -> Result<TailscaleStatus, TailscaleError> {
    let raw: RawStatus =
        serde_json::from_slice(bytes).map_err(|error| TailscaleError::Parse(error.to_string()))?;
    let this_device = raw.this_device.map(|peer| convert(peer, true));
    let mut peers: Vec<TailscalePeer> = raw
        .peers
        .into_values()
        .map(|peer| convert(peer, false))
        .collect();
    // The JSON's map order is not stable; a caller listing candidates wants
    // the same order twice.
    peers.sort_by_key(TailscalePeer::display_name);
    Ok(TailscaleStatus {
        backend_state: raw.backend_state,
        this_device,
        peers,
    })
}

fn convert(raw: RawPeer, is_self: bool) -> TailscalePeer {
    TailscalePeer {
        dns_name: raw.dns_name.trim_end_matches('.').to_owned(),
        host_name: raw.host_name,
        // IPv4 first: `tailscale ip -4` is what a listener binds, and a
        // caller reading `addresses[0]` should get the same family.
        addresses: {
            let (v4, rest): (Vec<String>, Vec<String>) = raw
                .addresses
                .into_iter()
                .partition(|address| !address.contains(':'));
            v4.into_iter().chain(rest).collect()
        },
        os: raw.os,
        online: is_self || raw.online,
        is_self,
    }
}

/// What a candidate said when asked whether it is a Crosspond host.
///
/// `/healthz` is unauthenticated and answers `200` for any listener that
/// copied it, so a product identifier is what makes the answer an answer:
/// only `product == "crosspond"` says a peer is a host (issue #436 §2).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct HostIdentity {
    /// Always `crosspond` for a host that identifies itself.
    pub product: String,
    /// The host's machine name — the same `local_device_name` a device row
    /// and a pairing string carry.
    #[serde(default)]
    pub name: String,
    /// The port its direct listener serves (`0` when the host takes it from
    /// the URL).
    #[serde(default)]
    pub port: u16,
    /// Whether the listener takes per-device bearers (issue #436 §4).
    #[serde(default)]
    pub pairing: bool,
    /// The listener's certificate pin (issue #436 phase 3): the SHA-256 of its
    /// leaf certificate, exactly the `pin=` a pairing string carries.
    ///
    /// It is public by construction — every pairing string prints it, and a
    /// pin is what a *client* checks, not a secret — so a phone that found a
    /// host by a tailnet sweep can ask it to pair over a pinned connection
    /// instead of trusting whatever answered the first time. An older host
    /// says nothing here, and a device asks for a string instead.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
}

impl HostIdentity {
    pub const PRODUCT: &str = "crosspond";

    pub fn is_crosspond(&self) -> bool {
        self.product.eq_ignore_ascii_case(Self::PRODUCT)
    }

    /// The JSON a host serves at `/healthz` (unauthenticated: it names the
    /// product and the machine, never a secret).
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::json!({
            "product": self.product,
            "name": self.name,
            "port": self.port,
            "pairing": self.pairing,
            "fingerprint": self.fingerprint,
        })
        .to_string()
        .into_bytes()
    }

    /// Parse a peer's `/healthz` body. Anything else — another product, a
    /// bare `ok`, an HTML page — is not a host.
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        let identity: Self = serde_json::from_slice(bytes).ok()?;
        identity.is_crosspond().then_some(identity)
    }
}

/// What a discovery sweep may spend on one candidate: a peer that is not a
/// host should not hold the sweep.
pub const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "BackendState": "Running",
        "Self": {
            "DNSName": "crcrstudio.tail1234.ts.net.",
            "HostName": "crcrstudio",
            "TailscaleIPs": ["100.101.102.103", "fd7a:115c:a1e0::1"],
            "OS": "macOS",
            "Online": true
        },
        "Peer": {
            "nodekey:1": {
                "DNSName": "iphone.tail1234.ts.net.",
                "HostName": "iPhone",
                "TailscaleIPs": ["100.101.102.104"],
                "OS": "iOS",
                "Online": true
            },
            "nodekey:2": {
                "DNSName": "linux-box.tail1234.ts.net.",
                "HostName": "linux-box",
                "TailscaleIPs": ["fd7a:115c:a1e0::2", "100.101.102.105"],
                "OS": "linux",
                "Online": true
            },
            "nodekey:3": {
                "DNSName": "asleep.tail1234.ts.net.",
                "HostName": "asleep",
                "TailscaleIPs": ["100.101.102.106"],
                "OS": "windows",
                "Online": false
            }
        }
    }"#;

    #[test]
    fn a_running_tailnet_lists_the_hosts_a_phone_could_be_talking_to() {
        let status = parse_status(SAMPLE.as_bytes()).unwrap();
        assert!(status.is_running());
        let hosts: Vec<String> = status
            .host_candidates()
            .iter()
            .map(|peer| peer.display_name())
            .collect();
        // Online and a host OS: the iPhone is a client, the asleep machine
        // is not reachable, so neither is a candidate.
        assert_eq!(hosts, ["linux-box"]);
        assert_eq!(
            status.advertise_host().as_deref(),
            Some("crcrstudio.tail1234.ts.net"),
            "advertisement uses MagicDNS, without the trailing dot"
        );
    }

    #[test]
    fn addresses_put_ipv4_first_whatever_order_the_daemon_sent() {
        let status = parse_status(SAMPLE.as_bytes()).unwrap();
        let linux = status
            .peers
            .iter()
            .find(|peer| peer.host_name == "linux-box")
            .unwrap();
        assert_eq!(linux.addresses.first().unwrap(), "100.101.102.105");
        assert_eq!(
            root(&status, "linux-box").dial_host(),
            "linux-box.tail1234.ts.net"
        );
    }

    fn root<'a>(status: &'a TailscaleStatus, host: &str) -> &'a TailscalePeer {
        status
            .peers
            .iter()
            .find(|peer| peer.host_name == host)
            .unwrap()
    }

    #[test]
    fn a_backend_that_is_not_running_is_no_provider_not_an_error() {
        let status = parse_status(br#"{"BackendState":"NeedsLogin"}"#).unwrap();
        assert!(!status.is_running());
        assert!(status.host_candidates().is_empty());
        assert_eq!(status.advertise_host(), None);
        // Uninstalled (no JSON at all) is likewise not a failure a caller
        // has to handle.
        let status = parse_status(br#"{"BackendState":"NoState"}"#).unwrap();
        assert!(!status.is_running());
    }

    #[test]
    fn malformed_json_is_named_rather_than_guessed() {
        assert!(matches!(
            parse_status(b"not json"),
            Err(TailscaleError::Parse(_))
        ));
    }

    #[test]
    fn a_dial_host_falls_back_to_the_address_when_magicdns_is_off() {
        let peer = TailscalePeer {
            dns_name: String::new(),
            host_name: "box".into(),
            addresses: vec!["100.64.0.2".into()],
            os: Some("linux".into()),
            online: true,
            is_self: false,
        };
        assert_eq!(peer.dial_host(), "box");
        let bare = TailscalePeer {
            host_name: String::new(),
            ..peer
        };
        assert_eq!(bare.dial_host(), "100.64.0.2");
    }

    #[test]
    fn only_a_product_identifier_makes_a_peer_a_crosspond_host() {
        let identity = HostIdentity {
            product: "crosspond".into(),
            name: "CRCRのMac Studio".into(),
            port: 47821,
            pairing: true,
            fingerprint: "a".repeat(64),
        };
        let parsed = HostIdentity::from_json(&identity.to_json()).unwrap();
        assert_eq!(parsed, identity);
        // A bare `ok` (what `/healthz` answered before) proves nothing.
        assert_eq!(HostIdentity::from_json(b"ok"), None);
        assert_eq!(
            HostIdentity::from_json(br#"{"product":"something-else"}"#),
            None
        );
        assert_eq!(HostIdentity::from_json(br#"{"product":"crosspond"}"#), Some(HostIdentity {
            product: "crosspond".into(),
            name: String::new(),
            port: 0,
            pairing: false,
            fingerprint: String::new(),
        }));
    }

    /// The pin is public — every pairing string prints it — and it is what
    /// lets a device ask a discovered host to pair over a pinned connection
    /// (issue #436 phase 3). A host that has none says so by omission.
    #[test]
    fn a_host_publishes_its_pin_and_an_older_one_omits_it() {
        let identity = HostIdentity {
            product: "crosspond".into(),
            name: "studio".into(),
            port: 47821,
            pairing: true,
            fingerprint: "ab".repeat(32),
        };
        let json = String::from_utf8(identity.to_json()).unwrap();
        assert!(json.contains("\"fingerprint\""), "{json}");
        let parsed = HostIdentity::from_json(json.as_bytes()).unwrap();
        assert_eq!(parsed.fingerprint, identity.fingerprint);
        assert!(!json.contains("token"), "a pin is not a bearer: {json}");
        let old = HostIdentity::from_json(br#"{"product":"crosspond","pairing":true}"#)
            .expect("an older host is still a host");
        assert!(old.fingerprint.is_empty());
    }

    #[test]
    fn the_cli_is_asked_for_its_machine_readable_status() {
        // The env this module must set (an App Store build is a GUI without
        // it), asserted as a value so a refactor cannot quietly drop it.
        assert_eq!(BE_CLI_ENV, "TAILSCALE_BE_CLI");
    }
}
