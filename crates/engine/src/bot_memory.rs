//! A bot's `memory/` folder: the topic files that hold its knowledge, and the
//! search index over them.
//!
//! `MEMORY.md` is the *index*, not the store (issue 28): the whole file goes
//! into every turn's prompt, so it stays small — decisions, preferences, where
//! things live, lessons. The knowledge bodies live in `memory/` beside it, one
//! topic per file, written by the bot with its ordinary file tools. Nothing
//! here writes them: the engine only reads.
//!
//! What the engine owns is the derivative. [`MemoryIndex`] is a SQLite FTS5
//! index over every file under each bot's `memory/`, kept current by a
//! filesystem watch plus a cheap sweep, and **disposable**: the files are the
//! truth, so deleting the index and rebuilding it from a walk yields the same
//! hits ([`MemoryIndex::rebuild`]). One file is one document, replaced whole
//! when it changes, so the index never holds a half-written body.
//!
//! The index is device-local (`{data_dir}/memory-index.sqlite3`): a bot's home
//! is a folder on the machine that runs its turns, like the files themselves.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::EngineError;

/// How long a burst of filesystem events settles before the index sweeps. A
/// bot writing five topic files in a row costs one pass, not five.
pub const DEBOUNCE: Duration = Duration::from_millis(300);
/// The longest the sweep waits while events keep arriving.
pub const DEBOUNCE_MAX: Duration = Duration::from_secs(2);
/// Sweep anyway this often, so a change that arrives while the watch was being
/// re-installed (or a host without a watcher) still lands.
pub const TICK: Duration = Duration::from_secs(60);
/// A file larger than this is not indexed: memory is prose, and a bot that
/// dumps a log into `memory/` must not pay for it on every search.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Name of the topic folder inside a bot's home.
pub const MEMORY_DIR: &str = "memory";
/// What one search answers with by default, and the most it will.
const DEFAULT_HITS: usize = 10;
const MAX_HITS: usize = 50;

/// One hit: which topic file, and the passage that matched in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryHit {
    /// The bot the file belongs to.
    pub bot_id: String,
    /// The file, relative to the bot's `memory/` folder, `/`-separated: what a
    /// bot passes to its own file tools when it wants the whole topic.
    pub path: String,
    /// Absolute path of the same file.
    pub file: String,
    /// The matching passage, trimmed.
    pub snippet: String,
    /// FTS5's `bm25` score; hits arrive best first, so callers rarely read it.
    pub score: f64,
}

/// A bot's `memory/` folder.
pub fn dir_of(home: &Path) -> PathBuf {
    home.join(MEMORY_DIR)
}

/// A SQLite failure as the engine's error. The index is a derivative, so this
/// only ever reaches a log line or the one search that failed.
fn sqlite(error: rusqlite::Error) -> EngineError {
    EngineError::Other(format!("memory index: {error}"))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One topic file the walk found: where it sits inside `memory/`, the file
/// itself, and the stat that tells a sweep whether it moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicFile {
    /// The file, relative to the bot's `memory/` folder, `/`-separated: what a
    /// bot passes to its own file tools when it wants the whole topic.
    pub path: String,
    /// Absolute path of the same file.
    pub file: PathBuf,
    pub mtime: i64,
    pub size: i64,
}

/// One indexed file: what the walk found, and enough of it to tell whether the
/// file changed since the last sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    bot_id: String,
    path: String,
    file: PathBuf,
    mtime: i64,
    size: i64,
}

/// The search index over every bot's `memory/` folder on this device.
#[derive(Clone)]
pub struct MemoryIndex {
    inner: Arc<Inner>,
}

struct Inner {
    db: Mutex<Connection>,
    /// The bots root (`{data_dir}/bots`) whose homes this index covers.
    root: PathBuf,
    /// Set by the watch: the next look has something to do. The worker takes
    /// it with the sweep (`swap(false)`), so an idle engine stops looking.
    dirty: AtomicBool,
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Timing>,
    /// Keeps the filesystem watch alive while the index is.
    watch: Mutex<Option<crate::fs_watch::FsWatch>>,
    /// How many sweeps this index has run. The idle-pacing test counts them;
    /// nothing in the engine reads it.
    #[cfg(test)]
    sweeps: std::sync::atomic::AtomicUsize,
}

/// How the worker paces itself (tests shorten it).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    debounce: Duration,
    max: Duration,
    tick: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            debounce: DEBOUNCE,
            max: DEBOUNCE_MAX,
            tick: TICK,
        }
    }
}

impl MemoryIndex {
    /// Open (or create) the index at `path`, covering every home under `root`.
    /// The caller sweeps (or [`Self::rebuild`]s) once, so the two agree from the
    /// first search.
    ///
    /// A database that cannot be opened costs the index, not the engine: it
    /// falls back to one in memory, which still answers for this run.
    pub fn open(path: &Path, root: &Path) -> Result<Self, EngineError> {
        let db = match Connection::open(path) {
            Ok(db) => db,
            Err(error) => {
                tracing::error!(%error, "bot memory index can't be opened; keeping it in memory");
                Connection::open_in_memory().map_err(sqlite)?
            }
        };
        Self::new(db, root)
    }

    /// An index that lives only in memory (tests, and the fallback above).
    #[doc(hidden)]
    pub fn in_memory(root: &Path) -> Result<Self, EngineError> {
        Self::new(Connection::open_in_memory().map_err(sqlite)?, root)
    }

    fn new(db: Connection, root: &Path) -> Result<Self, EngineError> {
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS memory_file (
                 bot   TEXT NOT NULL,
                 path  TEXT NOT NULL,
                 mtime INTEGER NOT NULL,
                 size  INTEGER NOT NULL,
                 PRIMARY KEY (bot, path)
             ) WITHOUT ROWID;
             CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
                 bot UNINDEXED,
                 path UNINDEXED,
                 body
             );",
        )
        .map_err(sqlite)?;
        Ok(Self {
            inner: Arc::new(Inner {
                db: Mutex::new(db),
                root: root.to_path_buf(),
                dirty: AtomicBool::new(false),
                changed: tokio::sync::watch::channel(0).0,
                timing: Mutex::new(Timing::default()),
                watch: Mutex::new(None),
                #[cfg(test)]
                sweeps: std::sync::atomic::AtomicUsize::new(0),
            }),
        })
    }

    /// The folder this index covers (`{data_dir}/bots`).
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// The absolute path of one topic file.
    pub fn file_of(&self, bot_id: &str, path: &str) -> PathBuf {
        self.inner
            .root
            .join(crate::bots::home_dir_name(bot_id))
            .join(MEMORY_DIR)
            .join(path)
    }

    #[doc(hidden)]
    pub fn set_timing(&self, timing: Timing) {
        *lock(&self.inner.timing) = timing;
        self.inner.changed.send_modify(|n| *n += 1);
    }

    /// Watch the bots root and keep the index current, in the background.
    ///
    /// A no-op outside a tokio runtime (a test that drives [`Self::sync`]
    /// itself), and idempotent. The watch is recursive over the bots root, so a
    /// home or topic folder created later is covered without re-registering.
    pub fn watch(&self, host: &crate::doc_host::DocHost) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        if let Err(error) = std::fs::create_dir_all(&self.inner.root) {
            // No root, no watch: the periodic sweep is the whole mechanism then.
            tracing::warn!(%error, "bot memory index has no folder to watch");
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        let watch = crate::fs_watch::FsWatchHub::global().watch(
            &self.inner.root,
            notify::RecursiveMode::Recursive,
            move |event: &notify::Event| {
                if !is_change(event) {
                    return;
                }
                let Some(inner) = weak.upgrade() else { return };
                inner.dirty.store(true, Ordering::SeqCst);
                inner.changed.send_modify(|n| *n += 1);
            },
        );
        *lock(&self.inner.watch) = Some(watch);
        let index = self.clone();
        host.spawn_worker(index.run());
    }

    /// One worker: sweep once a burst of changes has settled, and once a
    /// [`Timing::tick`] whatever the watch says.
    async fn run(self) {
        let mut changed = self.inner.changed.subscribe();
        loop {
            let timing = *lock(&self.inner.timing);
            changed.borrow_and_update();
            let wait = match self.inner.dirty.load(Ordering::SeqCst) {
                true => timing.debounce,
                false => timing.tick,
            };
            tokio::select! {
                event = changed.changed() => {
                    if event.is_err() {
                        return;
                    }
                    // A burst settles for `debounce`, but no longer than `max`
                    // after its first event.
                    let first = tokio::time::Instant::now();
                    loop {
                        let deadline =
                            (first + timing.max).saturating_duration_since(tokio::time::Instant::now());
                        if deadline.is_zero() {
                            break;
                        }
                        tokio::select! {
                            event = changed.changed() => {
                                if event.is_err() {
                                    return;
                                }
                            }
                            () = tokio::time::sleep(timing.debounce.min(deadline)) => break,
                        }
                    }
                }
                () = tokio::time::sleep(wait) => {}
            }
            // The sweep is due: take the flag with it, so an engine with no
            // events left waits the whole `tick` instead of sweeping every
            // `debounce` forever (issue 32). An event that lands during the
            // sweep sets it again, and the next pass follows at once.
            self.inner.dirty.swap(false, Ordering::SeqCst);
            if let Err(error) = self.sync() {
                tracing::warn!(%error, "bot memory index could not be brought up to date");
            }
        }
    }

    /// Bring the index in line with the files: index what is new or changed,
    /// forget what is gone. Cheap enough for every tick (it stats each file and
    /// writes only what moved).
    pub fn sync(&self) -> Result<(), EngineError> {
        #[cfg(test)]
        self.inner.sweeps.fetch_add(1, Ordering::SeqCst);
        let entries = self.walk();
        let known = self.indexed()?;
        let mut db = lock(&self.inner.db);
        let tx = db.transaction().map_err(sqlite)?;
        for old in known.iter().filter(|old| !entries.contains(old)) {
            tx.execute(
                "DELETE FROM memory_fts WHERE bot = ?1 AND path = ?2",
                (&old.bot_id, &old.path),
            )
            .map_err(sqlite)?;
            tx.execute(
                "DELETE FROM memory_file WHERE bot = ?1 AND path = ?2",
                (&old.bot_id, &old.path),
            )
            .map_err(sqlite)?;
        }
        for entry in entries.iter().filter(|entry| !known.contains(entry)) {
            let Some(body) = read_body(&entry.file) else {
                continue;
            };
            tx.execute(
                "DELETE FROM memory_fts WHERE bot = ?1 AND path = ?2",
                (&entry.bot_id, &entry.path),
            )
            .map_err(sqlite)?;
            tx.execute(
                "INSERT INTO memory_fts (bot, path, body) VALUES (?1, ?2, ?3)",
                (&entry.bot_id, &entry.path, &body),
            )
            .map_err(sqlite)?;
            tx.execute(
                "INSERT OR REPLACE INTO memory_file (bot, path, mtime, size) VALUES (?1, ?2, ?3, ?4)",
                (&entry.bot_id, &entry.path, entry.mtime, entry.size),
            )
            .map_err(sqlite)?;
        }
        tx.commit().map_err(sqlite)?;
        Ok(())
    }

    /// Throw the index away and build it again from the files, as a walk.
    ///
    /// This is why the index is safe to hold: it holds nothing the files do
    /// not, so a stale or corrupt index is a delete, not a recovery.
    pub fn rebuild(&self) -> Result<(), EngineError> {
        {
            let db = lock(&self.inner.db);
            db.execute_batch("DELETE FROM memory_fts; DELETE FROM memory_file;")
                .map_err(sqlite)?;
        }
        self.sync()
    }

    /// Ranked hits for `query`, over one bot's files (or every bot's, when
    /// `bot_id` is `None`).
    ///
    /// The query is plain text — words and quoted phrases, ANDed by FTS5. A
    /// query FTS5 cannot parse (a lone `*`, a stray operator) is retried as one
    /// quoted literal, so a bot searching `results[0]` still finds the file
    /// that mentions it instead of getting an error.
    ///
    /// When the full-text hits are short of `limit` — notably for a partial
    /// Japanese phrase, which the default tokenizer treats as one token — a
    /// `body LIKE '%term%'` pass over the same bot scope fills the remaining
    /// slots, merging and de-duplicating by `(bot, path)` (OpenBot's fallback;
    /// issue 628). No trigram tokenizer is involved, so the index format and
    /// rebuild stay unchanged.
    pub fn search(
        &self,
        bot_id: Option<&str>,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<MemoryHit>, EngineError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.unwrap_or(DEFAULT_HITS).clamp(1, MAX_HITS);
        let mut fts_error = None;
        let mut hits = match self.query(bot_id, query, limit) {
            Ok(hits) => hits,
            Err(error @ rusqlite::Error::SqliteFailure(_, _)) => {
                match self.query(
                    bot_id,
                    &format!("\"{}\"", query.replace('"', " ")),
                    limit,
                ) {
                    Ok(hits) => hits,
                    Err(_) => {
                        fts_error = Some(error);
                        Vec::new()
                    }
                }
            }
            Err(error) => return Err(sqlite(error)),
        };
        if hits.len() < limit {
            let remaining = limit - hits.len();
            let like_hits = self
                .like_query(bot_id, query, &hits, remaining)
                .map_err(sqlite)?;
            hits.extend(like_hits);
        }
        if hits.is_empty() {
            if let Some(error) = fts_error {
                return Err(sqlite(error));
            }
        }
        Ok(hits)
    }

    fn query(
        &self,
        bot_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemoryHit>, rusqlite::Error> {
        let db = lock(&self.inner.db);
        let mut statement = db.prepare(
            "SELECT bot, path, bm25(memory_fts), snippet(memory_fts, 2, '', '', ' … ', 16)
               FROM memory_fts
              WHERE memory_fts MATCH ?1 AND (?2 IS NULL OR bot = ?2)
              ORDER BY 3
              LIMIT ?4",
        )?;
        let mut rows = statement.query((query, bot_id, limit as i64, limit as i64))?;
        let mut hits = Vec::new();
        while let Some(row) = rows.next()? {
            let bot_id: String = row.get(0)?;
            let path: String = row.get(1)?;
            hits.push(MemoryHit {
                file: self
                    .file_of(&bot_id, &path)
                    .to_string_lossy()
                    .into_owned(),
                snippet: row.get::<_, String>(3)?.trim().to_string(),
                bot_id,
                path,
                score: row.get(2)?,
            });
        }
        Ok(hits)
    }

    /// The substring fallback: scan the indexed bodies within `bot_id`'s scope
    /// with `LIKE`, skipping files the FTS pass already returned, and stop
    /// after `remaining` new hits. Terms are whitespace-separated and all must
    /// occur (the same AND shape FTS5 uses); `%` and `_` are escaped so a query
    /// is literal text, not a wildcard.
    fn like_query(
        &self,
        bot_id: Option<&str>,
        query: &str,
        existing: &[MemoryHit],
        remaining: usize,
    ) -> Result<Vec<MemoryHit>, rusqlite::Error> {
        if remaining == 0 {
            return Ok(Vec::new());
        }
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|term| term.trim_matches('"'))
            .filter(|term| !term.is_empty())
            .map(str::to_string)
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from(
            "SELECT bot, path, body FROM memory_fts WHERE (?1 IS NULL OR bot = ?1)",
        );
        let mut values: Vec<rusqlite::types::Value> = vec![match bot_id {
            Some(id) => rusqlite::types::Value::Text(id.to_string()),
            None => rusqlite::types::Value::Null,
        }];
        for (i, term) in terms.iter().enumerate() {
            sql.push_str(&format!(
                " AND body LIKE ?{} ESCAPE '\\'",
                i + 2
            ));
            values.push(rusqlite::types::Value::Text(format!(
                "%{}%",
                escape_like(term)
            )));
        }
        sql.push_str(" ORDER BY bot, path");
        let db = lock(&self.inner.db);
        let mut statement = db.prepare(&sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(values))?;
        let mut hits = Vec::new();
        while let Some(row) = rows.next()? {
            if hits.len() >= remaining {
                break;
            }
            let bot: String = row.get(0)?;
            let path: String = row.get(1)?;
            if existing
                .iter()
                .any(|hit| hit.bot_id == bot && hit.path == path)
                || hits
                    .iter()
                    .any(|hit: &MemoryHit| hit.bot_id == bot && hit.path == path)
            {
                continue;
            }
            let body: String = row.get(2)?;
            hits.push(MemoryHit {
                file: self
                    .file_of(&bot, &path)
                    .to_string_lossy()
                    .into_owned(),
                snippet: like_snippet(&body, &terms),
                bot_id: bot,
                path,
                // Not a bm25 score: LIKE hits are appended after the ranked FTS
                // hits, and a high finite score keeps that order if a caller
                // sorts by score.
                score: f64::MAX / 2.0,
            });
        }
        Ok(hits)
    }

    /// The topic files one bot has, in path order — the listing a prompt
    /// carries, so the bot knows what it can search without reading any of it.
    pub fn topics(&self, bot_id: &str) -> Result<Vec<String>, EngineError> {
        let home = crate::bots::home_dir_name(bot_id);
        let db = lock(&self.inner.db);
        let mut statement =
            db.prepare("SELECT path FROM memory_file WHERE bot = ?1 ORDER BY path")
                .map_err(sqlite)?;
        let mut rows = statement.query((home,)).map_err(sqlite)?;
        let mut topics = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            topics.push(row.get::<_, String>(0).map_err(sqlite)?);
        }
        Ok(topics)
    }

    fn indexed(&self) -> Result<Vec<Entry>, EngineError> {
        let db = lock(&self.inner.db);
        let mut statement = db
            .prepare("SELECT bot, path, mtime, size FROM memory_file")
            .map_err(sqlite)?;
        let mut rows = statement.query(()).map_err(sqlite)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let bot_id: String = row.get(0).map_err(sqlite)?;
            let path: String = row.get(1).map_err(sqlite)?;
            out.push(Entry {
                file: self.file_of(&bot_id, &path),
                mtime: row.get(2).map_err(sqlite)?,
                size: row.get(3).map_err(sqlite)?,
                bot_id,
                path,
            });
        }
        Ok(out)
    }

    /// Walk every bot home's `memory/` folder, all the way down (a bot may keep
    /// `memory/projects/pond.md`). A missing folder is the normal case — a bot
    /// that has written nothing yet — not an error.
    fn walk(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        let Ok(homes) = std::fs::read_dir(&self.inner.root) else {
            return out;
        };
        for home in homes.flatten() {
            // The index is keyed by the home directory's name, which is how the
            // bot id is spelled on disk.
            let home_name = home.file_name().to_string_lossy().into_owned();
            for topic in topics_under(&dir_of(&home.path())) {
                out.push(Entry {
                    bot_id: home_name.clone(),
                    path: topic.path,
                    file: topic.file,
                    mtime: topic.mtime,
                    size: topic.size,
                });
            }
        }
        out.sort_by(|a, b| (&a.bot_id, &a.path).cmp(&(&b.bot_id, &b.path)));
        out
    }
}

/// Every topic file under one `memory/` folder, all the way down, in path
/// order.
///
/// This is the one walk the index and the prompt's listing share (issue 32):
/// [`BotStore::assemble`](crate::bots::BotStore) names exactly the files
/// `memory_search` can find, including the ones in sub-folders. Memory is
/// prose, so a hidden entry (a `.git`, an editor's swap file) is not a topic
/// and a file over [`MAX_FILE_BYTES`] is not indexed. A folder that is not
/// there yet is simply empty — the normal case for a bot that has written
/// nothing.
pub fn topics_under(dir: &Path) -> Vec<TopicFile> {
    let mut out = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(children) = std::fs::read_dir(&folder) else {
            continue;
        };
        for child in children.flatten() {
            let Ok(kind) = child.file_type() else { continue };
            if child.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if kind.is_dir() {
                pending.push(child.path());
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let path = child.path();
            let Ok(meta) = child.metadata() else { continue };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(relative) = path.strip_prefix(dir) else {
                continue;
            };
            let relative = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push(TopicFile {
                path: relative,
                file: path,
                mtime: mtime_ms(&meta),
                size: meta.len() as i64,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn escape_like(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for c in term.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A short passage around the first matched term, char-boundary safe so a
/// Japanese term is never split mid-sequence.
fn like_snippet(body: &str, terms: &[String]) -> String {
    let chars: Vec<char> = body.chars().collect();
    let mut match_char = None;
    for term in terms {
        if let Some(byte) = find_term(body, term) {
            let at = body[..byte].chars().count();
            match_char = Some(match_char.map_or(at, |best: usize| best.min(at)));
        }
    }
    let at = match_char.unwrap_or(0);
    let start = at.saturating_sub(60);
    let end = (at + 180).min(chars.len());
    let window: String = chars[start..end].iter().collect();
    let mut snippet = window.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        snippet = format!("… {snippet}");
    }
    if end < chars.len() {
        snippet.push_str(" …");
    }
    snippet.trim().to_string()
}

fn find_term(body: &str, term: &str) -> Option<usize> {
    if let Some(at) = body.find(term) {
        return Some(at);
    }
    let lower_body = body.to_lowercase();
    let lower_term = term.to_lowercase();
    if lower_body.len() == body.len() {
        lower_body.find(&lower_term)
    } else {
        None
    }
}

fn read_body(path: &Path) -> Option<String> {
    // A binary file under `memory/` is not memory: it is skipped rather than
    // mangled into the index.
    String::from_utf8(std::fs::read(path).ok()?).ok()
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|since| since.as_millis() as i64)
        .unwrap_or(0)
}

fn is_change(event: &notify::Event) -> bool {
    matches!(
        event.kind,
        notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)
    ) || event.need_rescan()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, bot: &str, path: &str, body: &str) {
        let file = root.join(bot).join(MEMORY_DIR).join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }

    #[test]
    fn files_are_indexed_and_searched_per_bot() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        write(dir.path(), "ada", "pond.md", "# The pond\n\nIt lives in ~/dev/pond.\n");
        write(dir.path(), "ada", "deploys.md", "# Deploys\n\nThe gate runs on Tuesdays.\n");
        write(dir.path(), "bo", "pond.md", "# The pond\n\nThe pond is Bo's.\n");
        index.sync().unwrap();

        let hits = index.search(Some("ada"), "pond", None).unwrap();
        assert_eq!(hits.len(), 1, "one bot's memory is not another's: {hits:?}");
        assert_eq!(hits[0].path, "pond.md");
        assert_eq!(hits[0].bot_id, "ada");
        assert!(hits[0].snippet.contains("~/dev/pond"), "{}", hits[0].snippet);
        assert_eq!(
            hits[0].file,
            dir.path()
                .join("ada")
                .join("memory")
                .join("pond.md")
                .to_string_lossy()
        );

        // Every bot's, when nobody is named.
        let all = index.search(None, "pond", None).unwrap();
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(index.topics("ada").unwrap(), vec!["deploys.md".to_string(), "pond.md".to_string()]);
    }

    #[test]
    fn an_edit_replaces_the_old_body_and_a_delete_forgets_it() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        write(dir.path(), "ada", "pond.md", "the pond is brackish");
        index.sync().unwrap();
        assert_eq!(index.search(Some("ada"), "brackish", None).unwrap().len(), 1);

        write(dir.path(), "ada", "pond.md", "the pond is freshwater, a long body of text");
        index.sync().unwrap();
        assert!(
            index.search(Some("ada"), "brackish", None).unwrap().is_empty(),
            "the superseded body is gone"
        );
        assert_eq!(index.search(Some("ada"), "freshwater", None).unwrap().len(), 1);

        std::fs::remove_file(dir.path().join("ada/memory/pond.md")).unwrap();
        index.sync().unwrap();
        assert!(index.search(Some("ada"), "freshwater", None).unwrap().is_empty());
        assert!(index.topics("ada").unwrap().is_empty());
    }

    #[test]
    fn rebuilding_from_the_files_gives_the_same_hits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory-index.sqlite3");
        let root = dir.path().join("bots");
        std::fs::create_dir_all(&root).unwrap();
        write(&root, "ada", "pond.md", "the pond is at 51.5N");
        write(&root, "ada", "notes/deep.md", "the pond gate opens at dawn");
        let index = MemoryIndex::open(&path, &root).unwrap();
        index.sync().unwrap();
        let before = index.search(Some("ada"), "pond", None).unwrap();
        assert_eq!(before.len(), 2, "{before:?}");

        // A fresh process, an empty index, the same files.
        drop(index);
        let again = MemoryIndex::open(&path, &root).unwrap();
        again.rebuild().unwrap();
        let after = again.search(Some("ada"), "pond", None).unwrap();
        assert_eq!(before, after, "the index is a derivative of the files");

        // And deleting it outright costs nothing: the files still answer.
        drop(again);
        std::fs::remove_file(&path).ok();
        let fresh = MemoryIndex::open(&path, &root).unwrap();
        fresh.rebuild().unwrap();
        assert_eq!(fresh.search(Some("ada"), "pond", None).unwrap(), after);
    }

    #[test]
    fn an_unparsable_query_is_retried_as_a_literal() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        write(dir.path(), "ada", "code.md", "watch out for results[0] being empty");
        index.sync().unwrap();
        let hits = index.search(Some("ada"), "results[0]", None).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn a_japanese_substring_falls_back_to_like_within_the_bot_scope() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        write(
            dir.path(),
            "ada",
            "weather.md",
            "# 天気\n\n東京都の天気予報を確認する手順。\n",
        );
        write(
            dir.path(),
            "bo",
            "weather.md",
            "# 天気\n\n東京都の天気予報はボーのもの。\n",
        );
        index.sync().unwrap();

        // The default FTS5 tokenizer does not split this Japanese phrase; the
        // LIKE fallback finds the partial substring inside the named bot only.
        let hits = index.search(Some("ada"), "天気予", None).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].bot_id, "ada");
        assert_eq!(hits[0].path, "weather.md");
        assert!(hits[0].snippet.contains("天気予報"), "{}", hits[0].snippet);

        // A later partial phrase is also found.
        let hits = index.search(Some("ada"), "確認する", None).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(hits[0].snippet.contains("確認する"), "{}", hits[0].snippet);
    }

    #[test]
    fn like_fallback_merges_and_deduplicates_fts_hits() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        write(
            dir.path(),
            "ada",
            "pond.md",
            "the pond is brackish; the pond gate opens at dawn",
        );
        write(
            dir.path(),
            "ada",
            "other.md",
            "a pond appears once more",
        );
        index.sync().unwrap();
        // FTS and LIKE both see pond.md, but a file is one hit.
        let hits = index.search(Some("ada"), "pond", None).unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        let mut paths: Vec<_> = hits.iter().map(|hit| hit.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, vec!["other.md", "pond.md"]);

        let hits = index.search(Some("ada"), "brackish", None).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].path, "pond.md");
    }

    #[test]
    fn a_bot_that_has_written_nothing_answers_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        index.sync().unwrap();
        assert!(index.search(Some("ada"), "anything", None).unwrap().is_empty());
        assert!(index.topics("ada").unwrap().is_empty());
    }

    #[test]
    fn nested_topics_are_indexed_and_listed() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        write(dir.path(), "ada", "projects/gateway.md", "the gateway lives in ~/dev/gateway");
        index.sync().unwrap();
        let hits = index.search(Some("ada"), "gateway", None).unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].path, "projects/gateway.md");
        assert_eq!(
            index.topics("ada").unwrap(),
            vec!["projects/gateway.md".to_string()]
        );
    }

    /// Issue 32: the watch flag used to be taken and never given back, so once
    /// anything had touched the folder the worker re-walked it every
    /// `debounce` forever instead of the 60 s tick. One event, then silence.
    #[tokio::test(start_paused = true)]
    async fn an_idle_index_sweeps_on_the_tick_not_the_debounce() {
        let dir = tempfile::tempdir().unwrap();
        let index = MemoryIndex::in_memory(dir.path()).unwrap();
        index.set_timing(Timing {
            debounce: Duration::from_millis(20),
            max: Duration::from_millis(60),
            tick: Duration::from_secs(60),
        });
        let sweeps = || index.inner.sweeps.load(Ordering::SeqCst);
        let worker = tokio::spawn(index.clone().run());
        tokio::task::yield_now().await;
        // What the watch does for one burst: raise the flag, bump the channel.
        index.inner.dirty.store(true, Ordering::SeqCst);
        index.inner.changed.send_modify(|n| *n += 1);

        // The burst settles into one sweep.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let after_burst = sweeps();
        assert_eq!(after_burst, 1, "one burst, one sweep");

        // Then nothing: ten virtual seconds of silence cost no walk (before the
        // fix this was a sweep every 20 ms).
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(sweeps(), after_burst, "an idle index does not re-walk");

        // And the tick still lands, which is the whole mechanism where no
        // watcher exists.
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(sweeps(), after_burst + 1, "the 60 s tick still sweeps");
        worker.abort();
    }
}
