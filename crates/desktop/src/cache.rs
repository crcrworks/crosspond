//! The host-side cache a GUI machine may share (issue #572).
//!
//! Installing a toolchain and fetching a workspace's dependencies is the part
//! of "verify on Linux" that does not depend on the machine being disposable.
//! So the **inputs** live outside the machine and outlive it, while the machine
//! itself is still stopped and discarded with its task:
//!
//! - **What may be here.** Public package downloads and compiler caches only:
//!   cargo's registry and git checkouts, rustup's toolchains, npm/yarn's store,
//!   sccache's object cache, apk's package cache. Never a home folder, never a
//!   key or a provider credential, never `~/.zeron` itself. [`resolve`] refuses
//!   a directory that is the home folder or one of its parents, because such a
//!   directory would hand those things to every machine at once.
//! - **What is not here.** The workspace and its `target/`. `/workspace` stays
//!   the worktree's own read-write mount, and compiled output stays inside the
//!   machine: cargo's lock does not cross a VM boundary, so two machines
//!   sharing a `target/` could corrupt it. (sccache is the deliberate
//!   exception: its objects are content-addressed and writes are safe to race.)
//! - **How it is bounded.** [`gc`] walks the directory and removes the least
//!   recently modified files until it fits `cache_max_bytes`. It is only run
//!   when no other machine is live, so it cannot pull a file out from under a
//!   build in progress.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::environment::DesktopSettings;

/// The host directory a machine gets at [`CACHE_MOUNT`], or `None` when the
/// cache is off (`cache_max_bytes` is zero).
///
/// An empty `cache_dir` is the dedicated area inside the data dir
/// (`desktop/cache`), so a device that changes nothing still keeps its
/// downloads. A relative `cache_dir` is taken from the data dir; `~` expands to
/// the home folder.
pub fn resolve(settings: &DesktopSettings, data_dir: &Path) -> Result<Option<PathBuf>, String> {
    if settings.cache_max_bytes == 0 {
        return Ok(None);
    }
    resolve_dir(settings, data_dir).map(Some)
}

/// The dedicated cache directory even when the cache is turned off. A restored
/// snapshot may have captured `/cache` while the current settings disabled it;
/// the checkpoint still requires that mount to be named, so it gets this safe
/// directory (and the guest still exports no cache variables when off).
pub fn resolve_dir(settings: &DesktopSettings, data_dir: &Path) -> Result<PathBuf, String> {
    let configured = settings.cache_dir.trim();
    let path = if configured.is_empty() {
        data_dir.join("desktop").join("cache")
    } else {
        let expanded = expand_home(configured);
        if expanded.is_absolute() {
            expanded
        } else {
            data_dir.join(expanded)
        }
    };
    std::fs::create_dir_all(&path).map_err(|err| {
        format!(
            "can't create the desktop cache at {}: {err}",
            path.display()
        )
    })?;
    let path = std::fs::canonicalize(&path)
        .map_err(|err| format!("can't read the desktop cache at {}: {err}", path.display()))?;
    refuse_unsafe(&path, data_dir)?;
    Ok(path)
}

/// A cache has to be a directory of its own: not `/`, the home folder, or any
/// parent of the home folder or the data dir. A folder inside the home must be
/// under the data dir, so it cannot be some other part of the person's files.
/// Those would expose keys, config and the rest of the person's files to every
/// machine.
fn refuse_unsafe(cache: &Path, data_dir: &Path) -> Result<(), String> {
    if cache == Path::new("/") || cache.parent().is_none() {
        return Err(format!(
            "`{}` cannot be the desktop cache: name a dedicated folder such as `~/.zeron/desktop/cache`",
            cache.display()
        ));
    }
    let home = home_dir().and_then(|home| std::fs::canonicalize(home).ok());
    if let Some(home) = home.as_deref()
        && home.starts_with(cache)
    {
        return Err(format!(
            "`{}` cannot be the desktop cache: it is the home folder or one of its parents, and a cache holds public downloads only",
            cache.display()
        ));
    }
    let data = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_owned());
    if data.starts_with(cache) {
        return Err(format!(
            "`{}` cannot be the desktop cache: it is the data dir or one of its parents, and a cache holds public downloads only",
            cache.display()
        ));
    }
    if let Some(home) = home.as_deref()
        && cache.starts_with(home)
        && !cache.starts_with(&data)
    {
        return Err(format!(
            "`{}` cannot be the desktop cache: a folder inside the home must be the dedicated area under {}",
            cache.display(),
            data.display()
        ));
    }
    Ok(())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn expand_home(raw: &str) -> PathBuf {
    match raw {
        "~" => home_dir().unwrap_or_else(|| PathBuf::from(raw)),
        _ => match raw.strip_prefix("~/") {
            Some(rest) => home_dir()
                .map(|home| home.join(rest))
                .unwrap_or_else(|| PathBuf::from(raw)),
            None => PathBuf::from(raw),
        },
    }
}

/// Remove the oldest files until `root` is at most `max_bytes`, returning how
/// many bytes were freed. Symlinks are left alone (following one could delete
/// something outside the cache); a file that vanished under a running build is
/// skipped.
pub fn gc(root: &Path, max_bytes: u64) -> std::io::Result<u64> {
    if !root.is_dir() {
        return Ok(0);
    }
    let mut files = Vec::new();
    collect(root, &mut files);
    let total: u64 = files.iter().map(|file| file.len).sum();
    if total <= max_bytes {
        return Ok(0);
    }
    files.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut freed = 0u64;
    for file in files {
        if total.saturating_sub(freed) <= max_bytes {
            break;
        }
        if std::fs::remove_file(&file.path).is_ok() {
            freed += file.len;
        }
    }
    prune_empty(root, root);
    Ok(freed)
}

struct CachedFile {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

fn collect(dir: &Path, out: &mut Vec<CachedFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect(&path, out);
            continue;
        }
        if meta.is_file() {
            out.push(CachedFile {
                path,
                len: meta.len(),
                modified: meta.modified().unwrap_or(UNIX_EPOCH),
            });
        }
    }
}

fn prune_empty(dir: &Path, root: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            prune_empty(&path, root);
        }
    }
    if dir != root {
        // Only succeeds when it is empty, which is exactly what we want.
        let _ = std::fs::remove_dir(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::CACHE_MOUNT;
    use std::io::Write;

    fn write(path: &Path, bytes: usize, modified: SystemTime) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(&vec![b'x'; bytes]).unwrap();
        file.set_times(
            std::fs::FileTimes::new()
                .set_modified(modified)
                .set_accessed(modified),
        )
        .unwrap();
    }

    #[test]
    fn an_empty_dir_is_the_dedicated_cache_and_zero_disables_it() {
        let data = tempfile::tempdir().unwrap();
        let settings = DesktopSettings::default();
        let resolved = resolve(&settings, data.path()).unwrap().unwrap();
        assert_eq!(
            resolved,
            std::fs::canonicalize(data.path())
                .unwrap()
                .join("desktop/cache")
        );
        assert!(resolved.is_dir());

        let off = DesktopSettings {
            cache_max_bytes: 0,
            ..Default::default()
        };
        assert_eq!(resolve(&off, data.path()).unwrap(), None);
    }

    #[test]
    fn the_home_and_its_parents_are_not_a_cache() {
        let data = tempfile::tempdir().unwrap();
        let settings = DesktopSettings {
            cache_dir: "~".into(),
            ..Default::default()
        };
        let err = resolve(&settings, data.path()).unwrap_err();
        assert!(err.contains("home folder"), "{err}");
    }

    #[test]
    fn gc_removes_the_oldest_files_until_the_cap_fits() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let old = dir.path().join("old/one");
        let middle = dir.path().join("middle/two");
        let new = dir.path().join("three");
        write(&old, 60, now - std::time::Duration::from_secs(300));
        write(&middle, 60, now - std::time::Duration::from_secs(200));
        write(&new, 60, now - std::time::Duration::from_secs(100));

        let freed = gc(dir.path(), 130).unwrap();
        assert_eq!(freed, 60, "one oldest file makes room");
        assert!(!old.exists(), "the oldest goes first");
        assert!(middle.exists() && new.exists());
        assert!(!old.parent().unwrap().exists(), "its empty folder goes too");
    }

    #[test]
    fn gc_leaves_a_cache_under_the_cap_alone() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("one"), 10, SystemTime::now());
        assert_eq!(gc(dir.path(), 20).unwrap(), 0);
        assert!(dir.path().join("one").exists());
    }

    #[test]
    fn the_mount_is_the_guest_path_every_cache_variable_names() {
        assert_eq!(CACHE_MOUNT, "/cache");
    }
}
