//! Clean-environment snapshots (issue #572, second stage).
//!
//! A recipe's install/verify work is the same for every machine that uses that
//! recipe on that base image. Preparing it once on a **clean builder machine** —
//! no task worktree, no login, no window — and restoring new machines from the
//! resulting `.smolcheckpoint` keeps that work out of every later first use.
//!
//! What this module owns:
//!
//! - **The key.** A snapshot is addressed by the recipe's content (name, image,
//!   install, cache, verify) plus the base image's digest. A changed command, a
//!   changed cache declaration, or a new image digest addresses a different
//!   snapshot; there is no way to restore one recipe's preparation for another.
//! - **The store.** `{data dir}/desktop/snapshots/<key>.smolcheckpoint` with a
//!   `<key>.json` beside it. A checkpoint is written under a temporary name and
//!   renamed into place only after smolvm succeeded; metadata is promoted after
//!   that, so a failed or interrupted preparation never becomes active
//!   (`find` requires both files and a matching key).
//! - **Generations.** `prune_generations` keeps the newest N snapshots per
//!   recipe and removes older ones (both files), plus orphan temporary files.
//!
//! Host paths are never part of the key or metadata's host values. The mounts a
//! builder captured are recorded by **logical name** (`helper`, `cache`); the
//! supervisor resolves those names to this start's paths when restoring.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::environment::{CacheDecl, MountMode, ResolvedRecipe};

/// Snapshot metadata schema version.
pub const SNAPSHOT_VERSION: u32 = 1;
/// The logical name of the operation-helper mount (`/run/crosspond`).
pub const LOGICAL_HELPER: &str = "helper";
/// The logical name of the shared cache mount (`/cache`).
pub const LOGICAL_CACHE: &str = "cache";

/// One host mount a builder captured. The checkpoint records the guest path
/// and mode; the host directory is re-resolved by `name` on every restore, so
/// a moved cache or data dir never points a restored machine at the builder's
/// old host path — and the checkpoint never contains the host's contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMount {
    /// Logical name (`helper`, `cache`).
    pub name: String,
    /// Absolute path inside the guest.
    pub guest: String,
    pub mode: MountMode,
}

/// What one promoted snapshot is. No host path, task id, source or credential
/// is recorded here: the same snapshot serves every owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMetadata {
    pub version: u32,
    pub key: String,
    pub recipe: String,
    pub recipe_digest: String,
    pub image: String,
    pub image_digest: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub size_bytes: u64,
    /// Host mounts the builder had, by logical name; restore must relocate
    /// every one of them.
    pub mounts: Vec<SnapshotMount>,
}

/// The snapshot files under one data directory.
#[derive(Debug, Clone)]
pub struct SnapshotStore {
    dir: PathBuf,
}

impl SnapshotStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("desktop").join("snapshots"),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn checkpoint_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.smolcheckpoint"))
    }

    pub fn metadata_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    /// The promoted snapshot for `key`, only when both the metadata and the
    /// checkpoint are present and agree. A half-promoted or stale file is not
    /// active.
    pub async fn find(&self, key: &str) -> Option<SnapshotMetadata> {
        let metadata = tokio::fs::read(self.metadata_path(key)).await.ok()?;
        let metadata: SnapshotMetadata = serde_json::from_slice(&metadata).ok()?;
        if metadata.version != SNAPSHOT_VERSION || metadata.key != key {
            return None;
        }
        let checkpoint = self.checkpoint_path(key);
        let size = tokio::fs::metadata(&checkpoint).await.ok()?.len();
        if size == 0 || size != metadata.size_bytes {
            return None;
        }
        Some(metadata)
    }

    /// Make a prepared checkpoint active. The checkpoint is written by the
    /// caller under `temp_checkpoint` in this store's directory; both files are
    /// renamed into place, checkpoint first and metadata last, so the metadata
    /// rename is the promotion point. Any failure removes the temporary file
    /// and leaves no active snapshot for `key`.
    pub async fn promote(
        &self,
        temp_checkpoint: &Path,
        mut metadata: SnapshotMetadata,
    ) -> Result<SnapshotMetadata, String> {
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|err| format!("can't create {}: {err}", self.dir.display()))?;
        let size = tokio::fs::metadata(temp_checkpoint)
            .await
            .map_err(|err| format!("the checkpoint was not written: {err}"))?
            .len();
        if size == 0 {
            let _ = tokio::fs::remove_file(temp_checkpoint).await;
            return Err("the checkpoint is empty".to_owned());
        }
        metadata.size_bytes = size;
        let final_checkpoint = self.checkpoint_path(&metadata.key);
        let final_metadata = self.metadata_path(&metadata.key);
        let temp_metadata = self
            .dir
            .join(format!(".{}.{}.json.tmp", metadata.key, uuid::Uuid::new_v4()));
        let bytes = serde_json::to_vec_pretty(&metadata)
            .map_err(|err| format!("snapshot metadata is not JSON: {err}"))?;
        if let Err(err) = tokio::fs::write(&temp_metadata, bytes).await {
            let _ = tokio::fs::remove_file(temp_checkpoint).await;
            return Err(format!("can't write snapshot metadata: {err}"));
        }
        if let Err(err) = tokio::fs::rename(temp_checkpoint, &final_checkpoint).await {
            let _ = tokio::fs::remove_file(temp_checkpoint).await;
            let _ = tokio::fs::remove_file(&temp_metadata).await;
            return Err(format!("can't promote the checkpoint: {err}"));
        }
        if let Err(err) = tokio::fs::rename(&temp_metadata, &final_metadata).await {
            let _ = tokio::fs::remove_file(&final_checkpoint).await;
            let _ = tokio::fs::remove_file(&temp_metadata).await;
            return Err(format!("can't promote the snapshot metadata: {err}"));
        }
        Ok(metadata)
    }

    /// Keep at most `generations` snapshots per recipe name, newest first.
    /// Removes old metadata and checkpoints together; `0` keeps none. Also
    /// removes leftover temporary files and unpaired metadata/checkpoint
    /// files. Returns the keys removed.
    pub fn prune_generations(&self, generations: usize) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut snapshots: Vec<SnapshotMetadata> = Vec::new();
        let mut paired = std::collections::HashSet::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                // A temporary promotion file; remove it if it is old enough
                // not to be a live build (a live one has a recent mtime).
                let old = entry
                    .metadata()
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(3600));
                if old {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            if let Some(key) = name.strip_suffix(".json")
                && let Ok(bytes) = std::fs::read(&path)
                && let Ok(metadata) = serde_json::from_slice::<SnapshotMetadata>(&bytes)
                && metadata.key == key
            {
                paired.insert(key.to_owned());
                snapshots.push(metadata);
            }
        }
        let mut removed = Vec::new();
        // Per recipe name, newest `generations` survive.
        let mut by_recipe: HashMap<String, Vec<SnapshotMetadata>> = HashMap::new();
        for metadata in snapshots {
            by_recipe
                .entry(metadata.recipe.clone())
                .or_default()
                .push(metadata);
        }
        let mut kept = std::collections::HashSet::new();
        for (_, mut list) in by_recipe {
            list.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| a.key.cmp(&b.key))
            });
            for (index, metadata) in list.into_iter().enumerate() {
                if index < generations && self.checkpoint_path(&metadata.key).is_file() {
                    kept.insert(metadata.key);
                } else {
                    removed.push(metadata.key);
                }
            }
        }
        for key in &removed {
            let _ = std::fs::remove_file(self.metadata_path(key));
            let _ = std::fs::remove_file(self.checkpoint_path(key));
        }
        // An unpaired metadata file whose checkpoint is gone, or a checkpoint
        // without metadata, is not active; clean both so disk is not held by
        // something no restore can use.
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if let Some(key) = name.strip_suffix(".json")
                && !kept.contains(key)
            {
                let _ = std::fs::remove_file(entry.path());
                let _ = std::fs::remove_file(self.checkpoint_path(key));
            } else if let Some(key) = name.strip_suffix(".smolcheckpoint")
                && !kept.contains(key)
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        removed
    }
}

/// SHA-256 of the recipe's own fields: what a fresh machine is told to become.
/// The name is part of the key so generations belong to a recipe; the image
/// reference is part of it too, while the image *content* is the separate
/// `image_digest` input.
pub fn recipe_digest(recipe: &ResolvedRecipe) -> String {
    #[derive(Serialize)]
    struct Content<'a> {
        name: &'a str,
        image: &'a str,
        install: &'a [String],
        cache: &'a [CacheDecl],
        verify: &'a [String],
    }
    let content = Content {
        name: &recipe.name,
        image: &recipe.image,
        install: &recipe.install,
        cache: &recipe.cache,
        verify: &recipe.verify,
    };
    let bytes = serde_json::to_vec(&content).unwrap_or_default();
    sha256_hex(&bytes)
}

/// The snapshot key: recipe content plus the base image's digest.
pub fn snapshot_key(recipe: &ResolvedRecipe, image_digest: &str) -> (String, String) {
    let recipe_digest = recipe_digest(recipe);
    let key = sha256_hex(
        format!("crosspond-snapshot-v1\nrecipe:{recipe_digest}\nimage:{image_digest}").as_bytes(),
    );
    (key, recipe_digest)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// The base image's content digest. A digest-pinned reference uses its own
/// digest; a local archive or unpacked rootfs is hashed directly; a registry
/// tag is resolved to its manifest digest (the HTTP registry API, short
/// timeout). Only when none of those can answer does it fall back to a hash of
/// the reference itself, so an offline device still keys deterministically and
/// never fails a start over a digest lookup.
pub async fn image_digest(image: &str) -> String {
    let image = image.trim();
    if let Some(digest) = pinned_digest(image) {
        return digest;
    }
    if looks_local(image) {
        let path = Path::new(image);
        let owned = path.to_owned();
        let digest = tokio::task::spawn_blocking(move || local_source_digest(&owned))
            .await
            .ok()
            .and_then(|result| result.ok());
        if let Some(digest) = digest {
            return format!("sha256:{digest}");
        }
    }
    if let Some(digest) = cached_registry_digest(image).await {
        return digest;
    }
    format!("ref:{}", sha256_hex(format!("image:{image}").as_bytes()))
}

fn pinned_digest(image: &str) -> Option<String> {
    let (_, digest) = image.rsplit_once("@sha256:")?;
    let digest = digest.trim();
    if digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("sha256:{}", digest.to_ascii_lowercase()))
    } else {
        let (head, _) = digest.split_once('@').unwrap_or((digest, ""));
        if head.len() == 64 && head.chars().all(|c| c.is_ascii_hexdigit()) {
            Some(format!("sha256:{}", head.to_ascii_lowercase()))
        } else {
            None
        }
    }
}

fn looks_local(image: &str) -> bool {
    image.starts_with('/')
        || image.starts_with("./")
        || image.starts_with("../")
        || image == "-"
        || image.ends_with(".tar")
        || image.ends_with(".tar.gz")
        || image.ends_with(".tgz")
}

fn local_source_digest(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|err| format!("{}: {err}", path.display()))?;
    if meta.is_file() {
        let mut file = std::fs::File::open(path).map_err(|err| err.to_string())?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0_u8; 64 * 1024];
        use std::io::Read as _;
        loop {
            let read = file.read(&mut buffer).map_err(|err| err.to_string())?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        return Ok(format!("{:x}", hasher.finalize()));
    }
    if meta.is_dir() {
        let mut hasher = Sha256::new();
        hash_dir(path, path, &mut hasher)?;
        return Ok(format!("{:x}", hasher.finalize()));
    }
    Err(format!("{} is neither a file nor a folder", path.display()))
}

fn hash_dir(root: &Path, dir: &Path, hasher: &mut Sha256) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|err| format!("{}: {err}", dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let meta = std::fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.is_dir() {
            hasher.update(format!("dir:{}\n", relative.display()).as_bytes());
            hash_dir(root, &path, hasher)?;
        } else if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&path).map_err(|err| err.to_string())?;
            hasher.update(
                format!("link:{}:{}\n", relative.display(), target.display()).as_bytes(),
            );
        } else if meta.is_file() {
            hasher.update(format!("file:{}\n", relative.display()).as_bytes());
            let mut file = std::fs::File::open(&path).map_err(|err| err.to_string())?;
            let mut buffer = vec![0_u8; 64 * 1024];
            use std::io::Read as _;
            loop {
                let read = file.read(&mut buffer).map_err(|err| err.to_string())?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
        }
    }
    Ok(())
}

/// A short-lived cache for registry manifest digests so a burst of starts (and
/// a test suite) does not ask the same registry over and over. Local files are
/// always hashed fresh: a rebuilt archive is a different digest immediately.
fn registry_digest_cache() -> &'static Mutex<HashMap<String, (String, Instant)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (String, Instant)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn cached_registry_digest(image: &str) -> Option<String> {
    if let Ok(cache) = registry_digest_cache().lock()
        && let Some((digest, at)) = cache.get(image)
        && at.elapsed() < Duration::from_secs(60)
    {
        return Some(digest.clone());
    }
    let digest = resolve_registry_digest(image).await?;
    if let Ok(mut cache) = registry_digest_cache().lock() {
        cache.insert(image.to_owned(), (digest.clone(), Instant::now()));
    }
    Some(digest)
}

/// Resolve a registry reference's manifest digest through the Docker Registry
/// HTTP API (anonymous pull: 401, token, manifest HEAD). A reference with no
/// host is Docker Hub (`docker.io` / `library/` for a single name).
async fn resolve_registry_digest(image: &str) -> Option<String> {
    let (registry, repository, reference) = split_registry_reference(image)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    let url = format!("https://{registry}/v2/{repository}/manifests/{reference}");
    let accept = [
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    ]
    .join(", ");
    let first = client
        .head(&url)
        .header(reqwest::header::ACCEPT, &accept)
        .send()
        .await
        .ok()?;
    let response = if first.status() == reqwest::StatusCode::UNAUTHORIZED {
        let challenge = first
            .headers()
            .get(reqwest::header::WWW_AUTHENTICATE)?
            .to_str()
            .ok()?
            .to_owned();
        let token = fetch_registry_token(&client, &challenge).await?;
        client
            .head(&url)
            .header(reqwest::header::ACCEPT, &accept)
            .bearer_auth(token)
            .send()
            .await
            .ok()?
    } else {
        first
    };
    if !response.status().is_success() {
        return None;
    }
    let digest = response
        .headers()
        .get("docker-content-digest")?
        .to_str()
        .ok()?
        .trim()
        .to_owned();
    let hex = digest.strip_prefix("sha256:")?;
    if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("sha256:{}", hex.to_ascii_lowercase()))
    } else {
        None
    }
}

fn split_registry_reference(image: &str) -> Option<(String, String, String)> {
    let image = image.trim();
    if image.is_empty() {
        return None;
    }
    let (first, rest) = match image.split_once('/') {
        Some((first, rest)) => (first, Some(rest)),
        None => (image, None),
    };
    let (registry, path) = if first.contains('.')
        || first.contains(':')
        || first == "localhost"
        || rest.is_none()
    {
        if rest.is_some() && (first.contains('.') || first.contains(':') || first == "localhost") {
            (first.to_owned(), rest.unwrap_or_default().to_owned())
        } else {
            let path = match rest {
                Some(rest) => format!("{first}/{rest}"),
                None => format!("library/{first}"),
            };
            ("registry-1.docker.io".to_owned(), path)
        }
    } else {
        (first.to_owned(), rest.unwrap_or_default().to_owned())
    };
    let (repo, tag) = match path.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => (repo.to_owned(), tag.to_owned()),
        _ => (path, "latest".to_owned()),
    };
    if repo.is_empty() {
        return None;
    }
    Some((registry, repo, tag))
}

async fn fetch_registry_token(client: &reqwest::Client, challenge: &str) -> Option<String> {
    let challenge = challenge.strip_prefix("Bearer ")?;
    let mut realm = None;
    let mut service = None;
    let mut scope = None;
    for part in challenge.split(',') {
        let (key, value) = part.trim().split_once('=')?;
        let value = value.trim().trim_matches('"').to_owned();
        match key {
            "realm" => realm = Some(value),
            "service" => service = Some(value),
            "scope" => scope = Some(value),
            _ => {}
        }
    }
    let mut request = client.get(realm?);
    if let Some(service) = service {
        request = request.query(&[("service", service)]);
    }
    if let Some(scope) = scope {
        request = request.query(&[("scope", scope)]);
    }
    let reply = request.send().await.ok()?;
    if !reply.status().is_success() {
        return None;
    }
    let body: serde_json::Value = reply.json().await.ok()?;
    body["token"]
        .as_str()
        .or_else(|| body["access_token"].as_str())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(name: &str, install: &[&str]) -> ResolvedRecipe {
        ResolvedRecipe {
            name: name.to_owned(),
            image: "/tmp/base.tar".to_owned(),
            install: install.iter().map(|s| (*s).to_owned()).collect(),
            cache: Vec::new(),
            verify: Vec::new(),
        }
    }

    #[test]
    fn the_key_changes_with_recipe_content_and_image_digest() {
        let base = recipe("python-dev", &["apk add python3"]);
        let (key, digest) = snapshot_key(&base, "sha256:aaa");
        let (same, same_digest) = snapshot_key(&base, "sha256:aaa");
        assert_eq!(key, same);
        assert_eq!(digest, same_digest);
        let (other_install, _) = snapshot_key(&recipe("python-dev", &["apk add go"]), "sha256:aaa");
        assert_ne!(key, other_install, "recipe content is part of the key");
        let (other_image, _) = snapshot_key(&base, "sha256:bbb");
        assert_ne!(key, other_image, "base image digest is part of the key");
        let (other_name, _) = snapshot_key(&recipe("go-dev", &["apk add python3"]), "sha256:aaa");
        assert_ne!(key, other_name);
    }

    #[test]
    fn digest_pinned_and_local_sources_are_content_addressed() {
        let hex = "abcdef0123".repeat(7);
        let hex = &hex[..64];
        assert_eq!(
            pinned_digest(&format!("ghcr.io/a/b@sha256:{}", hex.to_uppercase())),
            Some(format!("sha256:{hex}"))
        );
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("base.tar");
        std::fs::write(&archive, b"one").unwrap();
        let first = local_source_digest(&archive).unwrap();
        std::fs::write(&archive, b"two").unwrap();
        let second = local_source_digest(&archive).unwrap();
        assert_ne!(first, second, "the archive bytes are the digest");
        let rootfs = dir.path().join("rootfs");
        std::fs::create_dir_all(rootfs.join("etc")).unwrap();
        std::fs::write(rootfs.join("etc/hosts"), b"a").unwrap();
        let one = local_source_digest(&rootfs).unwrap();
        std::fs::write(rootfs.join("etc/hosts"), b"b").unwrap();
        assert_ne!(one, local_source_digest(&rootfs).unwrap());
    }

    #[test]
    fn split_registry_reference_handles_docker_hub_and_hosted_registries() {
        assert_eq!(
            split_registry_reference("alpine:3.21"),
            Some((
                "registry-1.docker.io".into(),
                "library/alpine".into(),
                "3.21".into()
            ))
        );
        assert_eq!(
            split_registry_reference("ghcr.io/crcrworks/crosspond-desktop:1"),
            Some((
                "ghcr.io".into(),
                "crcrworks/crosspond-desktop".into(),
                "1".into()
            ))
        );
    }

    #[tokio::test]
    async fn a_snapshot_is_only_active_after_both_files_are_promoted() {
        let dir = tempfile::tempdir().unwrap();
        let store = SnapshotStore::new(dir.path());
        let key = "abc";
        let temp = store.dir().join(".abc.tmp");
        tokio::fs::create_dir_all(store.dir()).await.unwrap();
        tokio::fs::write(&temp, b"checkpoint bytes").await.unwrap();
        assert!(store.find(key).await.is_none());
        let metadata = SnapshotMetadata {
            version: SNAPSHOT_VERSION,
            key: key.into(),
            recipe: "python-dev".into(),
            recipe_digest: "r".into(),
            image: "/tmp/base.tar".into(),
            image_digest: "sha256:x".into(),
            created_at: chrono::Utc::now(),
            size_bytes: 0,
            mounts: vec![SnapshotMount {
                name: LOGICAL_HELPER.into(),
                guest: "/run/crosspond".into(),
                mode: MountMode::Ro,
            }],
        };
        let promoted = store.promote(&temp, metadata).await.unwrap();
        assert_eq!(promoted.size_bytes, 16);
        let found = store.find(key).await.unwrap();
        assert_eq!(found.key, key);
        assert_eq!(found.mounts[0].name, LOGICAL_HELPER);
        assert!(!temp.exists(), "the temporary file was renamed, not left");
    }

    #[tokio::test]
    async fn a_failed_promotion_leaves_nothing_active() {
        let dir = tempfile::tempdir().unwrap();
        let store = SnapshotStore::new(dir.path());
        tokio::fs::create_dir_all(store.dir()).await.unwrap();
        let empty = store.dir().join(".empty.tmp");
        tokio::fs::write(&empty, b"").await.unwrap();
        let metadata = SnapshotMetadata {
            version: SNAPSHOT_VERSION,
            key: "empty".into(),
            recipe: "r".into(),
            recipe_digest: "r".into(),
            image: "i".into(),
            image_digest: "d".into(),
            created_at: chrono::Utc::now(),
            size_bytes: 0,
            mounts: Vec::new(),
        };
        assert!(store.promote(&empty, metadata).await.is_err());
        assert!(store.find("empty").await.is_none());
        assert!(!store.metadata_path("empty").exists());
        assert!(!store.checkpoint_path("empty").exists());
    }

    #[tokio::test]
    async fn generations_prune_oldest_per_recipe_and_leave_other_recipes() {
        let dir = tempfile::tempdir().unwrap();
        let store = SnapshotStore::new(dir.path());
        tokio::fs::create_dir_all(store.dir()).await.unwrap();
        for (key, recipe_name, seconds) in [
            ("k1", "python-dev", 1),
            ("k2", "python-dev", 2),
            ("k3", "python-dev", 3),
            ("o1", "go-dev", 1),
        ] {
            let temp = store.dir().join(format!(".{key}.tmp"));
            tokio::fs::write(&temp, key.as_bytes()).await.unwrap();
            let metadata = SnapshotMetadata {
                version: SNAPSHOT_VERSION,
                key: key.into(),
                recipe: recipe_name.into(),
                recipe_digest: key.into(),
                image: "i".into(),
                image_digest: "d".into(),
                created_at: chrono::DateTime::from_timestamp(seconds, 0).unwrap(),
                size_bytes: 0,
                mounts: Vec::new(),
            };
            store.promote(&temp, metadata).await.unwrap();
        }
        let removed = store.prune_generations(2);
        assert_eq!(removed, vec!["k1".to_owned()]);
        assert!(store.find("k1").await.is_none());
        assert!(!store.checkpoint_path("k1").exists());
        assert!(store.find("k2").await.is_some());
        assert!(store.find("k3").await.is_some());
        assert!(store.find("o1").await.is_some(), "another recipe keeps its own generations");
        assert!(store.prune_generations(0).len() == 3);
        assert!(!store.dir().read_dir().unwrap().next().is_some());
    }
}
