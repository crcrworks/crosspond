//! A private temp root for one managed adapter run.
//!
//! Archive-installed adapters ship as PyInstaller one-file bundles. The bundle
//! bootloader unpacks its payload (the Antigravity adapter unpacks ~1 GB) into
//! a fresh `_MEI<random>` directory under the child's temp root on every
//! launch, and removes that directory only when the bootloader process exits
//! normally. Adapters are reaped through `TerminateJobObject`, which skips that
//! path entirely, so the unpack directory outlives the run and accumulates on
//! disk — one gigabyte per Antigravity session.
//!
//! Pointing the child's temp variables at a directory this process owns moves
//! the payload somewhere it can delete itself once the job is gone. Removal is
//! retried briefly: the guard drops after the job is terminated, but the killed
//! processes may still be closing handles on the way out.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Temp variables the child reads to pick its unpack location. `TMPDIR` is the
/// Unix name PyInstaller honors; `TEMP`/`TMP` are the Windows pair.
const TEMP_VARS: [&str; 3] = ["TEMP", "TMP", "TMPDIR"];

/// How long to keep retrying a removal the child is still holding open.
const REMOVAL_ATTEMPTS: u32 = 10;
const REMOVAL_BACKOFF: Duration = Duration::from_millis(50);

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

/// Owns one child's temp root and removes it on drop.
#[derive(Debug)]
pub(crate) struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    /// Create a uniquely named temp root for a single child process. The label
    /// only aids debugging; the pid and a process-local counter keep concurrent
    /// runs of the same adapter apart.
    pub(crate) fn new(label: &str) -> std::io::Result<Self> {
        let label: String = label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        loop {
            let path = std::env::temp_dir().join(format!(
                "zeron-{label}-{}-{}",
                std::process::id(),
                NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
            ));
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                return Err(std::io::Error::new(
                    error.kind(),
                    format!(
                        "could not create scratch parent {}: {error}",
                        parent.display()
                    ),
                ));
            }
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(std::io::Error::new(
                        error.kind(),
                        format!(
                            "could not create scratch directory {}: {error}",
                            path.display()
                        ),
                    ));
                }
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Route the child's temp files into this directory.
    pub(crate) fn apply(&self, command: &mut crate::process::Command) {
        for key in TEMP_VARS {
            command.env(key, self.path());
        }
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        for attempt in 1..=REMOVAL_ATTEMPTS {
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => return,
                // Already gone: nothing to clean up and nothing to report.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                Err(error) => {
                    if attempt == REMOVAL_ATTEMPTS {
                        tracing::warn!(
                            path = %self.path.display(),
                            %error,
                            "could not remove adapter scratch directory"
                        );
                    } else {
                        std::thread::sleep(REMOVAL_BACKOFF);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
static ENV_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RestoreTempDirs(Vec<(&'static str, Option<std::ffi::OsString>)>);

    impl RestoreTempDirs {
        fn save() -> Self {
            Self(
                TEMP_VARS
                    .iter()
                    .map(|key| (*key, std::env::var_os(key)))
                    .collect(),
            )
        }
    }

    impl Drop for RestoreTempDirs {
        fn drop(&mut self) {
            for (key, value) in self.0.drain(..) {
                match value {
                    Some(value) => unsafe { std::env::set_var(key, value) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
        }
    }

    fn point_all_temp_vars_at(path: &Path) {
        for key in TEMP_VARS {
            unsafe { std::env::set_var(key, path) };
        }
    }

    /// The guard's real job: a terminated adapter leaves its `_MEI*` unpack
    /// directory behind, and the whole tree must go when the guard drops.
    #[test]
    fn drop_removes_the_unpack_tree_a_killed_child_leaves_behind() {
        let _lock = test_lock();
        let root = {
            let dir = ScratchDir::new("unit").unwrap();
            let unpack = dir.path().join("_MEI00001234");
            std::fs::create_dir_all(&unpack).unwrap();
            std::fs::write(unpack.join("payload.bin"), [0u8; 4096]).unwrap();
            assert!(unpack.join("payload.bin").is_file());
            dir.path().to_path_buf()
        };
        assert!(!root.exists(), "scratch directory survived the guard");
    }

    #[test]
    fn concurrent_scratch_dirs_do_not_collide() {
        let _lock = test_lock();
        let first = ScratchDir::new("unit").unwrap();
        let second = ScratchDir::new("unit").unwrap();
        assert_ne!(first.path(), second.path());
        assert!(first.path().is_dir() && second.path().is_dir());
    }

    /// `apply` is the half that decides *where* the child unpacks. Read the
    /// environment the command would hand the child instead of trusting it.
    #[test]
    fn apply_points_every_temp_variable_at_the_scratch_dir() {
        let _lock = test_lock();
        let dir = ScratchDir::new("unit").unwrap();
        let mut command = crate::process::Command::new("probe");
        dir.apply(&mut command);
        let envs: Vec<(String, Option<std::ffi::OsString>)> = command
            .as_std_mut()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().to_ascii_uppercase(),
                    value.map(|v| v.to_os_string()),
                )
            })
            .collect();
        for key in TEMP_VARS {
            let found = envs
                .iter()
                .find(|(name, _)| name == key)
                .and_then(|(_, value)| value.as_deref());
            assert_eq!(
                found,
                Some(dir.path().as_os_str()),
                "{key} should point at the scratch dir"
            );
        }
    }

    /// A dangling temp root (the old engine deleted the per-run scratch the
    /// new engine inherited) must not prevent a scratch root from being made:
    /// `ScratchDir::new` creates missing parents, and a real failure names the
    /// path it could not create.
    #[test]
    fn creates_missing_temp_parent_and_reports_path_on_failure() {
        let _lock = test_lock();
        let _restore = RestoreTempDirs::save();
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing").join("temp-root");
        assert!(!missing.exists());
        point_all_temp_vars_at(&missing);
        let dir = ScratchDir::new("unit").unwrap();
        assert!(dir.path().is_dir(), "scratch directory was not created");
        assert!(
            dir.path().starts_with(&missing),
            "scratch directory escaped TMPDIR: {}",
            dir.path().display()
        );
        drop(dir);

        let blocker = root.path().join("not-a-directory");
        std::fs::write(&blocker, b"file").unwrap();
        let impossible = blocker.join("temp-root");
        point_all_temp_vars_at(&impossible);
        let error = ScratchDir::new("unit")
            .err()
            .expect("must fail under a file");
        let message = error.to_string();
        assert!(
            message.contains("scratch") && message.contains(&impossible.display().to_string()),
            "error must name the failing path and context: {message}"
        );
    }
}

#[cfg(all(test, unix))]
#[test]
fn scratch_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let _lock = test_lock();
    let dir = ScratchDir::new("private").unwrap();
    assert_eq!(
        std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
        0o700
    );
}
