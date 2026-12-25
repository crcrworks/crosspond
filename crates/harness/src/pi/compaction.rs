//! Cost-effective Pi auto-compaction for large-window models.
//!
//! Pi triggers threshold auto-compaction when
//! `contextTokens > contextWindow - reserveTokens`, and its default
//! `reserveTokens` is 16,384. On a 1M-token model that fires only past a
//! million tokens, long after a session has become expensive to replay and
//! summarize (see the 2026-12-25 measurements: average input 265k tokens,
//! 96.5% cached, yet the volume dominates cost).
//!
//! Pi 1.5.2 supports per-model overrides in `settings.json`:
//!
//! ```json
//! {
//!   "compaction": {
//!     "modelOverrides": {
//!       "provider/modelId": { "reserveTokens": 928576 }
//!     }
//!   }
//! }
//! ```
//!
//! Keys are exact `provider/modelId` strings, and each `reserveTokens` /
//! `keepRecentTokens` falls back independently to the ordinary compaction
//! setting or built-in default. We add only the missing `reserveTokens`
//! override for large-window models, aiming for compaction just past
//! [`TARGET_TRIGGER_TOKENS`]; smaller-window models keep Pi's default. Existing
//! user settings and explicit per-model values are preserved.

use serde_json::{Map, Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Pi's default reserve when no override applies.
const DEFAULT_RESERVE_TOKENS: u64 = 16_384;
/// Window size at which Pi's default starts compressing too late to be
/// cost-effective: models at or above this get an absolute trigger target.
/// 200k-272k models keep today's behavior; 300k+ (including the 1M models)
/// compact near the target instead of near the window edge.
const LARGE_WINDOW_TOKENS: u64 = 300_000;
/// The context size at which a large-window model should start compacting.
/// 120k sits inside the measured 100-150k cost-effective range while leaving
/// Pi's default 20k recent-token budget for the conversation being kept.
const TARGET_TRIGGER_TOKENS: u64 = 120_000;
const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_STALE: Duration = Duration::from_secs(30);

/// The `reserveTokens` that makes Pi compact a model of `context_window` just
/// past [`TARGET_TRIGGER_TOKENS`]. `None` leaves smaller models on Pi's default.
fn reserve_for(context_window: u64) -> Option<u64> {
    if context_window < LARGE_WINDOW_TOKENS {
        return None;
    }
    let reserve = context_window.saturating_sub(TARGET_TRIGGER_TOKENS);
    (reserve > DEFAULT_RESERVE_TOKENS).then_some(reserve)
}

/// Models known from Pi's `models.json` and `models-store.json`: exact
/// `provider/modelId` keys and their context windows. `models.json` wins when
/// a provider/model appears in both.
fn known_models(agent_dir: &Path) -> Vec<(String, u64)> {
    let mut windows = std::collections::BTreeMap::<String, u64>::new();
    let read = |name: &str| -> Option<Value> {
        let bytes = std::fs::read(agent_dir.join(name)).ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    // Remote/built-in catalog cache: `{ provider: { models: [...] } }`.
    if let Some(store) = read("models-store.json").and_then(|v| v.as_object().cloned()) {
        for (provider, entry) in &store {
            for model in entry["models"].as_array().into_iter().flatten() {
                if let (Some(id), Some(window)) = (
                    model["id"].as_str().filter(|id| !id.is_empty()),
                    model["contextWindow"].as_u64(),
                ) {
                    windows.insert(format!("{provider}/{id}"), window);
                }
            }
        }
    }
    // User model config: `{ providers: { provider: { models, modelOverrides } } }`.
    if let Some(providers) =
        read("models.json").and_then(|v| v.get("providers").and_then(Value::as_object).cloned())
    {
        for (provider, config) in &providers {
            for model in config["models"].as_array().into_iter().flatten() {
                if let (Some(id), Some(window)) = (
                    model["id"].as_str().filter(|id| !id.is_empty()),
                    model["contextWindow"].as_u64(),
                ) {
                    windows.insert(format!("{provider}/{id}"), window);
                }
            }
            for (id, override_config) in config["modelOverrides"].as_object().into_iter().flatten()
            {
                if let Some(window) = override_config["contextWindow"].as_u64() {
                    windows.insert(format!("{provider}/{id}"), window);
                }
            }
        }
    }
    windows.into_iter().collect()
}

/// Merge our large-model reserves into a settings object, preserving every
/// unrelated field and every explicit `reserveTokens` the user already set.
/// Returns whether anything changed.
fn merge_overrides(settings: &mut Value, models: &[(String, u64)]) -> bool {
    let Some(root) = settings.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for (key, window) in models {
        let Some(reserve) = reserve_for(*window) else {
            continue;
        };
        let compaction = root
            .entry("compaction")
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(compaction) = compaction.as_object_mut() else {
            return changed;
        };
        let overrides = compaction
            .entry("modelOverrides")
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(overrides) = overrides.as_object_mut() else {
            return changed;
        };
        match overrides.get_mut(key) {
            Some(Value::Object(entry)) => {
                if !entry.contains_key("reserveTokens") {
                    entry.insert("reserveTokens".into(), json!(reserve));
                    changed = true;
                }
            }
            Some(_) => {
                // Leave a malformed/user value alone rather than overwriting it.
            }
            None => {
                overrides.insert(key.clone(), json!({"reserveTokens": reserve}));
                changed = true;
            }
        }
    }
    changed
}

/// proper-lockfile's `<file>.lock` directory: the lock Pi's own settings
/// writer takes, so our merge does not race its save.
struct DirLock(PathBuf);

impl DirLock {
    fn acquire(path: &Path) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match std::fs::create_dir(path) {
                Ok(()) => return Ok(Self(path.to_path_buf())),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|at| at.elapsed().ok())
                        .is_some_and(|age| age > LOCK_STALE);
                    if stale {
                        let _ = std::fs::remove_dir(path);
                        continue;
                    }
                    if Instant::now() > deadline {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!("{} is locked by another Pi process", path.display()),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("settings.json");
    let temp = dir.join(format!(
        ".{name}.zeron-tmp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let existing_mode = std::fs::metadata(path).ok().map(|m| m.permissions());
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mode = existing_mode
                .as_ref()
                .map(|p| p.mode() & 0o777)
                .unwrap_or(0o600);
            options.mode(mode);
        }
        #[cfg(not(unix))]
        let _ = existing_mode;
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Make sure Pi's settings in `agent_dir` carry the large-window compaction
/// overrides. Best-effort: a missing/corrupt settings file, or one locked by
/// another Pi, is left alone and reported as an error for the caller to log.
pub(super) fn configure(agent_dir: &Path) -> Result<(), String> {
    let models = known_models(agent_dir);
    if !models
        .iter()
        .any(|(_, window)| reserve_for(*window).is_some())
    {
        return Ok(());
    }
    let settings_path = agent_dir.join("settings.json");
    let mut lock_name = settings_path.file_name().unwrap_or_default().to_os_string();
    lock_name.push(".lock");
    let lock = settings_path.with_file_name(lock_name);
    let _guard = DirLock::acquire(&lock).map_err(|e| e.to_string())?;
    let existing = match std::fs::read(&settings_path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.to_string()),
    };
    let mut settings: Value = match existing.as_deref() {
        None => json!({}),
        Some(bytes) => match serde_json::from_slice(bytes) {
            Ok(value @ Value::Object(_)) => value,
            Ok(_) => {
                return Err(format!(
                    "{} isn't a JSON object; left alone",
                    settings_path.display()
                ));
            }
            Err(err) => {
                return Err(format!(
                    "{} isn't valid JSON ({err}); left alone",
                    settings_path.display()
                ));
            }
        },
    };
    if !merge_overrides(&mut settings, &models) {
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
    write_atomic(&settings_path, &bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn model(provider: &str, id: &str, window: u64) -> (String, u64) {
        (format!("{provider}/{id}"), window)
    }

    #[test]
    fn large_windows_compact_at_the_cost_effective_target() {
        let reserve = reserve_for(1_048_576).expect("1M model gets an override");
        assert_eq!(reserve, 1_048_576 - 120_000);
        assert_eq!(1_048_576 - reserve, 120_000);
        let reserve = reserve_for(1_000_000).expect("1M model gets an override");
        assert_eq!(1_000_000 - reserve, 120_000);
        // At the cutoff and above, still targeting the same absolute threshold.
        assert_eq!(300_000 - reserve_for(300_000).unwrap(), 120_000);
        // Smaller windows keep Pi's default (reserveTokens 16,384).
        assert_eq!(reserve_for(272_000), None);
        assert_eq!(reserve_for(262_144), None);
        assert_eq!(reserve_for(200_000), None);
        assert_eq!(reserve_for(128_000), None);
    }

    #[test]
    fn merge_adds_only_missing_large_model_overrides_and_preserves_user_settings() {
        let mut settings = json!({
            "theme": "everforest",
            "steeringMode": "all",
            "compaction": {
                "enabled": true,
                "reserveTokens": 4096,
                "modelOverrides": {
                    "vercel-token-pass/deepseek/deepseek-v4.1-flash-1214": {
                        "reserveTokens": 500000,
                        "keepRecentTokens": 1000
                    },
                    "commandcode/deepseek/deepseek-v4.1-flash": {
                        "keepRecentTokens": 5000
                    },
                    "small/provider": {"reserveTokens": 123}
                }
            }
        });
        let models = vec![
            model(
                "vercel-token-pass",
                "deepseek/deepseek-v4.1-flash-1214",
                1_048_576,
            ),
            model("commandcode", "deepseek/deepseek-v4.1-flash", 1_000_000),
            model("small", "provider", 200_000),
            model("new", "big", 1_000_000),
        ];
        assert!(merge_overrides(&mut settings, &models));
        assert_eq!(settings["theme"], "everforest");
        assert_eq!(settings["steeringMode"], "all");
        assert_eq!(settings["compaction"]["enabled"], true);
        assert_eq!(settings["compaction"]["reserveTokens"], 4096);
        let overrides = settings["compaction"]["modelOverrides"]
            .as_object()
            .unwrap();
        // Explicit user reserve is never replaced.
        assert_eq!(
            overrides["vercel-token-pass/deepseek/deepseek-v4.1-flash-1214"]["reserveTokens"],
            500_000
        );
        assert_eq!(
            overrides["vercel-token-pass/deepseek/deepseek-v4.1-flash-1214"]["keepRecentTokens"],
            1000
        );
        // A partial entry gets our reserve beside the user's value.
        assert_eq!(
            overrides["commandcode/deepseek/deepseek-v4.1-flash"],
            json!({"keepRecentTokens": 5000, "reserveTokens": 880_000})
        );
        // A new large model gets the target reserve.
        assert_eq!(overrides["new/big"], json!({"reserveTokens": 880_000}));
        // A smaller model is not given an override.
        assert_eq!(overrides["small/provider"], json!({"reserveTokens": 123}));
        // Idempotent: a second merge changes nothing.
        assert!(!merge_overrides(&mut settings, &models));
    }

    #[test]
    fn corrupt_or_non_object_settings_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"providers":{"p":{"models":[{"id":"big","contextWindow":1000000}]}}}"#,
        )
        .unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(configure(dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");

        std::fs::write(&path, "[]").unwrap();
        assert!(configure(dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[]");
    }

    #[test]
    fn configure_reads_models_json_and_store_and_writes_settings() {
        let dir = tempfile::tempdir().unwrap();
        let models_json = json!({
            "providers": {
                "vercel-token-pass": {
                    "models": [
                        {"id": "deepseek/deepseek-v4.1-flash-1214", "contextWindow": 1_048_576},
                        {"id": "small/model", "contextWindow": 200_000}
                    ]
                },
                "withOverride": {
                    "modelOverrides": {
                        "from-override": {"contextWindow": 1_000_000}
                    }
                }
            }
        });
        let models_store = json!({
            "commandcode": {
                "models": [
                    {"id": "deepseek/deepseek-v4.1-flash", "contextWindow": 1_000_000}
                ]
            },
            "vercel-token-pass": {
                "models": [
                    {"id": "deepseek/deepseek-v4.1-flash-1214", "contextWindow": 999}
                ]
            }
        });
        std::fs::write(dir.path().join("models.json"), models_json.to_string()).unwrap();
        std::fs::write(
            dir.path().join("models-store.json"),
            models_store.to_string(),
        )
        .unwrap();
        let settings_path: PathBuf = dir.path().join("settings.json");
        std::fs::write(&settings_path, r#"{"theme":"everforest"}"#).unwrap();

        configure(dir.path()).unwrap();
        let settings: Value =
            serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        assert_eq!(settings["theme"], "everforest");
        let overrides = settings["compaction"]["modelOverrides"]
            .as_object()
            .unwrap();
        assert_eq!(
            overrides["vercel-token-pass/deepseek/deepseek-v4.1-flash-1214"],
            json!({"reserveTokens": 928_576})
        );
        assert_eq!(
            overrides["commandcode/deepseek/deepseek-v4.1-flash"],
            json!({"reserveTokens": 880_000})
        );
        assert_eq!(
            overrides["withOverride/from-override"],
            json!({"reserveTokens": 880_000})
        );
        assert!(!overrides.contains_key("vercel-token-pass/small/model"));

        // Running again leaves the file untouched in content.
        let before = std::fs::read(&settings_path).unwrap();
        configure(dir.path()).unwrap();
        assert_eq!(std::fs::read(&settings_path).unwrap(), before);
    }

    #[test]
    fn no_large_models_creates_no_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"providers":{"p":{"models":[{"id":"small","contextWindow":200000}]}}}"#,
        )
        .unwrap();
        configure(dir.path()).unwrap();
        assert!(!dir.path().join("settings.json").exists());
    }
}
