//! Engine-local append-only usage store (issue #680).
//!
//! Lives in its own SQLite file under the engine data directory, never inside
//! a chat's document, so deleting a conversation (or rebuilding a doc) never
//! deletes recorded usage. Cumulative provider counters are turned into deltas
//! through `usage_checkpoints`; a first observation is a baseline and a lower
//! value starts a fresh baseline. Duplicate deliveries are dropped by a
//! sha256 digest over `(counter, turn, tokens, reportedCost)`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use zeron_proto::UsageTokens;

use super::pricing;
use super::{UsageQuery, UsageReport};

const FILE_NAME: &str = "usage.sqlite3";
const SCHEMA_VERSION: i64 = 1;

#[derive(Clone)]
pub struct UsageStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: PathBuf,
    conn: Mutex<Option<Connection>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageUpdate {
    pub bot_id: Option<String>,
    pub chat_id: String,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    /// Harness slug (`claude-code`, `codex`, `pi`, …), the provider axis.
    pub harness: String,
    pub model: Option<String>,
    pub occurred_at_ms: i64,
    pub tokens: UsageTokens,
    pub reported_cost_usd: Option<f64>,
    /// The counts are a growing counter snapshot, not a delta.
    pub cumulative: bool,
    /// Provider counter identity when one session owns several counters
    /// (Codex parent/child threads). `None` derives session:harness:model.
    pub counter_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredUsage {
    pub id: i64,
    pub bot_id: Option<String>,
    pub chat_id: String,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub harness: String,
    pub model: Option<String>,
    pub occurred_at_ms: i64,
    pub tokens: UsageTokens,
    pub cost_usd: Option<f64>,
    pub cost_source: Option<String>,
    pub price_basis: Option<String>,
    pub recorded_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecordOutcome {
    Inserted(StoredUsage),
    /// First cumulative snapshot (or a reset) saved as the new baseline.
    Baseline,
    /// Same delivery already seen.
    Duplicate,
    /// Cumulative snapshot with no new tokens or cost.
    Zero,
}

impl UsageStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            inner: Arc::new(Inner {
                path: data_dir.join(FILE_NAME),
                conn: Mutex::new(None),
            }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Record one usage update synchronously (used by the event loop inside
    /// `spawn_blocking`, and directly by tests).
    pub fn record_sync(&self, update: &UsageUpdate) -> Result<RecordOutcome, String> {
        let digest = digest_for(update);
        let counter = update.cumulative.then(|| {
            update.counter_id.clone().unwrap_or_else(|| {
                format!(
                    "{}:{}:{}",
                    update
                        .session_id
                        .as_deref()
                        .filter(|id| !id.is_empty())
                        .unwrap_or(&update.chat_id),
                    update.harness,
                    pricing::normalize_model(update.model.as_deref().unwrap_or(""))
                )
            })
        });
        let now = Utc::now().timestamp_millis();
        let day = Utc
            .timestamp_millis_opt(update.occurred_at_ms)
            .single()
            .unwrap_or_else(Utc::now)
            .format("%Y-%m-%d")
            .to_string();
        let inner = self.inner.clone();
        let update = update.clone();
        inner
            .with_conn_mut(|conn| {
                let tx = conn.transaction()?;
                // Duplicate delivery: the raw tuple was already handled.
                let fresh = tx.execute(
                    "INSERT OR IGNORE INTO usage_seen (digest, recorded_at) VALUES (?1, ?2)",
                    params![digest, now],
                )?;
                if fresh == 0 {
                    return Ok(RecordOutcome::Duplicate);
                }
                let (tokens, reported_cost) = if let Some(counter) = counter.as_deref() {
                    match cumulative_delta(&tx, counter, &update)? {
                        Checkpoint::Baseline => {
                            tx.commit()?;
                            return Ok(RecordOutcome::Baseline);
                        }
                        Checkpoint::Delta(tokens, cost) => (tokens, cost),
                    }
                } else {
                    (
                        update.tokens.clone(),
                        update
                            .reported_cost_usd
                            .filter(|cost| cost.is_finite() && *cost > 0.0),
                    )
                };
                if tokens.uncached_input.unwrap_or(0) == 0
                    && tokens.cached_input.unwrap_or(0) == 0
                    && tokens.cache_creation.unwrap_or(0) == 0
                    && tokens.output.unwrap_or(0) == 0
                    && reported_cost.is_none()
                {
                    tx.commit()?;
                    return Ok(RecordOutcome::Zero);
                }
                let priced = pricing::price(
                    &update.harness,
                    update.model.as_deref(),
                    &day,
                    &tokens,
                    reported_cost,
                );
                tx.execute(
                    "INSERT INTO usage_records
                     (digest, bot_id, chat_id, session_id, turn_id, harness, model,
                      occurred_at, uncached_input, cached_input, cache_creation, output,
                      cost_usd, cost_source, price_basis, recorded_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                    params![
                        digest,
                        update.bot_id,
                        update.chat_id,
                        update.session_id,
                        update.turn_id,
                        update.harness,
                        update.model,
                        update.occurred_at_ms,
                        opt_i64(tokens.uncached_input),
                        opt_i64(tokens.cached_input),
                        opt_i64(tokens.cache_creation),
                        opt_i64(tokens.output),
                        priced.cost_usd,
                        priced.source,
                        priced.basis.to_json(),
                        now,
                    ],
                )?;
                let id = tx.last_insert_rowid();
                tx.commit()?;
                Ok(RecordOutcome::Inserted(StoredUsage {
                    id,
                    bot_id: update.bot_id,
                    chat_id: update.chat_id,
                    session_id: update.session_id,
                    turn_id: update.turn_id,
                    harness: update.harness,
                    model: update.model,
                    occurred_at_ms: update.occurred_at_ms,
                    tokens,
                    cost_usd: priced.cost_usd,
                    cost_source: priced.source.map(str::to_owned),
                    price_basis: Some(priced.basis.to_json()),
                    recorded_at_ms: now,
                }))
            })
    }

    /// Build the aggregated report for a range, timezone and optional bot.
    pub fn report(&self, query: &UsageQuery) -> Result<UsageReport, String> {
        let rows = self
            .inner
            .with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT id, bot_id, chat_id, session_id, turn_id, harness, model,
                            occurred_at, uncached_input, cached_input, cache_creation, output,
                            cost_usd, cost_source, price_basis, recorded_at
                     FROM usage_records
                     WHERE occurred_at >= ?1 AND occurred_at < ?2
                       AND (?3 IS NULL OR bot_id = ?3)
                     ORDER BY occurred_at, id",
                )?;
                let rows = statement
                    .query_map(params![query.from_ms, query.to_ms, query.bot_id], |row| {
                        Ok(StoredUsage {
                            id: row.get(0)?,
                            bot_id: row.get(1)?,
                            chat_id: row.get(2)?,
                            session_id: row.get(3)?,
                            turn_id: row.get(4)?,
                            harness: row.get(5)?,
                            model: row.get(6)?,
                            occurred_at_ms: row.get(7)?,
                            tokens: UsageTokens {
                                uncached_input: opt_u64(row.get(8)?),
                                cached_input: opt_u64(row.get(9)?),
                                cache_creation: opt_u64(row.get(10)?),
                                output: opt_u64(row.get(11)?),
                            },
                            cost_usd: row.get(12)?,
                            cost_source: row.get(13)?,
                            price_basis: row.get(14)?,
                            recorded_at_ms: row.get(15)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })?;
        super::report::build(query, rows)
    }

    #[cfg(test)]
    fn all_records(&self) -> Vec<StoredUsage> {
        self.inner
            .with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT id, bot_id, chat_id, session_id, turn_id, harness, model,
                            occurred_at, uncached_input, cached_input, cache_creation, output,
                            cost_usd, cost_source, price_basis, recorded_at
                     FROM usage_records ORDER BY id",
                )?;
                let rows = statement
                    .query_map([], |row| {
                        Ok(StoredUsage {
                            id: row.get(0)?,
                            bot_id: row.get(1)?,
                            chat_id: row.get(2)?,
                            session_id: row.get(3)?,
                            turn_id: row.get(4)?,
                            harness: row.get(5)?,
                            model: row.get(6)?,
                            occurred_at_ms: row.get(7)?,
                            tokens: UsageTokens {
                                uncached_input: opt_u64(row.get(8)?),
                                cached_input: opt_u64(row.get(9)?),
                                cache_creation: opt_u64(row.get(10)?),
                                output: opt_u64(row.get(11)?),
                            },
                            cost_usd: row.get(12)?,
                            cost_source: row.get(13)?,
                            price_basis: row.get(14)?,
                            recorded_at_ms: row.get(15)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap_or_default()
    }
}

enum Checkpoint {
    Baseline,
    Delta(UsageTokens, Option<f64>),
}

fn cumulative_delta(
    tx: &rusqlite::Transaction<'_>,
    counter: &str,
    update: &UsageUpdate,
) -> rusqlite::Result<Checkpoint> {
    type Last = (Option<u64>, Option<u64>, Option<u64>, Option<u64>, Option<f64>);
    let last: Option<Last> = tx
        .query_row(
            "SELECT uncached_input, cached_input, cache_creation, output, reported_cost_usd
             FROM usage_checkpoints WHERE counter_id = ?1",
            params![counter],
            |row| {
                Ok((
                    opt_u64(row.get(0)?),
                    opt_u64(row.get(1)?),
                    opt_u64(row.get(2)?),
                    opt_u64(row.get(3)?),
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let current_tokens = &update.tokens;
    let current_cost = update
        .reported_cost_usd
        .filter(|cost| cost.is_finite() && *cost >= 0.0);
    let Some((pu, pc, pw, po, pcost)) = last else {
        save_checkpoint(tx, counter, update, current_tokens, current_cost)?;
        return Ok(Checkpoint::Baseline);
    };
    let decreased = [(current_tokens.uncached_input, pu), (current_tokens.cached_input, pc), (current_tokens.cache_creation, pw), (current_tokens.output, po)]
        .into_iter()
        .any(|(cur, prev)| matches!((cur, prev), (Some(c), Some(p)) if c < p))
        || matches!((current_cost, pcost), (Some(c), Some(p)) if c < p);
    if decreased {
        save_checkpoint(tx, counter, update, current_tokens, current_cost)?;
        return Ok(Checkpoint::Baseline);
    }
    let delta = |cur: Option<u64>, prev: Option<u64>| match (cur, prev) {
        (Some(c), Some(p)) => Some(c.saturating_sub(p)),
        (Some(_), None) => Some(0),
        (None, _) => None,
    };
    let tokens = UsageTokens {
        uncached_input: delta(current_tokens.uncached_input, pu),
        cached_input: delta(current_tokens.cached_input, pc),
        cache_creation: delta(current_tokens.cache_creation, pw),
        output: delta(current_tokens.output, po),
    };
    let cost_delta = match (current_cost, pcost) {
        (Some(c), Some(p)) => Some((c - p).max(0.0)).filter(|d| *d > 0.0),
        (Some(_), None) => None,
        (None, _) => None,
    };
    // Advance only the fields the snapshot reported.
    let merged = UsageTokens {
        uncached_input: current_tokens.uncached_input.or(pu),
        cached_input: current_tokens.cached_input.or(pc),
        cache_creation: current_tokens.cache_creation.or(pw),
        output: current_tokens.output.or(po),
    };
    save_checkpoint(
        tx,
        counter,
        update,
        &merged,
        current_cost.or(pcost),
    )?;
    Ok(Checkpoint::Delta(tokens, cost_delta))
}

fn save_checkpoint(
    tx: &rusqlite::Transaction<'_>,
    counter: &str,
    update: &UsageUpdate,
    tokens: &UsageTokens,
    cost: Option<f64>,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO usage_checkpoints
         (counter_id, session_id, harness, model, uncached_input, cached_input,
          cache_creation, output, reported_cost_usd, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (counter_id) DO UPDATE SET
             session_id = excluded.session_id,
             harness = excluded.harness,
             model = excluded.model,
             uncached_input = excluded.uncached_input,
             cached_input = excluded.cached_input,
             cache_creation = excluded.cache_creation,
             output = excluded.output,
             reported_cost_usd = excluded.reported_cost_usd,
             updated_at = excluded.updated_at",
        params![
            counter,
            update.session_id,
            update.harness,
            update.model,
            opt_i64(tokens.uncached_input),
            opt_i64(tokens.cached_input),
            opt_i64(tokens.cache_creation),
            opt_i64(tokens.output),
            cost,
            Utc::now().timestamp_millis(),
        ],
    )?;
    Ok(())
}

fn digest_for(update: &UsageUpdate) -> String {
    let mut hasher = Sha256::new();
    let counter = if let Some(counter) = update.counter_id.as_deref() {
        counter
    } else if update.cumulative {
        update
            .session_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or(&update.chat_id)
    } else {
        "delta"
    };
    hasher.update(counter.as_bytes());
    hasher.update(b"\0");
    hasher.update(update.turn_id.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\0");
    hasher.update(update.harness.as_bytes());
    hasher.update(b"\0");
    hasher.update(update.model.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\0");
    for value in [
        update.tokens.uncached_input,
        update.tokens.cached_input,
        update.tokens.cache_creation,
        update.tokens.output,
    ] {
        hasher.update(value.unwrap_or(u64::MAX).to_le_bytes());
    }
    hasher.update(
        update
            .reported_cost_usd
            .filter(|cost| cost.is_finite())
            .map(f64::to_bits)
            .unwrap_or(0)
            .to_le_bytes(),
    );
    format!("{:x}", hasher.finalize())
}

fn opt_i64(value: Option<u64>) -> Option<i64> {
    value.and_then(|value| i64::try_from(value).ok())
}

fn opt_u64(value: Option<i64>) -> Option<u64> {
    value.and_then(|value| u64::try_from(value).ok())
}

impl Inner {
    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
        self.with_conn_mut(|conn| f(conn))
    }

    fn with_conn_mut<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
    ) -> Result<T, String> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        if conn.is_none() {
            *conn = Some(open(&self.path).map_err(|error| error.to_string())?);
        }
        f(conn.as_mut().expect("opened above")).map_err(|error| error.to_string())
    }
}

fn open(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        // A newer build owns the file; leave it untouched for that build.
        return Ok(conn);
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS usage_records (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             digest TEXT NOT NULL UNIQUE,
             bot_id TEXT,
             chat_id TEXT NOT NULL,
             session_id TEXT,
             turn_id TEXT,
             harness TEXT NOT NULL,
             model TEXT,
             occurred_at INTEGER NOT NULL,
             uncached_input INTEGER,
             cached_input INTEGER,
             cache_creation INTEGER,
             output INTEGER,
             cost_usd REAL,
             cost_source TEXT,
             price_basis TEXT,
             recorded_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS usage_records_occurred_at
             ON usage_records (occurred_at);
         CREATE INDEX IF NOT EXISTS usage_records_bot
             ON usage_records (bot_id, occurred_at);
         CREATE TABLE IF NOT EXISTS usage_checkpoints (
             counter_id TEXT PRIMARY KEY,
             session_id TEXT,
             harness TEXT NOT NULL,
             model TEXT,
             uncached_input INTEGER,
             cached_input INTEGER,
             cache_creation INTEGER,
             output INTEGER,
             reported_cost_usd REAL,
             updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS usage_seen (
             digest TEXT PRIMARY KEY,
             recorded_at INTEGER NOT NULL
         );",
    )?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(chat: &str, turn: &str, harness: &str, model: &str) -> UsageUpdate {
        UsageUpdate {
            bot_id: Some("umi".into()),
            chat_id: chat.into(),
            session_id: Some(format!("sess-{chat}")),
            turn_id: Some(turn.into()),
            harness: harness.into(),
            model: Some(model.into()),
            occurred_at_ms: Utc
                .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
                .unwrap()
                .timestamp_millis(),
            tokens: UsageTokens {
                uncached_input: Some(1_000),
                cached_input: Some(20_000),
                cache_creation: Some(500),
                output: Some(200),
            },
            reported_cost_usd: None,
            cumulative: false,
            counter_id: None,
        }
    }

    #[test]
    fn stores_delta_records_with_cost_basis_and_drops_duplicate_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        let mut first = update("chat-1", "turn-1", "claude-code", "claude-sonnet-4-5");
        first.reported_cost_usd = None;
        assert!(matches!(store.record_sync(&first).unwrap(), RecordOutcome::Inserted(_)));
        // Exact redelivery is dropped by the digest.
        assert_eq!(store.record_sync(&first).unwrap(), RecordOutcome::Duplicate);
        let rows = store.all_records();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].cost_usd.unwrap() > 0.0);
        assert_eq!(rows[0].cost_source.as_deref(), Some("estimate"));
        let basis: pricing::PriceBasis =
            serde_json::from_str(rows[0].price_basis.as_deref().unwrap()).unwrap();
        assert_eq!(basis.source.as_deref(), Some("https://www.anthropic.com/pricing"));
        assert_eq!(basis.verified.as_deref(), Some("2026-12-16"));
        assert_eq!(rows[0].tokens.cached_input, Some(20_000));

        // A second distinct turn is kept.
        let mut second = update("chat-1", "turn-2", "claude-code", "claude-sonnet-4-5");
        second.tokens.output = Some(300);
        assert!(matches!(store.record_sync(&second).unwrap(), RecordOutcome::Inserted(_)));
        assert_eq!(store.all_records().len(), 2);
    }

    #[test]
    fn cumulative_counter_baselines_deltas_dedupes_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        let mut snapshot = update("chat-c", "turn-1", "codex", "gpt-5");
        snapshot.cumulative = true;
        snapshot.session_id = Some("thread-1".into());
        snapshot.tokens = UsageTokens {
            uncached_input: Some(100),
            cached_input: Some(400),
            cache_creation: Some(0),
            output: Some(50),
        };
        // First observation is a baseline: not recorded.
        assert_eq!(store.record_sync(&snapshot).unwrap(), RecordOutcome::Baseline);
        assert!(store.all_records().is_empty());

        snapshot.turn_id = Some("turn-1".into());
        snapshot.tokens = UsageTokens {
            uncached_input: Some(150),
            cached_input: Some(500),
            cache_creation: Some(0),
            output: Some(80),
        };
        let out = store.record_sync(&snapshot).unwrap();
        let RecordOutcome::Inserted(row) = out else {
            panic!("expected delta record, got {out:?}");
        };
        assert_eq!(row.tokens.uncached_input, Some(50));
        assert_eq!(row.tokens.cached_input, Some(100));
        assert_eq!(row.tokens.output, Some(30));

        // Same cumulative snapshot delivered again is a duplicate.
        assert_eq!(store.record_sync(&snapshot).unwrap(), RecordOutcome::Duplicate);

        // A growing snapshot on the next turn records only its increment.
        snapshot.turn_id = Some("turn-2".into());
        snapshot.tokens = UsageTokens {
            uncached_input: Some(175),
            cached_input: Some(500),
            cache_creation: Some(0),
            output: Some(100),
        };
        let RecordOutcome::Inserted(row) = store.record_sync(&snapshot).unwrap() else {
            panic!("expected second delta");
        };
        assert_eq!(row.tokens.uncached_input, Some(25));
        assert_eq!(row.tokens.output, Some(20));

        // Counter reset (a resumed session counter starting over) is the new
        // baseline; the next increment is recorded against it.
        snapshot.turn_id = Some("turn-3".into());
        snapshot.tokens = UsageTokens {
            uncached_input: Some(10),
            cached_input: Some(20),
            cache_creation: Some(0),
            output: Some(5),
        };
        assert_eq!(store.record_sync(&snapshot).unwrap(), RecordOutcome::Baseline);
        snapshot.turn_id = Some("turn-4".into());
        snapshot.tokens = UsageTokens {
            uncached_input: Some(15),
            cached_input: Some(30),
            cache_creation: Some(0),
            output: Some(8),
        };
        let RecordOutcome::Inserted(row) = store.record_sync(&snapshot).unwrap() else {
            panic!("expected post-reset delta");
        };
        assert_eq!(row.tokens.uncached_input, Some(5));
        assert_eq!(row.tokens.cached_input, Some(10));
        assert_eq!(row.tokens.output, Some(3));
        assert_eq!(store.all_records().len(), 3);
    }

    #[test]
    fn unknown_model_and_missing_cache_data_are_unpriced() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        let unknown = update("chat-u", "turn-1", "claude-code", "mystery-model");
        let RecordOutcome::Inserted(row) = store.record_sync(&unknown).unwrap() else {
            panic!("expected record");
        };
        assert_eq!(row.cost_usd, None);
        let basis: pricing::PriceBasis =
            serde_json::from_str(row.price_basis.as_deref().unwrap()).unwrap();
        assert_eq!(basis.kind, "unpriced");
        assert_eq!(basis.reason.as_deref(), Some("unknown_model"));

        let mut incomplete = update("chat-i", "turn-1", "claude-code", "claude-sonnet-4-5");
        incomplete.tokens.cached_input = None;
        let RecordOutcome::Inserted(row) = store.record_sync(&incomplete).unwrap() else {
            panic!("expected record");
        };
        assert_eq!(row.cost_usd, None);
        assert_eq!(row.tokens.cached_input, None);
    }

    #[test]
    fn reported_cost_wins_and_basis_records_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        let mut update = update("chat-r", "turn-1", "opencode", "custom");
        update.reported_cost_usd = Some(0.42);
        let RecordOutcome::Inserted(row) = store.record_sync(&update).unwrap() else {
            panic!("expected record");
        };
        assert_eq!(row.cost_usd, Some(0.42));
        assert_eq!(row.cost_source.as_deref(), Some("reported"));
        let basis: pricing::PriceBasis =
            serde_json::from_str(row.price_basis.as_deref().unwrap()).unwrap();
        assert_eq!(basis.kind, "reported");
    }

    #[test]
    fn cumulative_counters_with_distinct_ids_do_not_mix() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        let mut parent = update("chat-t", "turn-1", "codex", "gpt-5");
        parent.cumulative = true;
        parent.session_id = Some("thread-parent".into());
        parent.counter_id = Some("codex:thread:parent".into());
        parent.tokens.output = Some(10);
        assert_eq!(store.record_sync(&parent).unwrap(), RecordOutcome::Baseline);

        let mut child = parent.clone();
        child.session_id = Some("thread-parent".into());
        child.counter_id = Some("codex:thread:child".into());
        child.tokens.output = Some(5);
        // A child thread's first cumulative snapshot is its own baseline, not
        // a decrease of the parent's counter.
        assert_eq!(store.record_sync(&child).unwrap(), RecordOutcome::Baseline);

        child.turn_id = Some("turn-2".into());
        child.tokens.output = Some(8);
        let RecordOutcome::Inserted(row) = store.record_sync(&child).unwrap() else {
            panic!("expected child delta");
        };
        assert_eq!(row.tokens.output, Some(3));

        parent.turn_id = Some("turn-2".into());
        parent.tokens.output = Some(14);
        let RecordOutcome::Inserted(row) = store.record_sync(&parent).unwrap() else {
            panic!("expected parent delta");
        };
        assert_eq!(row.tokens.output, Some(4));
    }

    #[test]
    fn records_survive_reopening_the_store_without_any_chat_store() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = UsageStore::new(dir.path());
            let update = update("deleted-chat", "turn-1", "claude-code", "claude-sonnet-4-5");
            assert!(matches!(store.record_sync(&update).unwrap(), RecordOutcome::Inserted(_)));
        }
        let reopened = UsageStore::new(dir.path());
        assert_eq!(reopened.all_records().len(), 1);
        assert_eq!(reopened.all_records()[0].chat_id, "deleted-chat");
    }
}
