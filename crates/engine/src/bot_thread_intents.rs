//! The parent's durable spawn intents (ADR 0084 §3, slice S4).
//!
//! A remote spawn is decided by an intent this device writes before it touches
//! the network, and completed by a receipt the target authors in its own
//! registry. The file lives beside `bot-threads.json` — it is this parent's
//! trace of the attempt, never a replicated row — and the reconciliation pass
//! adopts a receipt replicated back to this engine.
//!
//! Two rules the design makes explicit are enforced here:
//!
//! - a pending intent counts as an open thread, so a burst of remote spawns
//!   cannot pass the bot's cap while their receipts are in flight;
//! - a late **accepted** receipt is adopted even for an intent already marked
//!   expired, because the target's replay rule means an accepted receipt says
//!   the run was durable. Reporting it failed earlier is not a reason to orphan
//!   it now.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zeron_proto::bot_thread::{BotThread, BotThreadStatus, BotThreadWorkspace};
use zeron_proto::spawn::{SpawnIntent, SpawnIntentStatus, SpawnReceipt};

use crate::workspace_host::WorkspaceHost;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One intent and what became of it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentEntry {
    pub intent: SpawnIntent,
    pub status: SpawnIntentStatus,
    /// The receipt this parent adopted, when one arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<SpawnReceipt>,
    pub updated_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    intents: Vec<IntentEntry>,
}

/// The durable parent store (`spawn-intents.json`) and its reconciliation.
#[derive(Clone)]
pub struct SpawnIntents {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Duration>,
}

impl SpawnIntents {
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("spawn-intents.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "spawn intents couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
                changed: tokio::sync::watch::channel(0).0,
                timing: Mutex::new(Duration::from_millis(250)),
            }),
        }
    }

    #[doc(hidden)]
    pub fn set_timing(&self, tick: Duration) {
        *lock(&self.inner.timing) = tick;
        self.inner.changed.send_modify(|n| *n += 1);
    }

    /// Write the intent down before the network is touched. A same-id write
    /// keeps its status: a retry is a new spawn with a new id.
    pub fn insert(&self, intent: SpawnIntent) -> IntentEntry {
        let entry = IntentEntry {
            intent,
            status: SpawnIntentStatus::Pending,
            receipt: None,
            updated_at: Utc::now(),
        };
        self.update(|state| {
            if let Some(existing) = state
                .intents
                .iter()
                .find(|existing| existing.intent.spawn_id == entry.intent.spawn_id)
            {
                return existing.clone();
            }
            state.intents.push(entry.clone());
            entry
        })
    }

    pub fn get(&self, spawn_id: &str) -> Option<IntentEntry> {
        lock(&self.inner.state)
            .intents
            .iter()
            .find(|entry| entry.intent.spawn_id == spawn_id)
            .cloned()
    }

    pub fn all(&self) -> Vec<IntentEntry> {
        lock(&self.inner.state).intents.clone()
    }

    /// How many of `bot_id`'s intents are still in flight: they count against
    /// the bot's open-thread cap until they settle (ADR 0084 §3.1).
    pub fn pending_of_bot(&self, bot_id: &str) -> usize {
        lock(&self.inner.state)
            .intents
            .iter()
            .filter(|entry| {
                entry.intent.bot_id == bot_id && entry.status == SpawnIntentStatus::Pending
            })
            .count()
    }

    /// Mark an intent accepted with its receipt.
    pub fn mark_accepted(&self, spawn_id: &str, receipt: SpawnReceipt) {
        self.update_entry(spawn_id, |entry| {
            entry.status = SpawnIntentStatus::Accepted;
            entry.receipt = Some(receipt);
        });
    }

    /// Mark an intent refused with the receipt that says why.
    pub fn mark_refused(&self, spawn_id: &str, receipt: SpawnReceipt) {
        self.update_entry(spawn_id, |entry| {
            entry.status = SpawnIntentStatus::Refused;
            entry.receipt = Some(receipt);
        });
    }

    /// The deadline passed with no receipt. A late accepted receipt is still
    /// adopted; this is a report, not a discard.
    pub fn mark_expired(&self, spawn_id: &str) {
        self.update_entry(spawn_id, |entry| {
            if entry.status == SpawnIntentStatus::Pending {
                entry.status = SpawnIntentStatus::Expired;
            }
        });
    }

    fn update_entry(&self, spawn_id: &str, change: impl FnOnce(&mut IntentEntry)) {
        self.update(|state| {
            if let Some(entry) = state
                .intents
                .iter_mut()
                .find(|entry| entry.intent.spawn_id == spawn_id)
            {
                change(entry);
                entry.updated_at = Utc::now();
            }
        });
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let out = {
            let mut state = lock(&self.inner.state);
            let out = change(&mut state);
            let written = serde_json::to_vec(&*state)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let tmp = self.inner.path.with_extension("json.tmp");
                    std::fs::write(&tmp, bytes)?;
                    std::fs::rename(&tmp, &self.inner.path)
                });
            if let Err(error) = written {
                tracing::error!(%error, "spawn intents weren't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }
}

/// The thread row a receipt makes, from the intent that went out.
pub fn thread_from_receipt(intent: &SpawnIntent, receipt: &SpawnReceipt) -> BotThread {
    let child_chat_id = receipt
        .child_chat_id
        .clone()
        .unwrap_or_else(|| format!("thread-{}", intent.spawn_id));
    let accepted_at = receipt.accepted_at.unwrap_or_else(Utc::now);
    BotThread {
        thread_id: crate::new_id(),
        bot_id: intent.bot_id.clone(),
        parent_chat_id: intent.parent_chat_id.clone(),
        parent_turn_id: intent.parent_turn_id.clone(),
        chip_chat_id: None,
        chip_turn_id: None,
        child_chat_id,
        device_id: receipt.target_device.clone(),
        title: intent.title.clone(),
        brief: intent.brief.clone(),
        harness: intent.binding.harness,
        model: intent.binding.model.clone(),
        reasoning: intent.binding.reasoning,
        workspace: intent.space.as_ref().map(|space| BotThreadWorkspace {
            space_id: space.id.clone(),
            name: space.name.clone(),
            path: intent.cwd.clone(),
        }),
        subbot_id: intent.subbot_id.clone(),
        status: BotThreadStatus::Queued,
        message_id: intent.message_id.clone(),
        continued: false,
        spawn_id: Some(intent.spawn_id.clone()),
        // The target queued the brief from the intent, and the receipt says
        // when: the supervisor never sends it again.
        sent_at: Some(accepted_at),
        created_at: intent.created_at,
        updated_at: Utc::now(),
        settled_at: None,
        result_turn_id: None,
        // A receipt's thread answers a spawn intent, and an intent names no
        // mention row: a subbot mention is same-device only (the resolver
        // refuses another device's subbot), so it never reaches this path.
        mention_id: None,
    }
}

/// The reconciliation pass: adopts replicated receipts and reports intents the
/// deadline left with nothing.
#[derive(Clone)]
pub(crate) struct Supervisor {
    pub(crate) intents: SpawnIntents,
    pub(crate) workspace: WorkspaceHost,
    pub(crate) doc_host: crate::doc_host::DocHost,
}

impl Supervisor {
    pub(crate) fn spawn(self) {
        let host = self.doc_host.clone();
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        let mut changed = self.intents.inner.changed.subscribe();
        loop {
            changed.borrow_and_update();
            self.reconcile();
            let wait = *lock(&self.intents.inner.timing);
            let tick = tokio::time::sleep(wait);
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return },
                () = tick => {}
            }
        }
    }

    /// One pass over every intent this parent still holds. Idempotent: a
    /// receipt already adopted writes no second thread row.
    pub(crate) fn reconcile(&self) {
        let Some(threads) = self.doc_host.bot_threads() else {
            return;
        };
        for entry in self.intents.all() {
            if entry.status == SpawnIntentStatus::Accepted {
                continue;
            }
            let receipt = match self.workspace.spawn_receipt(&entry.intent.spawn_id) {
                Ok(Some(receipt)) => receipt,
                Ok(None) => {
                    if entry.status == SpawnIntentStatus::Pending
                        && Utc::now() >= entry.intent.deadline
                    {
                        self.intents.mark_expired(&entry.intent.spawn_id);
                        tracing::warn!(
                            spawn = %entry.intent.spawn_id,
                            target = %entry.intent.target_device,
                            "a spawn intent got no receipt before its deadline"
                        );
                    }
                    continue;
                }
                Err(error) => {
                    tracing::warn!(spawn = %entry.intent.spawn_id, %error,
                        "reading a spawn receipt failed");
                    continue;
                }
            };
            if !receipt.accepted {
                self.intents.mark_refused(&entry.intent.spawn_id, receipt);
                continue;
            }
            // An accepted receipt is a durable run: adopt it even when this
            // parent already reported the intent expired.
            if threads.of_spawn(&entry.intent.spawn_id).is_none() {
                let row = thread_from_receipt(&entry.intent, &receipt);
                threads.insert(row);
            }
            self.intents.mark_accepted(&entry.intent.spawn_id, receipt);
        }
    }
}
