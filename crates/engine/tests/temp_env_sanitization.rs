//! Engine startup must not keep a dangling or per-run-scratch temp root that a
//! previous engine's `ScratchDir::drop` deleted or will delete.

use std::ffi::OsString;
use std::sync::Arc;

use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_proto::HarnessId;

struct RestoreEnv {
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl RestoreEnv {
    fn save(keys: &[&'static str]) -> Self {
        Self {
            saved: keys
                .iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect(),
        }
    }
}

impl Drop for RestoreEnv {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            match value {
                Some(value) => unsafe { std::env::set_var(key, value) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

#[tokio::test]
async fn engine_start_drops_missing_and_per_run_scratch_temp_vars() {
    let _restore = RestoreEnv::save(&["TEMP", "TMP", "TMPDIR"]);
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing-temp");
    let scratch = tmp.path().join("zeron-agy-acp-server-1234-0");
    std::fs::create_dir_all(&scratch).unwrap();
    let valid = tmp.path().join("valid-temp");
    std::fs::create_dir_all(&valid).unwrap();

    unsafe {
        std::env::set_var("TEMP", &scratch);
        std::env::set_var("TMP", &valid);
        std::env::set_var("TMPDIR", &missing);
    }
    let data = tmp.path().join("data");
    let core = EngineCore::assemble(
        &data,
        Arc::new(HarnessRegistry::new()),
        HarnessId::Mock,
        None,
    )
    .unwrap();

    assert!(
        std::env::var_os("TEMP").is_none(),
        "existing per-run scratch TEMP must be removed"
    );
    assert!(
        std::env::var_os("TMPDIR").is_none(),
        "missing TMPDIR must be removed"
    );
    assert_eq!(
        std::env::var_os("TMP").as_deref(),
        Some(valid.as_os_str()),
        "a usable TMP must be kept"
    );
    core.sessions.shutdown().await;
}
