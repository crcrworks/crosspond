//! The runtime a GUI machine runs on, fetched on first use (issue #474).
//!
//! smolvm is what a machine is: without it there is no micro VM, and a clean
//! Crosspond install used to be one smolvm short — the person had to run a
//! script and then write `{data dir}/desktop.json` to point at what it left
//! behind. That is not an out-of-box experience, so the engine now does the
//! same work itself, on the first `desktop` call that needs a machine:
//!
//! - **pinned**, not "latest": [`VERSION`] is the release the supervisor's
//!   flags were tested against, and [`PINNED`] carries the archive and the
//!   sha256 upstream publishes for it beside that release;
//! - **verified**: the whole archive is hashed as it is downloaded and the
//!   digest compared with the pinned one *before* anything is extracted, so a
//!   truncated download, a proxy that rewrote the body, or an archive swapped
//!   on the way in is refused by name rather than unpacked;
//! - **installed once**: `{data dir}/runtime/smolvm-<version>/` (the same
//!   layout `scripts/desktop/install-smolvm.sh` writes to `~/.zeron/runtime`,
//!   and the same directory the explicit setting would name) with a
//!   `installed.json` marker, so a later boot finds it without the network;
//! - **atomic**: the archive is unpacked into a temporary directory beside it
//!   and moved into place in one rename, so a crash mid-install leaves either
//!   the previous runtime or nothing — never half a one.
//!
//! # Why downloading it is the answer, and not shipping it inside the app
//!
//! The archive carries `libkrunfw`, whose Linux kernel is GPL-2.0, and on
//! macOS it carries dylibs that would have to be signed, entitled and
//! notarized as part of Crosspond's own bundle on every release. Fetching
//! *upstream's* verified archive onto the person's disk at first use keeps the
//! redistribution duty and the code-signing work where they already belong:
//! with smolvm's own release. It also keeps every Crosspond artifact ~46 MB
//! smaller. The cost is that the first use needs the network — which is why
//! [`RuntimeStatus`] is a state the app can show, not a failure that arrives
//! as a stack trace.
//!
//! An explicit [`crate::DesktopSettings::smolvm`] wins over all of it: a
//! developer testing a local build, an offline machine, or a person who
//! installed the script's copy by hand names theirs and nothing is downloaded.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The smolvm release the supervisor's flags and the start script are tested
/// against. Moving it is a deliberate change, with a new checksum below.
pub const VERSION: &str = "1.40.4";

/// Where upstream publishes its archives and their `checksums.sha256`.
pub const RELEASES: &str = "https://github.com/smol-machines/smolvm/releases/download";

/// One release asset, and the sha256 upstream publishes for it in that
/// release's `checksums.sha256` (a value copied here on purpose: the archive
/// is checked against this constant, not against a file fetched beside it,
/// so replacing both on the wire does not pass).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Pinned {
    pub asset: &'static str,
    pub sha256: &'static str,
}

/// Every host this engine can bootstrap a runtime for: `(os, arch, asset)`.
/// The upstream release has no other archive (macOS Intel and Windows are not
/// supported at all).
pub const PINNED: &[(&str, &str, Pinned)] = &[
    (
        "macos",
        "aarch64",
        Pinned {
            asset: "smolvm-1.40.4-darwin-arm64.tar.gz",
            sha256: "0d382a2087767c0e0d099810304ea7e215ae4c8ce601644281a1be0a58a5da62",
        },
    ),
    (
        "linux",
        "aarch64",
        Pinned {
            asset: "smolvm-1.40.4-linux-arm64.tar.gz",
            sha256: "e58e1ce63d6e900f35ccf7c48b12d7d937a9760ff8f4b8c456995c4249a1055a",
        },
    ),
    (
        "linux",
        "x86_64",
        Pinned {
            asset: "smolvm-1.40.4-linux-x86_64.tar.gz",
            sha256: "477b6118bcfacf6c718f67ecbda5adaedab38b97d3ba1b5923ac76b9b2d0d575",
        },
    ),
];

/// The pinned asset for a host, or `None` when upstream ships none for it.
pub fn asset_for(os: &str, arch: &str) -> Option<Pinned> {
    PINNED
        .iter()
        .find(|(at_os, at_arch, _)| *at_os == os && *at_arch == arch)
        .map(|(_, _, pinned)| *pinned)
}

/// This build's host, as [`PINNED`] names it.
pub fn this_host() -> (&'static str, &'static str) {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "other"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "other"
    };
    (os, arch)
}

/// The pinned asset for this build's host.
pub fn this_asset() -> Option<Pinned> {
    let (os, arch) = this_host();
    asset_for(os, arch)
}

/// Why a host cannot have a machine at all, in the person's words.
pub fn unsupported(os: &str, arch: &str) -> String {
    format!(
        "GUI machines have no smolvm {VERSION} runtime for this host ({os}-{arch}): upstream ships \
         macOS arm64, Linux arm64 and Linux x86_64 only. On a host with no runtime, `desktop` cannot \
         start a machine; nothing else of Crosspond is affected."
    )
}

/// `{data dir}/runtime/smolvm-<version>`: where a bootstrap runtime lives, and
/// the folder an explicit `smolvm` setting would name.
pub fn install_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime").join(format!("smolvm-{VERSION}"))
}

/// The `smolvm` program inside [`install_dir`].
pub fn binary(data_dir: &Path) -> PathBuf {
    install_dir(data_dir).join("smolvm")
}

/// The archive's URL for `pinned`.
pub fn url(pinned: &Pinned) -> String {
    format!("{RELEASES}/v{VERSION}/{}", pinned.asset)
}

/// What the app shows about the runtime: the version, how far along a
/// bootstrap is, and — when it failed — why, in words a person can act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    /// The pinned version, always.
    pub version: String,
    /// `override` (a configured path), `ready`, `downloading`, `absent`,
    /// `failed`, or `unsupported`.
    pub state: String,
    /// The program a machine would run, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Why it is `failed`/`unsupported`, or what it is doing now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Bytes of the pinned archive received so far.
    #[serde(default)]
    pub received: u64,
    /// The archive's size, when the server said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

impl RuntimeStatus {
    pub fn new(state: &str) -> Self {
        Self {
            version: VERSION.to_owned(),
            state: state.to_owned(),
            path: None,
            reason: None,
            received: 0,
            total: None,
        }
    }

    pub fn at(state: &str, path: &Path) -> Self {
        Self {
            path: Some(path.display().to_string()),
            ..Self::new(state)
        }
    }

    pub fn failed(reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::new("failed")
        }
    }

    /// The same status with its reason filled in (for `unsupported`, whose
    /// state still needs the host named).
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Whether a machine can start right now.
    pub fn usable(&self) -> bool {
        self.state == "ready" || self.state == "override"
    }
}

/// The marker a completed install leaves, so a later boot trusts the
/// directory only when it is *this* pinned archive that was unpacked there.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    version: String,
    asset: String,
    sha256: String,
}

fn marker_path(dir: &Path) -> PathBuf {
    dir.join("installed.json")
}

/// The installed runtime's program, when this pinned build is what is there.
pub fn installed(data_dir: &Path) -> Option<PathBuf> {
    let pinned = this_asset()?;
    let dir = install_dir(data_dir);
    let program = dir.join("smolvm");
    if !program.is_file() {
        return None;
    }
    let marker: Marker = serde_json::from_slice(&std::fs::read(marker_path(&dir)).ok()?).ok()?;
    (marker.version == VERSION && marker.sha256 == pinned.sha256 && marker.asset == pinned.asset)
        .then_some(program)
}

/// Write the marker a completed install leaves, for a caller that put the
/// runtime's files in place itself (a test, or a person copying an archive in
/// by hand). Not part of the bootstrap: [`install`] writes this its own way,
/// after the digest matched.
#[doc(hidden)]
pub fn mark_installed(dir: &Path) -> std::io::Result<()> {
    let pinned =
        this_asset().ok_or_else(|| std::io::Error::other("no pinned runtime for this host"))?;
    std::fs::create_dir_all(dir)?;
    let marker = Marker {
        version: VERSION.to_owned(),
        asset: pinned.asset.to_owned(),
        sha256: pinned.sha256.to_owned(),
    };
    std::fs::write(
        marker_path(dir),
        serde_json::to_vec_pretty(&marker).map_err(std::io::Error::other)?,
    )
}

/// Fetch, verify and install the pinned runtime under `data_dir`.
///
/// `progress` is called with what has been received (and the archive's size
/// when the server said it) as the body arrives, so the pane can say the
/// first use is downloading rather than look hung. An error is a sentence for
/// the person: it names what failed and what still works.
pub async fn install(
    data_dir: &Path,
    progress: impl Fn(u64, Option<u64>) + Send + Sync,
) -> Result<PathBuf, String> {
    let (os, arch) = this_host();
    let Some(pinned) = asset_for(os, arch) else {
        return Err(unsupported(os, arch));
    };
    if let Some(program) = installed(data_dir) {
        return Ok(program);
    }
    let root = data_dir.join("runtime");
    std::fs::create_dir_all(&root)
        .map_err(|err| format!("can't create {}: {err}", root.display()))?;
    let url = url(&pinned);
    let archive = root.join(format!(".download-{}", pinned.asset));

    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|err| format!("can't reach {url}: {err}"))?;
    let response = client
        .get(&url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|err| {
            format!(
                "couldn't download the GUI machine runtime ({}): {err}. Check the network and try \
                 again; or point `smolvm` in desktop.json at a runtime you installed yourself.",
                pinned.asset
            )
        })?;
    let total = response.content_length();
    download(response, &archive, total, &progress).await?;

    let digest = sha256_file(&archive).await?;
    if digest != pinned.sha256 {
        let _ = std::fs::remove_file(&archive);
        return Err(format!(
            "the GUI machine runtime downloaded from {url} is not the pinned release (sha256 {digest}, \
             expected {}). Nothing was installed. Check the network or a proxy in front of it, and try \
             again.",
            pinned.sha256
        ));
    }

    let unpacked = root.join(format!(".unpack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&unpacked);
    let (archive_for_unpack, unpacked_for_unpack) = (archive.clone(), unpacked.clone());
    tokio::task::spawn_blocking(move || extract(&archive_for_unpack, &unpacked_for_unpack))
        .await
        .map_err(|err| format!("the runtime's unpacking task ended: {err}"))??;
    let marker = serde_json::json!({
        "version": VERSION,
        "asset": pinned.asset,
        "sha256": pinned.sha256,
    });
    std::fs::write(
        unpacked.join("installed.json"),
        serde_json::to_vec_pretty(&marker).map_err(|err| err.to_string())?,
    )
    .map_err(|err| format!("can't write the runtime's marker: {err}"))?;
    // One rename into place: a crash leaves no half runtime (`installed`
    // refuses a directory whose marker is not this build's).
    let dir = install_dir(data_dir);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&unpacked, &dir)
        .map_err(|err| format!("can't install the runtime at {}: {err}", dir.display()))?;
    let _ = std::fs::remove_file(&archive);
    let program = dir.join("smolvm");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755));
    }
    Ok(program)
}

/// Stream a response body to `dest`, hashing as it goes is done afterwards (the
/// file is re-read once: simpler than threading a hasher through the callback).
async fn download(
    response: reqwest::Response,
    dest: &Path,
    total: Option<u64>,
    progress: &(impl Fn(u64, Option<u64>) + Send + Sync),
) -> Result<(), String> {
    use futures::StreamExt as _;
    use tokio::io::AsyncWriteExt as _;
    let mut body = response.bytes_stream();
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|err| format!("can't write {}: {err}", dest.display()))?;
    // One tick per whole percent (or every 256 KB before a size is known),
    // not per chunk: a 46 MB body arrives in thousands of pieces, and the
    // pane is redrawn by each tick.
    let step = total
        .map(|total| (total / 100).max(256 * 1024))
        .unwrap_or(256 * 1024);
    let mut received = 0_u64;
    let mut reported = 0_u64;
    progress(0, total);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|err| {
            format!("the runtime's download stopped part-way ({err}); nothing was installed")
        })?;
        file.write_all(&chunk)
            .await
            .map_err(|err| format!("can't write {}: {err}", dest.display()))?;
        received = received.saturating_add(chunk.len() as u64);
        if received / step != reported / step {
            reported = received;
            progress(received, total);
        }
    }
    file.flush()
        .await
        .map_err(|err| format!("can't write {}: {err}", dest.display()))?;
    Ok(())
}

async fn sha256_file(path: &Path) -> Result<String, String> {
    use tokio::io::AsyncReadExt as _;
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|err| format!("can't read {}: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .await
            .map_err(|err| format!("can't read {}: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Unpack the archive's one top directory into `dest`, dropping that
/// directory: what lands in `dest` is what sits at the runtime's root (the
/// `smolvm` wrapper, `lib/`, `agent-rootfs/`), because `smolvm` finds its
/// libraries beside itself.
fn extract(archive: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest)
        .map_err(|err| format!("can't create {}: {err}", dest.display()))?;
    let file = std::fs::File::open(archive)
        .map_err(|err| format!("can't read {}: {err}", archive.display()))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let entries = tar
        .entries()
        .map_err(|err| format!("the runtime's archive is unreadable: {err}"))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|err| format!("the runtime's archive is unreadable: {err}"))?;
        let path = entry
            .path()
            .map_err(|err| format!("the runtime's archive has a bad path: {err}"))?
            .into_owned();
        let Some(relative) = under_top_directory(&path) else {
            return Err(format!(
                "the runtime's archive has an unsafe path ({}); nothing was installed",
                path.display()
            ));
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = dest.join(&relative);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&target)
                .map_err(|err| format!("can't create {}: {err}", target.display()))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("can't create {}: {err}", parent.display()))?;
        }
        entry
            .unpack(&target)
            .map_err(|err| format!("can't unpack {}: {err}", target.display()))?;
        // The archive's own modes are kept (a dylib must not need to be
        // executable, the wrapper must be).
        if matches!(
            relative.file_name().and_then(|name| name.to_str()),
            Some("smolvm" | "smolvm-bin")
        ) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
            }
        }
    }
    if !dest.join("smolvm").is_file() {
        return Err("the runtime's archive has no `smolvm` program; nothing was installed".into());
    }
    Ok(())
}

/// The path inside the release's one top directory (`smolvm-<version>-<platform>/`),
/// or `None` when it is not one: an absolute path, a `..`, or a path that
/// climbs out of the directory the archive claims to be rooted in.
fn under_top_directory(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    // The release's top directory, whatever it is called.
    if !matches!(parts.next(), Some(std::path::Component::Normal(_))) {
        return None;
    }
    let relative: PathBuf = parts.as_path().to_path_buf();
    relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
        .then_some(relative)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pinned_asset_names_the_pinned_version() {
        for (os, arch, pinned) in PINNED {
            assert!(
                pinned.asset.starts_with(&format!("smolvm-{VERSION}-")),
                "{os}-{arch}: {} is not a {VERSION} archive",
                pinned.asset
            );
            assert_eq!(
                pinned.sha256.len(),
                64,
                "{os}-{arch}: a sha256 is 64 hex characters"
            );
            assert!(pinned.sha256.chars().all(|ch| ch.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn the_uploads_hosts_are_the_ones_upstream_ships_and_nothing_else() {
        assert!(asset_for("macos", "aarch64").is_some());
        assert!(asset_for("linux", "aarch64").is_some());
        assert!(asset_for("linux", "x86_64").is_some());
        // The ones the issue named as unsupported stay unsupported, with a
        // sentence rather than a panic.
        assert!(asset_for("macos", "x86_64").is_none());
        assert!(asset_for("windows", "x86_64").is_none());
        let said = unsupported("macos", "x86_64");
        assert!(said.contains("macos-x86_64"), "{said}");
        assert!(said.contains(VERSION), "{said}");
    }

    #[test]
    fn a_download_is_addressed_by_its_pinned_release() {
        let pinned = asset_for("linux", "aarch64").unwrap();
        assert_eq!(
            url(&pinned),
            format!("{RELEASES}/v{VERSION}/smolvm-{VERSION}-linux-arm64.tar.gz")
        );
    }

    #[test]
    fn the_install_folder_is_under_the_data_dir_and_named_for_the_version() {
        let dir = Path::new("/data");
        assert_eq!(
            install_dir(dir),
            PathBuf::from(format!("/data/runtime/smolvm-{VERSION}"))
        );
        assert_eq!(installed(dir), None, "nothing is installed in an empty dir");
    }

    /// An archive built here, with the release's one top directory and the
    /// modes a real one has.
    fn archive(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            for (name, body, mode) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(*mode);
                header.set_cksum();
                builder
                    .append_data(&mut header, name, std::io::Cursor::new(*body))
                    .unwrap();
            }
            builder.finish().unwrap();
        }
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut encoder, &tar_bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn unpacking_drops_the_releases_top_directory_and_keeps_the_modes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tar.gz");
        std::fs::write(
            &path,
            archive(&[
                ("smolvm-1.40.4-darwin-arm64/smolvm", b"#!/bin/sh\n", 0o644),
                ("smolvm-1.40.4-darwin-arm64/lib/libkrun.dylib", b"\0", 0o644),
            ]),
        )
        .unwrap();
        let dest = dir.path().join("out");
        extract(&path, &dest).unwrap();
        assert!(
            dest.join("smolvm").is_file(),
            "the wrapper lands at the root"
        );
        assert!(dest.join("lib/libkrun.dylib").is_file(), "beside it");
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dest.join("smolvm"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "the wrapper is made executable");
    }

    #[test]
    fn an_archive_with_no_wrapper_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.tar.gz");
        std::fs::write(
            &empty,
            archive(&[("smolvm-1.40.4-darwin-arm64/lib/x.dylib", b"\0", 0o644)]),
        )
        .unwrap();
        let said = extract(&empty, &dir.path().join("out")).unwrap_err();
        assert!(said.contains("no `smolvm` program"), "{said}");
    }

    #[test]
    fn a_path_that_climbs_out_of_the_releases_directory_is_refused() {
        // The archive's own names are not trusted: `extract` maps each one
        // under the destination only, and this is the rule it maps them by.
        assert_eq!(
            under_top_directory(Path::new("smolvm-1.40.4-darwin-arm64/lib/libkrun.dylib")),
            Some(PathBuf::from("lib/libkrun.dylib"))
        );
        assert_eq!(
            under_top_directory(Path::new("smolvm-1.40.4-darwin-arm64")),
            Some(PathBuf::new())
        );
        assert_eq!(under_top_directory(Path::new("../outside")), None);
        assert_eq!(
            under_top_directory(Path::new("smolvm-1.40.4-darwin-arm64/../../outside")),
            None
        );
        assert_eq!(under_top_directory(Path::new("/etc/passwd")), None);
    }

    /// The pinned checksums are the ones upstream publishes: a mismatch here
    /// would refuse every download, so it is worth one assertion over the
    /// archive's own name/URL pair (the digests themselves are checked by
    /// `scripts/desktop/install-smolvm.sh` against the release's file).
    #[test]
    fn a_runtime_counts_only_with_its_marker_and_its_program() {
        let dir = tempfile::tempdir().unwrap();
        let install = install_dir(dir.path());
        // The program alone is not an install: a half-unpacked or older
        // directory must not be run.
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("smolvm"), b"#!/bin/sh\n").unwrap();
        assert_eq!(installed(dir.path()), None);
        mark_installed(&install).unwrap();
        assert_eq!(installed(dir.path()), Some(install.join("smolvm")));
        // A marker for another release's archive is worth nothing here.
        std::fs::write(
            marker_path(&install),
            br#"{"version":"1.40.4","asset":"smolvm-1.40.4-linux-arm64.tar.gz","sha256":"00"}"#,
        )
        .unwrap();
        assert_eq!(installed(dir.path()), None, "a swapped marker is refused");
    }

    #[test]
    fn a_status_says_what_the_pane_must_show() {
        let ready = RuntimeStatus::at("ready", Path::new("/r/smolvm"));
        assert!(ready.usable());
        assert_eq!(ready.version, VERSION);
        let failed = RuntimeStatus::failed("no network");
        assert!(!failed.usable());
        assert_eq!(failed.reason.as_deref(), Some("no network"));
        let json = serde_json::to_value(&failed).unwrap();
        assert_eq!(json["state"], "failed");
        assert_eq!(json["version"], VERSION);
        assert!(json.get("path").is_none(), "no path when there is none");
    }
}
