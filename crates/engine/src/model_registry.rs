//! The harness-side model registry: the device's model catalog (design 3.7.5,
//! issue #33).
//!
//! An entry is a name ("implementation", "review") plus the harness, model and
//! effort it means. It is the person's saved arrangement over what this device's
//! harnesses offer, and it no longer routes a thread: a thread runs the subbot it
//! was started as (ADR 0046), whose model configuration picks from this catalog.
//! Nothing is guessed: every entry is checked against the same catalog the
//! composer's picker reads, and the rest is refused by name.
//!
//! Two scopes, like the design's "presets, distributed to bots": an entry with
//! no `botId` is shared (defined once, read by every bot), and one with a
//! `botId` is that bot's own arrangement, which wins over a shared entry of the
//! same label.
//!
//! The store is one device-local JSON file (`model-registry.json`), beside
//! `bot-threads.json`: it is written by `SetModelRegistryEntry` / deleted by
//! `DeleteModelRegistryEntry` (the app, and a bot over IPC), and read by
//! `ListModelRegistry`. Nothing else writes it, and it is never a second catalog:
//! the catalog decides what exists, this decides what the person saved.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zeron_proto::{BotBinding, ModelRegistryEntry};

use crate::EngineError;

/// The label the retired routing fallback used (issue #78): a row under it was
/// never a catalog entry, only the thread default #243 removed, so one written
/// by an older build is dropped when the store opens (ADR 0054).
const RETIRED_DEFAULT_LABEL: &str = "default";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    entries: Vec<ModelRegistryEntry>,
    /// The device's **shared bot default** (issue #85): the binding an
    /// unpinned bot's own conversation runs, above the harness's own default.
    /// Absent means the harness decides, exactly as before it existed.
    bot_default: Option<BotBinding>,
}

/// The durable store (the RPC writes it, a spawn reads it).
#[derive(Clone)]
pub struct ModelRegistry {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ModelRegistry {
    /// Open the store under a profile's store root (`model-registry.json`,
    /// beside `bot-threads.json`). A file that cannot be read starts empty: a
    /// registry is a choice set, and losing it costs a re-registration, not the
    /// engine.
    ///
    /// The rows an older build wrote under the retired `default` label are
    /// dropped here: they were the thread fallback #243 removed, never a
    /// catalog entry, and reading one as a model called "default" would keep a
    /// routing slot alive under another name (ADR 0054).
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("model-registry.json");
        let mut state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "the model registry couldn't be read; starting empty");
                    None
                }
            })
            .unwrap_or_default();
        let before = state.entries.len();
        state.entries.retain(|entry| {
            !entry
                .label
                .trim()
                .eq_ignore_ascii_case(RETIRED_DEFAULT_LABEL)
        });
        if state.entries.len() != before {
            tracing::info!(
                dropped = before - state.entries.len(),
                "dropped retired thread-default rows from the model registry"
            );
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

    /// Every entry, shared and per-bot, by label then id so the listing reads
    /// the same on every call.
    pub fn list(&self) -> Vec<ModelRegistryEntry> {
        let mut entries = lock(&self.inner.state).entries.clone();
        entries.sort_by(|a, b| {
            a.label
                .to_lowercase()
                .cmp(&b.label.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        entries
    }

    /// The entries `bot_id` may read: shared ones and its own.
    #[allow(dead_code)]
    pub fn offered_to(&self, bot_id: &str) -> Vec<ModelRegistryEntry> {
        self.list()
            .into_iter()
            .filter(|entry| entry.bot_id.as_deref().is_none_or(|id| id == bot_id))
            .collect()
    }

    /// Write an entry, upserting by id (when it names one) or else by its scope
    /// and label, so re-registering "review" retunes it instead of adding a
    /// second one. The engine mints the id when the caller named none.
    ///
    /// An id names an entry, never a way around its scope: a write may only
    /// rewrite an entry that is already in the caller's scope (the `bot_id` the
    /// caller was allowed to write), so an agent naming another bot's entry by
    /// its id is refused rather than taking it over, and an entry cannot be
    /// moved from shared to a bot or back. The id's owner comes from the stored
    /// row, not from the write.
    pub fn upsert(&self, entry: ModelRegistryEntry) -> Result<ModelRegistryEntry, EngineError> {
        let now = Utc::now();
        // The label is read the way it is stored before it is matched: "review",
        // " review " and "Review" are one label, so a re-registration retunes.
        let mut entry = entry;
        entry.label = ModelRegistryEntry::normalized_label(&entry.label);
        self.update(|state| {
            let by_id = (!entry.id.is_empty())
                .then(|| state.entries.iter().position(|saved| saved.id == entry.id))
                .flatten();
            if let Some(index) = by_id {
                let saved = &state.entries[index];
                if saved.bot_id != entry.bot_id {
                    return Err(EngineError::Other(match saved.bot_id.as_deref() {
                        Some(owner) => format!(
                            "the model entry {} belongs to {owner} — it is not {}'s to rewrite",
                            saved.label,
                            entry.bot_id.as_deref().unwrap_or("this caller")
                        ),
                        None => format!(
                            "the model entry {} is shared — a shared entry does not become \
                             a bot's own",
                            saved.label
                        ),
                    }));
                }
            }
            let existing = by_id.or_else(|| {
                state.entries.iter().position(|saved| {
                    saved.bot_id == entry.bot_id
                        && saved.label.eq_ignore_ascii_case(&entry.label)
                })
            });
            match existing {
                Some(index) => {
                    let created_at = state.entries[index].created_at;
                    let id = std::mem::take(&mut state.entries[index].id);
                    entry.id = id;
                    entry.created_at = created_at;
                    entry.updated_at = Some(now);
                    state.entries[index] = entry.clone();
                }
                None => {
                    // Ids are the engine's: a caller naming one that is not here
                    // gets a minted one rather than choosing an id of its own.
                    entry.id = crate::new_id();
                    entry.created_at = now;
                    entry.updated_at = None;
                    state.entries.push(entry.clone());
                }
            }
            Ok(entry)
        })
    }

    /// Delete one entry, naming it the way the app would (id, unique id prefix,
    /// or label), within `bot_id`'s scope (its own entries and the shared ones;
    /// `None` is the shared entries only). The entry it removed comes back so
    /// the caller can say what went.
    pub fn remove(
        &self,
        bot_id: Option<&str>,
        named: &str,
    ) -> Result<ModelRegistryEntry, EngineError> {
        self.update(|state| {
            let index = pick(&state.entries, bot_id, named)?;
            Ok(state.entries.remove(index))
        })
    }

    /// The entry `bot_id` names (id, unique id prefix, or label), resolved
    /// against what that bot may read.
    ///
    /// Refused by name, never guessed: nothing registered by that spelling, one
    /// that fits several (a prefix shared by two entries), and — the case that
    /// matters most — a spelling only another bot's own entry answers, which is
    /// not this bot's to name.
    pub fn resolve(&self, bot_id: &str, named: &str) -> Result<ModelRegistryEntry, EngineError> {
        let entries = lock(&self.inner.state).entries.clone();
        let index = pick(&entries, Some(bot_id), named)?;
        Ok(entries[index].clone())
    }

    /// The device's shared bot default (issue #85): what a bot whose binding
    /// pins no model runs in its own conversation. `None` when the person set
    /// none, which leaves the harness's own default deciding.
    pub fn bot_default(&self) -> Option<BotBinding> {
        lock(&self.inner.state).bot_default.clone()
    }

    /// Set (or clear, with `None`) the shared bot default, answering what is
    /// stored now. One row of the same file: the model choices of this device
    /// live together, and a reader of either sees one consistent state.
    pub fn set_bot_default(&self, binding: Option<BotBinding>) -> Option<BotBinding> {
        self.update(|state| {
            state.bot_default = binding;
            state.bot_default.clone()
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let out = {
            let mut state = lock(&self.inner.state);
            let out = change(&mut state);
            let bytes = serde_json::to_vec(&*state)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let tmp = self.inner.path.with_extension("json.tmp");
                    std::fs::write(&tmp, bytes)?;
                    std::fs::rename(&tmp, &self.inner.path)
                });
            if let Err(error) = bytes {
                tracing::error!(%error, "the model registry couldn't be written");
            }
            out
        };
        out
    }
}

/// The index of the one entry `named` means for `bot_id`, or why there is none.
///
/// Scoped first, then shared: a bot's own "review" wins over the shared one with
/// that label, and only entries an unrelated bot registered for itself are out
/// of reach (and say so).
fn pick(
    entries: &[ModelRegistryEntry],
    bot_id: Option<&str>,
    named: &str,
) -> Result<usize, EngineError> {
    let named = named.trim();
    if named.is_empty() {
        return Err(EngineError::Other("a model entry needs a name".into()));
    }
    let mine = |entry: &ModelRegistryEntry| match (bot_id, entry.bot_id.as_deref()) {
        (Some(bot_id), Some(owner)) => owner == bot_id,
        (Some(_), None) => true,
        (None, None) => true,
        (None, Some(_)) => false,
    };
    let candidates: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| mine(entry))
        .map(|(index, _)| index)
        .collect();
    // A bot's own entry wins over the shared one with the same label.
    let own = candidates
        .iter()
        .copied()
        .filter(|index| entries[*index].bot_id.is_some() && entries[*index].matches(named))
        .collect::<Vec<_>>();
    let matches = match own.is_empty() {
        true => candidates
            .iter()
            .copied()
            .filter(|index| entries[*index].matches(named))
            .collect::<Vec<_>>(),
        false => own,
    };
    match matches.as_slice() {
        [one] => Ok(*one),
        [] => {
            // The same spelling registered only by another bot is a refusal
            // that says so, not "nothing registered".
            let elsewhere = entries.iter().find(|entry| {
                entry.bot_id.as_deref().is_some_and(|owner| Some(owner) != bot_id)
                    && entry.matches(named)
            });
            if let Some(entry) = elsewhere {
                return Err(EngineError::Other(format!(
                    "the model entry {named} belongs to {} — it is not {}'s to name",
                    entry.bot_id.as_deref().unwrap_or_default(),
                    bot_id.unwrap_or("this caller")
                )));
            }
            let offered = candidates
                .iter()
                .map(|index| entries[*index].label.as_str())
                .collect::<Vec<_>>();
            Err(EngineError::Other(match offered.is_empty() {
                true => format!(
                    "no model entry is registered: register one first \
                     (SetModelRegistryEntry), then name it"
                ),
                false => format!(
                    "{named} is not a registered model entry: the ones here are {}",
                    offered.join(", ")
                ),
            }))
        }
        several => Err(EngineError::Other(format!(
            "{named} fits {} model entries: {} — name one by its id",
            several.len(),
            several
                .iter()
                .map(|index| entries[*index].id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use zeron_proto::{BotBinding, HarnessId, ReasoningLevel};

    use super::*;

    fn entry(label: &str, bot_id: Option<&str>, model: &str) -> ModelRegistryEntry {
        ModelRegistryEntry {
            id: String::new(),
            label: label.into(),
            bot_id: bot_id.map(str::to_string),
            harness: HarnessId::Mock,
            model: Some(model.into()),
            reasoning: Some(ReasoningLevel::High),
            created_at: Utc::now(),
            updated_at: None,
        }
    }

    #[test]
    fn register_retunes_by_label_and_scopes_to_a_bot() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::open(dir.path());
        let shared = registry.upsert(entry("Review", None, "mock-1")).unwrap();
        assert_eq!(shared.label, "Review");
        assert!(!shared.id.is_empty());
        // The same label again retunes the one entry (its id stays), and a
        // name written differently is the same label.
        let retuned = registry.upsert(entry(" review ", None, "mock-2")).unwrap();
        assert_eq!(retuned.id, shared.id);
        assert_eq!(retuned.model.as_deref(), Some("mock-2"));
        assert_eq!(registry.list().len(), 1);
        // One bot's own entry of the same label is a second entry, and it wins
        // for that bot only.
        registry.upsert(entry("review", Some("ada"), "mock-3")).unwrap();
        assert_eq!(registry.list().len(), 2);
        assert_eq!(registry.resolve("ada", "review").unwrap().model.as_deref(), Some("mock-3"));
        assert_eq!(registry.resolve("bo", "review").unwrap().model.as_deref(), Some("mock-2"));
        // Ada's own entry resolves by id or a unique id prefix for Ada ... and
        // is not Bo's to name, even by the id: the refusal says whose it is.
        let id = registry.resolve("ada", "review").unwrap().id;
        assert_eq!(registry.resolve("ada", &id[..8]).unwrap().model.as_deref(), Some("mock-3"));
        let refused = registry.resolve("bo", &id[..8]).unwrap_err().to_string();
        assert!(refused.contains("ada"), "{refused}");
        // Another bot's own entry is refused by name, not read.
        registry.upsert(entry("review-only-ada", Some("ada"), "mock-3")).unwrap();
        let refused = registry.resolve("bo", "review-only-ada").unwrap_err().to_string();
        assert!(refused.contains("ada"), "{refused}");
        // Nothing registered says what is.
        let refused = registry.resolve("bo", "implementation").unwrap_err().to_string();
        assert!(refused.contains("review"), "{refused}");
    }

    #[test]
    fn an_id_never_takes_an_entry_out_of_its_scope() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::open(dir.path());
        let bo = registry.upsert(entry("review", Some("bo"), "mock-1")).unwrap();
        // Ada names Bo's entry by its id, with no scope of her own: without the
        // refusal this would rewrite Bo's entry in place and make it shared.
        let mut hijack = entry("hijacked", None, "mock-1");
        hijack.id = bo.id.clone();
        let refused = registry.upsert(hijack).unwrap_err().to_string();
        assert!(refused.contains("bo"), "{refused}");
        // Bo's entry is Bo's, exactly as it was.
        let stored = registry.resolve("bo", "review").unwrap();
        assert_eq!(stored.id, bo.id);
        assert_eq!(stored.bot_id.as_deref(), Some("bo"));
        // A shared entry does not become a bot's own by naming its id.
        let shared = registry.upsert(entry("ours", None, "mock-1")).unwrap();
        let mut move_it = entry("ours", Some("ada"), "mock-1");
        move_it.id = shared.id.clone();
        let refused = registry.upsert(move_it).unwrap_err().to_string();
        assert!(refused.contains("shared"), "{refused}");
        // An id that names nothing here gets the engine's id, not the caller's.
        let mut stray = entry("fresh", None, "mock-1");
        stray.id = "chosen-by-the-caller".into();
        assert_ne!(registry.upsert(stray).unwrap().id, "chosen-by-the-caller");
    }

    #[test]
    fn an_unanswered_name_is_refused_with_what_is_registered() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::open(dir.path());
        registry.upsert(entry("review", None, "mock-1")).unwrap();
        let refused = registry
            .resolve("ada", "implementation")
            .unwrap_err()
            .to_string();
        assert!(refused.contains("implementation"), "{refused}");
        assert!(refused.contains("the ones here are review"), "{refused}");

        // Nothing registered at all: the refusal says how to register one.
        let empty_dir = tempfile::tempdir().unwrap();
        let empty = ModelRegistry::open(empty_dir.path());
        let refused = empty.resolve("ada", "implementation").unwrap_err().to_string();
        assert!(refused.contains("register one first"), "{refused}");
    }

    /// Issue #243: the reserved `default` label was the thread fallback, never a
    /// catalog entry. A row an older build wrote under it is dropped when the
    /// store opens rather than coming back as a model called "default".
    #[test]
    fn a_retired_thread_default_is_not_a_catalog_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-registry.json");
        let before = serde_json::json!({
            "entries": [
                {
                    "id": "row-1",
                    "label": "Default",
                    "harness": "mock",
                    "model": "mock-1",
                    "createdAt": "2026-12-01T00:00:00Z"
                },
                {
                    "id": "row-2",
                    "label": "review",
                    "harness": "mock",
                    "model": "mock-2",
                    "createdAt": "2026-12-01T00:00:00Z"
                }
            ],
            "botDefault": { "harness": "mock", "model": "mock-3" }
        });
        std::fs::write(&path, serde_json::to_vec(&before).unwrap()).unwrap();
        let registry = ModelRegistry::open(dir.path());
        let labels = registry.list().into_iter().map(|e| e.label).collect::<Vec<_>>();
        assert_eq!(labels, vec!["review".to_string()]);
        // The bot default is a different setting (ADR 0026) and stays.
        assert_eq!(
            registry.bot_default().and_then(|b| b.model),
            Some("mock-3".to_string())
        );
        // A name that was only the retired row is refused, not answered.
        assert!(registry.resolve("ada", "default").is_err());
    }

    #[test]
    fn an_entry_is_the_binding_a_thread_runs() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::open(dir.path());
        let saved = registry.upsert(entry("implementation", None, "mock-1")).unwrap();
        assert_eq!(
            saved.binding(),
            BotBinding {
                harness: HarnessId::Mock,
                model: Some("mock-1".into()),
                reasoning: Some(ReasoningLevel::High),
            }
        );
        // A restart reads the same rows back.
        let reopened = ModelRegistry::open(dir.path());
        assert_eq!(reopened.resolve("ada", "implementation").unwrap().id, saved.id);
        // Deleting says what went, and the second time says it is not there.
        let removed = reopened.remove(Some("ada"), "implementation").unwrap();
        assert_eq!(removed.id, saved.id);
        assert!(reopened.remove(Some("ada"), "implementation").is_err());
        assert!(reopened.list().is_empty());
    }
}
