//! The device's **shared bot default** (issue #85, ADR 0026): the binding a
//! bot whose own binding pins no model runs in its own conversation, above the
//! harness's own default and under a bot's pinned model.
//!
//! It used to live beside the Model catalog — a set of named entries a subbot's
//! model configuration picked from — in `model-registry.json`. That catalog is
//! gone (issue #475): a subbot, a workflow role and a bot all name their own
//! harness, model and effort directly (issue #387), so an entry was a second
//! name for what those rows already hold. What is left is this one setting, and
//! it is kept on its own file:
//!
//! - `bot-model-default.json` is where it is written now;
//! - a profile that still has `model-registry.json` is read once, for its
//!   `botDefault` alone, and the new file is written from it — so an upgrade
//!   keeps the default the person chose. The catalog `entries` that file also
//!   held are dropped: nothing reads them, and no persisted subbot, role or bot
//!   row refers to an entry by id (each holds its own binding), so a bot that
//!   picked from the catalog runs exactly what it ran before.
//!
//! Since issue #641 it is a **creation-time initial value**, not a live
//! resolution layer: a bot created without a pinned model receives the default
//! into its own binding, and later changes to the default touch no existing
//! bot. At the upgrade to issue #641, existing unpinned bots on this device are
//! snapshotted once with the default they were resolving through; the local
//! store records that one-shot migration in `existingBotsSnapshotted`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use zeron_proto::BotBinding;

/// The file this setting is written to.
pub const FILE: &str = "bot-model-default.json";

/// Where it lived while the model catalog shared the file (removed by issue
/// #475). Read once, on a profile that has no [`FILE`] yet.
const RETIRED_FILE: &str = "model-registry.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    /// The device's shared bot default: the binding a **new** unpinned bot
    /// starts with (issue #641; formerly the live fallback for every unpinned
    /// bot's turns). Absent means the harness decides.
    bot_default: Option<BotBinding>,
    /// Whether the one-shot snapshot of this default onto existing bots on this
    /// device has run (issue #641). Local to this device's store: the default
    /// itself is device-local.
    #[serde(default, rename = "existingBotsSnapshotted")]
    existing_bots_snapshotted: bool,
}

/// What a retired `model-registry.json` still holds: the one field this store
/// keeps, and the catalog it no longer has.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RetiredState {
    entries: Vec<serde_json::Value>,
    bot_default: Option<BotBinding>,
}

/// The durable store (the RPC writes it, a spawn reads it).
#[derive(Clone)]
pub struct BotModelDefault {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BotModelDefault {
    /// Open the store under a profile's store root. A file that cannot be read
    /// starts empty: this is one choice, and losing it costs choosing again, not
    /// the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join(FILE);
        let mut state = match read(&path) {
            Some(state) => state,
            None => migrate(store_root, &path),
        };
        if let Some(default) = state.bot_default.take() {
            state.bot_default = Some(clean(default));
        }
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
            }),
        }
    }

    /// Where it lives (a test's own handle on the file).
    #[doc(hidden)]
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// The device's shared bot default: what a bot whose binding pins no model
    /// runs in its own conversation. `None` when the person set none, which
    /// leaves the harness's own default deciding.
    pub fn get(&self) -> Option<BotBinding> {
        lock(&self.inner.state).bot_default.clone()
    }

    /// Whether this device's one-shot snapshot of the shared default into
    /// existing bots has already run (issue #641).
    pub fn existing_bots_snapshotted(&self) -> bool {
        lock(&self.inner.state).existing_bots_snapshotted
    }

    /// Record that the one-shot snapshot into existing bots has run, so a later
    /// launch never re-pins a bot the person deliberately left unpinned.
    pub fn mark_existing_bots_snapshotted(&self) {
        let mut state = lock(&self.inner.state);
        if state.existing_bots_snapshotted {
            return;
        }
        state.existing_bots_snapshotted = true;
        let _ = self.write_state(&state);
    }

    fn write_state(&self, state: &State) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(state).map_err(std::io::Error::other)?;
        let tmp = self.inner.path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &self.inner.path)
    }

    /// Set (or clear, with `None`) the shared bot default, answering what is
    /// stored now.
    pub fn set(&self, binding: Option<BotBinding>) -> Option<BotBinding> {
        let mut state = lock(&self.inner.state);
        state.bot_default = binding.map(clean);
        if let Err(error) = self.write_state(&state) {
            tracing::error!(%error, "the shared bot default couldn't be written");
        }
        state.bot_default.clone()
    }
}

/// A binding as stored: an empty model is *not pinned*, the reading every
/// binding has, rather than a model called "".
fn clean(mut binding: BotBinding) -> BotBinding {
    binding.model = binding
        .model
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    binding
}

fn read(path: &Path) -> Option<State> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(state) => Some(state),
        Err(error) => {
            tracing::error!(%error, "the shared bot default couldn't be read; starting empty");
            None
        }
    }
}

/// Carry the setting over from the file the removed catalog shared with it, so
/// an upgrade keeps the default the person chose. The catalog rows go, and the
/// log says how many: nothing reads an entry any more, and no persisted row
/// names one.
fn migrate(store_root: &Path, path: &Path) -> State {
    let retired = store_root.join(RETIRED_FILE);
    let Some(bytes) = std::fs::read(&retired).ok() else {
        return State::default();
    };
    let Ok(old) = serde_json::from_slice::<RetiredState>(&bytes) else {
        return State::default();
    };
    if !old.entries.is_empty() {
        tracing::info!(
            dropped = old.entries.len(),
            "dropped the removed model catalog's entries; each subbot, role and bot keeps \
             the harness, model and effort it already held"
        );
    }
    let state = State {
        bot_default: old.bot_default,
        existing_bots_snapshotted: false,
    };
    let bytes = serde_json::to_vec(&state)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(path, bytes));
    if let Err(error) = bytes {
        tracing::error!(%error, "the shared bot default couldn't be moved to its own file");
    }
    state
}

#[cfg(test)]
mod tests {
    use zeron_proto::{HarnessId, ReasoningLevel};

    use super::*;

    fn binding(model: Option<&str>) -> BotBinding {
        BotBinding {
            harness: HarnessId::Mock,
            model: model.map(str::to_string),
            reasoning: Some(ReasoningLevel::High),
        }
    }

    #[test]
    fn the_default_is_written_read_and_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotModelDefault::open(dir.path());
        assert_eq!(store.get(), None);
        let saved = store.set(Some(binding(Some("mock-1")))).unwrap();
        assert_eq!(saved.model.as_deref(), Some("mock-1"));
        // A restart reads it back.
        assert_eq!(
            BotModelDefault::open(dir.path()).get(),
            Some(binding(Some("mock-1")))
        );
        // An empty model is *not pinned*, not a model called "".
        let cleared_model = store.set(Some(binding(Some(" ")))).unwrap();
        assert_eq!(cleared_model.model, None);
        assert_eq!(store.set(None), None);
        assert_eq!(BotModelDefault::open(dir.path()).get(), None);
    }

    /// Issue #475: the catalog shared a file with this setting. Its `entries`
    /// are gone — nothing reads one, and no subbot or role row names one by id —
    /// while the bot default the person chose comes across, exactly once.
    #[test]
    fn the_retired_registry_file_lends_its_bot_default_and_loses_its_catalog() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(RETIRED_FILE),
            serde_json::to_vec(&serde_json::json!({
                "entries": [
                    {"id": "one", "label": "review", "harness": "mock", "model": "mock-2"},
                    {"id": "two", "label": "implementation", "harness": "mock"},
                ],
                "botDefault": {"harness": "mock", "model": "mock-3", "reasoning": "high"},
            }))
            .unwrap(),
        )
        .unwrap();
        let store = BotModelDefault::open(dir.path());
        assert_eq!(store.get().and_then(|b| b.model), Some("mock-3".to_string()));
        // The catalog's rows are not carried anywhere: the new file holds the
        // one setting, and nothing lists entries.
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(written["botDefault"]["model"], "mock-3");
        assert!(written.get("entries").is_none(), "{written}");
        // A second open reads the new file, and a cleared default stays cleared
        // rather than being read back out of the retired one.
        store.set(None);
        assert_eq!(BotModelDefault::open(dir.path()).get(), None);
    }

    #[test]
    fn an_unreadable_file_starts_empty_rather_than_failing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{ not json").unwrap();
        assert_eq!(BotModelDefault::open(dir.path()).get(), None);
    }
}
