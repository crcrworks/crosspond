//! This device's thread limits for bots: the tier under a bot's own overrides
//! (issue #406).
//!
//! The three caps on a bot's threads — per turn, open at once, per task — used
//! to be `pub const`s and nothing else. They are still constants
//! ([`PER_TURN_RANGE`], [`OPEN_PER_BOT_RANGE`], [`MAX_PER_TASK_RANGE`]): what
//! this store adds is a person's choice, on this device, over them, and what a
//! bot's own row adds over that (see [`BotThreadLimits`] on [`zeron_proto::Bot`]).
//!
//! Resolution is one-way and has no "unlimited":
//!
//! ```text
//! bot's own value → this device's value → the built-in default
//! ```
//!
//! A value outside its range — a hand-edited file, a row written by a newer
//! build — resolves to the default rather than being clamped into a number
//! nobody chose. The file is `bot-thread-limits.json` beside
//! `worktree-settings.json`, written atomically (a temp file renamed over it) so
//! a reader finds the old settings or the new ones and never half of each, and a
//! file that cannot be read costs the settings, not the engine.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use zeron_proto::{
    BotThreadLimits, BotThreadLimitsStatus, MAX_PER_TASK_RANGE, OPEN_PER_BOT_RANGE, PER_TURN_RANGE,
};

use crate::EngineError;

pub(crate) struct ThreadLimitPreferences {
    path: PathBuf,
    settings: Mutex<BotThreadLimits>,
}

impl ThreadLimitPreferences {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("bot-thread-limits.json");
        // Out-of-range values are dropped here rather than carried: a settings
        // page that shows a number the engine will not honour is a lie, and the
        // resolution would silently ignore it anyway.
        let settings = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BotThreadLimits>(&bytes).ok())
            .map(sanitized)
            .unwrap_or_default();
        Self {
            path,
            settings: Mutex::new(settings),
        }
    }

    pub fn settings(&self) -> BotThreadLimits {
        *self.settings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> BotThreadLimitsStatus {
        BotThreadLimitsStatus {
            settings: self.settings(),
            resolved: zeron_proto::ResolvedThreadLimits::resolve(
                &BotThreadLimits::default(),
                &self.settings(),
            ),
        }
    }

    /// Write the device's settings: every value in its range or refused by name,
    /// so a save either lands whole or changes nothing.
    pub async fn set(&self, next: BotThreadLimits) -> Result<BotThreadLimitsStatus, EngineError> {
        for (value, range, name) in [
            (next.per_turn, PER_TURN_RANGE, "threads per turn"),
            (
                next.open_per_bot,
                OPEN_PER_BOT_RANGE,
                "open threads per bot",
            ),
            (next.max_per_task, MAX_PER_TASK_RANGE, "threads per task"),
        ] {
            if let Some(value) = value
                && !range.contains(value)
            {
                return Err(EngineError::Other(format!(
                    "{name} must be {} and {value} is not",
                    range.describe()
                )));
            }
        }
        {
            let mut current = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
            let parent = self.path.parent().expect("settings have a data directory");
            std::fs::create_dir_all(parent)?;
            let mut temp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(&mut temp, &next)
                .map_err(|error| EngineError::Other(error.to_string()))?;
            std::io::Write::write_all(&mut temp, b"\n")?;
            temp.as_file().sync_all()?;
            temp.persist(&self.path)
                .map_err(|error| EngineError::Io(error.error))?;
            *current = next;
        }
        Ok(self.status())
    }
}

/// Only the values inside their ranges survive a read.
fn sanitized(limits: BotThreadLimits) -> BotThreadLimits {
    let keep = |value: Option<u32>, range: zeron_proto::LimitRange| {
        value.filter(|value| range.contains(*value))
    };
    BotThreadLimits {
        per_turn: keep(limits.per_turn, PER_TURN_RANGE),
        open_per_bot: keep(limits.open_per_bot, OPEN_PER_BOT_RANGE),
        max_per_task: keep(limits.max_per_task, MAX_PER_TASK_RANGE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn settings_persist_and_resolve_over_the_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = ThreadLimitPreferences::open(tmp.path());
        assert_eq!(
            prefs.status().resolved,
            zeron_proto::ResolvedThreadLimits::default()
        );
        let saved = prefs
            .set(BotThreadLimits {
                per_turn: Some(6),
                open_per_bot: None,
                max_per_task: Some(30),
            })
            .await
            .unwrap();
        assert_eq!(saved.resolved.per_turn, 6);
        assert_eq!(saved.resolved.open_per_bot, OPEN_PER_BOT_RANGE.default);
        assert_eq!(saved.resolved.max_per_task, 30);
        let reloaded = ThreadLimitPreferences::open(tmp.path());
        assert_eq!(reloaded.status(), saved);
        // A device value over the constant, and a bot's own over the device.
        let bot = BotThreadLimits {
            per_turn: Some(2),
            ..BotThreadLimits::default()
        };
        let resolved = zeron_proto::ResolvedThreadLimits::resolve(&bot, &saved.settings);
        assert_eq!(resolved.per_turn, 2);
        assert_eq!(resolved.open_per_bot, OPEN_PER_BOT_RANGE.default);
    }

    #[tokio::test]
    async fn an_out_of_range_value_is_refused_and_the_previous_settings_stay() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = ThreadLimitPreferences::open(tmp.path());
        let original = prefs.status();
        for limits in [
            BotThreadLimits {
                per_turn: Some(0),
                ..BotThreadLimits::default()
            },
            BotThreadLimits {
                per_turn: Some(9),
                ..BotThreadLimits::default()
            },
            BotThreadLimits {
                open_per_bot: Some(25),
                ..BotThreadLimits::default()
            },
            BotThreadLimits {
                max_per_task: Some(49),
                ..BotThreadLimits::default()
            },
        ] {
            assert!(prefs.set(limits).await.is_err());
            assert_eq!(prefs.status(), original);
        }
    }

    #[tokio::test]
    async fn a_failed_write_leaves_the_settings_as_they_were() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = ThreadLimitPreferences::open(tmp.path());
        let original = prefs.status();
        // The file's place taken by a directory: the rename cannot land.
        std::fs::create_dir(tmp.path().join("bot-thread-limits.json")).unwrap();
        assert!(
            prefs
                .set(BotThreadLimits {
                    per_turn: Some(5),
                    ..BotThreadLimits::default()
                })
                .await
                .is_err()
        );
        assert_eq!(prefs.status(), original);
    }

    #[test]
    fn corrupt_or_out_of_range_files_use_the_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        for data in [
            "broken",
            "{}",
            r#"{"perTurn":0}"#,
            r#"{"perTurn":99,"openPerBot":2}"#,
        ] {
            std::fs::write(tmp.path().join("bot-thread-limits.json"), data).unwrap();
            let prefs = ThreadLimitPreferences::open(tmp.path());
            let limits = prefs.settings();
            assert!(
                limits.per_turn.is_none_or(|v| PER_TURN_RANGE.contains(v)),
                "{data}"
            );
            assert!(
                limits
                    .open_per_bot
                    .is_none_or(|v| OPEN_PER_BOT_RANGE.contains(v)),
                "{data}"
            );
        }
        // One field out of range costs that field, not the others.
        std::fs::write(
            tmp.path().join("bot-thread-limits.json"),
            r#"{"perTurn":99,"openPerBot":2}"#,
        )
        .unwrap();
        let limits = ThreadLimitPreferences::open(tmp.path()).settings();
        assert_eq!(limits.per_turn, None);
        assert_eq!(limits.open_per_bot, Some(2));
    }
}
