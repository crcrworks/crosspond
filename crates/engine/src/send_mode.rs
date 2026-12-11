//! This device's send mode: what a message typed while a turn runs does here
//! (issue #428).
//!
//! The tier under a bot's own choice, exactly as [`crate::bot_thread_limits`]
//! is the tier under a bot's thread limits:
//!
//! ```text
//! bot's own row → this device's setting → the built-in default (steer)
//! ```
//!
//! A chat with no bot above it (the person's own conversations) reads this
//! device's value: there is no row to hold a choice of its own.
//!
//! The file is `send-mode.json` beside `bot-thread-limits.json`, written
//! atomically (a temp file renamed over it) so a reader finds the old setting
//! or the new one and never half of each, and a file that cannot be read costs
//! the setting, not the engine. A word this build does not know (a newer peer's
//! mode, a hand edit) reads as unset: the default, never a mode nobody chose.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use zeron_proto::{SendMode, SendModeStatus};

use crate::EngineError;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// Absent or unknown: the built-in default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<SendMode>,
}

pub(crate) struct SendModePreferences {
    path: PathBuf,
    settings: Mutex<Option<SendMode>>,
}

impl SendModePreferences {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("send-mode.json");
        let settings = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .and_then(|stored| stored.mode);
        Self {
            path,
            settings: Mutex::new(settings),
        }
    }

    pub fn settings(&self) -> Option<SendMode> {
        *self.settings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> SendModeStatus {
        SendModeStatus::of(self.settings())
    }

    /// Write this device's mode: `None` clears it back to the built-in
    /// default. Atomic, so a failed write leaves the previous setting.
    pub async fn set(&self, mode: Option<SendMode>) -> Result<SendModeStatus, EngineError> {
        {
            let mut current = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
            let parent = self.path.parent().expect("settings have a data directory");
            std::fs::create_dir_all(parent)?;
            let mut temp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(&mut temp, &Stored { mode })
                .map_err(|error| EngineError::Other(error.to_string()))?;
            std::io::Write::write_all(&mut temp, b"\n")?;
            temp.as_file().sync_all()?;
            temp.persist(&self.path)
                .map_err(|error| EngineError::Io(error.error))?;
            *current = mode;
        }
        Ok(self.status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_choice_persists_and_clearing_it_goes_back_to_the_default() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = SendModePreferences::open(tmp.path());
        // Nothing written: no choice here, and the built-in default.
        assert_eq!(prefs.status(), SendModeStatus::default());

        let saved = prefs.set(Some(SendMode::Steer)).await.unwrap();
        assert_eq!(saved.settings, Some(SendMode::Steer));
        assert_eq!(saved.resolved, SendMode::Steer);
        assert_eq!(
            SendModePreferences::open(tmp.path()).status(),
            saved,
            "the setting outlives the process"
        );

        let cleared = prefs.set(None).await.unwrap();
        assert_eq!(cleared.settings, None);
        assert_eq!(cleared.resolved, SendMode::Steer);
        assert_eq!(SendModePreferences::open(tmp.path()).status(), cleared);
    }

    #[tokio::test]
    async fn a_corrupt_or_unknown_file_reads_as_no_choice() {
        let tmp = tempfile::tempdir().unwrap();
        for data in ["broken", "{}", r#"{"mode":"brake"}"#] {
            std::fs::write(tmp.path().join("send-mode.json"), data).unwrap();
            let prefs = SendModePreferences::open(tmp.path());
            assert_eq!(prefs.settings(), None, "{data}");
            assert_eq!(prefs.status().resolved, SendMode::Steer, "{data}");
        }
        std::fs::write(tmp.path().join("send-mode.json"), r#"{"mode":"steer"}"#).unwrap();
        assert_eq!(
            SendModePreferences::open(tmp.path()).settings(),
            Some(SendMode::Steer)
        );
    }

    #[tokio::test]
    async fn a_failed_write_leaves_the_setting_as_it_was() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = SendModePreferences::open(tmp.path());
        prefs.set(Some(SendMode::Queue)).await.unwrap();
        // The file's place taken by a directory: the rename cannot land.
        std::fs::remove_file(tmp.path().join("send-mode.json")).unwrap();
        std::fs::create_dir(tmp.path().join("send-mode.json")).unwrap();
        assert!(prefs.set(Some(SendMode::Steer)).await.is_err());
        assert_eq!(prefs.settings(), Some(SendMode::Queue));
    }
}
