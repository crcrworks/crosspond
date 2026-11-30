//! The harness-side model registry: the purpose labels a thread may be started
//! on (design 3.7.5, issue #33).
//!
//! A bot's own conversation runs the bot's binding, and a thread inherits it.
//! The registry is the closed choice set that lets a thread run on something
//! else: a free-form label ("implementation", "review") plus the harness, model
//! and effort it means. The engine does not interpret a label — it is a nickname
//! — and it does not guess: every entry is checked against the same catalog the
//! composer's picker reads, and a spawn naming an entry whose model this device's
//! harness no longer offers is refused by name rather than substituted.
//!
//! Two scopes, like the design's "presets, distributed to bots": an entry with
//! no `botId` is shared (defined once, named by every bot), and one with a
//! `botId` is that bot's own arrangement, which wins over a shared entry of the
//! same label.
//!
//! The store is one device-local JSON file (`model-registry.json`), beside
//! `bot-threads.json`: it is written by `SetModelRegistryEntry` / deleted by
//! `DeleteModelRegistryEntry` (the app, and a bot over IPC), and read by
//! `ListModelRegistry` and by `SpawnBotThread`. Nothing else writes it, and it
//! is never a second catalog: the catalog decides what exists, this decides
//! what a thread may be started as.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zeron_proto::{BotBinding, ModelRegistryEntry};

use crate::EngineError;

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
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("model-registry.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "the model registry couldn't be read; starting empty");
                    None
                }
            })
            .unwrap_or_default();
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

    /// The entries `bot_id` may name: shared ones and its own.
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

    /// Delete one entry, naming it the way a spawn would (id, unique id prefix,
    /// or label), within `bot_id`'s scope (its own entries and the shared ones;
    /// `None` is the shared entries only). The entry it removed comes back so
    /// the caller can say what went.
    pub fn remove(
        &self,
        bot_id: Option<&str>,
        named: &str,
    ) -> Result<ModelRegistryEntry, EngineError> {
        self.update(|state| {
            let index = pick(&state.entries, bot_id, named).map_err(Rejection::into_error)?;
            Ok(state.entries.remove(index))
        })
    }

    /// The entry a spawn of `bot_id`'s thread named, resolved against what that
    /// bot may name.
    ///
    /// Refused by name, never guessed: nothing registered by that spelling, one
    /// that fits several (a prefix shared by two entries), and — the case that
    /// matters most — a spelling only another bot's own entry answers, which is
    /// not this bot's to name.
    pub fn resolve(&self, bot_id: &str, named: &str) -> Result<ModelRegistryEntry, EngineError> {
        let entries = lock(&self.inner.state).entries.clone();
        let index = pick(&entries, Some(bot_id), named).map_err(Rejection::into_error)?;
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

    /// The default entry `bot_id`'s threads fall back to (issue #78): the
    /// bot's own first, then the shared one. `None` when the person set none,
    /// which leaves an unspecified spawn on the bot's binding.
    pub fn default_for(&self, bot_id: &str) -> Option<ModelRegistryEntry> {
        let entries = lock(&self.inner.state).entries.clone();
        let is_default = |entry: &&ModelRegistryEntry| entry.is_default();
        entries
            .iter()
            .find(|entry| entry.bot_id.as_deref() == Some(bot_id) && is_default(&entry))
            .or_else(|| {
                entries
                    .iter()
                    .find(|entry| entry.bot_id.is_none() && is_default(&entry))
            })
            .cloned()
    }

    /// What a spawn of `bot_id`'s thread runs, resolved in one place so both
    /// doors into a thread (`SpawnBotThread`, `StartTask`) agree (issue #78).
    ///
    /// The precedence is the person's words: a purpose label that resolves →
    /// that entry; otherwise the scope's default (the bot's own, then the
    /// shared one); otherwise the bot's own binding when the spawn named
    /// nothing, and the refusal by name when it named something nothing
    /// answers — the registry's own words, which name what it does hold, so
    /// the caller learns what to write instead. A name refused for a reason of
    /// its own — another bot's entry, or a spelling that fits several — is not
    /// papered over by the default: those say what to name instead, which a
    /// fallback would hide.
    pub fn resolve_spawn(
        &self,
        bot_id: &str,
        named: Option<&str>,
    ) -> Result<ResolvedModel, EngineError> {
        let named = named.map(str::trim).filter(|named| !named.is_empty());
        let Some(named) = named else {
            // Unspecified: the default when one is set, else inheritance.
            return Ok(ResolvedModel {
                entry: self.default_for(bot_id),
                requested: None,
            });
        };
        let entries = lock(&self.inner.state).entries.clone();
        match pick(&entries, Some(bot_id), named) {
            Ok(index) => Ok(ResolvedModel {
                entry: Some(entries[index].clone()),
                requested: None,
            }),
            Err(Rejection::Unknown(message)) => match self.default_for(bot_id) {
                // The default answered a label nothing else did: the row says
                // the name that was asked for, so a person can tell the label
                // did not resolve.
                Some(entry) => Ok(ResolvedModel {
                    entry: Some(entry),
                    requested: Some(named.to_string()),
                }),
                // No default to answer it: the refusal stands as the registry
                // wrote it (what is registered, or "register one first"), not
                // as the bare name the spawn happened to use.
                None => Err(EngineError::Other(message)),
            },
            Err(refusal) => Err(refusal.into_error()),
        }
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

/// What a spawn resolved to, before the catalog check (issue #78).
///
/// `entry` absent means *inherit the bot's binding*: no purpose and no default
/// were configured. `requested` is the name the spawn asked for when the
/// default answered instead of it — the row records it so the substitution is
/// visible, not silent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModel {
    pub entry: Option<ModelRegistryEntry>,
    pub requested: Option<String>,
}

/// Why a name did not resolve.
///
/// The two are kept apart because only `Unknown` may be answered by the default
/// (issue #78): a name refused for its own reason — another bot's entry, or one
/// that fits several — tells the caller what to do instead, and substituting a
/// default would make that instruction invisible.
enum Rejection {
    /// Nothing in this scope (or out of it) answers the spelling.
    Unknown(String),
    /// Refused for a reason a default must not hide.
    Refused(EngineError),
}

impl Rejection {
    fn into_error(self) -> EngineError {
        match self {
            Rejection::Unknown(message) => EngineError::Other(message),
            Rejection::Refused(error) => error,
        }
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
) -> Result<usize, Rejection> {
    let named = named.trim();
    if named.is_empty() {
        return Err(Rejection::Refused(EngineError::Other(
            "a model entry needs a name".into(),
        )));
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
                return Err(Rejection::Refused(EngineError::Other(format!(
                    "the model entry {named} belongs to {} — it is not {}'s to name",
                    entry.bot_id.as_deref().unwrap_or_default(),
                    bot_id.unwrap_or("this caller")
                ))));
            }
            let offered = candidates
                .iter()
                .map(|index| entries[*index].label.as_str())
                .collect::<Vec<_>>();
            Err(Rejection::Unknown(match offered.is_empty() {
                true => format!(
                    "no model entry is registered: register one first \
                     (SetModelRegistryEntry), then name it in the spawn"
                ),
                false => format!(
                    "{named} is not a registered model entry: the ones here are {}",
                    offered.join(", ")
                ),
            }))
        }
        several => Err(Rejection::Refused(EngineError::Other(format!(
            "{named} fits {} model entries: {} — name one by its id",
            several.len(),
            several
                .iter()
                .map(|index| entries[*index].id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )))),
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
    fn the_default_is_the_fallback_for_unnamed_and_unanswered_spawns() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::open(dir.path());
        // No entry at all: nothing to fall back to, so a spawn inherits.
        assert_eq!(
            registry.resolve_spawn("ada", None).unwrap(),
            ResolvedModel {
                entry: None,
                requested: None,
            }
        );
        // The reserved label is stored in one spelling, however typed, and the
        // default only exists as a label: it is not a purpose in disguise.
        let shared_default = registry.upsert(entry(" Default ", None, "mock-1")).unwrap();
        assert_eq!(shared_default.label, "default");
        assert!(shared_default.is_default());
        assert_eq!(
            registry.resolve_spawn("ada", None).unwrap().entry,
            Some(shared_default.clone())
        );
        // A name nothing answers takes the default, and says what was asked so
        // the row can tell a label that resolved from one that did not.
        let fallback = registry.resolve_spawn("ada", Some("implementation")).unwrap();
        assert_eq!(fallback.entry, Some(shared_default.clone()));
        assert_eq!(fallback.requested.as_deref(), Some("implementation"));
        // A purpose that resolves wins over the default — the fallback never
        // shadows a valid label.
        let review = registry.upsert(entry("review", None, "mock-2")).unwrap();
        let purpose = registry.resolve_spawn("ada", Some("review")).unwrap();
        assert_eq!(purpose.entry, Some(review));
        assert_eq!(purpose.requested, None);
        // A bot's own default wins over the shared one, for that bot only.
        let adas = registry.upsert(entry("default", Some("ada"), "mock-3")).unwrap();
        assert_eq!(
            registry.resolve_spawn("ada", None).unwrap().entry,
            Some(adas.clone())
        );
        assert_eq!(
            registry.default_for("bo").map(|entry| entry.id),
            Some(shared_default.id.clone())
        );
        assert_eq!(registry.default_for("ada").map(|entry| entry.id), Some(adas.id));
    }

    #[test]
    fn a_default_does_not_paper_over_a_refusal_that_says_what_to_name() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::open(dir.path());
        registry.upsert(entry("default", None, "mock-1")).unwrap();
        // Another bot's own entry is not this bot's to name, and is not swapped
        // for the default either: the refusal says whose it is, which is what
        // the caller can act on.
        registry.upsert(entry("deploy", Some("bo"), "mock-1")).unwrap();
        let refused = registry
            .resolve_spawn("ada", Some("deploy"))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("bo"), "{refused}");
    }

    #[test]
    fn without_a_default_an_unanswered_name_is_refused_with_what_is_registered() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::open(dir.path());
        registry.upsert(entry("review", None, "mock-1")).unwrap();
        let refused = registry
            .resolve_spawn("ada", Some("implementation"))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("implementation"), "{refused}");
        assert!(refused.contains("the ones here are review"), "{refused}");

        // Nothing registered at all: the refusal says how to register one.
        let empty_dir = tempfile::tempdir().unwrap();
        let empty = ModelRegistry::open(empty_dir.path());
        let refused = empty
            .resolve_spawn("ada", Some("implementation"))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("register one first"), "{refused}");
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
