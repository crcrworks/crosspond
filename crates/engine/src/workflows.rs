//! Workflows: the thin machine layer under a skill-driven procedure (issue
//! #46, ADR 0021).
//!
//! The procedure itself — implement, review, fix, propose the merge — is a
//! markdown document the bot reads, shipped beside the template
//! (`crates/engine/workflows/development.md`, [`DEVELOPMENT_SKILL`]). What lives
//! here is the only part an LLM cannot be trusted to remember across a restart:
//!
//! - **the stage** a task is in,
//! - **how many times each loop edge was crossed** (a fix round never resets),
//! - **the acceptance criteria frozen at the start**, written once.
//!
//! Two pieces:
//!
//! - **the templates** ([`WorkflowTemplate`]): data, not a compiler — a stage
//!   list, an entry, a terminal stage, the loop edges with their documented
//!   limit, the contracts and the transitions the engine takes itself. The
//!   default, `development`, is the shipped `development.yaml`, seeded into a
//!   bot's home and read from there like any other template (issue #420, ADR
//!   0071); the engine keeps no second copy of it.
//! - **the ledger** ([`WorkflowStore`], `workflows.json` under the profile's
//!   store root, beside `bot-turns.json` and `commitments.json`): one file, one
//!   lock, one atomic write, so an engine that stops mid-run comes back with
//!   the same stage and the same counts.
//!
//! Writes are validated here rather than in the caller: a stage the workflow
//! does not declare, a move out of a finished run, a move onto the stage it is
//! already in, a rewritten acceptance criterion, a crossing of a capped loop
//! edge past its limit (ADR 0023), and a loop count going down are all refused
//! by name. Reading is free.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
pub use zeron_proto::workflow::WorkflowRun;
use zeron_proto::workflow::{
    ChildOutcome, ChildStatus, JoinRule, MERGE_RECEIPT, PublishAvailability, PublishDeclaration,
    PublishRetry, PublishStep, PublicationStep, Verdict, WorkflowArtifact, WorkflowChild,
    WorkflowChildOutcomeRow, WorkflowFanOut, WorkflowPublication, WorkflowScore, WorkflowStep,
    WorkflowThread, WorkflowVerdict,
};

use crate::EngineError;
use crate::seeded::{self, Recorded, SeedDecision};

/// How many stage transitions one run's history keeps (the audit trail a
/// sidepane shows; older ones fall off the front).
const KEEP_STEPS: usize = 100;

/// Finished runs kept in the ledger. An unfinished one is never pruned: it is
/// the position a restart has to find.
const KEEP_FINISHED: usize = 500;

/// Verdicts one run keeps. A verdict is spent by the move it allowed, so older
/// ones are the audit trail rather than state anything reads.
const KEEP_VERDICTS: usize = 100;

/// Forge writes one run keeps (issue #292). Publication happens once per stage
/// visit -- `review-fix x3` posts three reviews -- so this is a cap on the
/// trace, not on the state a move reads.
const KEEP_PUBLICATIONS: usize = 100;

/// Scored criteria one verdict keeps, and findings one child outcome keeps
/// (issue #144). A rubric has a handful of criteria; the cap is so a
/// pathological report cannot grow the ledger without bound.
const KEEP_SCORES: usize = 32;
const KEEP_FINDINGS: usize = 32;

/// How much one scored criterion's note, and one finding, may hold.
const SCORE_NOTE_LIMIT: usize = 1_000;
const FINDING_LIMIT: usize = 1_000;

/// Deliverables one run keeps. A run that loops a handful of times has a
/// handful; the cap is so a pathological ledger cannot grow without bound.
const KEEP_ARTIFACTS: usize = 50;

/// Durable wait rows one run keeps (issue #845): open rows always stay, closed
/// ones are trimmed oldest first past this trace bound.
const KEEP_WAITS: usize = 50;
/// How many waits may be open at once on one run: a small cap on concurrent
/// subjects so a run cannot park on unbounded facts.
pub const MAX_OPEN_WAITS: usize = 4;

/// How many times a run may take the same undeclared dynamic move between two
/// stages before the ledger refuses another crossing (issue #1206). Declared
/// loops carry their own template caps; a dynamic pair has no declared limit,
/// so this is the guard that keeps arbitrary hops from becoming an unbounded
/// loop. It matches the bundled skill's three-round review-fix cap.
const MAX_DYNAMIC_HOPS: u32 = 3;

/// Fan-outs one run keeps, and children one fan-out may have (issue #89). A
/// stage fans out a handful of independent children, not a swarm of hundreds:
/// each one is a chat the engine builds and pays for.
const KEEP_FANOUTS: usize = 20;
/// The most children one fan-out may name: the ledger's own bound, so a fan-out
/// cannot outgrow what a join and a stage's evidence were designed for. It is
/// deliberately separate from the bot thread limits (issue #406, #453): a
/// fan-out child is a chat the engine builds for a stage, not a thread the bot
/// started, so the bot's open-thread cap does not count it — this bounds a
/// stage's children, and a refusal names it rather than the literal it used to
/// repeat.
pub const FANOUT_CHILDREN: usize = 8;

/// How much of one child's handover the ledger accepts: the evidence is the
/// file, and the row is the reference to it.
const CHILD_BYTES: usize = 64 * 1024;

/// How much of one deliverable the ledger accepts. It is a handover note, not
/// a transcript: the evidence lives in the file, and the next context reads it
/// from there.
const ARTIFACT_BYTES: usize = 64 * 1024;

/// A stage's contract, a counted loop edge and the template itself are
/// `zeron_proto` data (issue #145): a bot's own YAML and the bundled
/// `development` are the same type, so the ledger validates one shape.
pub use zeron_proto::workflow::{
    MergeMode, StageContract, TransitionOn, WaitKind, WaitStatus, WaitSubject, WhenComparison,
    WorkflowAttention, WorkflowLoop, WorkflowLoopExhaust, WorkflowPath, WorkflowTemplate,
    WorkflowTransition, WorkflowWait, WorkflowWhen,
};

/// The shipped `development` procedure, as data: the bot reads it with the
/// `workflow_skill` tool, and the engine seeds it beside the template in a bot's
/// home (issue #420, ADR 0072). It is the asset the engine ships, not a copy.
pub const DEVELOPMENT_SKILL: &str = include_str!("../workflows/development.md");

/// The shipped `development` template: the one copy of the default method's
/// stages, edges, contracts and transitions (issue #420, ADR 0072). It is
/// parsed, never written out as Rust data, so the file a bot is seeded with and
/// the file the engine falls back to are the same text.
pub const DEVELOPMENT_YAML: &str = include_str!("../workflows/development.yaml");

/// The folder under a bot's home where its own templates live (issue #145):
/// `<bot home>/workflows/<id>.yaml`, with the procedure markdown beside it.
pub const WORKFLOWS_DIR: &str = "workflows";

/// The workflow a caller gets when it names none.
pub const DEFAULT_WORKFLOW: &str = "development";

/// The marker a seeded file carries: the checksum of the engine copy it was
/// written from (issue #420). It is what lets `workflow_templates` say a bot's
/// `development.yaml` — or, since issue #578, its `development.md` — came from
/// an older engine, rather than silently differing from the copy that would
/// answer without it.
pub const SEED_MARKER: &str = "# zeron-seed: ";

/// The record that a home's `workflows/` was seeded once (issue #420). It is
/// what makes a deleted file stay deleted (issue #80): the seed ran at birth,
/// and what is there afterwards is the person's.
const SEED_RECORD: &str = ".seeded";

/// The checksum of the shipped `development.yaml`: what a seeded copy records,
/// so a later release can report that the engine's own copy has moved.
pub fn development_checksum() -> &'static str {
    static CHECKSUM: OnceLock<String> = OnceLock::new();
    CHECKSUM.get_or_init(|| {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(DEVELOPMENT_YAML.as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

/// The checksum of the shipped `development.md` (issue #578): the procedure is
/// data too, so a seeded copy records the text it came from rather than being
/// silently authoritative after the engine's prose moved.
pub fn development_skill_checksum() -> &'static str {
    static CHECKSUM: OnceLock<String> = OnceLock::new();
    CHECKSUM.get_or_init(|| {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(DEVELOPMENT_SKILL.as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

/// The shipped `development` procedure body, without its YAML frontmatter: what
/// `workflow_skill` hands a bot and what a template entry keeps as `skill`.
/// The frontmatter carries the template's `title` and `description`; the body
/// is the markdown from its heading onward.
pub fn development_skill_body() -> &'static str {
    static BODY: OnceLock<&'static str> = OnceLock::new();
    *BODY.get_or_init(|| {
        parse_procedure(DEVELOPMENT_SKILL)
            .unwrap_or_else(|error| panic!("the shipped development.md does not load: {error}"))
            .1
    })
}

/// The bundled `development` workflow: the default offered to a caller with no
/// bot home (the app, a bare assembly), and the copy a bot whose own file is
/// missing or does not load is answered from (issue #420, ADR 0072).
///
/// It is the shipped `development.yaml` plus the frontmatter of the shipped
/// `development.md`, parsed — the engine keeps no second copy of the stage
/// list or its title and description. A parse failure here is the engine's own
/// broken build, so it panics rather than carrying something half-known; the
/// shipped pair is covered by a test.
pub fn development_template() -> WorkflowTemplate {
    static TEMPLATE: OnceLock<WorkflowTemplate> = OnceLock::new();
    TEMPLATE
        .get_or_init(|| {
            let (frontmatter, _) = parse_procedure(DEVELOPMENT_SKILL).unwrap_or_else(|error| {
                panic!("the shipped development.md does not load: {error}")
            });
            let raw = parse_raw_template(DEVELOPMENT_YAML).unwrap_or_else(|error| {
                panic!("the shipped development.yaml does not load: {error}")
            });
            build_template(raw, DEFAULT_WORKFLOW, frontmatter.as_ref()).unwrap_or_else(|error| {
                panic!("the shipped development.yaml does not load: {error}")
            })
        })
        .clone()
}

/// What [`seed_development`] did, so a caller can say it rather than guess: the
/// files written or auto-updated this time, the ones left in place (with why),
/// and whether an earlier seed had already recorded this home (issue #849).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SeedOutcome {
    /// The files written into `<home>/workflows/` or auto-updated in place.
    pub written: Vec<String>,
    /// Everything left in place (kept current, locally modified, or person-owned).
    pub kept: Vec<String>,
    /// Whether this home's `workflows/` had already been seeded (the `.seeded`
    /// record was there), so a missing file stays missing (issue #80).
    pub recorded: bool,
    /// Kept files whose body already matches the shipped body.
    pub up_to_date: Vec<String>,
    /// Kept seeded files that diverged from what was seeded (never overwritten).
    pub locally_modified: Vec<String>,
    /// Locally modified files whose shipped version also moved.
    pub update_available: Vec<String>,
    /// Kept files with no seed marker: the person's own files.
    pub person_owned: Vec<String>,
}

impl SeedOutcome {
    /// Whether this call wrote anything or has a local edit to surface.
    pub fn is_empty(&self) -> bool {
        self.written.is_empty() && self.locally_modified.is_empty()
    }
}

/// Seed the engine's `development` pair into `<home>/workflows/` (issues #420,
/// #849), using the shared three-way content-hash rule:
///
/// - **create only what is absent**: a file that is there — a person's edit, a
///   bot's rewrite, a copy from another engine — is never blindly overwritten;
/// - **an unmodified seeded copy auto-updates** when the shipped copy moves:
///   its body and marker are rewritten in place;
/// - **a locally modified seeded copy is never overwritten** and is reported as
///   locally modified / update available;
/// - **a file with no marker is the person's** and is never touched;
/// - **the `.seeded` record keeps a deleted file deleted** (issue #80): a file
///   that is absent on an already-seeded home stays absent. The engine's own
///   copy still answers for a home with no file, and `workflow_templates` says
///   which copy did;
/// - **a home that predates the file is seeded too** (issue #444): the record is
///   absent on a home made before #421, so missing files are written there;
/// - **never fail a caller**: a seed that cannot be written is a warning, and the
///   engine's copy still makes `start_task` with no workflow work.
///
/// It is safe to call on every path: `BotStore::ensure_home`, the boot walk
/// [`seed_development_for_bots`], and `Sessions::seed_development` before a turn.
pub fn seed_development(home: &Path) -> Result<SeedOutcome, EngineError> {
    let dir = home.join(WORKFLOWS_DIR);
    std::fs::create_dir_all(&dir)?;
    let record = dir.join(SEED_RECORD);
    let mut outcome = SeedOutcome::default();
    outcome.recorded = record.exists();
    for (name, shipped, body) in [
        (
            format!("{DEFAULT_WORKFLOW}.yaml"),
            DEVELOPMENT_YAML,
            seeded_template_text(),
        ),
        (
            format!("{DEFAULT_WORKFLOW}.md"),
            DEVELOPMENT_SKILL,
            seeded_skill_text(),
        ),
    ] {
        let path = dir.join(&name);
        let current = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(EngineError::Io(error)),
        };
        let Some(current) = current else {
            if outcome.recorded {
                // A deleted file stays deleted (issue #80).
                continue;
            }
            std::fs::write(&path, body)?;
            outcome.written.push(name);
            continue;
        };
        let recorded = parse_seed_marker(&current);
        let current_body = strip_seed_prefix(&current);
        let classified = seeded::classify(recorded, &current_body, shipped);
        match classified.decision {
            SeedDecision::PersonOwned => {
                outcome.kept.push(name.clone());
                outcome.person_owned.push(name);
            }
            SeedDecision::Current => {
                if classified.legacy {
                    // An identical legacy-marked copy gets a hashed marker so a
                    // later update can tell it apart from an edit.
                    std::fs::write(&path, body)?;
                    outcome.written.push(name);
                } else {
                    outcome.kept.push(name.clone());
                    outcome.up_to_date.push(name);
                }
            }
            SeedDecision::AutoUpdate => {
                std::fs::write(&path, body)?;
                outcome.written.push(name);
            }
            SeedDecision::LocallyModified => {
                outcome.kept.push(name.clone());
                outcome.locally_modified.push(name.clone());
                if classified.update_available {
                    outcome.update_available.push(name);
                }
            }
        }
    }
    if !outcome.recorded {
        std::fs::write(&record, format!("{DEFAULT_WORKFLOW}\n"))?;
    }
    Ok(outcome)
}

/// The engine's `development` pair for the homes this device holds, including
/// ones made before the pair existed (issue #444).
///
/// [`seed_development`] is called where a home is *made* (a bot create, a subbot
/// create, the settings-bot seed) and by any home-file write, which goes through
/// `BotStore::ensure_home`. A home that is only *read* — which is most of a bot's
/// life — reaches none of those, so a home from before #421 could wait forever
/// for a seed it never meets. This walks the bot rows and the subbot rows the
/// caller reads and seeds each home — the whole profile, once, at boot (ADR
/// 0072 §2). It is the route that needs no write at all; a bot turn has its own,
/// `Sessions::seed_development`.
///
/// The per-turn path does not go through here: `Sessions::seed_development`
/// knows the one home its run stands in and calls [`seed_development`] on it
/// directly, because a run's identity is a single folder, not a row list. This
/// walk is for a caller that knows many homes at once.
///
/// [`seed_development`]'s `.seeded` record keeps it a no-op for a home that
/// already has the pair — or whose files were deleted — so one call per launch is
/// all a caller needs.
///
/// It never creates a home (ADR 0072 §2: the seed is not what makes one) and
/// never fails: a home that cannot be written is logged and skipped, so one bad
/// folder does not stop the rest. Returns the homes it wrote.
///
/// The worker is a row on a configured bot and its home is its parent's, so it is
/// skipped — `store.home("<bot>:worker")` is not a folder this store makes.
pub fn seed_development_for_bots(
    store: &crate::bots::BotStore,
    bots: &[zeron_proto::Bot],
    subbots: &[zeron_proto::Subbot],
) -> Vec<PathBuf> {
    let mut written = Vec::new();
    let mut seed = |home: PathBuf| {
        if !home.is_dir() {
            return;
        }
        match seed_development(&home) {
            Ok(outcome) if !outcome.is_empty() => {
                if !outcome.written.is_empty() {
                    tracing::info!(home = %home.display(), files = ?outcome.written, "workflows: seeded `development` into an existing home");
                }
                if !outcome.locally_modified.is_empty() {
                    tracing::warn!(
                        home = %home.display(),
                        files = ?outcome.locally_modified,
                        update_available = ?outcome.update_available,
                        "workflows: kept locally modified `development` files; update available"
                    );
                }
                written.push(home);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(home = %home.display(), %error, "workflows: could not seed `development`")
            }
        }
    };
    for bot in bots {
        seed(store.home(&bot.id));
    }
    // A subbot has a bot-shaped home of its own; the worker's is its parent
    // bot's, already walked above — and its id (`<bot>:worker`) is not a folder
    // this store has.
    for subbot in subbots.iter().filter(|subbot| !subbot.is_worker()) {
        seed(store.home(&subbot.id));
    }
    written
}

/// The shipped YAML as a bot's home file: the seed marker (and a line saying
/// what the file is), then the asset's own text. The marker is a YAML comment,
/// so the file is still the template; it is what a later release reads to say
/// the copy has moved.
pub fn seeded_template_text() -> String {
    format!(
        "{SEED_MARKER}{}\n\
         # Seeded by Crosspond from its own `development` workflow (issue #420).\n\
         # Edit this file freely: while it is unchanged the engine updates it with\n\
         # its own copy; an edit is kept as it is. Delete it to be answered by the\n\
         # engine's copy again.\n\
         \n{}",
        development_checksum(),
        DEVELOPMENT_YAML
    )
}

/// The shipped procedure as a bot's home file: the seed marker, then the
/// asset's own text. The marker is a Markdown heading-safe comment line at the
/// top, and [`strip_seed_marker`] removes it before the procedure is lent to a
/// bot, so the file records where it came from without changing what is read.
pub fn seeded_skill_text() -> String {
    format!(
        "{SEED_MARKER}{}\n{}",
        development_skill_checksum(),
        DEVELOPMENT_SKILL
    )
}

/// The procedure text without the seed marker a seeded file carries. A file a
/// person wrote has no marker and is returned exactly as it is.
fn strip_seed_marker(text: &str) -> &str {
    match text.strip_prefix(SEED_MARKER) {
        Some(rest) => rest.split_once('\n').map(|(_, body)| body).unwrap_or(""),
        None => text,
    }
}

/// The metadata a procedure's YAML frontmatter may declare. `title` and
/// `description` are the same two fields a template's YAML used to carry; the
/// file's stem stays the id.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct RawFrontmatter {
    title: Option<String>,
    description: Option<String>,
}

/// Split a leading YAML frontmatter block (`---` ... `---`) from a markdown
/// procedure. A document with no closed leading block has no frontmatter and is
/// returned whole.
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let Some(first_end) = text.find('\n') else {
        return (None, text);
    };
    if text[..first_end].trim_end_matches('\r') != "---" {
        return (None, text);
    }
    let rest = &text[first_end + 1..];
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\n', '\r']) == "---" {
            return (Some(&rest[..offset]), &rest[offset + line.len()..]);
        }
        offset += line.len();
    }
    (None, text)
}

/// The procedure's frontmatter and body. The seed marker sits before the
/// frontmatter in a seeded home, so it is stripped first; an older seeded file
/// with no frontmatter keeps its whole body, and the template's YAML fields
/// still answer as the fallback.
fn parse_procedure(text: &str) -> Result<(Option<RawFrontmatter>, &str), String> {
    let text = strip_seed_marker(text);
    let (frontmatter, body) = split_frontmatter(text);
    let frontmatter = match frontmatter {
        Some(front) if !front.trim().is_empty() => Some(
            serde_yaml_ng::from_str::<RawFrontmatter>(front).map_err(|error| {
                format!("its procedure frontmatter is not valid YAML ({error})")
            })?,
        ),
        _ => None,
    };
    Ok((frontmatter, body))
}

/// What a workflow file's seed marker records (issue #849): no marker, a
/// legacy marker with no hash, or a hashed marker.
fn parse_seed_marker(text: &str) -> Recorded {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(SEED_MARKER) {
            let hash = rest.trim();
            return if hash.is_empty() {
                Recorded::Unhashed
            } else {
                Recorded::Hashed(hash.to_string())
            };
        }
    }
    Recorded::Absent
}

/// The checksum a template file records, when an engine seeded it.
fn seed_marker(text: &str) -> Option<String> {
    match parse_seed_marker(text) {
        Recorded::Hashed(hash) => Some(hash),
        _ => None,
    }
}

/// The body a seed file says: the marker line and the seeded header comment
/// block are removed, so neither the marker nor this release's header wording
/// counts as a local edit (issue #849).
fn strip_seed_prefix(text: &str) -> String {
    let mut lines = text.split_inclusive('\n').peekable();
    if let Some(first) = lines.peek()
        && first.starts_with(SEED_MARKER)
    {
        lines.next();
    }
    if let Some(line) = lines.peek()
        && line.starts_with("# Seeded by Crosspond from its own")
    {
        while let Some(header) = lines.peek()
            && header.starts_with('#')
        {
            lines.next();
        }
        if let Some(blank) = lines.peek()
            && blank.trim().is_empty()
        {
            lines.next();
        }
    }
    let mut body = String::new();
    for line in lines {
        body.push_str(line);
    }
    body
}

/// The classification of one half (template or procedure) of a seeded workflow
/// pair against the engine's shipped copy (issue #849).
#[derive(Debug, Clone)]
pub struct SeededHalf {
    pub decision: SeedDecision,
    pub recorded_hash: Option<String>,
    pub local_hash: String,
    pub bundled_hash: String,
    pub legacy: bool,
    pub update_available: bool,
    /// The local body without the seed marker/header lines.
    pub body: String,
}

/// The hash of the shipped template+procedure pair, used in the update notice
/// key so a change to either half re-surfaces the notice (issue #849).
pub fn bundled_pair_hash() -> String {
    seeded::content_hash(&format!("{DEVELOPMENT_YAML}\0{DEVELOPMENT_SKILL}"))
}

fn pair_hash(template_body: &str, skill_body: &str) -> String {
    seeded::content_hash(&format!("{template_body}\0{skill_body}"))
}

/// One template a bot can choose from, with the procedure that goes with it
/// (issue #145): the machine data the ledger interprets, and the markdown the
/// bot reads. The two are kept apart because the ledger freezes the first and
/// only lends the second — a person may improve the prose mid-run.
#[derive(Debug, Clone)]
pub struct TemplateEntry {
    pub template: WorkflowTemplate,
    /// The procedure markdown, when the file beside the template exists.
    pub skill: Option<String>,
    /// The markdown's file name as it was named (`development.md`,
    /// `procedure.md`): what a refusal names when the file is missing.
    pub skill_file: Option<String>,
    /// Whether this is the engine's own copy rather than a file: recorded
    /// where the entry is made, so a bot's own `development.yaml` is not called
    /// bundled just because it took that id and the default procedure name. A
    /// home with no `development.yaml`, or one whose file does not load, is
    /// answered by the engine's copy — `bundled: true` is how a caller sees
    /// that (issue #420, ADR 0072).
    pub bundled: bool,
    /// The checksum of the engine copy a seeded template was written from, when
    /// the file carries the seed marker (issue #420). `None` for the engine's
    /// own entry and for a file the person or a bot wrote by hand.
    ///
    /// It says where the seed came from, not what the file says now: an edit is
    /// the person's and leaves the marker alone (`staleSeeded` is about the
    /// engine's own copy having moved, which is the only drift a reader cannot
    /// see by opening the file).
    pub seeded_from: Option<String>,
    /// The checksum the seeded procedure markdown records (issue #578). `None`
    /// for the engine's own entry and for a file the person or a bot wrote by
    /// hand, so a stale procedure is reported beside a stale template rather
    /// than one silently answering for the other.
    pub skill_seeded_from: Option<String>,
    /// The template file's body without its seed marker/header lines.
    pub template_body: String,
    /// The procedure file's body without its seed marker/header lines,
    /// including any frontmatter: what the seed hashes compare against.
    pub skill_body: String,
    /// The classified seed state of the template half, when this is the
    /// engine's `development` pair and the file carries a seed marker (issue
    /// #849). `None` for bundled entries, other templates and unmarked files.
    pub template_seed: Option<SeededHalf>,
    /// The classified seed state of the procedure half, when it was seeded.
    pub skill_seed: Option<SeededHalf>,
    /// Whether the person chose "Keep mine" for the current bundled/local pair
    /// (issue #849): the notice stays quiet until either side changes.
    pub kept: bool,
}

impl TemplateEntry {
    /// The template plus the procedure markdown: what `workflow_skill` answers
    /// with.
    pub fn skill_view(&self) -> serde_json::Value {
        let mut view = self.template.view();
        if let Some(object) = view.as_object_mut() {
            object.insert(
                "skill".into(),
                match &self.skill {
                    Some(skill) => serde_json::Value::String(skill.clone()),
                    None => serde_json::Value::Null,
                },
            );
            object.insert(
                "skillFile".into(),
                self.skill_file
                    .clone()
                    .map(serde_json::Value::String)
                    .unwrap_or(serde_json::Value::Null),
            );
        }
        view
    }
}

/// A file that is there and cannot be offered, with the reason it was refused
/// (issue #145). The engine never crashes on a bot's file and never walks a
/// template it could not read: the file is simply not offered, and a caller
/// asking for these templates by name is told what is wrong with it.
#[derive(Debug, Clone)]
pub struct RejectedTemplate {
    pub id: String,
    pub file: PathBuf,
    pub error: String,
}

/// The workflow templates one bot can choose from (issue #145): the seeded
/// `development` (or the engine's own copy of it, which answers when the home
/// has no usable file — issue #420), plus every `<bot home>/workflows/*.yaml`
/// that parses and declares a shape the machine can enforce. Reading it is
/// cheap (a directory read and a small parse), so it is built where it is used
/// rather than cached:
/// a bot writing its own template takes effect on the next call, with no
/// restart and no second store.
#[derive(Debug, Clone, Default)]
pub struct TemplateLibrary {
    entries: Vec<TemplateEntry>,
    rejected: Vec<RejectedTemplate>,
    /// Set by [`TemplateLibrary::for_bot`] when the bot's row has the
    /// `development` workflow turned off (issue #999): the entry and any
    /// rejected file under that id are absent, and a caller asking for it gets
    /// a refusal naming the setting rather than "no such workflow".
    development_disabled: bool,
}

/// The YAML one file declares (issue #145). The id is the file's stem; `skill`
/// names the markdown beside it, defaulting to `<id>.md`. Unknown keys are
/// refused rather than ignored: a misspelled `produces` would otherwise be a
/// contract that silently produces nothing.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct RawTemplate {
    title: Option<String>,
    /// One line saying when to use the workflow (issue #838). Optional for
    /// back-compatibility: an existing file without one falls back to `title`.
    description: Option<String>,
    entry: Option<String>,
    terminal: Option<String>,
    stages: Vec<String>,
    /// Who says done (issue #298): `confirm` waits for the person's verdict
    /// before the terminal stage, `auto` (the default) takes the reviewer's.
    /// Anything else is a load error rather than a silently changed run.
    merge_mode: Option<MergeMode>,
    /// How approved work is integrated (issue #1146): `github-pr` or local
    /// `local-ff`. Absent means `github-pr`, the existing path.
    integration: Option<zeron_proto::workflow::Integration>,
    loops: Vec<RawLoop>,
    /// The named routes a run may take (issue #419).
    paths: Vec<RawPath>,
    contracts: Vec<RawContract>,
    transitions: Vec<RawTransition>,
    skill: Option<String>,
}

/// One edge as the file spells it. Strict where the ledger's own type is not:
/// a misspelled key in a person's file is a contract that silently does
/// nothing, so an unknown one is a load error rather than a dropped field.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct RawLoop {
    edge: String,
    limit: Option<u32>,
    /// The fallback transition when the cap is reached (issue #653). Both the
    /// snake_case YAML spelling and the canonical camelCase one are accepted.
    #[serde(default, rename = "on_exhaust", alias = "onExhaust")]
    on_exhaust: Option<WorkflowLoopExhaust>,
}

/// One declared transition as the file spells it (issue #301), strict for the
/// same reason: a misspelled trigger in a person's template has to be a load
/// error, not a step the engine silently never takes.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct RawTransition {
    from: String,
    on: String,
    /// The declared outcome this transition routes (issue #419), on `on:
    /// outcome`.
    outcome: Option<String>,
    to: String,
    edge: Option<String>,
    /// The path modifier (issue #653): the declared path this edge is for.
    path: Option<String>,
    /// The small declarative condition over ledger facts (issue #653).
    when: Option<WorkflowWhen>,
}

/// One named path as the file spells it (issue #419): `name`, where it starts,
/// and the stages it may occupy. Closed vocabulary: a name and a stage list,
/// never a condition.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct RawPath {
    name: String,
    entry: String,
    stages: Vec<String>,
    /// Who says done on this path, overriding the template's `mergeMode` when
    /// set. Absent means the template's.
    merge_mode: Option<MergeMode>,
    /// How this path integrates approved work, overriding the template's
    /// `integration` when set. Absent means the template's.
    integration: Option<zeron_proto::workflow::Integration>,
}

/// One stage contract as the file spells it, for the same reason.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct RawContract {
    stage: String,
    /// The role that runs the stage (`implementer`, `reviewer`): data a bot's
    /// own template declares exactly as the bundled one does (issue #240).
    role: Option<String>,
    /// The role that decides a judged stage (default `reviewer`): a bot's
    /// template can route one stage, or every judged stage, to a dedicated
    /// decision role whose per-bot binding carries its subbot and model.
    #[serde(default, alias = "decision_role")]
    decision_role: Option<String>,
    produces: Vec<String>,
    judged: bool,
    fanout: bool,
    /// The named outcomes this stage's judgment may name (issue #419).
    #[serde(default)]
    outcomes: Vec<String>,
    /// The forge steps the engine takes when this stage is left (issue #292),
    /// spelled as the ledger names them (`publish-pr`, `post-review`). A step
    /// this engine does not know is a load error rather than a stage that
    /// silently publishes nothing.
    #[serde(default)]
    publishes: Vec<RawPublish>,
}

/// One `publishes:` entry as a bot wrote it: the step's name, or the step with
/// what the gate does when the run has nowhere to publish to (issue #292).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawPublish {
    Name(String),
    Declared {
        step: String,
        #[serde(default, rename = "on_unavailable", alias = "onUnavailable")]
        on_unavailable: Option<String>,
    },
}

impl RawPublish {
    fn step(&self) -> &str {
        match self {
            RawPublish::Name(step) => step,
            RawPublish::Declared { step, .. } => step,
        }
    }

    fn on_unavailable(&self) -> Option<&str> {
        match self {
            RawPublish::Name(_) => None,
            RawPublish::Declared { on_unavailable, .. } => on_unavailable.as_deref(),
        }
    }
}

impl TemplateLibrary {
    /// The engine's templates alone: what a caller with no bot home (the app, a
    /// bare assembly) can choose from, and the fallback for a bot whose own
    /// `development.yaml` is missing or does not load (issue #420, ADR 0072).
    pub fn bundled() -> Self {
        Self {
            entries: vec![TemplateEntry {
                template: development_template(),
                skill: Some(development_skill_body().to_string()),
                skill_file: Some(format!("{DEFAULT_WORKFLOW}.md")),
                bundled: true,
                seeded_from: None,
                skill_seeded_from: None,
                template_body: DEVELOPMENT_YAML.to_string(),
                skill_body: DEVELOPMENT_SKILL.to_string(),
                template_seed: None,
                skill_seed: None,
                kept: false,
            }],
            rejected: Vec::new(),
            development_disabled: false,
        }
    }

    /// The engine's fallback plus what `<home>/workflows/` declares. A bot's own
    /// file wins over the engine's copy with the same id — the bot's data, like
    /// its own skills — but only when it is offered: a file that does not parse
    /// leaves the engine's copy in place, so a typo can never take the default
    /// away. `view()` says which copy answered (`bundled`), and a seeded copy
    /// whose checksum has moved says so (`staleSeeded`).
    pub fn for_bot_home(home: &Path) -> Self {
        let mut library = Self::bundled();
        library.load_dir(&home.join(WORKFLOWS_DIR));
        library
    }

    /// What one bot offers: [`Self::for_bot_home`] minus `development` when the
    /// bot's own setting turns it off (issue #999). The home's files are left
    /// untouched, so turning it back on restores the seeded or edited copy; a
    /// bot's other workflows stay offered either way.
    pub fn for_bot(bot: &zeron_proto::Bot, home: &Path) -> Self {
        let mut library = Self::for_bot_home(home);
        if !bot.development_workflow {
            library.development_disabled = true;
            library
                .entries
                .retain(|entry| !entry.template.id.eq_ignore_ascii_case(DEFAULT_WORKFLOW));
            library
                .rejected
                .retain(|rejected| !rejected.id.eq_ignore_ascii_case(DEFAULT_WORKFLOW));
        }
        library
    }

    /// Every template offered: the engine's copy first, then the home's files
    /// (a home file that takes `development` replaces it in place).
    pub fn entries(&self) -> &[TemplateEntry] {
        &self.entries
    }

    /// The files that are there and could not be offered, with their reasons.
    pub fn rejected(&self) -> &[RejectedTemplate] {
        &self.rejected
    }

    /// One template by id, case-insensitively.
    pub fn get(&self, id: &str) -> Option<&TemplateEntry> {
        let id = id.trim();
        self.entries
            .iter()
            .find(|entry| entry.template.id.eq_ignore_ascii_case(id))
    }

    /// The ids on offer, for a refusal that names them.
    pub fn ids(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|entry| entry.template.id.as_str())
            .collect()
    }

    /// Whether a file was refused under this id (so a caller naming it is told
    /// what is wrong with it rather than "no such workflow").
    pub fn rejection(&self, id: &str) -> Option<&RejectedTemplate> {
        let id = id.trim();
        self.rejected
            .iter()
            .find(|rejected| rejected.id.eq_ignore_ascii_case(id))
    }

    /// The refusal a caller naming `id` gets: the file's own reason when it is
    /// there but unusable, and the list of what else this bot offers otherwise.
    pub fn unknown(&self, id: &str) -> String {
        let id = id.trim();
        if self.development_disabled && id.eq_ignore_ascii_case(DEFAULT_WORKFLOW) {
            return format!(
                "workflow `{DEFAULT_WORKFLOW}` is disabled for this bot: turn on \"Development workflow\" \
                 in the bot's settings to offer it again"
            );
        }
        if let Some(rejected) = self.rejection(id) {
            return format!(
                "workflow `{id}` is not offered: {} does not load — {}",
                rejected.file.display(),
                rejected.error
            );
        }
        let offered = self.ids();
        format!(
            "no such workflow `{id}`: this bot offers {} (`{WORKFLOWS_DIR}/*.yaml` in its home, \
             plus the engine's own copy of `development`)",
            if offered.is_empty() {
                "none".to_string()
            } else {
                offered.join(", ")
            }
        )
    }

    /// The list a caller choosing a template reads: what each one offers, what
    /// it hands over, and which files could not be offered.
    pub fn view(&self) -> serde_json::Value {
        let bundled_hash = bundled_pair_hash();
        serde_json::json!({
            "templates": self.entries.iter().map(|entry| {
                let mut view = entry.template.view();
                if let Some(object) = view.as_object_mut() {
                    object.insert("skillFile".into(), entry.skill_file.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null));
                    object.insert("hasSkill".into(), entry.skill.is_some().into());
                    object.insert("bundled".into(), entry.bundled.into());
                    // Where the seeded copy came from (issue #420, #578).
                    object.insert("seededFrom".into(), entry.seeded_from.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null));
                    object.insert("skillSeededFrom".into(), entry.skill_seeded_from.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null));
                    let halves: Vec<&SeededHalf> = [entry.template_seed.as_ref(), entry.skill_seed.as_ref()]
                        .into_iter()
                        .flatten()
                        .collect();
                    let locally_modified = halves
                        .iter()
                        .any(|half| half.decision == SeedDecision::LocallyModified);
                    let auto_update = halves
                        .iter()
                        .any(|half| half.decision == SeedDecision::AutoUpdate);
                    let update_available = halves.iter().any(|half| half.update_available);
                    // Issue #849: split the old conflated `staleSeeded` into
                    // the two facts. `staleSeeded` now only says a seeded file
                    // is unmodified and the engine's copy moved (auto-updatable);
                    // a locally edited file is `locallyModified` instead, and
                    // says whether the bundled copy also moved.
                    object.insert("staleSeeded".into(), auto_update.into());
                    object.insert("updateAvailable".into(), update_available.into());
                    object.insert("locallyModified".into(), locally_modified.into());
                    let local_hash = pair_hash(&entry.template_body, &entry.skill_body);
                    object.insert("bundledHash".into(), serde_json::Value::String(bundled_hash.clone()));
                    object.insert("localHash".into(), serde_json::Value::String(local_hash));
                    object.insert("kept".into(), entry.kept.into());
                }
                view
            }).collect::<Vec<serde_json::Value>>(),
            "rejected": self.rejected.iter().map(|rejected| serde_json::json!({
                "id": rejected.id,
                "file": rejected.file.display().to_string(),
                "error": rejected.error,
            })).collect::<Vec<serde_json::Value>>(),
        })
    }

    fn load_dir(&mut self, dir: &Path) {
        let Ok(children) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<PathBuf> = children
            .filter_map(Result::ok)
            .map(|child| child.path())
            .filter(|path| path.is_file())
            .filter(|path| {
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        extension.eq_ignore_ascii_case("yaml")
                            || extension.eq_ignore_ascii_case("yml")
                    })
            })
            .collect();
        files.sort();
        for file in files {
            let Some(id) = file
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::trim)
                .filter(|stem| !stem.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            match load_template_file(&file, &id) {
                Ok(entry) => {
                    self.entries
                        .retain(|known| !known.template.id.eq_ignore_ascii_case(&id));
                    self.rejected
                        .retain(|rejected| !rejected.id.eq_ignore_ascii_case(&id));
                    self.entries.push(entry);
                }
                Err(error) => {
                    tracing::warn!(file = %file.display(), %error, "a workflow template was refused");
                    self.rejected.push(RejectedTemplate { id, file, error });
                }
            }
        }
        let kept = read_seed_kept(dir);
        let bundled_hash = bundled_pair_hash();
        for entry in &mut self.entries {
            if entry.bundled {
                continue;
            }
            let local_hash = pair_hash(&entry.template_body, &entry.skill_body);
            entry.kept = kept
                .get(&entry.template.id)
                .is_some_and(|stamp| stamp.bundled_hash == bundled_hash && stamp.local_hash == local_hash);
        }
    }
}

/// The file recording a person's "Keep mine" answer for a seeded workflow pair,
/// keyed by template id and stamped with the bundled/local hashes it answered
/// (issue #849). A changed hash makes the notice resurface.
const SEED_KEPT_RECORD: &str = ".seed-kept";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct SeedKeptStamp {
    bundled_hash: String,
    local_hash: String,
}

fn read_seed_kept(dir: &Path) -> BTreeMap<String, SeedKeptStamp> {
    let text = std::fs::read_to_string(dir.join(SEED_KEPT_RECORD)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_seed_kept(
    dir: &Path,
    map: &BTreeMap<String, SeedKeptStamp>,
) -> Result<(), EngineError> {
    let path = dir.join(SEED_KEPT_RECORD);
    if map.is_empty() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    let text = serde_json::to_string_pretty(map)
        .map_err(|error| EngineError::Other(format!("seed keep record: {error}")))?;
    std::fs::write(path, text)?;
    Ok(())
}

/// One line of a seed update diff, shaped like the tool diffs the app already
/// draws (issue #849).
#[derive(Debug, Clone, Serialize)]
pub struct SeedDiffLine {
    pub kind: String,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
}

/// What applying the bundled copy would change in one seeded file.
#[derive(Debug, Clone, Serialize)]
pub struct SeedDiff {
    pub added: usize,
    pub removed: usize,
    pub more: usize,
    pub lines: Vec<SeedDiffLine>,
}

/// One seeded file with an update to review.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowUpdateFile {
    pub name: String,
    pub kind: String,
    pub locally_modified: bool,
    pub update_available: bool,
    pub local_hash: String,
    pub bundled_hash: String,
    pub diff: SeedDiff,
}

/// One locally modified seeded workflow pair in a bot home (issue #849).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowUpdate {
    pub bot_id: String,
    pub bot_name: String,
    pub template_id: String,
    pub title: String,
    pub bundled_hash: String,
    pub local_hash: String,
    pub locally_modified: bool,
    pub update_available: bool,
    pub kept: bool,
    pub files: Vec<WorkflowUpdateFile>,
}

const DIFF_LINE_CAP: usize = 400;

fn seed_diff(old: &str, new: &str) -> SeedDiff {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old, new);
    let mut lines = Vec::new();
    let (mut added, mut removed) = (0, 0);
    let mut more = 0;
    for group in diff.grouped_ops(3) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let (o, n) = (first.old_range().start, first.new_range().start);
        let (ol, nl) = (
            last.old_range().end - o,
            last.new_range().end - n,
        );
        let header = SeedDiffLine {
            kind: "hunk".into(),
            old: None,
            new: None,
            text: format!("@@ -{},{ol} +{},{nl} @@", o + 1, n + 1),
        };
        if lines.len() < DIFF_LINE_CAP {
            lines.push(header);
        } else {
            more += 1;
        }
        for op in &group {
            for change in diff.iter_changes(op) {
                let text = change
                    .value()
                    .trim_end_matches(['\n', '\r'])
                    .to_string();
                let (kind, old, new) = match change.tag() {
                    ChangeTag::Equal => (
                        " ",
                        change.old_index().map(|i| i + 1),
                        change.new_index().map(|i| i + 1),
                    ),
                    ChangeTag::Delete => {
                        removed += 1;
                        ("-", change.old_index().map(|i| i + 1), None)
                    }
                    ChangeTag::Insert => {
                        added += 1;
                        ("+", None, change.new_index().map(|i| i + 1))
                    }
                };
                let line = SeedDiffLine {
                    kind: kind.into(),
                    old,
                    new,
                    text,
                };
                if lines.len() < DIFF_LINE_CAP {
                    lines.push(line);
                } else {
                    more += 1;
                }
            }
        }
    }
    SeedDiff {
        added,
        removed,
        more,
        lines,
    }
}

/// List the locally modified seeded `development` pair in one bot home
/// (issue #849). Unmodified stale files are the seed walk's to auto-update and
/// are not reported here as local edits; a deleted file is skipped.
pub fn list_updates(home: &Path, bot_id: &str, bot_name: &str) -> Vec<WorkflowUpdate> {
    let dir = home.join(WORKFLOWS_DIR);
    let mut yaml_body = String::new();
    let mut skill_body = String::new();
    let mut files = Vec::new();
    let mut any_locally_modified = false;
    let mut any_update_available = false;
    let pair = [
        (
            format!("{DEFAULT_WORKFLOW}.yaml"),
            "template",
            DEVELOPMENT_YAML,
            seeded_template_text(),
            true,
        ),
        (
            format!("{DEFAULT_WORKFLOW}.md"),
            "skill",
            DEVELOPMENT_SKILL,
            seeded_skill_text(),
            false,
        ),
    ];
    for (name, kind, shipped, _seeded, is_template) in pair {
        let path = dir.join(&name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let body = strip_seed_prefix(&text);
        if is_template {
            yaml_body = body.clone();
        } else {
            skill_body = body.clone();
        }
        let recorded = parse_seed_marker(&text);
        if recorded == Recorded::Absent {
            continue;
        }
        let classified = seeded::classify(recorded, &body, shipped);
        match classified.decision {
            SeedDecision::Current | SeedDecision::PersonOwned => continue,
            SeedDecision::AutoUpdate | SeedDecision::LocallyModified => {}
        }
        let locally_modified = classified.decision == SeedDecision::LocallyModified;
        any_locally_modified |= locally_modified;
        any_update_available |= classified.update_available;
        files.push(WorkflowUpdateFile {
            name,
            kind: kind.to_string(),
            locally_modified,
            update_available: classified.update_available,
            local_hash: classified.local_hash,
            bundled_hash: classified.bundled_hash,
            diff: seed_diff(&body, shipped),
        });
    }
    if !any_locally_modified {
        return Vec::new();
    }
    let bundled_hash = bundled_pair_hash();
    let local_hash = pair_hash(&yaml_body, &skill_body);
    let kept = read_seed_kept(&dir)
        .get(DEFAULT_WORKFLOW)
        .is_some_and(|stamp| stamp.bundled_hash == bundled_hash && stamp.local_hash == local_hash);
    vec![WorkflowUpdate {
        bot_id: bot_id.to_string(),
        bot_name: bot_name.to_string(),
        template_id: DEFAULT_WORKFLOW.to_string(),
        title: development_template().title,
        bundled_hash,
        local_hash,
        locally_modified: true,
        update_available: any_update_available,
        kept,
        files,
    }]
}

/// Explicitly overwrite the locally modified seeded files of `template_id`
/// with the engine's bundled pair (issue #849). Only files that exist and
/// carry a seed marker are rewritten: a deleted file stays deleted, and an
/// unmarked person file is never touched.
pub fn update_seeded_workflow(
    home: &Path,
    template_id: &str,
) -> Result<Vec<String>, EngineError> {
    if !template_id.trim().eq_ignore_ascii_case(DEFAULT_WORKFLOW) {
        return Err(EngineError::Other(format!(
            "no bundled workflow `{template_id}` to update"
        )));
    }
    let dir = home.join(WORKFLOWS_DIR);
    let mut updated = Vec::new();
    for (name, shipped, seeded) in [
        (
            format!("{DEFAULT_WORKFLOW}.yaml"),
            DEVELOPMENT_YAML,
            seeded_template_text(),
        ),
        (
            format!("{DEFAULT_WORKFLOW}.md"),
            DEVELOPMENT_SKILL,
            seeded_skill_text(),
        ),
    ] {
        let path = dir.join(&name);
        let Ok(current) = std::fs::read_to_string(&path) else {
            continue;
        };
        if parse_seed_marker(&current) == Recorded::Absent {
            continue;
        }
        let body = strip_seed_prefix(&current);
        let classified = seeded::classify(parse_seed_marker(&current), &body, shipped);
        if classified.decision == SeedDecision::Current && !classified.legacy && current == seeded {
            continue;
        }
        std::fs::write(&path, &seeded)?;
        updated.push(name);
    }
    let mut kept = read_seed_kept(&dir);
    if kept.remove(DEFAULT_WORKFLOW).is_some() {
        write_seed_kept(&dir, &kept)?;
    }
    Ok(updated)
}

/// Record "Keep mine" for the current bundled/local hashes (issue #849): the
/// local file is left as it is, and the notice stays away until either side
/// changes.
pub fn keep_seeded_workflow(home: &Path, template_id: &str) -> Result<(), EngineError> {
    if !template_id.trim().eq_ignore_ascii_case(DEFAULT_WORKFLOW) {
        return Err(EngineError::Other(format!(
            "no bundled workflow `{template_id}`"
        )));
    }
    let dir = home.join(WORKFLOWS_DIR);
    let yaml = std::fs::read_to_string(dir.join(format!("{DEFAULT_WORKFLOW}.yaml")))
        .map(|text| strip_seed_prefix(&text))
        .unwrap_or_default();
    let skill = std::fs::read_to_string(dir.join(format!("{DEFAULT_WORKFLOW}.md")))
        .map(|text| strip_seed_prefix(&text))
        .unwrap_or_default();
    let mut kept = read_seed_kept(&dir);
    kept.insert(
        DEFAULT_WORKFLOW.to_string(),
        SeedKeptStamp {
            bundled_hash: bundled_pair_hash(),
            local_hash: pair_hash(&yaml, &skill),
        },
    );
    write_seed_kept(&dir, &kept)
}

/// One file as a template, validated (issue #145): parseable, an id from its
/// name, an entry and a terminal stage that exist, edges whose two halves are
/// stages, and contracts on stages that exist. The procedure is a sibling
/// document whose YAML frontmatter may carry `title` and `description` (falling
/// back to an old template's own fields), and a seeded file records the engine
/// checksum it came from (issue #420).
fn load_template_file(file: &Path, id: &str) -> Result<TemplateEntry, String> {
    let text =
        std::fs::read_to_string(file).map_err(|error| format!("it could not be read ({error})"))?;
    let raw = parse_raw_template(&text)?;
    let declared_skill = declared_skill(&raw);
    // The procedure is a sibling document: `skill:` names it, `<id>.md` is the
    // default. A path would let a template read anything, so only a file name
    // is accepted.
    let skill_file = declared_skill.unwrap_or_else(|| format!("{id}.md"));
    if skill_file.contains('/') || skill_file.contains('\\') || skill_file.starts_with('.') {
        return Err(format!(
            "`skill: {skill_file}` has to be a file name beside the template, not a path"
        ));
    }
    let skill_text = std::fs::read_to_string(file.with_file_name(&skill_file)).ok();
    let skill_seeded_from = skill_text.as_deref().and_then(seed_marker);
    let (frontmatter, skill) = match skill_text.as_deref() {
        Some(procedure) => {
            let (frontmatter, body) = parse_procedure(procedure)?;
            (frontmatter, Some(body.to_string()))
        }
        None => (None, None),
    };
    let template = build_template(raw, id, frontmatter.as_ref())?;
    let template_body = strip_seed_prefix(&text);
    let skill_body = skill_text
        .as_deref()
        .map(strip_seed_prefix)
        .unwrap_or_default();
    let is_development = id.eq_ignore_ascii_case(DEFAULT_WORKFLOW);
    let template_seed = is_development
        .then(|| classify_half(&text, DEVELOPMENT_YAML))
        .flatten();
    let skill_seed = is_development
        .then(|| {
            skill_text
                .as_deref()
                .and_then(|text| classify_half(text, DEVELOPMENT_SKILL))
        })
        .flatten();
    Ok(TemplateEntry {
        template,
        skill,
        skill_file: Some(skill_file),
        bundled: false,
        seeded_from: seed_marker(&text),
        skill_seeded_from,
        template_body,
        skill_body,
        template_seed,
        skill_seed,
        kept: false,
    })
}

/// Classify one seeded workflow file against its shipped body; `None` when the
/// file has no seed marker (it is the person's own file).
fn classify_half(text: &str, shipped: &str) -> Option<SeededHalf> {
    let recorded = parse_seed_marker(text);
    if recorded == Recorded::Absent {
        return None;
    }
    let body = strip_seed_prefix(text);
    let classified = seeded::classify(recorded, &body, shipped);
    Some(SeededHalf {
        decision: classified.decision,
        recorded_hash: classified.recorded,
        local_hash: classified.local_hash,
        bundled_hash: classified.bundled_hash,
        legacy: classified.legacy,
        update_available: classified.update_available,
        body,
    })
}

fn parse_raw_template(text: &str) -> Result<RawTemplate, String> {
    serde_yaml_ng::from_str(text)
        .map_err(|error| format!("it is not valid workflow YAML ({error})"))
}

fn declared_skill(raw: &RawTemplate) -> Option<String> {
    raw.skill
        .as_deref()
        .map(str::trim)
        .filter(|skill| !skill.is_empty())
        .map(str::to_string)
}

/// The template one YAML document declares (issue #145, #420), plus the
/// procedure file it names. Tests use this YAML-only entry point; a file on disk
/// goes through [`load_template_file`], which also reads its procedure's
/// frontmatter.
#[cfg(test)]
fn parse_template(text: &str, id: &str) -> Result<(WorkflowTemplate, Option<String>), String> {
    let raw = parse_raw_template(text)?;
    let declared_skill = declared_skill(&raw);
    let template = build_template(raw, id, None)?;
    Ok((template, declared_skill))
}

/// Build one template from its parsed YAML and, when its procedure has a
/// frontmatter block, that metadata: frontmatter wins over the old YAML
/// `title`/`description`, which in turn win over the defaults (title is the id,
/// description is the title).
fn build_template(
    raw: RawTemplate,
    id: &str,
    frontmatter: Option<&RawFrontmatter>,
) -> Result<WorkflowTemplate, String> {
    let title = frontmatter
        .and_then(|frontmatter| frontmatter.title.as_deref())
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .or_else(|| {
            raw.title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
        })
        .unwrap_or(id)
        .to_string();
    let description = frontmatter
        .and_then(|frontmatter| frontmatter.description.as_deref())
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .or_else(|| {
            raw.description
                .as_deref()
                .map(str::trim)
                .filter(|description| !description.is_empty())
        })
        .map(str::to_string)
        .unwrap_or_else(|| title.clone());
    let template = WorkflowTemplate {
        id: id.to_string(),
        title,
        description,
        entry: raw.entry.as_deref().unwrap_or_default().trim().to_string(),
        terminal: raw
            .terminal
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string(),
        stages: raw
            .stages
            .iter()
            .map(|stage| stage.trim().to_string())
            .collect(),
        merge_mode: raw.merge_mode.unwrap_or_default(),
        integration: raw.integration.unwrap_or_default(),
        loops: raw
            .loops
            .into_iter()
            .map(|looped| WorkflowLoop {
                edge: looped.edge.trim().to_string(),
                limit: looped.limit,
                on_exhaust: looped.on_exhaust.map(|exhaust| WorkflowLoopExhaust {
                    edge: exhaust.edge.trim().to_string(),
                }),
            })
            .collect(),
        contracts: {
            let mut contracts: Vec<StageContract> = Vec::with_capacity(raw.contracts.len());
            for contract in raw.contracts {
                // A step this engine does not take, or a policy it does not
                // know, is a load error rather than a stage that silently
                // publishes nothing (issue #292).
                let mut publishes: Vec<PublishDeclaration> = Vec::new();
                for written in &contract.publishes {
                    let step = written.step();
                    // Issue #844: merge execution moved from an engine
                    // `publishes` step to the agent's `merge` stage. A file
                    // still declaring `merge-pr` is refused at load with the
                    // migration named, never silently left as a no-op.
                    if step.trim().eq_ignore_ascii_case("merge-pr") {
                        return Err(format!(
                            "`publishes: merge-pr` on stage `{}` is no longer an engine step: \
                             merging moved to the agent's `merge` stage — declare a `merge` \
                             stage whose contract produces `{MERGE_RECEIPT}`, route the approved \
                             gate into it, and let the agent merge with its forge CLI and record \
                             the verified receipt with `workflow_merge`",
                            contract.stage.trim()
                        ));
                    }
                    let named = PublishStep::named(step).ok_or_else(|| {
                        format!(
                            "`publishes: {step}` on stage `{}` is not a step this engine takes: \
                             it publishes {}",
                            contract.stage.trim(),
                            PublishStep::all()
                                .iter()
                                .map(|step| step.as_str())
                                .collect::<Vec<&str>>()
                                .join(", ")
                        )
                    })?;
                    // Omitting the policy means `skip` (ADR 0061): a run with
                    // no checkout is a legitimate run, so the template's
                    // silence is not the engine's strictness.
                    let on_unavailable = match written.on_unavailable() {
                        None => PublishAvailability::Skip,
                        Some(policy) => PublishAvailability::named(policy).ok_or_else(|| {
                            format!(
                                "`on_unavailable: {policy}` on stage `{}` is not a policy this \
                                 engine keeps: it keeps {}",
                                contract.stage.trim(),
                                PublishAvailability::all()
                                    .iter()
                                    .map(|policy| policy.as_str())
                                    .collect::<Vec<&str>>()
                                    .join(", ")
                            )
                        })?,
                    };
                    publishes.push(PublishDeclaration {
                        step: named,
                        on_unavailable,
                    });
                }
                contracts.push(StageContract {
                    stage: contract.stage.trim().to_string(),
                    role: contract
                        .role
                        .as_deref()
                        .map(str::trim)
                        .filter(|role| !role.is_empty())
                        .map(str::to_string),
                    decision_role: contract
                        .decision_role
                        .as_deref()
                        .map(str::trim)
                        .filter(|role| !role.is_empty())
                        .map(str::to_string),
                    produces: contract
                        .produces
                        .iter()
                        .map(|name| name.trim().to_string())
                        .collect(),
                    judged: contract.judged,
                    fanout: contract.fanout,
                    outcomes: contract
                        .outcomes
                        .iter()
                        .map(|outcome| outcome.trim().to_string())
                        .collect(),
                    publishes,
                });
            }
            contracts
        },
        paths: raw
            .paths
            .into_iter()
            .map(|path| WorkflowPath {
                name: path.name.trim().to_string(),
                entry: path.entry.trim().to_string(),
                stages: path
                    .stages
                    .iter()
                    .map(|stage| stage.trim().to_string())
                    .collect(),
                merge_mode: path.merge_mode,
                integration: path.integration,
            })
            .collect(),
        transitions: raw
            .transitions
            .into_iter()
            .enumerate()
            .map(|(index, step)| {
                let on = TransitionOn::parse(&step.on).ok_or_else(|| {
                    format!(
                        "`{id}` declares transition {} with `on: {}`: use `deliverables` (the \
                         stage's deliverables are in), `advance` or `loopBack` (the verdict), or \
                         `outcome` with an `outcome:` name the stage declares",
                        index + 1,
                        step.on.trim()
                    )
                })?;
                Ok(WorkflowTransition {
                    from: step.from.trim().to_string(),
                    on,
                    outcome: step
                        .outcome
                        .as_deref()
                        .map(str::trim)
                        .filter(|outcome| !outcome.is_empty())
                        .map(str::to_string),
                    to: step.to.trim().to_string(),
                    edge: step
                        .edge
                        .as_deref()
                        .map(str::trim)
                        .filter(|edge| !edge.is_empty())
                        .map(str::to_string),
                    path: step.path.as_deref().map(str::trim).map(str::to_string),
                    when: step.when,
                })
            })
            .collect::<Result<Vec<WorkflowTransition>, String>>()?,
    };
    validate_template(&template)?;
    Ok(template)
}

/// The structural checks a template has to pass to be offered (issue #145):
/// parseable shape only — no graph analysis, no reachability, no opinion about
/// whether the procedure makes sense. The machine refuses a template it could
/// not walk, because a run frozen from one would be a run a write cannot place.
fn validate_template(template: &WorkflowTemplate) -> Result<(), String> {
    let id = template.id.trim();
    if id.is_empty() {
        return Err("a template needs an id: the file's own name is one".into());
    }
    if template.stages.is_empty() {
        return Err(format!(
            "`{id}` declares no stages: a workflow needs at least an entry and a terminal stage"
        ));
    }
    for (index, stage) in template.stages.iter().enumerate() {
        if stage.is_empty() {
            return Err(format!("`{id}` declares an empty stage name"));
        }
        if template.stages[index + 1..]
            .iter()
            .any(|other| other.eq_ignore_ascii_case(stage))
        {
            return Err(format!("`{id}` declares stage `{stage}` twice"));
        }
    }
    if template.entry.is_empty() {
        return Err(format!(
            "`{id}` declares no `entry` stage: where a run starts"
        ));
    }
    if !template.knows(&template.entry) {
        return Err(format!(
            "`{id}` names `{}` as its entry stage and does not declare it: its stages are {}",
            template.entry,
            template.stages.join(", ")
        ));
    }
    if template.terminal.is_empty() {
        return Err(format!(
            "`{id}` declares no `terminal` stage: the stage that ends a run"
        ));
    }
    if !template.knows(&template.terminal) {
        return Err(format!(
            "`{id}` names `{}` as its terminal stage and does not declare it: its stages are {}",
            template.terminal,
            template.stages.join(", ")
        ));
    }
    for (index, looped) in template.loops.iter().enumerate() {
        if looped.edge.is_empty() {
            return Err(format!("`{id}` declares a loop edge with no name"));
        }
        if template.loops[..index]
            .iter()
            .any(|other| other.edge.eq_ignore_ascii_case(&looped.edge))
        {
            return Err(format!(
                "`{id}` declares edge `{}` twice: it is one key the run counts under",
                looped.edge
            ));
        }
        if let Some(limit) = looped.limit
            && limit == 0
        {
            return Err(format!(
                "`{id}` caps `{}` at 0, which forbids the edge: leave `limit` out when the \
                 crossing is not capped",
                looped.edge
            ));
        }
        if !edge_ends_named(template, &looped.edge) {
            return Err(format!(
                "`{id}` names edge `{}`, which is not two of its stages joined by a hyphen: its \
                 stages are {}",
                looped.edge,
                template.stages.join(", ")
            ));
        }
        if let Some(exhaust) = &looped.on_exhaust {
            let target = exhaust.edge.trim();
            if target.is_empty() {
                return Err(format!(
                    "`{id}` declares `on_exhaust` on edge `{}` with no destination: name the \
                     fallback transition's edge or its destination stage",
                    looped.edge
                ));
            }
            if looped.limit.is_none() {
                return Err(format!(
                    "`{id}` declares `on_exhaust: {target}` on edge `{}` without a `limit`: an \
                     uncapped edge never exhausts, so it cannot have an exhaustion fallback",
                    looped.edge
                ));
            }
            let by_edge: Vec<&WorkflowTransition> = template
                .transitions
                .iter()
                .filter(|step| {
                    step.edge
                        .as_deref()
                        .is_some_and(|edge| edge.eq_ignore_ascii_case(target))
                })
                .collect();
            let candidates: Vec<&WorkflowTransition> = if !by_edge.is_empty() {
                by_edge
            } else {
                template
                    .transitions
                    .iter()
                    .filter(|step| {
                        step.to
                            .eq_ignore_ascii_case(template.stage_name(target).unwrap_or(""))
                    })
                    .collect()
            };
            if candidates.is_empty() {
                return Err(format!(
                    "`{id}` names `{target}` on `{}.on_exhaust`, which is neither a declared \
                     transition edge nor a destination stage: its edges are {}",
                    looped.edge,
                    template.edges().join(", ")
                ));
            }
            let counter_origins: Vec<&str> = template
                .transitions
                .iter()
                .filter(|step| {
                    step.edge
                        .as_deref()
                        .is_some_and(|edge| edge.eq_ignore_ascii_case(&looped.edge))
                })
                .map(|step| step.from.as_str())
                .collect();
            if counter_origins.is_empty() {
                return Err(format!(
                    "`{id}` declares `on_exhaust: {target}` on edge `{}`, and no transition uses \
                     that edge: its edges are {}",
                    looped.edge,
                    template.edges().join(", ")
                ));
            }
            let fallback = candidates.iter().copied().find(|step| {
                counter_origins
                    .iter()
                    .any(|stage| stage.eq_ignore_ascii_case(step.from.trim()))
                    && !step
                        .edge
                        .as_deref()
                        .is_some_and(|edge| edge.eq_ignore_ascii_case(&looped.edge))
            });
            let Some(fallback) = fallback else {
                if let Some(same) = candidates.iter().copied().find(|step| {
                    step.edge
                        .as_deref()
                        .is_some_and(|edge| edge.eq_ignore_ascii_case(&looped.edge))
                }) {
                    return Err(format!(
                        "`{id}` names `{target}` on `{}.on_exhaust`, which is on the same counter \
                         `{}`: an exhaustion fallback must be a transition on a different counter \
                         (or none)",
                        looped.edge,
                        same.edge.as_deref().unwrap_or(target)
                    ));
                }
                return Err(format!(
                    "`{id}` names `{target}` on `{}.on_exhaust`, but no fallback transition \
                     leaves the same stage ({}): an exhaustion fallback has to leave the stage \
                     the loop is used from",
                    looped.edge,
                    counter_origins.join(", ")
                ));
            };
            let _ = fallback;
        }
    }
    // The named routes (issue #419): a path names a start and a stage set, and
    // both have to be stages the template declares. A path that names a stage
    // the template does not have is a load error, so a run started on it lands
    // nowhere rather than on a stage no contract describes.
    for (index, path) in template.paths.iter().enumerate() {
        if path.name.is_empty() {
            return Err(format!("`{id}` declares a path with no name"));
        }
        if template.paths[..index]
            .iter()
            .any(|other| other.name.eq_ignore_ascii_case(&path.name))
        {
            return Err(format!(
                "`{id}` declares path `{}` twice: a run starting on one has one route",
                path.name
            ));
        }
        if path.entry.is_empty() {
            return Err(format!(
                "`{id}` declares path `{}` with no `entry`: where a run on it starts",
                path.name
            ));
        }
        if !template.knows(&path.entry) {
            return Err(format!(
                "`{id}` starts path `{}` at `{}` and does not declare that stage: its stages \
                 are {}",
                path.name,
                path.entry,
                template.stages.join(", ")
            ));
        }
        if path.stages.is_empty() {
            return Err(format!(
                "`{id}` declares path `{}` with no stages: the set a run on it may occupy",
                path.name
            ));
        }
        if !template.path_includes(Some(&path.name), &path.entry) {
            return Err(format!(
                "`{id}` starts path `{}` at `{}` and leaves that stage out of the path: its \
                 stages are {}",
                path.name,
                path.entry,
                path.stages.join(", ")
            ));
        }
        for stage in &path.stages {
            if !template.knows(stage) {
                return Err(format!(
                    "`{id}` names `{stage}` in path `{}` and does not declare that stage: its \
                     stages are {}",
                    path.name,
                    template.stages.join(", ")
                ));
            }
        }
    }
    // Transitions the engine takes itself (issue #301): every one has to name
    // stages the template declares and an edge it counts, and a stage may
    // declare one transition per trigger — two would be a machine with two next
    // steps and no rule to pick one, which is a graph this layer does not walk.
    // The one trigger with more than one route is `outcome` (issue #419): it
    // routes *names*, and each name is its own transition.
    for (index, step) in template.transitions.iter().enumerate() {
        if !template.knows(&step.from) {
            return Err(format!(
                "`{id}` declares a transition from `{}` and does not declare that stage: its \
                 stages are {}",
                step.from,
                template.stages.join(", ")
            ));
        }
        if !template.knows(&step.to) {
            return Err(format!(
                "`{id}` declares a transition to `{}` and does not declare that stage: its \
                 stages are {}",
                step.to,
                template.stages.join(", ")
            ));
        }
        if let Some(path) = step.path.as_deref() {
            let path = path.trim();
            if path.is_empty() {
                return Err(format!(
                    "`{id}` declares an empty `path:` modifier on a transition out of `{}`: name \
                     a declared path",
                    step.from
                ));
            }
            let declared = template.path_names();
            if template.path(path).is_none() {
                return Err(format!(
                    "`{id}` declares a transition out of `{}` for path `{path}`, which is not a \
                     declared path: it declares {}",
                    step.from,
                    if declared.is_empty() {
                        "none".to_string()
                    } else {
                        declared.join(", ")
                    }
                ));
            }
            if !template.path_includes(Some(path), &step.from)
                || !template.path_includes(Some(path), &step.to)
            {
                return Err(format!(
                    "`{id}` declares a transition out of `{}` to `{}` for path `{path}`, whose \
                     stage set must contain both `from` and `to`: its stages are {}",
                    step.from,
                    step.to,
                    template
                        .path(path)
                        .map(|declared| declared.stages.join(", "))
                        .unwrap_or_default()
                ));
            }
        }
        if let Some(when) = &step.when {
            validate_when(
                template,
                when,
                id,
                &format!("transition out of `{}`", step.from),
            )?;
        }
        if step.on == TransitionOn::Deliverables && template.is_judged(&step.from) {
            return Err(format!(
                "`{id}` declares a `deliverables` transition out of `{}`, which is judged: a \
                 judged stage's evidence opens its review, and the verdict is what moves it",
                step.from
            ));
        }
        // An `outcome` transition routes a declared name (issue #419): a name
        // the stage does not declare is a step nothing ever fires, and a name
        // on any other trigger means nothing at all.
        if step.on == TransitionOn::Outcome {
            let Some(outcome) = step.outcome.as_deref() else {
                return Err(format!(
                    "`{id}` declares an `outcome` transition out of `{}` with no `outcome:` \
                     name: the route names the declared outcome it takes",
                    step.from
                ));
            };
            if !template
                .outcomes(&step.from)
                .iter()
                .any(|declared| declared.eq_ignore_ascii_case(outcome))
            {
                let declared = template.outcomes(&step.from);
                return Err(if declared.is_empty() {
                    format!(
                        "`{id}` routes `outcome: {outcome}` out of `{}`, which declares no \
                         `outcomes`: name the words its judgment may use in its contract, or \
                         route `advance`/`loopBack`",
                        step.from
                    )
                } else {
                    format!(
                        "`{id}` routes `outcome: {outcome}` out of `{}`, which does not declare \
                         it: its outcomes are {}",
                        step.from,
                        declared.join(", ")
                    )
                });
            }
        } else if step.outcome.is_some() {
            return Err(format!(
                "`{id}` declares `outcome:` on a `{}` transition out of `{}`: only `on: \
                 outcome` routes a named outcome",
                step.on.as_str(),
                step.from
            ));
        }
        let step_path = step
            .path
            .as_deref()
            .map(|path| path.trim().to_ascii_lowercase());
        let duplicate = template.transitions[..index].iter().any(|other| {
            other.on == step.on
                && other.from.eq_ignore_ascii_case(&step.from)
                && other.when == step.when
                && other
                    .path
                    .as_deref()
                    .map(|path| path.trim().to_ascii_lowercase())
                    == step_path
                && if step.on == TransitionOn::Outcome {
                    other
                        .outcome
                        .as_deref()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case(step.outcome.as_deref().unwrap_or("").trim())
                } else {
                    true
                }
        });
        if duplicate {
            let qualifier = match (&step.path, &step.when) {
                (Some(path), _) => format!(" for path `{path}`"),
                (None, Some(_)) => " with the same `when`".to_string(),
                (None, None) => String::new(),
            };
            if step.on == TransitionOn::Outcome {
                return Err(format!(
                    "`{id}` declares `outcome: {}` twice out of `{}`{qualifier}: a name has one \
                     next stage",
                    step.outcome.as_deref().unwrap_or(""),
                    step.from
                ));
            }
            return Err(format!(
                "`{id}` declares two `{}` transitions out of `{}`{qualifier}: a trigger has one \
                 next stage",
                step.on.as_str(),
                step.from
            ));
        }
        if let Some(edge) = step.edge.as_deref()
            && !template.knows_edge(edge)
        {
            return Err(format!(
                "`{id}` names `{edge}` on a transition out of `{}`, which is not an edge it \
                 counts: its edges are {}",
                step.from,
                template.edges().join(", ")
            ));
        }
    }
    // Every declared path is itself walkable: its entry can reach every stage
    // it names and every stage it names can reach the terminal stage using only
    // the transitions that are candidates on that path (path modifiers and the
    // path's own stage set included). A path that names a stage no edge on it
    // reaches — or a path that leaves the terminal stage out — would load as a
    // route with no walk, so it is refused by name here. Compatibility
    // templates that declare no transitions are walked by their bot, so they
    // keep the shape-only path check above.
    if !template.transitions.is_empty() {
        for path in &template.paths {
            let in_path = |stage: &str| {
                path.stages
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(stage.trim()))
            };
            let canonical = |stage: &str| {
                template
                    .stage_name(stage)
                    .unwrap_or(stage)
                    .trim()
                    .to_ascii_lowercase()
            };
            if !in_path(&template.terminal) {
                return Err(format!(
                    "`{id}` declares path `{}` without its terminal stage `{}`: a run on the path \
                     could not finish — add `{}` to its stages ({})",
                    path.name,
                    template.terminal,
                    template.terminal,
                    path.stages.join(", ")
                ));
            }
            let mut adjacency: Vec<(String, String)> = Vec::new();
            for step in &template.transitions {
                let candidate = template
                    .transition_candidates(
                        &step.from,
                        step.on,
                        Some(&path.name),
                        step.outcome.as_deref(),
                    )
                    .iter()
                    .any(|candidate| std::ptr::eq(*candidate, step));
                if !candidate || !in_path(&step.from) || !in_path(&step.to) {
                    continue;
                }
                adjacency.push((canonical(&step.from), canonical(&step.to)));
            }
            // An exhausted loop's declared fallback is a real edge on the path even
            // when a path modifier replaces the same trigger's normal transition:
            // the engine takes the fallback on exhaustion, so reachability includes
            // it where `on_exhaust` can select it.
            for looped in &template.loops {
                let Some(exhaust) = looped.on_exhaust.as_ref() else {
                    continue;
                };
                let origins: Vec<String> = template
                    .transitions
                    .iter()
                    .filter(|step| {
                        step.edge
                            .as_deref()
                            .is_some_and(|edge| edge.eq_ignore_ascii_case(&looped.edge))
                    })
                    .map(|step| step.from.clone())
                    .collect();
                for origin in origins {
                    if !in_path(&origin) {
                        continue;
                    }
                    let Some(fallback) = resolve_exhaust_fallback(
                        &template,
                        &looped.edge,
                        exhaust.edge.trim(),
                        &origin,
                    ) else {
                        continue;
                    };
                    if !in_path(&fallback.from) || !in_path(&fallback.to) {
                        continue;
                    }
                    if let Some(modifier) = fallback.path.as_deref()
                        && !modifier.trim().eq_ignore_ascii_case(path.name.trim())
                    {
                        continue;
                    }
                    adjacency.push((canonical(&fallback.from), canonical(&fallback.to)));
                }
            }
            let entry = canonical(&path.entry);
            let mut reachable: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            let mut queue = vec![entry.clone()];
            while let Some(stage) = queue.pop() {
                if !reachable.insert(stage.clone()) {
                    continue;
                }
                for (from, to) in &adjacency {
                    if *from == stage && !reachable.contains(to) {
                        queue.push(to.clone());
                    }
                }
            }
            for stage in &path.stages {
                let key = canonical(stage);
                if !reachable.contains(&key) {
                    return Err(format!(
                        "`{id}` declares stage `{stage}` in path `{}`, which is not reachable from \
                         the path's entry `{}` over the transitions eligible on that path",
                        path.name, path.entry
                    ));
                }
            }
            let terminal = canonical(&template.terminal);
            for stage in &path.stages {
                let start = canonical(stage);
                let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
                let mut queue = vec![start.clone()];
                let mut reaches = false;
                while let Some(current) = queue.pop() {
                    if current == terminal {
                        reaches = true;
                        break;
                    }
                    if !seen.insert(current.clone()) {
                        continue;
                    }
                    for (from, to) in &adjacency {
                        if *from == current && !seen.contains(to) {
                            queue.push(to.clone());
                        }
                    }
                }
                if !reaches {
                    return Err(format!(
                        "`{id}` declares stage `{stage}` in path `{}`, which cannot reach terminal \
                         stage `{}` over the transitions eligible on that path",
                        path.name, template.terminal
                    ));
                }
            }
        }
    }
    for (index, contract) in template.contracts.iter().enumerate() {
        if contract.stage.is_empty() && contract.produces.is_empty() {
            continue;
        }
        if !template.knows(&contract.stage) {
            return Err(format!(
                "`{id}` declares a contract for `{}` and does not declare that stage: its stages \
                 are {}",
                contract.stage,
                template.stages.join(", ")
            ));
        }
        if template.contracts[..index]
            .iter()
            .any(|other| other.stage.eq_ignore_ascii_case(&contract.stage))
        {
            return Err(format!(
                "`{id}` declares two contracts for `{}`: a stage hands over one set",
                contract.stage
            ));
        }
        for (position, name) in contract.produces.iter().enumerate() {
            if name.is_empty() {
                return Err(format!(
                    "`{id}` declares an unnamed deliverable on `{}`",
                    contract.stage
                ));
            }
            if contract.produces[..position]
                .iter()
                .any(|other| other.eq_ignore_ascii_case(name))
            {
                return Err(format!(
                    "`{id}` declares `{name}` twice on stage `{}`",
                    contract.stage
                ));
            }
        }
        // The named outcomes (issue #419): a name has to be a word, and each one
        // once — the same rule a deliverable's name follows. An unjudged stage
        // that declares outcomes is a contract nothing reads, so it is refused
        // here rather than left as a declaration no judgment ever names.
        for (position, outcome) in contract.outcomes.iter().enumerate() {
            if outcome.is_empty() {
                return Err(format!(
                    "`{id}` declares an unnamed outcome on `{}`",
                    contract.stage
                ));
            }
            if contract.outcomes[..position]
                .iter()
                .any(|other| other.eq_ignore_ascii_case(outcome))
            {
                return Err(format!(
                    "`{id}` declares outcome `{outcome}` twice on stage `{}`",
                    contract.stage
                ));
            }
        }
        if !contract.outcomes.is_empty() && !contract.judged {
            return Err(format!(
                "`{id}` declares `outcomes` on `{}`, which declares no judgment: an outcome is \
                 a named verdict, so the stage that lists them is judged",
                contract.stage
            ));
        }
        if let Some(role) = contract.decision_role.as_deref() {
            zeron_proto::RoleBinding::clean_role(role).map_err(|error| {
                format!("`{id}` declares `decisionRole: {role}` on `{}`: {error}", contract.stage)
            })?;
            if !contract.judged {
                return Err(format!(
                    "`{id}` declares `decisionRole: {role}` on `{}`, which declares no judgment: \
                     a decision role decides a judged stage, or it is a setting nothing reads",
                    contract.stage
                ));
            }
        }
        // `publish-issue` files the task, which is a thing a run has once
        // (issue #362). Any stage may be a run's start when the starter names it
        // directly (issue #1206), so `publish-issue` is allowed on any stage;
        // it runs only when a run actually starts there (`at_start`), never
        // when the run later leaves it.
        // A published step has to be one the run can take there (issue #292):
        // `post-review` writes the stage's verdict to the forge, so a stage
        // that declares no judgment has nothing to post and the run would
        // only find that out at the gate.
        if contract
            .publishes
            .iter()
            .any(|declared| declared.step == PublishStep::Review)
            && !contract.judged
        {
            return Err(format!(
                "`{id}` publishes `post-review` on `{}`, which declares no judgment: a review \
                 carries the verdict the stage is judged on — declare `judged: true` there, or \
                 publish nothing",
                contract.stage
            ));
        }
    }
    // Graph reachability (issue #653): a template that declares transitions is
    // a graph, so every declared stage has to be reachable from an entry (the
    // template's own entry, or any named path's entry — a template with routes
    // has one root per route) and every stage has to be able to reach the
    // terminal stage. Conditions, triggers, path modifiers and path stage sets
    // are ignored: this is reachability, never guard satisfiability.
    // Templates with no transitions remain the compatibility path the bot walks.
    if !template.transitions.is_empty() {
        let entry = template
            .stage_name(&template.entry)
            .unwrap_or(template.entry.as_str())
            .to_string();
        let terminal = template
            .stage_name(&template.terminal)
            .unwrap_or(template.terminal.as_str())
            .to_string();
        let mut roots: Vec<String> = vec![entry.clone()];
        for path in &template.paths {
            if let Some(stage) = template.stage_name(&path.entry)
                && !roots.iter().any(|root| root.eq_ignore_ascii_case(stage))
            {
                roots.push(stage.to_string());
            }
        }
        let mut reachable: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut queue: Vec<String> = roots
            .iter()
            .map(|stage| stage.to_ascii_lowercase())
            .collect();
        while let Some(stage) = queue.pop() {
            if !reachable.insert(stage.clone()) {
                continue;
            }
            for step in &template.transitions {
                if step.from.eq_ignore_ascii_case(&stage)
                    && let Some(to) = template.stage_name(&step.to)
                {
                    queue.push(to.to_ascii_lowercase());
                }
            }
        }
        for stage in &template.stages {
            if !reachable.contains(&stage.to_ascii_lowercase()) {
                return Err(format!(
                    "`{id}` declares stage `{stage}`, which is not reachable from an entry stage \
                     ({}) over its transitions: every stage has to be reachable from `entry` or \
                     a path's `entry`",
                    roots.join(", ")
                ));
            }
        }
        for stage in &template.stages {
            let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            let mut queue = vec![stage.to_ascii_lowercase()];
            let mut reaches = false;
            while let Some(current) = queue.pop() {
                if current.eq_ignore_ascii_case(&terminal) {
                    reaches = true;
                    break;
                }
                if !seen.insert(current.clone()) {
                    continue;
                }
                for step in &template.transitions {
                    if step.from.eq_ignore_ascii_case(&current)
                        && let Some(to) = template.stage_name(&step.to)
                    {
                        queue.push(to.to_ascii_lowercase());
                    }
                }
            }
            if !reaches {
                return Err(format!(
                    "`{id}` declares stage `{stage}`, which cannot reach terminal stage \
                     `{terminal}` over its transitions: every stage has to be able to reach the \
                     terminal stage"
                ));
            }
        }
    }
    // A declared outcome must have a route (issue #419): a word a judgment may
    // name with no transition to take it is a verdict the run would sit on. The
    // exception is `escalate` — the person's word — which is a durable wait
    // rather than a move, and is what a stage names when an outcome is not its
    // to decide.
    for contract in &template.contracts {
        if !contract.judged {
            continue;
        }
        for outcome in &contract.outcomes {
            let escalates = outcome.eq_ignore_ascii_case(Verdict::Escalate.as_str())
                || outcome.eq_ignore_ascii_case("escalate");
            let routed = template
                .transitions
                .iter()
                .any(|step| step.routes(&contract.stage, outcome));
            if !routed && !escalates {
                return Err(format!(
                    "`{id}` declares outcome `{outcome}` on `{}` and has no transition routing \
                     it: give it `on: outcome` with `outcome: {outcome}` and its `to`, or name \
                     `escalate` among the outcomes when that word is the person's to decide",
                    contract.stage
                ));
            }
        }
    }
    Ok(())
}

/// Validate a declarative `when` condition (issue #653): every path, loop edge,
/// stage and artifact name it mentions has to be one the template declares, so
/// a condition cannot silently test a fact that can never exist.
fn validate_when(
    template: &WorkflowTemplate,
    when: &WorkflowWhen,
    id: &str,
    context: &str,
) -> Result<(), String> {
    match when {
        WorkflowWhen::All(parts) | WorkflowWhen::Any(parts) => {
            for part in parts {
                validate_when(template, part, id, context)?;
            }
        }
        WorkflowWhen::Not(inner) => validate_when(template, inner, id, context)?,
        WorkflowWhen::PathEquals(path) | WorkflowWhen::PathNotEquals(path) => {
            if template.path(path).is_none() {
                let declared = template.path_names();
                return Err(format!(
                    "`{id}` declares a `when` condition on {context} naming path `{path}`, \
                     which it does not declare: its paths are {}",
                    if declared.is_empty() {
                        "none".to_string()
                    } else {
                        declared.join(", ")
                    }
                ));
            }
        }
        WorkflowWhen::Loop { edge, .. } | WorkflowWhen::LoopExhausted { edge, .. } => {
            if !template.knows_edge(edge) {
                return Err(format!(
                    "`{id}` declares a `when` condition on {context} naming loop edge `{edge}`, \
                     which it does not count: its edges are {}",
                    template.edges().join(", ")
                ));
            }
        }
        WorkflowWhen::Artifact { stage, name, .. } => {
            if name.trim().is_empty() {
                return Err(format!(
                    "`{id}` declares a `when` condition on {context} naming an empty artifact"
                ));
            }
            if let Some(stage) = stage {
                if !template.knows(stage) {
                    return Err(format!(
                        "`{id}` declares a `when` condition on {context} naming artifact `{name}` \
                         on stage `{stage}`, which it does not declare: its stages are {}",
                        template.stages.join(", ")
                    ));
                }
                if template.artifact_name(stage, name).is_none() {
                    let declared = template.produces(stage);
                    return Err(format!(
                        "`{id}` declares a `when` condition on {context} naming artifact `{name}` \
                         on stage `{stage}`, which declares {}",
                        if declared.is_empty() {
                            "no deliverables".to_string()
                        } else {
                            format!("only {}", declared.join(", "))
                        }
                    ));
                }
            } else if !template.contracts.iter().any(|contract| {
                contract
                    .produces
                    .iter()
                    .any(|produced| produced.eq_ignore_ascii_case(name.trim()))
            }) {
                return Err(format!(
                    "`{id}` declares a `when` condition on {context} naming artifact `{name}`, \
                     which no contract produces"
                ));
            }
        }
        WorkflowWhen::Visit { .. } | WorkflowWhen::Fanout { .. } => {}
    }
    Ok(())
}

/// Whether an edge's two halves name stages of the workflow (issue #145).
///
/// The halves are read the way a skill writes its path rather than as exact
/// stage names: `review-merge` is the `review` → `merge-proposal` step and
/// `merge-done` the step after it, spelled with the skill's short word for the
/// proposal. So a half may be a declared stage or the beginning of one — long
/// enough (`MIN_EDGE_HALF`) that a typo still names nothing: `review-nowhere`
/// is refused, `implement-reveiw` too. A stage name may itself contain a
/// hyphen, so every hyphen is a candidate split.
fn edge_ends_named(template: &WorkflowTemplate, edge: &str) -> bool {
    for (index, _) in edge.match_indices('-') {
        let (from, rest) = edge.split_at(index);
        let Some(to) = rest.get(1..) else { continue };
        if half_names_stage(template, from) && half_names_stage(template, to) {
            return true;
        }
    }
    false
}

/// The shortest half an edge may use: `merge` for `merge-proposal` is the
/// point of the rule, one letter is a typo.
const MIN_EDGE_HALF: usize = 3;

/// Whether `half` is a stage of the workflow, or the beginning of one.
fn half_names_stage(template: &WorkflowTemplate, half: &str) -> bool {
    let half = half.trim().to_ascii_lowercase();
    template.stages.iter().any(|stage| {
        let stage = stage.to_ascii_lowercase();
        stage == half || (half.len() >= MIN_EDGE_HALF && stage.starts_with(&half))
    })
}

/// The workflow a run's `workflow` id names, from the copy it froze at birth
/// (issue #145), with the bundled default for a row written before templates
/// were data.
pub fn template_of(run: &WorkflowRun) -> WorkflowTemplate {
    run.template.clone().unwrap_or_else(development_template)
}

/// The transition selection the engine takes for one stage exit (issue #653).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionSelection {
    /// No transition is declared for this stage and trigger at all: the
    /// compatibility path, where the run's bot walks the template.
    None,
    /// Exactly one eligible transition (possibly an exhausted loop's declared
    /// fallback).
    Take(ChosenTransition),
    /// Transitions were declared, but none could be taken or more than one was
    /// eligible. `for_person` says whose wait it is.
    Refused { reason: String, for_person: bool },
}

/// One selected transition and why it was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenTransition {
    pub step: WorkflowTransition,
    /// The loop counter whose cap was reached when a declared `on_exhaust`
    /// fallback was taken.
    pub exhausted_loop: Option<String>,
    /// A note for the history row, when exhaustion chose a fallback.
    pub note: Option<String>,
}

/// Select the transition out of the run's stage for `on` (issue #653): path
/// modifiers are preferred over unqualified fallbacks, declarative `when`
/// conditions are evaluated against the run's ledger facts, and an exhausted
/// loop takes its declared `on_exhaust` fallback. Ambiguity (more than one
/// eligible edge) is refused rather than resolved by declaration order.
pub fn select_transition(
    template: &WorkflowTemplate,
    run: &WorkflowRun,
    on: TransitionOn,
    outcome: Option<&str>,
) -> TransitionSelection {
    let from = run.stage.trim();
    let declared_for_trigger = template.transitions.iter().any(|step| {
        step.from.eq_ignore_ascii_case(from)
            && step.on == on
            && match (on, outcome) {
                (TransitionOn::Outcome, Some(name)) => step.routes(from, name),
                (TransitionOn::Outcome, None) => false,
                _ => true,
            }
    });
    if !declared_for_trigger {
        return TransitionSelection::None;
    }
    let candidates = template.transition_candidates(from, on, run.path.as_deref(), outcome);
    if candidates.is_empty() {
        return TransitionSelection::Refused {
            reason: format!(
                "stage `{from}` declares a `{}` transition, but none is a candidate on path `{}` \
                 (a path modifier or the path's stage set excludes every one): the run does not \
                 move",
                on.as_str(),
                run.path.as_deref().unwrap_or("")
            ),
            for_person: false,
        };
    }
    let described = |steps: &[&WorkflowTransition]| -> String {
        steps
            .iter()
            .map(|step| match step.edge.as_deref() {
                Some(edge) => format!("`{edge}` → `{}`", step.to),
                None => format!("→ `{}`", step.to),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut eligible = Vec::new();
    for step in &candidates {
        let holds = match &step.when {
            Some(when) => match when.evaluate(run, template) {
                Ok(holds) => holds,
                Err(reason) => {
                    return TransitionSelection::Refused {
                        reason: format!(
                            "the `when` condition on the transition out of `{from}` could not be \
                             evaluated: {reason}"
                        ),
                        for_person: false,
                    };
                }
            },
            None => true,
        };
        if holds {
            eligible.push(*step);
        }
    }
    match eligible.as_slice() {
        [] => TransitionSelection::Refused {
            reason: format!(
                "stage `{from}` has no eligible `{}` transition on path `{}`: candidates {} — \
                 their `when` conditions do not hold for this run's ledger facts",
                on.as_str(),
                run.path.as_deref().unwrap_or(""),
                described(&candidates)
            ),
            for_person: false,
        },
        [only] => take_or_exhaust(template, run, only),
        many => TransitionSelection::Refused {
            reason: format!(
                "stage `{from}` has more than one eligible `{}` transition on path `{}`: {} — \
                 make their `when` conditions mutually exclusive",
                on.as_str(),
                run.path.as_deref().unwrap_or(""),
                described(many)
            ),
            for_person: false,
        },
    }
}

/// Take the selected transition, or its declared `on_exhaust` fallback when its
/// loop counter is at its cap (issue #653).
fn take_or_exhaust(
    template: &WorkflowTemplate,
    run: &WorkflowRun,
    step: &WorkflowTransition,
) -> TransitionSelection {
    let Some(edge) = step.edge.as_deref() else {
        return TransitionSelection::Take(ChosenTransition {
            step: step.clone(),
            exhausted_loop: None,
            note: None,
        });
    };
    let Some(looped) = template
        .loops
        .iter()
        .find(|looped| looped.edge.eq_ignore_ascii_case(edge))
    else {
        return TransitionSelection::Take(ChosenTransition {
            step: step.clone(),
            exhausted_loop: None,
            note: None,
        });
    };
    let Some(limit) = looped.limit else {
        return TransitionSelection::Take(ChosenTransition {
            step: step.clone(),
            exhausted_loop: None,
            note: None,
        });
    };
    let count = run.loop_count(&looped.edge);
    if count < limit {
        return TransitionSelection::Take(ChosenTransition {
            step: step.clone(),
            exhausted_loop: None,
            note: None,
        });
    }
    let cap_refusal = format!(
        "`{}` may be crossed at most {limit} times and this run has crossed it {count}: the \
         loop is exhausted",
        looped.edge
    );
    let Some(exhaust) = looped.on_exhaust.as_ref() else {
        return TransitionSelection::Refused {
            reason: format!(
                "{cap_refusal} — read the procedure (`workflow_skill`) for what to do instead \
                 of another round (propose what is there, or stop and ask the person; another \
                 round is a new task, not a rewrite of this one)"
            ),
            for_person: true,
        };
    };
    let target = exhaust.edge.trim();
    let Some(fallback) = resolve_exhaust_fallback(template, &looped.edge, target, &run.stage)
    else {
        return TransitionSelection::Refused {
            reason: format!(
                "{cap_refusal} and its `on_exhaust: {target}` fallback is not a declared \
                 transition out of `{}`",
                run.stage
            ),
            for_person: true,
        };
    };
    let path_ok = match fallback.path.as_deref() {
        None => true,
        Some(modifier) => run
            .path
            .as_deref()
            .is_some_and(|path| path.trim().eq_ignore_ascii_case(modifier.trim())),
    };
    let stage_ok = fallback.from.eq_ignore_ascii_case(run.stage.trim())
        && template.path_includes(run.path.as_deref(), &fallback.to);
    let fallback_counter_ok = fallback
        .edge
        .as_deref()
        .filter(|other| !other.eq_ignore_ascii_case(&looped.edge))
        .and_then(|other| template.loop_limit(other).map(|limit| (other, limit)))
        .is_none_or(|(other, limit)| run.loop_count(other) < limit);
    let when_ok = match &fallback.when {
        Some(when) => when.evaluate(run, template).unwrap_or(false),
        None => true,
    };
    if !path_ok || !stage_ok || !fallback_counter_ok || !when_ok {
        return TransitionSelection::Refused {
            reason: format!(
                "{cap_refusal} ({} of {limit} crossings) and its `on_exhaust: {target}` \
                 fallback cannot be taken (path, stage, own counter or `when` condition not \
                 eligible): neither route is open, so the person decides",
                count
            ),
            for_person: true,
        };
    }
    let fallback_name = fallback
        .edge
        .as_deref()
        .unwrap_or(fallback.to.as_str())
        .to_string();
    TransitionSelection::Take(ChosenTransition {
        step: fallback.clone(),
        exhausted_loop: Some(looped.edge.clone()),
        note: Some(format!(
            "`{}` was exhausted at its limit of {limit} ({count} crossings): took fallback \
             `{fallback_name}` to `{}` instead of `{}`",
            looped.edge, fallback.to, edge
        )),
    })
}

/// Resolve an `on_exhaust` name from `stage` (issue #653): first as a declared
/// transition edge id leaving that stage, otherwise as a destination stage of a
/// transition leaving that stage (excluding the exhausted edge itself).
fn resolve_exhaust_fallback<'a>(
    template: &'a WorkflowTemplate,
    loop_edge: &str,
    target: &str,
    stage: &str,
) -> Option<&'a WorkflowTransition> {
    let by_edge: Vec<&WorkflowTransition> = template
        .transitions
        .iter()
        .filter(|step| {
            step.edge
                .as_deref()
                .is_some_and(|edge| edge.eq_ignore_ascii_case(target))
        })
        .collect();
    if !by_edge.is_empty() {
        return by_edge.into_iter().find(|step| {
            step.from.eq_ignore_ascii_case(stage)
                && !step
                    .edge
                    .as_deref()
                    .is_some_and(|edge| edge.eq_ignore_ascii_case(loop_edge))
        });
    }
    let to = template.stage_name(target)?;
    template.transitions.iter().find(|step| {
        step.from.eq_ignore_ascii_case(stage)
            && step.to.eq_ignore_ascii_case(to)
            && !step
                .edge
                .as_deref()
                .is_some_and(|edge| edge.eq_ignore_ascii_case(loop_edge))
    })
}

/// What a caller handing the engine a new run gives it: the task, the chat
/// walking it, the workflow and the criteria as stated.
#[derive(Debug, Clone, Default)]
pub struct NewRun {
    pub task_id: String,
    pub chat_id: Option<String>,
    /// The checkout the run works in (issue #297): what the starting turn
    /// carried, recorded on the run so its threads and a revived turn land
    /// there rather than in the chat row's folder. `None` keeps the old read
    /// of the chat row.
    pub cwd: Option<String>,
    pub workflow: String,
    /// The named route the run walks (issue #419): `feature`, `tiny`,
    /// `bug-fix`, `perf`, `why`, `refactoring`, `swarm-race`, `prototype`,
    /// `spec`, `eval`, `visual-parity`. The engine refuses
    /// a name the template does not declare, and starts the run at the path's
    /// entry with the path frozen
    /// beside the criteria. `None` is the template's own default route, which is
    /// what every run did before paths existed.
    pub path: Option<String>,
    /// The stage the starter names as the run's start node (issue #1206):
    /// `triage` is no longer required to pick a route. When omitted the path's
    /// entry (or the template's own entry) is used. A name the template does
    /// not declare is refused by name with nothing written.
    pub start: Option<String>,
    /// The template the caller resolved for this bot (`TemplateLibrary`), when
    /// it resolved one: it is frozen into the run as it stood at birth (issue
    /// #145). `None` takes the bundled `<workflow>`.
    pub template: Option<WorkflowTemplate>,
    pub criteria: Vec<String>,
    pub note: Option<String>,
}

/// What a caller declares a durable wait on a run with (issue #845). The
/// ledger fills the stage, visit and creation time itself, under its lock.
#[derive(Debug, Clone)]
pub struct NewWait {
    /// The row's id (`wait-…`), minted by the caller.
    pub id: String,
    pub kind: WaitKind,
    pub reason: String,
    pub subject: WaitSubject,
    pub expect: String,
    pub created_by: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    /// Set for an engine-managed `publishRetry` wait (issue #911).
    pub publish_retry: Option<PublishRetry>,
}

/// One child a fan-out builds: the chat the engine made for it, what it was
/// told, whether it was built read-only, and the checkout it runs in (issue #89,
/// #143). It runs the parent's configuration: a child no longer names a model
/// (issue #243).
#[derive(Debug, Clone)]
pub struct NewChildSlot {
    pub label: String,
    pub chat_id: String,
    pub read_only: bool,
    /// The checkout the child runs in: the caller's path if it named one, the
    /// work chat's otherwise. The engine honors it; making a worktree is the
    /// caller's own shell work.
    pub cwd: Option<String>,
    pub brief: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    runs: Vec<WorkflowRun>,
}

/// The durable ledger. Every successful write is on disk before the method
/// returns, and a failed write is an error rather than a silent success.
#[derive(Clone)]
pub struct WorkflowStore {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    /// Bumped on every successful write (issue #845): the wait supervisor
    /// wakes on the ledger change instead of polling it blindly.
    changed: tokio::sync::watch::Sender<u64>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WorkflowStore {
    /// Open the ledger under a profile's store root. A file that cannot be read
    /// costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("workflows.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "workflows couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        let (changed, _rx) = tokio::sync::watch::channel(0_u64);
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
                changed,
            }),
        }
    }

    /// The file the ledger is written to (a person's, or a later sidepane's,
    /// way in — the same truth the tools read).
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// A receiver that ticks whenever the ledger is written (issue #845).
    pub(crate) fn watch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.changed.subscribe()
    }

    /// Every run, oldest first.
    pub fn all(&self) -> Vec<WorkflowRun> {
        lock(&self.inner.state).runs.clone()
    }

    pub fn get(&self, id: &str) -> Option<WorkflowRun> {
        lock(&self.inner.state)
            .runs
            .iter()
            .find(|run| run.id == id)
            .cloned()
    }

    /// The run a task is in: its latest unfinished one, else its latest, so a
    /// finished task still answers "how did it go".
    pub fn of_task(&self, task_id: &str) -> Option<WorkflowRun> {
        self.latest(|run| run.task_id == task_id, true)
    }

    /// The run a chat is walking, by the same rule.
    pub fn of_chat(&self, chat_id: &str) -> Option<WorkflowRun> {
        self.latest(|run| run.chat_id.as_deref() == Some(chat_id), true)
    }

    /// The run `chat_id` belongs to, as the chat that walks it or as one of its
    /// threads (the reviewer's, issue #297): a thread of a run works where the
    /// run works, and a turn revived there asks the same question.
    pub fn for_thread(&self, chat_id: &str) -> Option<WorkflowRun> {
        self.latest(
            |run| {
                run.chat_id.as_deref() == Some(chat_id)
                    || run.threads.iter().any(|thread| thread.chat_id == chat_id)
            },
            true,
        )
    }

    fn latest(
        &self,
        matches: impl Fn(&WorkflowRun) -> bool,
        unfinished_first: bool,
    ) -> Option<WorkflowRun> {
        let runs = lock(&self.inner.state);
        let mut candidates: Vec<&WorkflowRun> =
            runs.runs.iter().filter(|run| matches(run)).collect();
        if unfinished_first {
            candidates.sort_by_key(|run| {
                (
                    template_of(run).is_finished(&run.stage),
                    std::cmp::Reverse(run.created_at),
                )
            });
        } else {
            candidates.sort_by_key(|run| std::cmp::Reverse(run.created_at));
        }
        candidates.first().map(|run| (*run).clone())
    }

    /// One run by id, a unique id prefix, or its task id — the same address the
    /// rest of the engine's ledgers take, so a caller that knows what a task is
    /// called can still find it.
    pub fn resolve(&self, named: &str) -> Result<WorkflowRun, String> {
        let named = named.trim();
        let runs = lock(&self.inner.state);
        if let Some(run) = runs.runs.iter().find(|run| run.id == named) {
            return Ok(run.clone());
        }
        let by_prefix: Vec<&WorkflowRun> = runs
            .runs
            .iter()
            .filter(|run| run.id.starts_with(named))
            .collect();
        match by_prefix.as_slice() {
            [only] => return Ok((*only).clone()),
            [] => {}
            many => {
                return Err(format!(
                    "`{named}` fits {} workflow runs: name one by its whole id",
                    many.len()
                ));
            }
        }
        let by_task: Vec<&WorkflowRun> = runs
            .runs
            .iter()
            .filter(|run| run.task_id == named || run.task_id.eq_ignore_ascii_case(named))
            .collect();
        match by_task.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(format!("no such workflow run: {named}")),
            many => {
                let ids: Vec<String> = many.iter().map(|run| run.id.clone()).collect();
                Err(format!(
                    "task `{named}` has {} runs ({}): name one by id",
                    many.len(),
                    ids.join(", ")
                ))
            }
        }
    }

    /// Every run of one chat, or every unfinished one, newest first: what a
    /// sidepane's "this task is in review" reads.
    pub fn list(&self, chat_id: Option<&str>, active_only: bool) -> Vec<WorkflowRun> {
        let runs = lock(&self.inner.state);
        let mut rows: Vec<WorkflowRun> = runs
            .runs
            .iter()
            .filter(|run| chat_id.is_none_or(|chat| run.chat_id.as_deref() == Some(chat)))
            .filter(|run| !active_only || !template_of(run).is_finished(&run.stage))
            .cloned()
            .collect();
        rows.sort_by_key(|run| std::cmp::Reverse(run.created_at));
        rows
    }

    pub fn open_all(&self) -> Vec<WorkflowRun> {
        self.list(None, true)
    }

    /// Write a new run down and put it at the workflow's entry stage. Refused
    /// when the task already has an unfinished run: one task is one position.
    ///
    /// The template the caller resolved (a bot's own YAML, or the bundled one)
    /// is **copied into the run** (issue #145): editing the file afterwards does
    /// not change a run in flight, because every later write validates against
    /// the copy this run froze.
    ///
    /// A run started on a named **path** (issue #419) begins where that path
    /// begins and freezes the name beside the criteria; a name the template does
    /// not declare is refused by name, with nothing written.
    pub fn start(&self, new: NewRun, now: DateTime<Utc>) -> Result<WorkflowRun, String> {
        let workflow = new.workflow.trim();
        let template = match new.template {
            Some(template) => template,
            None => {
                // No template resolved: the bundled default, or a refusal by
                // name. A bot's own templates are resolved by the caller (it is
                // the one that knows whose home to read).
                let bundled = development_template();
                if workflow.is_empty() || bundled.id.eq_ignore_ascii_case(workflow) {
                    bundled
                } else {
                    return Err(format!(
                        "no such workflow `{workflow}`: this engine bundles {}, and a bot's own \
                         templates are read from `{WORKFLOWS_DIR}/*.yaml` in its home",
                        bundled.id
                    ));
                }
            }
        };
        let task_id = new.task_id.trim();
        if task_id.is_empty() {
            return Err("a workflow run needs a task: which task it is walking".into());
        }
        let mut path = new
            .path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_string);
        if let Some(named) = path.as_deref() {
            let declared = template.path_names();
            let Some(canonical) = template.path_name(named) else {
                return Err(if declared.is_empty() {
                    format!(
                        "`{named}` is not a path of the {} workflow: it declares none, so a run \
                         walks its stages ({})",
                        template.id,
                        template.stages.join(", ")
                    )
                } else {
                    format!(
                        "`{named}` is not a path of the {} workflow: it declares {}",
                        template.id,
                        declared.join(", ")
                    )
                });
            };
            // Canonical spelling, so `Bug-Fix` and `bug-fix` are one frozen
            // name rather than two rows a later read cannot tell apart.
            path = Some(canonical.to_string());
        }
        let named_start = new
            .start
            .as_deref()
            .map(str::trim)
            .filter(|stage| !stage.is_empty());
        let entry = match named_start {
            Some(named) => template
                .stage_name(named)
                .ok_or_else(|| {
                    format!(
                        "`{named}` is not a stage of the {} workflow: use {}",
                        template.id,
                        template.stages.join(", ")
                    )
                })?
                .to_string(),
            None => template
                .entry_of(path.as_deref())
                .unwrap_or(&template.entry)
                .to_string(),
        };
        let criteria = clean_criteria(&new.criteria);
        let note = clean_note(new.note);
        let cwd = new
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
            .map(str::to_string);
        let chat_id = new.chat_id;
        self.update(move |state| {
            // One task is one position, and one chat is one position: the run a
            // read finds for a chat must be the run its agent was told about
            // (a named `task` cannot sneak a second one in behind it).
            if let Some(existing) = unfinished(state, |run| run.task_id == task_id) {
                return Err(format!(
                    "task `{task_id}` already has a run in `{}` ({}); advance or finish that one \
                     instead of starting a second",
                    existing.stage, existing.id
                ));
            }
            if let Some(chat) = chat_id.as_deref()
                && let Some(existing) =
                    unfinished(state, |run| run.chat_id.as_deref() == Some(chat))
            {
                return Err(format!(
                    "this chat already walks a run in `{}` ({}); advance or finish it before \
                     starting another",
                    existing.stage, existing.id
                ));
            }
            // The thread the entry stage runs in, recorded by role (ADR 0046
            // §7, issue #240): a run's chat is its implementer's, and the
            // reviewer's thread is recorded when the review is asked for.
            // When the entry stage is judged and its work role is also its
            // decision role (a direct start at `review`, for example), the
            // work chat must not be recorded as the reviewer: the ledger
            // refuses a judgment from the context that did the work. Leave the
            // decision thread to be created separately by `open_review`.
            let work_role = template.role_of(&entry).filter(|role| {
                !(template.is_judged(&entry)
                    && role.eq_ignore_ascii_case(template.decision_role_of(&entry)))
            });
            let threads: Vec<WorkflowThread> = match (&chat_id, work_role) {
                (Some(chat), Some(role)) => vec![WorkflowThread {
                    role: role.to_string(),
                    chat_id: chat.clone(),
                    subbot_id: None,
                    started_at: now,
                    sent_at: Some(now),
                    briefed_stage: Some(entry.clone()),
                    briefed_visit: Some(1),
                    nudged_stage: None,
                    nudged_visit: None,
                    brief_message_id: None,
                }],
                _ => Vec::new(),
            };
            let run = WorkflowRun {
                id: format!("workflow-{}", crate::new_id()),
                task_id: task_id.to_string(),
                chat_id,
                cwd,
                workflow: template.id.clone(),
                path: path.clone(),
                destination: None,
                template: Some(template.clone()),
                stage: entry.clone(),
                criteria_frozen_at: (!criteria.is_empty()).then_some(now),
                criteria,
                loops: Default::default(),
                history: vec![WorkflowStep {
                    from: None,
                    to: entry,
                    edge: None,
                    note,
                    verdict: None,
                    at: now,
                }],
                artifacts: Vec::new(),
                verdicts: Vec::new(),
                threads,
                fanouts: Vec::new(),
                // Nothing has been published yet: the forge steps run at the
                // gate of the stage that declares them (issue #292).
                publications: Vec::new(),
                attention: None,
                waits: Vec::new(),
                created_at: now,
                updated_at: now,
            };
            state.runs.push(run.clone());
            Ok(run)
        })
    }

    /// Freeze the acceptance criteria. Write-once: a run whose criteria are
    /// frozen refuses a second write by name, because the goal was agreed
    /// before the work started, not after it.
    pub fn freeze_criteria(
        &self,
        id: &str,
        criteria: &[String],
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let frozen = clean_criteria(criteria);
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if let Some(frozen_at) = run.criteria_frozen_at {
                return Err(format!(
                    "workflow run {id} froze its acceptance criteria at {}: they are read-only \
                     (a changed goal is a new task, not a rewrite of this one)",
                    frozen_at.to_rfc3339()
                ));
            }
            if frozen.is_empty() {
                return Err(
                    "frozen criteria need at least one item: what makes this task done, one per \
                     item"
                        .into(),
                );
            }
            run.criteria = frozen;
            run.criteria_frozen_at = Some(now);
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Name the checkout the run works in once the host has made it. Issues
    /// #297/#317: the run is written at `start_task` time, before the thread's
    /// worktree exists, so its `cwd` is the project's primary folder until the
    /// drain cuts the worktree. Stamping it here is what makes the reviewer,
    /// the fan-out children that name no checkout of their own and a revived
    /// turn read the checkout the work happened in, not the clone it came from.
    pub fn set_cwd(&self, id: &str, cwd: &str, now: DateTime<Utc>) -> Result<WorkflowRun, String> {
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if run.cwd.as_deref() == Some(cwd) {
                return Ok(run.clone());
            }
            run.cwd = Some(cwd.to_string());
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Select the named path an entry stage's outcome routes the run into
    /// (issue #810): a default run carries no path until `triage` names its
    /// subgraph, so the route's path-qualified transitions and merge mode take
    /// effect from here. An explicit path frozen at start is never overridden.
    pub fn set_path(&self, id: &str, path: &str, now: DateTime<Utc>) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let named = path.trim().to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if run.path.is_some() {
                return Ok(run.clone());
            }
            let template = template_of(run);
            let Some(canonical) = template.path_name(&named) else {
                return Err(format!(
                    "`{named}` is not a path of the {} workflow",
                    template.id
                ));
            };
            run.path = Some(canonical.to_string());
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Deposit the destination the parent work thread intends the current
    /// judged gate to move to (issue #1206). The reviewer never sees it: its
    /// brief carries only criteria and deliverables, and an `OK` verdict moves
    /// the run to this stage while `NG` sends the work back to the parent.
    /// Cleared when the run moves. Refused by name for a stage the template
    /// does not declare, an empty destination, or a finished run.
    pub fn deposit_destination(
        &self,
        id: &str,
        destination: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let named = destination.trim().to_string();
        if named.is_empty() {
            return Err("a deposited destination needs the stage to move to".into());
        }
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: it accepts no destination",
                    run.stage
                ));
            }
            let canonical = template.stage_name(&named).ok_or_else(|| {
                format!(
                    "`{named}` is not a stage of the {} workflow: use {}",
                    template.id,
                    template.stages.join(", ")
                )
            })?;
            if !template.is_judged(&run.stage) {
                return Err(format!(
                    "stage `{}` declares no judgment: there is no reviewer gate to hold a \
                     destination for — advance names the stage it moves to",
                    run.stage
                ));
            }
            if canonical.eq_ignore_ascii_case(&run.stage) {
                return Err(format!(
                    "`{canonical}` is the stage this run is already in: a deposited destination \
                     is where the reviewer's OK moves the run, so name a stage it can move to"
                ));
            }
            let has_parent = run.history.iter().rev().any(|step| {
                step.to.eq_ignore_ascii_case(&run.stage)
                    && step
                        .from
                        .as_deref()
                        .is_some_and(|from| !from.eq_ignore_ascii_case(&run.stage))
            });
            if !has_parent {
                return Err(format!(
                    "stage `{}` is where this run started: it has no parent work stage to return \
                     an NG to, so a deposited destination would have no rejection path — leave \
                     the verdict to the template's declared route, or advance to the stage you \
                     intend when it is judged",
                    run.stage
                ));
            }
            run.destination = Some(canonical.to_string());
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Record a stage's declared deliverable: the content is written to the
    /// run's own directory first (durable, run-scoped) and the row joins the
    /// ledger, so a restart — and the judging context, and the next stage —
    /// reads what was handed over rather than a summary of it.
    ///
    /// Refused by name for a name the stage's contract does not declare, and
    /// for a deliverable this stage already handed over: the artifact is the
    /// record of what crossed the boundary, not a scratchpad.
    pub fn record_artifact(
        &self,
        id: &str,
        name: &str,
        summary: Option<&str>,
        content: &str,
        author: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        if content.trim().is_empty() {
            return Err(format!(
                "`{}` needs its content: the deliverable is the thing the next stage and the \
                 judgment read, not a note about it",
                name.trim()
            ));
        }
        let content = bound_artifact(content);
        let summary = clean_note(summary.map(str::to_string)).unwrap_or_default();
        let name = name.trim().to_string();
        let id = id.to_string();
        let author = author.trim().to_string();
        let path = self.artifact_root();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: it hands nothing more over",
                    run.stage
                ));
            }
            let Some(canonical) = template.artifact_name(&run.stage, &name) else {
                let declared = template.produces(&run.stage);
                return Err(if declared.is_empty() {
                    format!(
                        "stage `{}` declares no deliverables: record one in a stage whose \
                         contract names it ({})",
                        run.stage,
                        template
                            .contracts
                            .iter()
                            .filter(|contract| !contract.produces.is_empty())
                            .map(|contract| contract.stage.as_str())
                            .collect::<Vec<&str>>()
                            .join(", ")
                    )
                } else {
                    format!(
                        "`{name}` is not a deliverable of stage `{}`: its contract declares {}",
                        run.stage,
                        declared.join(", ")
                    )
                });
            };
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            if canonical.eq_ignore_ascii_case(MERGE_RECEIPT) {
                return Err(format!(
                    "`{MERGE_RECEIPT}` is not recorded with `workflow_artifact`: the merge \
                     stage's receipt is the engine-verified record `workflow_merge` writes \
                     after the approval, repository URL and head checks hold"
                ));
            }
            if let Some(existing) = run.owed_artifact(&stage, canonical) {
                return Err(format!(
                    "stage `{stage}` already handed over `{canonical}` at {} ({}): one \
                     deliverable per stage and visit — a later round records its own",
                    existing.at.to_rfc3339(),
                    existing.file
                ));
            }
            let file = format!("{}/{stage}-v{visit}-{canonical}.md", run.id);
            let full = path.join(&file);
            if let Some(parent) = full.parent()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                return Err(format!(
                    "the deliverable could not be written ({error}): nothing was recorded"
                ));
            }
            let bytes = content.into_bytes();
            let written = {
                let tmp = full.with_extension("md.tmp");
                std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &full))
            };
            if let Err(error) = written {
                return Err(format!(
                    "the deliverable could not be written ({error}): nothing was recorded"
                ));
            }
            run.artifacts.push(WorkflowArtifact {
                name: canonical.to_string(),
                stage,
                visit,
                summary,
                file,
                bytes: bytes.len() as u64,
                author,
                at: now,
            });
            if run.artifacts.len() > KEEP_ARTIFACTS {
                let excess = run.artifacts.len() - KEEP_ARTIFACTS;
                run.artifacts.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Record the agent's verified merge receipt in the merge stage (issue
    /// #844): the one write that records the `merge-receipt` deliverable and
    /// the `PublicationStep::Merge` ledger row together, after checking the
    /// approval that entered the stage and that this visit has no receipt yet.
    /// The caller has already verified the URL against the checkout's remote
    /// and the optional pinned head against the checkout; the checks that need
    /// only the ledger are re-read here under the same lock as the write, so a
    /// race cannot record two receipts or one without its approval.
    pub fn record_merge_receipt(
        &self,
        id: &str,
        url: &str,
        head_oid: Option<&str>,
        method: Option<&str>,
        by: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let url = url.trim().to_string();
        if url.is_empty() {
            return Err("a merge receipt needs the merged change request's `url`".into());
        }
        let head_oid = head_oid
            .map(str::trim)
            .filter(|head| !head.is_empty())
            .map(str::to_string);
        let method = method
            .map(str::trim)
            .filter(|method| !method.is_empty())
            .map(str::to_string);
        let by = by
            .map(str::trim)
            .filter(|by| !by.is_empty())
            .map(str::to_string);
        let id = id.to_string();
        let path = self.artifact_root();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: it accepts no merge receipt",
                    run.stage
                ));
            }
            if !template.is_merge_stage(&run.stage) {
                return Err(format!(
                    "a merge receipt is recorded only in the merge stage, and this run is in \
                     `{}`: the merge stage is the one whose contract produces `{MERGE_RECEIPT}`",
                    run.stage
                ));
            }
            let approval = run.merge_approval_verdict(&template)?.clone();
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            if let Some(existing) = run.merge_receipt(&stage, visit) {
                return Err(format!(
                    "stage `{stage}` visit {visit} already has a merge receipt ({}): a second \
                     receipt for the same visit is refused",
                    existing.url.as_deref().unwrap_or("no url")
                ));
            }
            let Some(canonical) = template.artifact_name(&stage, MERGE_RECEIPT) else {
                return Err(format!(
                    "stage `{stage}` declares no `{MERGE_RECEIPT}` deliverable, so it has no \
                     merge receipt to record"
                ));
            };
            if let Some(existing) = run.owed_artifact(&stage, canonical) {
                return Err(format!(
                    "stage `{stage}` already handed over `{canonical}` at {} ({})",
                    existing.at.to_rfc3339(),
                    existing.file
                ));
            }
            let detail = match method.as_deref() {
                Some(method) => format!(
                    "merged {url} via `{method}` (approval verdict {})",
                    approval.id
                ),
                None => format!("merged {url} (approval verdict {})", approval.id),
            };
            let mut content = format!(
                "# Merge receipt\n\n- Change request: {url}\n- Head: {}\n- Method: {}\n\
                 - Approval verdict: {} ({})\n- Recorded by: {}\n- Recorded at: {}\n\n\
                 Merged by the agent in the `{stage}` stage; the engine verified the approval \
                 and repository checks and recorded this receipt.\n",
                head_oid.as_deref().unwrap_or("not pinned"),
                method.as_deref().unwrap_or("not stated"),
                approval.id,
                approval.word(),
                by.as_deref().unwrap_or("person"),
                now.to_rfc3339(),
            );
            if content.len() > ARTIFACT_BYTES {
                content.truncate(ARTIFACT_BYTES);
            }
            let file = format!("{}/{stage}-v{visit}-{canonical}.md", run.id);
            let full = path.join(&file);
            if let Some(parent) = full.parent()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                return Err(format!(
                    "the merge receipt could not be written ({error}): nothing was recorded"
                ));
            }
            let bytes = content.into_bytes();
            let written = {
                let tmp = full.with_extension("md.tmp");
                std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &full))
            };
            if let Err(error) = written {
                return Err(format!(
                    "the merge receipt could not be written ({error}): nothing was recorded"
                ));
            }
            run.artifacts.push(WorkflowArtifact {
                name: canonical.to_string(),
                stage: stage.clone(),
                visit,
                summary: format!("merged {url}"),
                file,
                bytes: bytes.len() as u64,
                author: by.clone().unwrap_or_else(|| "person".to_string()),
                at: now,
            });
            if run.artifacts.len() > KEEP_ARTIFACTS {
                let excess = run.artifacts.len() - KEEP_ARTIFACTS;
                run.artifacts.drain(..excess);
            }
            run.publications.push(WorkflowPublication {
                step: PublicationStep::Merge,
                stage,
                visit,
                published: true,
                skipped: false,
                url: Some(url.clone()),
                head_oid: head_oid.clone(),
                number: None,
                detail,
                by,
                verdict: Some(approval.id.clone()),
                at: now,
            });
            if run.publications.len() > KEEP_PUBLICATIONS {
                let excess = run.publications.len() - KEEP_PUBLICATIONS;
                run.publications.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Record a judgment of the stage the run is in, with the thread that
    /// produced it, why, and which deliverables it rested on.
    ///
    /// Nothing here decides whether the work is good: it refuses a verdict on
    /// a stage that declares no judgment, one with no reason, one citing a
    /// deliverable the run never recorded, and one that did not come from the
    /// stage's own role thread — that last refusal is the primitive, not advice
    /// (issue #87, ADR 0046 §8, issue #240). A `thread` of `None` is the
    /// person's own verdict (`judge: "person"`), recorded through the app's
    /// connection; an agent's verdict is the thread it was written from, never
    /// its claim about itself.
    pub fn record_verdict(
        &self,
        id: &str,
        verdict: Verdict,
        outcome: Option<&str>,
        reason: &str,
        inputs: &[String],
        scores: &[WorkflowScore],
        judge: &str,
        thread: Option<&str>,
        subbot: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            return Err(
                "a verdict needs its reason: what the reviewing thread checked, in its words"
                    .into(),
            );
        }
        let reason: String = reason.chars().take(4_000).collect();
        let judge = judge.trim().to_string();
        if judge.is_empty() {
            return Err("a verdict needs the context that produced it".into());
        }
        let thread = thread
            .map(str::trim)
            .filter(|thread| !thread.is_empty())
            .map(str::to_string);
        let subbot = subbot
            .map(str::trim)
            .filter(|subbot| !subbot.is_empty())
            .map(str::to_string);
        // The rubric's rows are optional, and when given each one has to be a
        // score: a criterion to score, and a pass or a grade for it (issue
        // #144). Scores never decide the move — `advance` validates shape, not
        // judgement — so a malformed row is refused here rather than read as
        // agreement.
        let mut cleaned_scores: Vec<WorkflowScore> = Vec::new();
        for score in scores.iter().take(KEEP_SCORES) {
            let criterion = score.criterion.trim().to_string();
            if criterion.is_empty() {
                return Err(
                    "a scored criterion needs its `criterion`: which acceptance criterion this \
                     row is about"
                        .into(),
                );
            }
            if score.pass.is_none() && score.score.is_none() {
                return Err(format!(
                    "the score for `{criterion}` needs a `pass` (true/false) or a `score` \
                     (0-100): a row with neither says nothing a reader can check"
                ));
            }
            if let Some(value) = score.score
                && value > 100
            {
                return Err(format!("`{criterion}` scores {value}: a score is 0-100"));
            }
            let note: String = score.note.trim().chars().take(SCORE_NOTE_LIMIT).collect();
            cleaned_scores.push(WorkflowScore {
                criterion,
                pass: score.pass,
                score: score.score,
                note,
            });
        }
        let id = id.to_string();
        let inputs: Vec<String> = inputs
            .iter()
            .map(|input| input.trim().to_string())
            .collect();
        let inputs: Vec<String> = inputs
            .into_iter()
            .filter(|input| !input.is_empty())
            .collect();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: there is nothing left to judge",
                    run.stage
                ));
            }
            if !template.is_judged(&run.stage) {
                return Err(format!(
                    "stage `{}` declares no judgment: it hands its deliverables over and moves \
                     on ({}) — a stage that is judged says so in `workflow_skill`",
                    run.stage,
                    if template.produces(&run.stage).is_empty() {
                        "this one declares no deliverables either".to_string()
                    } else {
                        format!("it hands over {}", template.produces(&run.stage).join(", "))
                    }
                ));
            }
            // The word a stage's judgment may use (issue #419): a stage that
            // declares `outcomes` is judged with one of them, and a word it does
            // not declare is refused by name here — nothing is moved or counted,
            // and the refusal lists the names it may use.
            let outcome = outcome
                .as_deref()
                .map(str::trim)
                .filter(|outcome| !outcome.is_empty())
                .map(str::to_string);
            let mut outcome = outcome;
            let declared_outcomes = template.outcomes(&run.stage);
            if declared_outcomes.is_empty() {
                // A stage that declares no outcomes is judged with the three
                // words it always had: a name is not among them, and is refused
                // rather than stored as a word nothing routes (issue #419).
                if let Some(word) = outcome.as_deref() {
                    return Err(format!(
                        "`{word}` is not an outcome of stage `{}`: it declares none, and is \
                         judged with `advance`, `loopBack` or `escalate` — a named outcome is a \
                         word the stage lists, and nothing was moved or counted",
                        run.stage
                    ));
                }
            }
            if !declared_outcomes.is_empty() {
                if let Some(word) = outcome.as_deref() {
                    if !declared_outcomes
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(word))
                    {
                        return Err(format!(
                            "`{word}` is not an outcome of stage `{}`: it declares {} — a word the \
                             stage does not declare routes nowhere, and nothing was moved or counted",
                            run.stage,
                            declared_outcomes.join(", ")
                        ));
                    }
                    // The word stands as the template spells it, so a caller's
                    // `No-Change` is the declared `no-change`.
                    outcome = declared_outcomes
                        .iter()
                        .find(|known| known.eq_ignore_ascii_case(word))
                        .cloned();
                } else {
                    // A person's bare `advance` answering a judged stage whose
                    // reviewer already named a route outcome takes that route
                    // (review's `trivial` on a confirm template, or `standard`),
                    // so the verdict stored and the move taken agree.
                    let inherited = (verdict == Verdict::Advance && thread.is_none())
                        .then(|| {
                            run.published_verdict(&run.stage)
                                .filter(|verdict| {
                                    !verdict.is_person() && verdict.allows_a_move()
                                })
                                .and_then(|verdict| verdict.outcome.as_deref())
                                .and_then(|word| {
                                    declared_outcomes
                                        .iter()
                                        .find(|known| known.eq_ignore_ascii_case(word))
                                })
                                .cloned()
                        })
                        .flatten();
                    // A named outcome is the branch, but a stage may also keep
                    // its own binary trigger (review's `loopBack` to fix, or a
                    // bare `advance` as the default non-trivial route): that
                    // word needs a declared transition of its own, and a stage
                    // without one still requires an outcome name (issue #810).
                    let trigger = match verdict {
                        Verdict::Advance => Some(TransitionOn::Advance),
                        Verdict::LoopBack => Some(TransitionOn::LoopBack),
                        Verdict::Escalate => None,
                    };
                    let has_bare = trigger.is_some_and(|on| {
                        template.transitions.iter().any(|step| {
                            step.from.eq_ignore_ascii_case(&run.stage) && step.on == on
                        })
                    });
                    // On a deposited gate the parent chose the destination and
                    // the reviewer's OK/NG moves the run there or back to the
                    // parent (issue #1206): the verdict does not need to name an
                    // outcome to route, even on a stage that declares outcomes.
                    let deposited = run.destination.is_some() && verdict != Verdict::Escalate;
                    if let Some(inherited) = inherited {
                        outcome = Some(inherited);
                    } else if !has_bare
                        && verdict == Verdict::Advance
                        && thread.is_none()
                        && let Some(default) = run
                            .path
                            .as_deref()
                            .and_then(|path| {
                                declared_outcomes
                                    .iter()
                                    .find(|known| known.eq_ignore_ascii_case(path))
                            })
                            .or_else(|| {
                                declared_outcomes.iter().find(|known| {
                                    !known.eq_ignore_ascii_case("escalate")
                                        && template
                                            .outcome_transition(&run.stage, known)
                                            .is_some()
                                })
                            })
                            .cloned()
                    {
                        // A person answering an escalated entry judgment has no
                        // outcome field on the approval card: they take the
                        // route their frozen path names, or the first default
                        // route the stage declares (issue #810: triage's
                        // `escalate` answered by the person's `advance`).
                        outcome = Some(default);
                    } else {
                        let routed = has_bare
                            || deposited
                            || (verdict == Verdict::Escalate
                                && declared_outcomes
                                    .iter()
                                    .any(|known| known.eq_ignore_ascii_case("escalate")));
                        if !routed {
                            return Err(format!(
                                "stage `{}` declares the outcomes {}: a verdict on it names one of them \
                                 (`outcome`), because the stage routes each name to its own next step",
                                run.stage,
                                declared_outcomes.join(", ")
                            ));
                        }
                    }
                }
            }
            // An entry outcome that names a route selects that route; a run
            // frozen on another path cannot accept it and pretend it entered
            // the subgraph it names (issue #810: `visual-parity` on `feature`).
            if let Some(word) = outcome.as_deref()
                && template.entry.eq_ignore_ascii_case(&run.stage)
                && let Some(route) = template.path(word)
                && route.entry.eq_ignore_ascii_case(&run.stage)
                && let Some(frozen) = run.path.as_deref()
                && !route.name.eq_ignore_ascii_case(frozen)
            {
                let allowed: Vec<&str> = declared_outcomes
                    .iter()
                    .map(String::as_str)
                    .filter(|outcome| {
                        outcome.eq_ignore_ascii_case("escalate")
                            || template
                                .path(outcome)
                                .is_none_or(|path| path.name.eq_ignore_ascii_case(frozen))
                    })
                    .collect();
                return Err(format!(
                    "`{word}` selects the `{}` route at the `{}` entry, but this run is frozen \
                     on path `{frozen}`: choose an outcome of that path ({}) — or start a run on \
                     `{}`, and nothing was recorded",
                    route.name,
                    template.entry,
                    if allowed.is_empty() {
                        "none".to_string()
                    } else {
                        allowed.join(", ")
                    },
                    route.name
                ));
            }
            // Identity, not a claim (ADR 0046 §8): a verdict from an agent
            // counts only from the reviewer thread this run recorded. The work
            // chat is refused by name — it is the one context that cannot
            // judge the work — and every other chat is refused by name as not
            // being the reviewer.
            if let Some(thread) = thread.as_deref() {
                if run.chat_id.as_deref() == Some(thread) {
                    return Err(format!(
                        "the context that did this work cannot judge it: run {} is walked by \
                         chat {thread} — the judgment has to come from its reviewer thread, \
                         which the engine opens when the stage's deliverables are in",
                        run.id
                    ));
                }
                // A judged stage is judged by its decision role (the
                // contract's `decisionRole`, default `reviewer`), whatever its
                // `role` names: the contract's `role` says who runs the stage,
                // and a bot-written template that says `judged: true` with no
                // decision role keeps the reviewer as its judge.
                let role = template_of(run).decision_role_of(&run.stage).to_string();
                let Some(reviewer) = run.thread(&role) else {
                    return Err(format!(
                        "run {} has no `{role}` thread recorded: it is opened for a judged \
                         stage once the stage's deliverables are in — a verdict counts only from \
                         the thread the run says reviews it, and a stage does not move on a \
                         claim",
                        run.id
                    ));
                };
                if reviewer.chat_id != thread {
                    return Err(format!(
                        "a verdict counts only from the run's `{role}` thread ({}): {thread} is \
                         not the context that reviewed this work",
                        reviewer.chat_id
                    ));
                }
                // The subbot is part of the identity too (ADR 0046 §8): a chat
                // that claims a different one is not the reviewer the run
                // recorded, however its id reads.
                if let Some(expected) = reviewer.subbot_id.as_deref()
                    && subbot.as_deref() != Some(expected)
                {
                    return Err(format!(
                        "a verdict from the run's `{role}` thread comes from the `{expected}` \
                         subbot: it runs as {expected}, and a verdict names the identity that \
                         wrote it",
                    ));
                }
            }
            // The evidence references are the run's own deliverables: a verdict
            // citing something the run never handed over is refused by name.
            let recorded: Vec<String> = run
                .artifacts
                .iter()
                .map(|artifact| artifact.name.clone())
                .collect();
            let inputs = if inputs.is_empty() {
                recorded.clone()
            } else {
                for input in &inputs {
                    if run
                        .artifacts
                        .iter()
                        .any(|artifact| artifact.name.eq_ignore_ascii_case(input))
                    {
                        continue;
                    }
                    return Err(format!(
                        "`{input}` is not a deliverable of this run: it handed over {} — cite \
                         what it produced, or nothing to take them all",
                        if recorded.is_empty() {
                            "nothing yet".to_string()
                        } else {
                            recorded.join(", ")
                        }
                    ));
                }
                inputs
            };
            let stage = run.stage.clone();
            run.verdicts.push(WorkflowVerdict {
                id: format!("verdict-{}", crate::new_id()),
                stage,
                verdict,
                outcome,
                reason,
                inputs,
                scores: cleaned_scores,
                judge,
                thread,
                subbot,
                at: now,
            });
            if run.verdicts.len() > KEEP_VERDICTS {
                let excess = run.verdicts.len() - KEEP_VERDICTS;
                run.verdicts.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Write down the reviewer thread the run judges in — the thread is built
    /// by the caller (a thread of the task, run as the reviewer subbot), and the
    /// row is written before its brief is sent, so a crash in the window is a
    /// brief to send once rather than a thread nothing ever speaks in (issue
    /// #240).
    ///
    /// One decision thread per role per run, and it persists across rounds: a
    /// reviewer has to remember its own findings to verify a fix, so asking
    /// again for the same run and role returns the same thread. A later round
    /// or the next judged stage that names the same decision role is a new
    /// brief in that thread, recorded by `mark_thread_sent`; a stage that names
    /// another decision role gets its own thread, because its model and
    /// identity may differ. Refused by name when the stage declares no
    /// judgment, when the chat is the run's own work thread, and when a
    /// different thread is already recorded for that role. (A missing
    /// deliverable or an unspent verdict is refused before this is called, by
    /// the engine's own review opening.)
    pub fn begin_review(
        &self,
        id: &str,
        chat_id: &str,
        subbot_id: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let chat_id = chat_id.trim().to_string();
        if chat_id.is_empty() {
            return Err("a review needs the thread built for it".into());
        }
        let subbot_id = subbot_id
            .map(|subbot| subbot.trim().to_string())
            .filter(|subbot| !subbot.is_empty());
        let id = id.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: there is nothing left to review",
                    run.stage
                ));
            }
            if !template.is_judged(&run.stage) {
                return Err(format!(
                    "stage `{}` declares no judgment: it hands its deliverables over and moves \
                     on",
                    run.stage
                ));
            }
            if run.chat_id.as_deref() == Some(chat_id.as_str()) {
                return Err(format!(
                    "the context that did this work cannot judge it: {chat_id} is the chat \
                     walking run {id}"
                ));
            }
            let missing: Vec<&str> = template
                .produces(&run.stage)
                .iter()
                .map(String::as_str)
                .filter(|name| run.owed_artifact(&run.stage, name).is_none())
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "stage `{}` has not handed over {}: record {} with `workflow_artifact` \
                     before a review is asked for — the reviewer reads the deliverables",
                    run.stage,
                    missing.join(", "),
                    if missing.len() == 1 { "it" } else { "them" }
                ));
            }
            if let Some(verdict) = run.unspent_verdict(&run.stage) {
                return Err(format!(
                    "stage `{}` already has a verdict ({}, {}): advance on it or work it — \
                     another review would judge the same work twice",
                    run.stage,
                    verdict.verdict.as_str(),
                    verdict.id
                ));
            }
            let role = template.decision_role_of(&run.stage).to_string();
            if let Some(existing) = run.thread(&role) {
                if existing.chat_id == chat_id {
                    return Ok(run.clone());
                }
                if run.chat_id.as_deref() == Some(existing.chat_id.as_str()) {
                    return Err(format!(
                        "run {id}'s `{role}` thread is its work chat ({}): the context that did \
                         the work cannot judge it — name a decision role other than the work role",
                        existing.chat_id
                    ));
                }
                return Err(format!(
                    "run {id} already reviews in thread {} for `{role}`: within one task a \
                     decision thread persists across rounds, so its findings are there next time",
                    existing.chat_id
                ));
            }
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            run.threads.push(WorkflowThread {
                role,
                chat_id,
                subbot_id,
                started_at: now,
                sent_at: None,
                briefed_stage: Some(stage),
                briefed_visit: Some(visit),
                nudged_stage: None,
                nudged_visit: None,
                brief_message_id: None,
            });
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Mark a role thread's brief as handed to the durable queue: the row is
    /// written first, so a crash in the window is a brief to send once rather
    /// than a thread nothing ever speaks in.
    pub fn mark_thread_sent(
        &self,
        id: &str,
        role: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let role = role.trim().to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            if let Some(thread) = run
                .threads
                .iter_mut()
                .find(|thread| thread.role.eq_ignore_ascii_case(&role))
            {
                thread.sent_at = Some(now);
                thread.briefed_stage = Some(stage);
                thread.briefed_visit = Some(visit);
                thread.nudged_stage = None;
                thread.nudged_visit = None;
                thread.brief_message_id = None;
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Mark a role thread's brief as handed to the durable queue, recording the
    /// brief's message id so the settle watchdog can tell this brief's turn from
    /// the previous stage's turn settling after a re-brief.
    pub fn mark_thread_sent_with_message(
        &self,
        id: &str,
        role: &str,
        message_id: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let role = role.trim().to_string();
        let message_id = message_id.trim().to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            if let Some(thread) = run
                .threads
                .iter_mut()
                .find(|thread| thread.role.eq_ignore_ascii_case(&role))
            {
                thread.sent_at = Some(now);
                thread.briefed_stage = Some(stage);
                thread.briefed_visit = Some(visit);
                thread.nudged_stage = None;
                thread.nudged_visit = None;
                thread.brief_message_id = (!message_id.is_empty()).then_some(message_id);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Mark that the settle watchdog re-woke a role's thread for the stage
    /// visit it was briefed for: one reminder per brief, recorded durably so a
    /// restart does not repeat it either.
    pub fn mark_thread_nudged(
        &self,
        id: &str,
        role: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let role = role.trim().to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            if let Some(thread) = run
                .threads
                .iter_mut()
                .find(|thread| thread.role.eq_ignore_ascii_case(&role))
            {
                thread.nudged_stage = Some(stage);
                thread.nudged_visit = Some(visit);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Write down a fan-out the caller is about to start: one row per child
    /// with the chat the engine built for it, written before any brief is sent,
    /// so a crash in the window is a child to send to once rather than a chat
    /// nothing ever speaks in (issue #89).
    ///
    /// Refused by name for a stage that does not fan out, a fan-out already
    /// open on this stage and visit, fewer than two children (a fan-out is
    /// parallel work, not a wrapper around one), more than the cap, and labels
    /// or chats that repeat — a label is how the join names the child.
    pub fn begin_fanout(
        &self,
        id: &str,
        children: Vec<NewChildSlot>,
        join: JoinRule,
        quorum: u32,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let quorum = quorum.min(FANOUT_CHILDREN as u32);
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: there is nothing left to fan out",
                    run.stage
                ));
            }
            if !template.fans_out(&run.stage) {
                return Err(format!(
                    "stage `{}` does not fan out: the stages that do are {}",
                    run.stage,
                    template.fanout_stages().join(", ")
                ));
            }
            if let Some(open) = run.live_fanout() {
                return Err(format!(
                    "stage `{}` already has a fan-out ({} with {} children): join it with \
                     `workflow_fanout` action `join` before starting another",
                    run.stage,
                    open.id,
                    open.children.len()
                ));
            }
            if children.len() < 2 {
                return Err(
                    "a fan-out is at least two independent children: one is a chat of its own, \
                     not a fan-out"
                        .into(),
                );
            }
            if children.len() > FANOUT_CHILDREN {
                return Err(format!(
                    "a fan-out has at most {FANOUT_CHILDREN} children and this one names {}: \
                     more is several stages, not one",
                    children.len()
                ));
            }
            if join == JoinRule::Quorum && quorum == 0 {
                return Err(
                    "a quorum join needs the number of successes it requires (`quorum`)".into(),
                );
            }
            let mut labels: Vec<String> = Vec::new();
            let mut chats: Vec<String> = Vec::new();
            let mut writer_cwds: Vec<String> = Vec::new();
            for child in &children {
                let label = child.label.trim();
                if label.is_empty() {
                    return Err(
                        "every child of a fan-out needs a `label`: it is how the join \
                                names it"
                            .into(),
                    );
                }
                if label.chars().count() > 40 {
                    return Err(format!(
                        "`{label}` is too long for a fan-out label: 40 characters \
                                        at most"
                    ));
                }
                if labels.iter().any(|kept| kept.eq_ignore_ascii_case(label)) {
                    return Err(format!(
                        "`{label}` is named twice: every child of a fan-out has its own label"
                    ));
                }
                if child.brief.trim().is_empty() {
                    return Err(format!(
                        "child `{label}` has no `brief`: what it is to do is what it is built for"
                    ));
                }
                if child.chat_id.trim().is_empty() || chats.contains(&child.chat_id) {
                    return Err(format!(
                        "child `{label}` needs a chat of its own: two children cannot share one"
                    ));
                }
                // Two children that write need two checkouts (issue #143): a
                // writable child without its own `cwd`, or sharing one with
                // another writer, is a race rather than a fan-out. Read-only
                // children may share the run's checkout since they change
                // nothing.
                if !child.read_only {
                    let Some(cwd) = child
                        .cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|cwd| !cwd.is_empty())
                    else {
                        return Err(format!(
                            "child `{label}` writes (`readOnly: false`) and names no `cwd`: give \
                             each writing child its own checkout (make a worktree and pass its \
                             path), because two writers in one tree are a race"
                        ));
                    };
                    let normalized = cwd.trim_end_matches('/').to_string();
                    if writer_cwds
                        .iter()
                        .any(|kept| kept.eq_ignore_ascii_case(&normalized))
                    {
                        return Err(format!(
                            "child `{label}` writes in `{cwd}`, which another writing child \
                             already uses: every writing child of a fan-out needs its own \
                             distinct `cwd`"
                        ));
                    }
                    writer_cwds.push(normalized);
                }
                labels.push(label.to_string());
                chats.push(child.chat_id.clone());
            }
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            let fanout = WorkflowFanOut {
                id: format!("fanout-{}", crate::new_id()),
                stage,
                visit,
                join,
                quorum: match join {
                    JoinRule::Quorum => quorum,
                    _ => 0,
                },
                children: children
                    .into_iter()
                    .enumerate()
                    .map(|(index, child)| WorkflowChild {
                        id: format!("child-{}", crate::new_id()),
                        slot: index as u32 + 1,
                        label: child.label.trim().to_string(),
                        chat_id: child.chat_id.trim().to_string(),
                        read_only: child.read_only,
                        cwd: child.cwd,
                        brief: child.brief.trim().to_string(),
                        started_at: now,
                        sent_at: None,
                        outcome: None,
                    })
                    .collect(),
                joined_at: None,
                abandoned: None,
                started_at: now,
            };
            run.fanouts.push(fanout);
            if run.fanouts.len() > KEEP_FANOUTS {
                let excess = run.fanouts.len() - KEEP_FANOUTS;
                run.fanouts.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Mark one child's brief as handed to the durable queue: the row is
    /// written first, so a crash in the window sends it once on the retry.
    pub fn mark_child_sent(
        &self,
        id: &str,
        child: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let child = child.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let mut found = None;
            for fanout in run.fanouts.iter_mut().rev() {
                if let Some(slot) = fanout
                    .children
                    .iter_mut()
                    .find(|slot| slot_matches(slot, &child))
                {
                    found = Some(slot);
                    break;
                }
            }
            let Some(slot) = found else {
                return Err(format!("run {id} has no child `{child}`"));
            };
            slot.sent_at = Some(now);
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Record what one child ended with (issue #89): its outcome, its own words
    /// about it, and its content as a file under the run — so the join reads an
    /// immutable reference rather than a sentence about one.
    ///
    /// Refused by name for a child that already ended (an outcome is the record
    /// of what happened, not a field to retry), a fan-out that has been joined
    /// (its references are read-only from then on), and an empty report.
    pub fn record_child_outcome(
        &self,
        id: &str,
        child: &str,
        outcome: ChildOutcome,
        reason: Option<&str>,
        content: Option<&str>,
        status: Option<ChildStatus>,
        findings: &[String],
        by: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let child = child.trim().to_string();
        let by = by.trim().to_string();
        if by.is_empty() {
            return Err("a child outcome needs the context that recorded it".into());
        }
        let reason = clean_note(reason.map(str::to_string)).unwrap_or_default();
        // The structured half of a report (issue #144): a status a join reads
        // without re-reading the prose, and the findings it names. Both are
        // optional, so a child that only says what it did stays valid.
        let findings: Vec<String> = findings
            .iter()
            .map(|finding| {
                finding
                    .trim()
                    .chars()
                    .take(FINDING_LIMIT)
                    .collect::<String>()
            })
            .filter(|finding| !finding.is_empty())
            .take(KEEP_FINDINGS)
            .collect();
        let content = content
            .map(str::trim)
            .filter(|content| !content.is_empty())
            .map(bound_child);
        if reason.is_empty() && content.is_none() {
            return Err(format!(
                "child `{child}` needs what it found: a `reason` in its words, or the `content` \
                 it hands over"
            ));
        }
        let path = self.artifact_root();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            // Newest first: a label is per fan-out, so a loop that reused one
            // must resolve to the stage's current children, not a past round's.
            let (index, slot_index) = run
                .fanouts
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, fanout)| {
                    fanout
                        .children
                        .iter()
                        .position(|slot| slot_matches(slot, &child))
                        .map(|slot| (index, slot))
                })
                .ok_or_else(|| format!("run {id} has no child `{child}`"))?;
            let fanout = &run.fanouts[index];
            if let Some(joined_at) = fanout.joined_at {
                return Err(format!(
                    "fan-out {} joined at {}: its children's outcomes are the record of that \
                     join and do not change after it",
                    fanout.id,
                    joined_at.to_rfc3339()
                ));
            }
            let slot = &fanout.children[slot_index];
            if let Some(existing) = &slot.outcome {
                return Err(format!(
                    "child `{}` already ended ({} at {}): an outcome records what happened, it \
                     is not rewritten",
                    slot.label,
                    existing.outcome.as_str(),
                    existing.at.to_rfc3339()
                ));
            }
            let file = content
                .as_ref()
                .map(|_| format!("{}/{}-s{}-{}.md", run.id, fanout.id, slot.slot, slot.label));
            if let Some(file) = file.as_deref() {
                let full = path.join(file);
                if let Some(parent) = full.parent()
                    && let Err(error) = std::fs::create_dir_all(parent)
                {
                    return Err(format!(
                        "the child's handover could not be written ({error}): nothing was recorded"
                    ));
                }
                let bytes = content.as_deref().unwrap_or_default().as_bytes();
                let written = {
                    let tmp = full.with_extension("md.tmp");
                    std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &full))
                };
                if let Err(error) = written {
                    return Err(format!(
                        "the child's handover could not be written ({error}): nothing was recorded"
                    ));
                }
            }
            let bytes = content
                .as_deref()
                .map(|content| content.len() as u64)
                .unwrap_or(0);
            let slot = &mut run.fanouts[index].children[slot_index];
            slot.outcome = Some(WorkflowChildOutcomeRow {
                outcome,
                reason,
                status,
                findings,
                file,
                bytes,
                by,
                at: now,
            });
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Join the open fan-out and hand the parent its structured outcomes.
    ///
    /// Refused while a child the join has not heard from is still running — the
    /// refusal names it — and refused while the rule is unsatisfied, naming the
    /// children that failed and the three honest ways out (a recorded
    /// cancellation, abandoning the fan-out, or the person). On success the
    /// children still running under `any`/`quorum` are cancelled with the reason
    /// the join gave, so the ledger holds an outcome for every child rather than
    /// a silence.
    pub fn join_fanout(
        &self,
        id: &str,
        by: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let by = by.trim().to_string();
        if by.is_empty() {
            return Err("a join needs the context that performed it".into());
        }
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let Some(index) = run.fanouts.iter().position(|fanout| {
                fanout.open()
                    && fanout.visit == run.visit_of(&run.stage)
                    && fanout.stage.eq_ignore_ascii_case(&run.stage)
            }) else {
                return Err(format!(
                    "run {id} has no open fan-out in `{}`: start one with `workflow_fanout` \
                     action `start`",
                    run.stage
                ));
            };
            let fanout = &run.fanouts[index];
            let running: Vec<&str> = fanout
                .running()
                .iter()
                .map(|child| child.label.as_str())
                .collect();
            // A rule that is already satisfied does not wait for the rest: under
            // `any`/`quorum` the children still running are cancelled by the
            // join itself, so every child ends with an outcome on the record
            // instead of running on for a stage that has moved.
            let satisfied = fanout.satisfied();
            if !running.is_empty() && !satisfied {
                return Err(format!(
                    "fan-out {} ({}) cannot join yet: {} still running{} — read them with \
                     `workflow_state`, or record an outcome for one that will not report \
                     (`workflow_fanout` action `record`) so the join is not a hang",
                    fanout.id,
                    join_line(fanout),
                    running.join(", "),
                    if running.len() == 1 { " is" } else { " are" }
                ));
            }
            if !satisfied {
                let failed: Vec<String> = fanout
                    .failed()
                    .iter()
                    .map(|child| {
                        format!(
                            "{} ({})",
                            child.label,
                            child
                                .outcome
                                .as_ref()
                                .map(|outcome| outcome.outcome.as_str())
                                .unwrap_or("failed")
                        )
                    })
                    .collect();
                return Err(format!(
                    "fan-out {} ({}) is not satisfied: {} of {} children succeeded and {} — \
                     record the outcome of a child that could not (a cancellation is an \
                     outcome), abandon the fan-out with its reason (`workflow_fanout` action \
                     `abandon`), or ask the person; the stage does not move on fewer",
                    fanout.id,
                    join_line(fanout),
                    fanout.succeeded(),
                    fanout.children.len(),
                    if failed.is_empty() {
                        "none failed".to_string()
                    } else {
                        format!(
                            "{} did not: {}",
                            if failed.len() == 1 { "one" } else { "some" },
                            failed.join(", ")
                        )
                    }
                ));
            }
            let note = format!(
                "the join ({}) was satisfied by {} of {} children; this child was still running \
                 and is cancelled by the join",
                join_line(fanout),
                fanout.succeeded(),
                fanout.children.len()
            );
            let fanout = &mut run.fanouts[index];
            for child in fanout.children.iter_mut().filter(|child| child.running()) {
                child.outcome = Some(WorkflowChildOutcomeRow {
                    outcome: ChildOutcome::Cancelled,
                    reason: note.clone(),
                    status: None,
                    findings: Vec::new(),
                    file: None,
                    bytes: 0,
                    by: by.clone(),
                    at: now,
                });
            }
            fanout.joined_at = Some(now);
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Give up on the open fan-out, explicitly and on the record (issue #89): a
    /// child that will never report cannot be allowed to hang the parent, and a
    /// join that silently timed out would be exactly the silence the ledger
    /// exists to prevent. The children still running are cancelled with the
    /// reason, the failed ones keep their outcomes, and the stage may move on
    /// with the abandonment visible in `workflow_state`.
    pub fn abandon_fanout(
        &self,
        id: &str,
        reason: &str,
        by: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let by = by.trim().to_string();
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            return Err(
                "abandoning a fan-out needs its `reason`: what makes its children no longer worth \
                 waiting for"
                    .into(),
            );
        }
        if by.is_empty() {
            return Err("abandoning a fan-out needs the context that decided it".into());
        }
        let reason: String = reason.chars().take(2_000).collect();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let Some(index) = run.fanouts.iter().position(|fanout| {
                fanout.open()
                    && fanout.visit == run.visit_of(&run.stage)
                    && fanout.stage.eq_ignore_ascii_case(&run.stage)
            }) else {
                return Err(format!(
                    "run {id} has no open fan-out in `{}` to abandon",
                    run.stage
                ));
            };
            let fanout = &mut run.fanouts[index];
            for child in fanout.children.iter_mut().filter(|child| child.running()) {
                child.outcome = Some(WorkflowChildOutcomeRow {
                    outcome: ChildOutcome::Cancelled,
                    reason: format!("the fan-out was abandoned: {reason}"),
                    status: None,
                    findings: Vec::new(),
                    file: None,
                    bytes: 0,
                    by: by.clone(),
                    at: now,
                });
            }
            fanout.joined_at = Some(now);
            fanout.abandoned = Some(reason);
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// The run a chat is a child execution of, when it is one: the identity a
    /// child session's answers are scoped to, read from the ledger rather than
    /// trusted from a claim (issue #89).
    pub fn of_child(&self, chat_id: &str) -> Option<WorkflowRun> {
        let runs = lock(&self.inner.state);
        runs.runs
            .iter()
            .find(|run| run.child_of_chat(chat_id).is_some())
            .cloned()
    }

    /// The child one chat is running, with the fan-out it belongs to.
    pub fn child_of_chat(&self, chat_id: &str) -> Option<(WorkflowRun, WorkflowChild)> {
        let run = self.of_child(chat_id)?;
        let child = run.child_of_chat(chat_id)?.1.clone();
        Some((run, child))
    }

    /// The run `chat_id` is the reviewer thread of, when it is one: what makes
    /// a reviewer's session a reviewer (a marker read back from the ledger, not
    /// a claim), and what pins its verdict to its own run.
    pub fn of_review(&self, chat_id: &str) -> Option<WorkflowRun> {
        self.latest(
            |run| {
                run.thread_of_chat(chat_id).is_some_and(|thread| {
                    // The run's own chat is the implementer's, never a review
                    // thread; every other recorded thread is a decision
                    // thread, whatever role its contract named.
                    run.chat_id.as_deref() != Some(thread.chat_id.as_str())
                })
            },
            true,
        )
    }

    pub fn artifact_root(&self) -> PathBuf {
        self.inner
            .path
            .parent()
            .map(|root| root.join("workflow-artifacts"))
            .unwrap_or_else(|| PathBuf::from("workflow-artifacts"))
    }

    /// The checks `advance` makes before it writes anything, on their own: the
    /// engine publishes a stage's declared forge steps **before** the move
    /// (issue #292), so it has to know that move would be accepted first, and
    /// a caller reads the same refusals either way.
    fn check_move(
        run: &WorkflowRun,
        to: &str,
        edge: Option<String>,
    ) -> Result<PlannedMove, String> {
        let id = run.id.as_str();
        let template = template_of(run);
        let Some(stage) = template.stage_name(&to) else {
            return Err(format!(
                "`{to}` is not a stage of the {} workflow: use {}",
                template.id,
                template.stages.join(", ")
            ));
        };
        if template.is_finished(&run.stage) {
            return Err(format!(
                "workflow run {id} is in `{}`, which ends it: a finished run does not move \
                 again",
                run.stage
            ));
        }
        if stage.eq_ignore_ascii_case(&run.stage) {
            return Err(format!(
                "workflow run {id} is already in `{}`: advance names the stage it moves to",
                run.stage
            ));
        }
        // Path stage sets no longer hard-block a destination (issue #1206):
        // the working AI decides the next node dynamically, and a stage the
        // path did not list can still be entered. Path modifiers below still
        // prefer their declared edge, and caps still guard counted loops.
        // Declared transitions move the run (issue #301, #653): when the
        // template declares them, a hand `advance` may only take a step the
        // template actually declares out of this stage on this run's path.
        if !template.transitions.is_empty() {
            let allowed = template.transition_targets_on(&run.stage, run.path.as_deref());
            let declared = allowed
                .iter()
                .any(|target| target.eq_ignore_ascii_case(stage));
            // An exhausted loop's declared `on_exhaust` fallback is a declared
            // transition too, even when a path modifier overrides the same
            // trigger's normal target (issue #653): the engine selected it on
            // purpose for this run's exhausted loop, so the gate lets the edge
            // through before the full verdict-bound selection below.
            let exhausted_fallback = edge
                .as_deref()
                .map(str::trim)
                .filter(|edge| !edge.is_empty())
                .is_some_and(|named| {
                    template.loops.iter().any(|looped| {
                        let (Some(limit), Some(exhaust)) =
                            (looped.limit, looped.on_exhaust.as_ref())
                        else {
                            return false;
                        };
                        if run.loop_count(&looped.edge) < limit {
                            return false;
                        }
                        let Some(fallback) = resolve_exhaust_fallback(
                            &template,
                            &looped.edge,
                            exhaust.edge.trim(),
                            &run.stage,
                        ) else {
                            return false;
                        };
                        fallback.from.eq_ignore_ascii_case(&run.stage)
                            && fallback.to.eq_ignore_ascii_case(stage)
                            && fallback
                                .edge
                                .as_deref()
                                .is_some_and(|edge| edge.eq_ignore_ascii_case(named))
                            && template.path_includes(run.path.as_deref(), &fallback.to)
                            && match fallback.path.as_deref() {
                                None => true,
                                Some(modifier) => run.path.as_deref().is_some_and(|path| {
                                    path.trim().eq_ignore_ascii_case(modifier.trim())
                                }),
                            }
                            && fallback.when.as_ref().is_none_or(|when| {
                                when.evaluate(run, &template).unwrap_or(false)
                            })
                    })
                });
            let declared_to_stage = template.transitions.iter().any(|step| {
                step.from.eq_ignore_ascii_case(&run.stage)
                    && step.to.eq_ignore_ascii_case(stage)
            });
            if !declared && !exhausted_fallback && declared_to_stage {
                let on_path = match run.path.as_deref() {
                    Some(path) => format!(" on path `{path}`"),
                    None => String::new(),
                };
                return Err(format!(
                    "`{stage}` is not a stage the {} workflow declares a transition to from \
                     `{}`{}: from here it may only move to {} — a manual advance takes a \
                     declared transition, not an undeclared jump",
                    template.id,
                    run.stage,
                    on_path,
                    if allowed.is_empty() {
                        "no declared stage".to_string()
                    } else {
                        allowed.join(", ")
                    }
                ));
            }
        }
        // Output contracts (issue #87): a stage hands over what it declared,
        // and the store refuses the move while one is missing — naming it —
        // so the next stage and the judge read a deliverable, not a summary.
        let declared = template.produces(&run.stage);
        let missing: Vec<&str> = declared
            .iter()
            .map(String::as_str)
            .filter(|name| run.owed_artifact(&run.stage, name).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "stage `{}` has not handed over {}: record {} (`workflow_artifact`, the \
                 stage's declared deliverable) before advancing — the next stage reads it \
                 from the ledger, so a missing one is a refusal rather than a gap",
                run.stage,
                missing.join(", "),
                if missing.len() == 1 { "it" } else { "them" }
            ));
        }
        // Cross-chat execution (issue #89): a stage that fanned out moves
        // only once its children are joined, and the refusal names the ones
        // whose outcome the join is still waiting for.
        if let Some(fanout) = run.live_fanout() {
            let running: Vec<&str> = fanout
                .running()
                .iter()
                .map(|child| child.label.as_str())
                .collect();
            let failed: Vec<&str> = fanout
                .failed()
                .iter()
                .map(|child| child.label.as_str())
                .collect();
            return Err(format!(
                "stage `{}` has an unjoined fan-out ({} with {} children): the join is what \
                 this stage moves on, and it is {}{}{} — join it with `workflow_fanout` \
                 action `join`, abandon it with its reason, or record the outcome of a child \
                 that will not report (`workflow_fanout` action `record`)",
                run.stage,
                fanout.id,
                fanout.children.len(),
                if running.is_empty() {
                    "waiting for no child to report".to_string()
                } else {
                    format!("waiting on {}", running.join(", "))
                },
                if failed.is_empty() {
                    String::new()
                } else {
                    format!(", and {} did not succeed", failed.join(", "))
                },
                if fanout.satisfied() {
                    ": every child it needed has reported"
                } else {
                    ""
                }
            ));
        }
        // Separated judgment (issue #87): a stage that declares one moves
        // only on a verdict recorded for it by a context that is not this
        // run's chat. An `escalate` verdict is a durable wait, not a move.
        let mut verdict_id = None;
        let mut selected: Option<WorkflowTransition> = None;
        if template.is_judged(&run.stage) {
            let Some(verdict) = run.unspent_verdict(&run.stage).cloned() else {
                return Err(format!(
                    "stage `{}` needs a judgment verdict before it can move and has none: \
                     the context that did the work cannot judge it — start the reviewer \
                     thread with `workflow_review` and let it record `workflow_verdict`",
                    run.stage
                ));
            };
            if !verdict.allows_a_move() {
                return Err(format!(
                    "the judgment of stage `{}` escalated ({}): {} — this waits for the \
                     person, and the run does not move on an escalated verdict",
                    run.stage, verdict.id, verdict.reason
                ));
            }
            // A deposited destination wins on an `OK` (advance) verdict (issue
            // #1206): the parent handed the engine the stage it intends to move
            // to before the reviewer judged, so the reviewer's brief never
            // carried it. If a declared transition exists to that destination
            // it still supplies the counted edge and cap; otherwise this is a
            // dynamic move.
            let parent_stage = || {
                run.history
                    .iter()
                    .rev()
                    .find(|step| {
                        step.to.eq_ignore_ascii_case(&run.stage) && step.from.is_some()
                    })
                    .and_then(|step| step.from.clone())
                    .or_else(|| template.entry_of(run.path.as_deref()).map(str::to_string))
                    .unwrap_or_else(|| template.entry.clone())
            };
            let deposited = (verdict.verdict == Verdict::Advance)
                .then_some(run.destination.as_deref())
                .flatten()
                .and_then(|dest| template.stage_name(dest));
            if run.destination.is_some() && verdict.verdict == Verdict::LoopBack {
                // An NG on a deposited gate rejects the work and sends it back
                // to the parent work thread with the reviewer's notes (issue
                // #1206); the parent decides the next node after reading them.
                let parent = parent_stage();
                if !parent.eq_ignore_ascii_case(stage) {
                    return Err(format!(
                        "the reviewer rejected stage `{}` ({}): an NG returns the work to the \
                         parent stage `{parent}`, and this move names `{stage}` — take the \
                         parent, where the next node is decided",
                        run.stage, verdict.id
                    ));
                }
                selected = template
                    .transitions
                    .iter()
                    .find(|step| {
                        step.from.eq_ignore_ascii_case(&run.stage)
                            && step.to.eq_ignore_ascii_case(&parent)
                            && step.on == TransitionOn::LoopBack
                            && template
                                .transition_candidates(
                                    &run.stage,
                                    step.on,
                                    run.path.as_deref(),
                                    step.outcome.as_deref(),
                                )
                                .iter()
                                .any(|candidate| std::ptr::eq(*candidate, *step))
                    })
                    .cloned();
            } else if let Some(dest) = deposited {
                if !dest.eq_ignore_ascii_case(stage) {
                    return Err(format!(
                        "the parent deposited `{dest}` as this gate's destination, and this \
                         move names `{stage}`: take the deposited destination or clear it"
                    ));
                }
                selected = template
                    .transitions
                    .iter()
                    .find(|step| {
                        step.from.eq_ignore_ascii_case(&run.stage)
                            && step.to.eq_ignore_ascii_case(dest)
                            && template
                                .transition_candidates(
                                    &run.stage,
                                    step.on,
                                    run.path.as_deref(),
                                    step.outcome.as_deref(),
                                )
                                .iter()
                                .any(|candidate| std::ptr::eq(*candidate, *step))
                    })
                    .cloned();
            } else if !template.transitions.is_empty() {
                let (on, outcome) = match verdict.outcome.as_deref() {
                    Some(outcome) => (TransitionOn::Outcome, Some(outcome)),
                    None => match verdict.verdict {
                        Verdict::Advance => (TransitionOn::Advance, None),
                        Verdict::LoopBack => (TransitionOn::LoopBack, None),
                        Verdict::Escalate => (TransitionOn::Advance, None),
                    },
                };
                match select_transition(&template, run, on, outcome) {
                    TransitionSelection::Take(chosen) => {
                        if !chosen.step.to.eq_ignore_ascii_case(stage) {
                            if let Some(note) = chosen.note.as_deref() {
                                return Err(format!(
                                    "{note}; this move names `{stage}`, which the exhausted \
                                     edge cannot take — take the declared fallback `{}` instead",
                                    chosen.step.to
                                ));
                            }
                            return Err(match outcome {
                                Some(outcome) => format!(
                                    "the judgment of stage `{}` was `{outcome}` ({}): the {} \
                                     workflow routes that name to `{}`, and this move names \
                                     `{stage}` — take the step the declared outcome takes",
                                    run.stage, verdict.id, template.id, chosen.step.to
                                ),
                                None => format!(
                                    "the judgment of stage `{}` was `{}` ({}): the {} workflow \
                                     routes that word to `{}`, and this move names `{stage}` — \
                                     take the step the verdict takes",
                                    run.stage,
                                    verdict.word(),
                                    verdict.id,
                                    template.id,
                                    chosen.step.to
                                ),
                            });
                        }
                        selected = Some(chosen.step);
                    }
                    TransitionSelection::None => {
                        // A dynamic NG (loopBack) with no declared return edge
                        // goes back to the parent work thread (issue #1206):
                        // the parent decides the next node after reading the
                        // reviewer's notes.
                        if verdict.verdict != Verdict::LoopBack {
                            return Err(format!(
                                "stage `{}` declares no `{}` transition for the verdict {} ({}): \
                                 a manual advance takes the transition the verdict's word routes to",
                                run.stage,
                                on.as_str(),
                                verdict.word(),
                                verdict.id
                            ));
                        }
                    }
                    TransitionSelection::Refused { reason, .. } => return Err(reason),
                }
            }
            verdict_id = Some(verdict.id);
        } else if !template.transitions.is_empty() {
            // An unjudged stage hands over deliverables: find the declared
            // transition to the requested stage on this path, respecting its
            // `when` condition, so a manual move still records the declared
            // edge and cannot skip a cap on it.
            let mut found = None;
            for step in &template.transitions {
                if !step.from.eq_ignore_ascii_case(&run.stage)
                    || !step.to.eq_ignore_ascii_case(stage)
                {
                    continue;
                }
                let candidate = template
                    .transition_candidates(
                        &run.stage,
                        step.on,
                        run.path.as_deref(),
                        step.outcome.as_deref(),
                    )
                    .iter()
                    .any(|candidate| std::ptr::eq(*candidate, step));
                if !candidate {
                    continue;
                }
                if let Some(when) = &step.when
                    && !when.evaluate(run, &template).unwrap_or(false)
                {
                    continue;
                }
                found = Some(step.clone());
                break;
            }
            match found {
                Some(step) => selected = Some(step),
                None => {
                    let declared_to_stage = template.transitions.iter().any(|step| {
                        step.from.eq_ignore_ascii_case(&run.stage)
                            && step.to.eq_ignore_ascii_case(stage)
                    });
                    if declared_to_stage {
                        return Err(format!(
                            "`{stage}` is not an eligible transition out of `{}` on this run's \
                             path: its `when` condition does not hold for the run's ledger facts",
                            run.stage
                        ));
                    }
                    // Dynamic destination (issue #1206): no declared transition
                    // names this target, so the working AI chooses it freely.
                }
            }
        }
        // The edge is resolved to the workflow's own spelling before
        // anything reads or writes it (ADR 0023): a caller's `Review-Fix`
        // is the same edge as `review-fix`, so it must pass validation,
        // read the count the limit watches, and be stored under that same
        // key — otherwise a differently-cased edge would invent a key no
        // limit watches, which is exactly what `knows_edge` refuses.
        let named_edge = match edge.as_deref() {
            Some(named) => Some(template.edge_name(named).ok_or_else(|| {
                format!(
                    "`{named}` is not an edge the {} workflow counts: use {}",
                    template.id,
                    template.edges().join(", ")
                )
            })?),
            None => None,
        };
        let selected_edge = selected
            .as_ref()
            .and_then(|step| step.edge.as_deref())
            .map(str::to_string);
        let step_on = selected
            .as_ref()
            .map(|step| step.on)
            .unwrap_or(TransitionOn::Advance);
        let edge = match (named_edge, selected_edge) {
            (Some(named), Some(declared)) => {
                if !named.eq_ignore_ascii_case(&declared) {
                    return Err(format!(
                        "the move out of `{}` to `{stage}` is the declared edge `{declared}`, \
                         not `{named}`",
                        run.stage
                    ));
                }
                Some(declared)
            }
            // A dynamic move has no declared edge: never adopt the caller's
            // edge name here, or a caller could label an undeclared jump with
            // an existing edge and slip past the dynamic-hop cap below (and
            // record a loop count the declared edge never earned).
            (Some(_named), None) => None,
            (None, Some(declared)) => Some(declared),
            (None, None) => None,
        };
        // A cap the workflow declares is a guard, not a note (ADR 0023):
        // the crossing after the limit is refused here, before anything is
        // counted or moved, so `review-fix ×3` is the most a run records
        // however many turns and restarts it takes.
        if let Some(edge) = edge.as_deref()
            && let Some(limit) = template.loop_limit(edge)
            && run.loop_count(edge) >= limit
        {
            let count = run.loop_count(edge);
            return Err(format!(
                "`{edge}` may be crossed at most {limit} times and this run has crossed \
                 it {count}: the loop is exhausted — read the procedure \
                 (`workflow_skill`) for what to do instead of another round (propose \
                 what is there, or stop and ask the person; another round is a new task, \
                 not a rewrite of this one)"
            ));
        }
        // A dynamic move has no declared loop edge and so no template cap
        // (issue #1206): the same undeclared pair crossed repeatedly is still a
        // loop, and this guard stops it before another crossing is written.
        if selected.is_none() {
            let count = run
                .history
                .iter()
                .filter(|step| {
                    step.edge.is_none()
                        && step
                            .from
                            .as_deref()
                            .is_some_and(|from| from.eq_ignore_ascii_case(&run.stage))
                        && step.to.eq_ignore_ascii_case(stage)
                })
                .count() as u32;
            if count >= MAX_DYNAMIC_HOPS {
                return Err(format!(
                    "`{}` -> `{stage}` is a dynamic transition, not a declared edge, and this \
                     run has taken it {count} times: at most {MAX_DYNAMIC_HOPS} crossings are \
                     allowed — take a declared transition with its loop cap, or stop and ask \
                     the person",
                    run.stage
                ));
            }
        }
        // If the template declares a merge stage, a dynamic move may not jump
        // straight to the terminal stage and skip the merge stage and its
        // verified receipt (issue #1206). A declared route to the terminal
        // stage remains the template's own choice.
        if selected.is_none()
            && template.is_finished(stage)
            && !template.is_merge_stage(&run.stage)
            && let Some(merge) = template
                .stages
                .iter()
                .find(|candidate| template.is_merge_stage(candidate))
        {
            return Err(format!(
                "stage `{stage}` ends the run, and the {} workflow declares a merge stage \
                 (`{merge}`) before it: a dynamic move cannot skip the merge stage and its \
                 verified `{MERGE_RECEIPT}` — take the declared route through `{merge}` and \
                 record the receipt with `workflow_merge`",
                template.id
            ));
        }
        // A merge stage moves on its verified receipt, never on a bare
        // deliverable (issue #844): `workflow_merge` is the one way the
        // deliverable is recorded, and a manually recorded `merge-receipt`
        // artifact cannot walk the run to `done` without the publication row.
        if template.is_merge_stage(&run.stage) {
            let visit = run.visit_of(&run.stage);
            if run.merge_receipt(&run.stage, visit).is_none() {
                return Err(format!(
                    "stage `{}` cannot move without a recorded merge receipt: call \
                     `workflow_merge` with the merged change-request URL (and the pinned head) \
                     after merging with the checkout remote's forge CLI — the engine records the \
                     receipt only when the approval and repository checks hold",
                    run.stage
                ));
            }
        }
        // The last word is the person's when the workflow says so (issue
        // #298): a `confirm` template refuses the move into its terminal
        // stage — or into the merge stage that now sits before it (issue
        // #844) — until a verdict the person recorded is unspent for the
        // stage it leaves. The reviewer certified the proposal; saying the
        // task is finished is the person's call, and the engine keeps it.
        Self::check_confirm(run, &template, stage)?;
        Ok(PlannedMove {
            from: run.stage.clone(),
            to: stage.to_string(),
            edge,
            on: step_on,
            verdict: verdict_id,
        })
    }

    /// The person's word a `confirm` workflow's last move waits for (issue
    /// #298, ADR 0058). Pulled out of [`Self::check_move`] so the engine's own
    /// drive can tell "this move is refused only because the person has not
    /// decided yet" (issue #338) from any other refusal — the stage's
    /// certification is posted before that wait, not after it.
    fn check_confirm(
        run: &WorkflowRun,
        template: &WorkflowTemplate,
        stage: &str,
    ) -> Result<(), String> {
        let entering_merge = template.is_merge_stage(stage);
        // Leaving the merge stage for the terminal stage is the handover of the
        // verified receipt, not a second person's decision (issue #844): the
        // person's word was already consumed moving into `merge`.
        let leaving_merge_to_terminal =
            template.is_finished(stage) && template.is_merge_stage(&run.stage);
        if !((entering_merge || template.is_finished(stage))
            && !leaving_merge_to_terminal
            && template.merge_mode_for(run.path.as_deref()) == MergeMode::Confirm)
        {
            return Ok(());
        }
        let Some(verdict) = run.unspent_person_verdict(&run.stage).cloned() else {
            return Err(format!(
                "the {} workflow is `confirm`: it moves into `{}` on the person's word \
                 and this run has none for stage `{}` — the reviewer's verdict certifies \
                 the work, not the finish. Ask the person to decide, and have their \
                 verdict recorded (`RecordWorkflowVerdict` from the app records it as \
                 `judge: \"person\"`) before advancing",
                template.id, stage, run.stage
            ));
        };
        // Only `advance` — or a named outcome the template routes to this
        // terminal stage — is the person's word that the work is done (issue
        // #312 review, #419): `loopBack` asks for another round and `escalate`
        // is a question, so neither may carry the run into its terminal stage.
        let routes_here = verdict
            .outcome
            .as_deref()
            .and_then(|outcome| {
                template.outcome_transition_on_path(&verdict.stage, outcome, run.path.as_deref())
            })
            .is_some_and(|route| route.to.eq_ignore_ascii_case(stage));
        if verdict.verdict != Verdict::Advance && !routes_here {
            return Err(format!(
                "the person's verdict on stage `{}` is `{}` ({}): {} — the run moves \
                 into `{}` only on their `advance`; a `loopBack` asks for another round \
                 (fix, then review again) and an `escalate` keeps the run where it is",
                run.stage,
                verdict.word(),
                verdict.id,
                verdict.reason,
                stage
            ));
        }
        Ok(())
    }

    /// Whether the only thing keeping `to` out of reach is a `confirm`
    /// workflow's wait for the person (issue #338): the move is otherwise
    /// accepted, and the check that refused it is the person's gate.
    ///
    /// A `false` answer means the move is refused for some other reason, which
    /// the caller reports as it always did — the stage's forge gate must not
    /// run for a move the ledger refuses for a reason that is not this wait.
    pub fn awaiting_person(&self, id: &str, to: &str, edge: Option<&str>) -> Result<bool, String> {
        let run = self
            .get(id)
            .ok_or_else(|| format!("no such workflow run: {id}"))?;
        let to = to.trim();
        let template = template_of(&run);
        let Some(stage) = template.stage_name(to) else {
            return Ok(false);
        };
        let entering_merge = template.is_merge_stage(stage);
        let leaving_merge_to_terminal =
            template.is_finished(stage) && template.is_merge_stage(&run.stage);
        if !((entering_merge || template.is_finished(stage))
            && !leaving_merge_to_terminal
            && template.merge_mode_for(run.path.as_deref()) == MergeMode::Confirm)
        {
            return Ok(false);
        }
        if Self::check_confirm(&run, &template, stage).is_ok() {
            return Ok(false);
        }
        // Re-check everything else the move requires: with a person's word
        // taken as given, is this move otherwise the one `advance` accepts?
        let outcome = run
            .unspent_verdict(&run.stage)
            .and_then(|verdict| verdict.outcome.clone());
        let given = person_word(&run, &run.stage, outcome.as_deref(), Utc::now());
        Ok(Self::check_move(&given, to, clean_edge(edge)).is_ok())
    }

    /// The pull request a `confirm` run's last gate is waiting for the person
    /// about, when merging it is the person's word already given (issue #354).
    ///
    /// A `confirm` workflow's last move waits for a verdict the person
    /// recorded (ADR 0058), and "I merged the pull request" *is* that verdict —
    /// asking them again whether the task may be closed is the second question
    /// this answers. The engine cannot read a decision out of prose, but it can
    /// read the forge: the pull request this run published is merged, or it is
    /// not.
    ///
    /// `None` unless that is the whole of what the run waits for: a `confirm`
    /// template, on the stage whose declared `advance` ends it, no person
    /// verdict already unspent (their `loopBack` is an answer of its own), every
    /// other condition of the move met, and a published pull request to look at.
    /// The caller asks the forge one question from this answer — was `url`
    /// merged — and records the person's verdict only when it was.
    pub fn person_merge_pending(&self, id: &str) -> Result<Option<PersonMerge>, String> {
        let run = self
            .get(id)
            .ok_or_else(|| format!("no such workflow run: {id}"))?;
        let template = template_of(&run);
        if template.merge_mode_for(run.path.as_deref()) != MergeMode::Confirm
            || template.is_finished(&run.stage)
        {
            return Ok(None);
        }
        // The move the person's word would allow, exactly as the template
        // declares it: the last gate is the one that ends the run. When the
        // pending reviewer verdict named an outcome (`review`'s `trivial` on a
        // confirm template), that outcome's route is the pending move rather
        // than the bare `advance` edge.
        let pending_outcome = run
            .published_verdict(&run.stage)
            .filter(|verdict| !verdict.is_person())
            .and_then(|verdict| verdict.outcome.clone());
        let pending_step = match pending_outcome.as_deref() {
            Some(outcome) => template
                .outcome_transition_on_path(&run.stage, outcome, run.path.as_deref())
                .cloned(),
            None => template
                .transition_on_path(&run.stage, TransitionOn::Advance, run.path.as_deref())
                .cloned(),
        };
        let Some(step) = pending_step else {
            return Ok(None);
        };
        if !(template.is_finished(&step.to) || template.is_merge_stage(&step.to)) {
            return Ok(None);
        }
        if run.unspent_person_verdict(&run.stage).is_some() {
            return Ok(None);
        }
        let given = person_word(
            &run,
            &run.stage,
            pending_outcome.as_deref(),
            Utc::now(),
        );
        if Self::check_move(&given, &step.to, step.edge.clone()).is_err() {
            return Ok(None);
        }
        let Some(url) = run.published_pull_request().and_then(|row| row.url.clone()) else {
            return Ok(None);
        };
        Ok(Some(PersonMerge {
            url,
            stage: run.stage.clone(),
            to: step.to.clone(),
            edge: step.edge.clone(),
        }))
    }

    /// Whether a step the engine could not take is one only a person can take
    /// (issue #353), which is what decides who hears about it: a `confirm`
    /// workflow's last move, an exhausted loop, or a judgment that escalated.
    ///
    /// Everything else a refusal can be — a deliverable still owed, a fan-out
    /// to join, a stage the template does not declare — is the run's own thread's
    /// to answer. The answer is read from the ledger, so the wake and the record
    /// name the same fact rather than two callers guessing differently.
    pub fn awaits_the_person(
        &self,
        id: &str,
        to: Option<&str>,
        edge: Option<&str>,
    ) -> Result<bool, String> {
        let run = self
            .get(id)
            .ok_or_else(|| format!("no such workflow run: {id}"))?;
        let template = template_of(&run);
        // A judgment that escalated is the person's question, and the run stays
        // where it is until they answer it.
        if run
            .unspent_verdict(&run.stage)
            .is_some_and(|verdict| !verdict.verdict.allows_a_move())
        {
            return Ok(true);
        }
        if let Some(to) = to.map(str::trim).filter(|to| !to.is_empty()) {
            // The last move's `confirm` gate (ADR 0058): the reviewer certifies
            // the work, and finishing it is the person's word.
            if self.awaiting_person(id, to, edge).unwrap_or(false) {
                return Ok(true);
            }
            // An exhausted loop asks what to do instead of another round —
            // that answer is not the worker's either.
            if let Some(edge) = clean_edge(edge)
                && let Some(limit) = template.loop_limit(&edge)
                && run.loop_count(&edge) >= limit
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Write down that the run's own chat was woken about an exception (issue
    /// #301): the row is durable, so a restart does not say the same thing
    /// twice and a reader can see the run is waiting on somebody rather than
    /// stalled. The refusal is kept in its own words.
    ///
    /// `for_person` says whose wait it is: a step only the person can take is
    /// one the task stands `waitingUser` for (issue #339), and the row is what
    /// a restart reads to say so again.
    pub fn note_attention(
        &self,
        id: &str,
        stage: &str,
        reason: &str,
        for_person: bool,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let stage = stage.trim().to_string();
        let reason: String = reason.trim().chars().take(2_000).collect();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            run.attention = Some(WorkflowAttention {
                stage,
                reason,
                for_person,
                request_id: None,
                at: now,
            });
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Drop the exception a run left on a stage without moving or rewinding it
    /// (issue #1041): closing the task that walks the run ends a wait the task
    /// can no longer own, while the stage and history stay exactly as they are.
    pub fn clear_attention(&self, id: &str, now: DateTime<Utc>) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if run.attention.take().is_some() {
                run.updated_at = now;
            }
            Ok(run.clone())
        })
    }

    /// Link the person-wait row to the generic approval card that carries
    /// the decision (issue #745), so the sidebar's attention and the ledger
    /// name the same request rather than keeping two independent truths.
    pub fn link_attention_request(
        &self,
        id: &str,
        stage: &str,
        request_id: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let stage = stage.trim().to_string();
        let request_id = request_id.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if let Some(attention) = run.attention.as_mut()
                && attention.stage.eq_ignore_ascii_case(&stage)
            {
                attention.request_id = Some(request_id);
                run.updated_at = now;
            }
            Ok(run.clone())
        })
    }

    /// Record a stage transition: the run moves to `to`, the edge it crossed
    /// (when it named one) is counted up, and the step joins the history.
    pub fn advance(
        &self,
        id: &str,
        to: &str,
        edge: Option<&str>,
        note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let to = to.trim().to_string();
        if to.is_empty() {
            return Err("advance needs the stage to move to".into());
        }
        let edge = clean_edge(edge);
        let note = clean_note(note.map(str::to_string));
        // The validation and the move happen under the ledger's one lock: two
        // callers that both read `review` cannot both be told their move landed.
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let plan = Self::check_move(run, &to, edge)?;
            apply_move(run, plan, note, now);
            Ok(run.clone())
        })
    }

    /// The run as it stands, once `advance` to `to` would be accepted: what the
    /// engine reads before it publishes a stage's forge steps, so a move that
    /// will be refused does not write to the forge first (issue #292).
    ///
    /// Read-only, and the answer is only ever a hint: `advance` validates again
    /// under the lock, and it is that answer which decides whether the run
    /// moved.
    pub fn preview_advance(
        &self,
        id: &str,
        to: &str,
        edge: Option<&str>,
    ) -> Result<WorkflowRun, String> {
        self.preview_advance_with_trigger(id, to, edge)
            .map(|(run, _)| run)
    }

    /// The same preview, plus the trigger the move is taken on: the manual
    /// advance's publication gate must read the trigger the verdict bound it
    /// to, so a conclusion skips `publish-pr` and a `merge-pr` runs only on
    /// the move the decision allows.
    pub fn preview_advance_with_trigger(
        &self,
        id: &str,
        to: &str,
        edge: Option<&str>,
    ) -> Result<(WorkflowRun, TransitionOn), String> {
        let to = to.trim();
        if to.is_empty() {
            return Err("advance needs the stage to move to".into());
        }
        let run = self
            .get(id)
            .ok_or_else(|| format!("no such workflow run: {id}"))?;
        let plan = Self::check_move(&run, to, clean_edge(edge))?;
        Ok((run, plan.on))
    }

    /// Write down one declared forge step's outcome for a stage visit (issue
    /// #292): the report the move was gated on.
    ///
    /// A step the forge took is recorded at most once per stage visit — a
    /// retried move reads the URL back rather than opening a second pull
    /// request — and a refusal is recorded too, because the run is still where
    /// it was and the ledger has to say why.
    pub fn record_publication(
        &self,
        id: &str,
        row: WorkflowPublication,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        let mut row = row;
        row.detail = row.detail.trim().chars().take(500).collect();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if row.published
                && let Some(existing) = run.publication(&row.stage, row.visit, row.step)
            {
                return Err(format!(
                    "`{}` was already published for `{}` visit {} ({})",
                    row.step.as_str(),
                    row.stage,
                    row.visit,
                    existing.url.as_deref().unwrap_or("no url")
                ));
            }
            run.publications.push(row);
            if run.publications.len() > KEEP_PUBLICATIONS {
                let excess = run.publications.len() - KEEP_PUBLICATIONS;
                run.publications.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Declare an open durable wait on a run (issue #845). Refused by name for
    /// a duplicate subject (same kind + subject), for a run past the open-wait
    /// cap, and for a finished run.
    pub fn start_wait(
        &self,
        run_id: &str,
        new: NewWait,
        now: DateTime<Utc>,
    ) -> Result<(WorkflowRun, WorkflowWait), String> {
        let run_id = run_id.to_string();
        let reason: String = new.reason.trim().chars().take(2_000).collect();
        if reason.is_empty() {
            return Err("a wait needs a `reason`: why the run is parking".into());
        }
        let expect = new.expect.trim().to_string();
        if expect.is_empty() {
            return Err("a wait needs an `expect`: the named outcome that satisfies it".into());
        }
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == run_id)
                .ok_or_else(|| format!("no such workflow run: {run_id}"))?;
            if template_of(run).is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {run_id} is finished in stage `{}`: it declares no wait",
                    run.stage
                ));
            }
            let open: Vec<&WorkflowWait> =
                run.waits.iter().filter(|w| w.status.is_open()).collect();
            if let Some(existing) = open
                .iter()
                .find(|wait| wait.same_subject(new.kind, &new.subject))
            {
                return Err(format!(
                    "an open wait on the same subject is already on this run ({} on `{}`): \
                     wait for it to resolve, or cancel it before declaring another",
                    existing.id, existing.expect
                ));
            }
            if open.len() >= MAX_OPEN_WAITS {
                return Err(format!(
                    "this run already has {MAX_OPEN_WAITS} open waits ({}): the cap is small \
                     on purpose — cancel one before declaring another",
                    open.iter()
                        .map(|wait| wait.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            let wait = WorkflowWait {
                id: new.id,
                stage: run.stage.clone(),
                visit: run.visit_of(&run.stage),
                kind: new.kind,
                reason,
                subject: new.subject,
                expect,
                created_by: new.created_by,
                created_at: now,
                expires_at: new.expires_at,
                status: WaitStatus::Open,
                satisfied_at: None,
                evidence: None,
                last_observed: None,
                cancelled_reason: None,
                superseded_by: None,
                publish_retry: new.publish_retry,
            };
            run.waits.push(wait.clone());
            trim_waits(run);
            run.updated_at = now;
            Ok((run.clone(), wait))
        })
    }

    /// Record one failed publication attempt and declare the engine-managed
    /// `publishRetry` wait that will retry it (issue #911), under the ledger's
    /// one lock so a crash cannot leave the attempt without its retry.
    pub fn record_publication_and_start_wait(
        &self,
        run_id: &str,
        mut row: WorkflowPublication,
        new: NewWait,
        now: DateTime<Utc>,
    ) -> Result<(WorkflowRun, WorkflowWait), String> {
        let run_id = run_id.to_string();
        let reason: String = new.reason.trim().chars().take(2_000).collect();
        if reason.is_empty() {
            return Err("a wait needs a `reason`: why the run is parking".into());
        }
        let expect = new.expect.trim().to_string();
        if expect.is_empty() {
            return Err("a wait needs an `expect`: the named outcome that satisfies it".into());
        }
        row.detail = row.detail.trim().chars().take(500).collect();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == run_id)
                .ok_or_else(|| format!("no such workflow run: {run_id}"))?;
            if template_of(run).is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {run_id} is finished in stage `{}`: it declares no wait",
                    run.stage
                ));
            }
            let open: Vec<&WorkflowWait> =
                run.waits.iter().filter(|wait| wait.status.is_open()).collect();
            if let Some(existing) = open
                .iter()
                .find(|wait| wait.same_subject(new.kind, &new.subject))
            {
                return Err(format!(
                    "an open wait on the same subject is already on this run ({} on `{}`): \
                     wait for it to resolve, or cancel it before declaring another",
                    existing.id, existing.expect
                ));
            }
            if open.len() >= MAX_OPEN_WAITS {
                return Err(format!(
                    "this run already has {MAX_OPEN_WAITS} open waits ({})",
                    open.iter()
                        .map(|wait| wait.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            run.publications.push(row);
            if run.publications.len() > KEEP_PUBLICATIONS {
                let excess = run.publications.len() - KEEP_PUBLICATIONS;
                run.publications.drain(..excess);
            }
            let wait = WorkflowWait {
                id: new.id,
                stage: run.stage.clone(),
                visit: run.visit_of(&run.stage),
                kind: new.kind,
                reason,
                subject: new.subject,
                expect,
                created_by: new.created_by,
                created_at: now,
                expires_at: new.expires_at,
                status: WaitStatus::Open,
                satisfied_at: None,
                evidence: None,
                last_observed: None,
                cancelled_reason: None,
                superseded_by: None,
                publish_retry: new.publish_retry,
            };
            run.waits.push(wait.clone());
            trim_waits(run);
            run.updated_at = now;
            Ok((run.clone(), wait))
        })
    }

    /// Move an open `publishRetry` wait's next attempt forward (issue #911):
    /// the next window, attempt count, reason and last observation stay on the
    /// same durable row so a restart resumes the same retry budget.
    pub fn reschedule_publish_wait(
        &self,
        run_id: &str,
        wait_id: &str,
        retry_at: DateTime<Utc>,
        attempt: u32,
        reason: &str,
        observed: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let run_id = run_id.to_string();
        let wait_id = wait_id.to_string();
        let reason: String = reason.trim().chars().take(2_000).collect();
        let observed: String = observed.trim().chars().take(1_000).collect();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == run_id)
                .ok_or_else(|| format!("no such workflow run: {run_id}"))?;
            let Some(wait) = run
                .waits
                .iter_mut()
                .find(|wait| wait.id == wait_id && wait.status.is_open())
            else {
                return Err(format!(
                    "wait {wait_id} on run {run_id} is not open: it cannot be rescheduled"
                ));
            };
            wait.subject.time = Some(retry_at);
            wait.reason = reason;
            if !observed.is_empty() {
                wait.last_observed = Some(observed);
            }
            if let Some(retry) = wait.publish_retry.as_mut() {
                retry.attempt = attempt;
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Finish the move a `publishRetry` wait gated (issue #911): close the
    /// wait as satisfied with the publication evidence and take the declared
    /// transition in one ledger write, so a crash cannot close the wait without
    /// landing the move or move past the wait without recording it.
    pub fn advance_after_wait(
        &self,
        id: &str,
        wait_id: &str,
        evidence: &str,
        to: &str,
        edge: Option<&str>,
        note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(WorkflowRun, WorkflowWait), String> {
        let to = to.trim().to_string();
        if to.is_empty() {
            return Err("advance needs the stage to move to".into());
        }
        let edge = clean_edge(edge);
        let note = clean_note(note.map(str::to_string));
        let evidence: String = evidence.trim().chars().take(2_000).collect();
        let wait_id = wait_id.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let plan = Self::check_move(run, &to, edge)?;
            let Some(wait) = run
                .waits
                .iter_mut()
                .find(|wait| wait.id == wait_id && wait.status.is_open())
            else {
                return Err(format!("wait {wait_id} is no longer open: the move was not taken"));
            };
            wait.status = WaitStatus::Satisfied;
            wait.satisfied_at = Some(now);
            wait.evidence = Some(evidence);
            let closed = wait.clone();
            apply_move(run, plan, note, now);
            Ok((run.clone(), closed))
        })
    }

    /// Close one open wait on the record (issue #845). Only an open wait moves:
    /// a second caller reaching an already-closed row gets `None`, which is
    /// what makes the close (and the wake it gates) exactly-once.
    pub fn close_wait(
        &self,
        run_id: &str,
        wait_id: &str,
        status: WaitStatus,
        evidence: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<(WorkflowRun, WorkflowWait)>, String> {
        let run_id = run_id.to_string();
        let wait_id = wait_id.to_string();
        let evidence: String = evidence.trim().chars().take(2_000).collect();
        let (run, closed) = self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == run_id)
                .ok_or_else(|| format!("no such workflow run: {run_id}"))?;
            let Some(wait) = run.waits.iter_mut().find(|wait| wait.id == wait_id) else {
                return Ok((run.clone(), None));
            };
            if !wait.status.is_open() {
                return Ok((run.clone(), None));
            }
            wait.status = status;
            wait.satisfied_at = Some(now);
            wait.evidence = Some(evidence);
            let row = wait.clone();
            run.updated_at = now;
            Ok((run.clone(), Some(row)))
        })?;
        Ok(closed.map(|wait| (run, wait)))
    }

    /// Update the last-observed summary an open wait carries (issue #845):
    /// status and timeout evidence read it without asking the forge again.
    pub fn observe_wait(
        &self,
        run_id: &str,
        wait_id: &str,
        observed: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let run_id = run_id.to_string();
        let wait_id = wait_id.to_string();
        let observed: String = observed.trim().chars().take(1_000).collect();
        if observed.is_empty() {
            return Ok(false);
        }
        let changed = self
            .get(&run_id)
            .and_then(|run| run.waits.iter().find(|w| w.id == wait_id).cloned())
            .is_some_and(|wait| {
                wait.status.is_open() && wait.last_observed.as_deref() != Some(observed.as_str())
            });
        if !changed {
            return Ok(false);
        }
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == run_id)
                .ok_or_else(|| format!("no such workflow run: {run_id}"))?;
            if let Some(wait) = run.waits.iter_mut().find(|wait| wait.id == wait_id)
                && wait.status.is_open()
            {
                wait.last_observed = Some(observed);
                run.updated_at = now;
            }
            Ok(())
        })?;
        Ok(true)
    }

    /// Cancel one open wait by id/prefix, or every open wait when none is
    /// named (issue #845), recording the reason.
    pub fn cancel_waits(
        &self,
        run_id: &str,
        wait_id: Option<&str>,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<(WorkflowRun, Vec<WorkflowWait>), String> {
        let run_id = run_id.to_string();
        let named = wait_id
            .map(str::trim)
            .filter(|named| !named.is_empty())
            .map(str::to_string);
        let reason: String = reason.trim().chars().take(2_000).collect();
        if reason.is_empty() {
            return Err("cancelling a wait needs a `reason`: why it was disarmed".into());
        }
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == run_id)
                .ok_or_else(|| format!("no such workflow run: {run_id}"))?;
            let target = match named.as_deref() {
                Some(named) => {
                    let wait = run
                        .wait_by_id(named)
                        .ok_or_else(|| format!("no such wait on run {run_id}: {named}"))?
                        .clone();
                    if !wait.status.is_open() {
                        return Err(format!(
                            "wait `{}` is already {}: there is nothing to cancel",
                            wait.id,
                            wait.status.as_str()
                        ));
                    }
                    vec![wait.id]
                }
                None => run.open_waits().map(|wait| wait.id.clone()).collect(),
            };
            if target.is_empty() {
                return Err(format!("workflow run {run_id} has no open wait to cancel"));
            }
            let mut cancelled = Vec::new();
            for id in target {
                if let Some(wait) = run.waits.iter_mut().find(|wait| wait.id == id)
                    && wait.status.is_open()
                {
                    wait.status = WaitStatus::Cancelled;
                    wait.satisfied_at = Some(now);
                    wait.cancelled_reason = Some(reason.clone());
                    wait.evidence = Some(format!("cancelled: {reason}"));
                    cancelled.push(wait.clone());
                }
            }
            run.updated_at = now;
            Ok((run.clone(), cancelled))
        })
    }

    /// Every open wait in the ledger with the run it belongs to (issue #845):
    /// what the supervisor arms and the event intake matches.
    pub fn open_waits(&self) -> Vec<(WorkflowRun, WorkflowWait)> {
        let runs = lock(&self.inner.state);
        runs.runs
            .iter()
            .flat_map(|run| {
                run.open_waits()
                    .cloned()
                    .map(|wait| (run.clone(), wait))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Record a run's start-time forge steps on it (issue #362): one write for
    /// the rows `publish_start` collected before the run existed, so a run is
    /// never on disk without the issue it was filed as.
    ///
    /// Same bound and same order as [`WorkflowStore::record_publication`]: the
    /// rows are old enough to be trimmed like any other, and the detail is cut
    /// to what the ledger keeps.
    pub fn record_publications(
        &self,
        id: &str,
        rows: Vec<WorkflowPublication>,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            for mut row in rows {
                row.detail = row.detail.trim().chars().take(500).collect();
                run.publications.push(row);
            }
            if run.publications.len() > KEEP_PUBLICATIONS {
                let excess = run.publications.len() - KEEP_PUBLICATIONS;
                run.publications.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Apply a change under the ledger's one lock and write the whole state
    /// before the next caller sees it. A refused change and a failed write both
    /// leave the file and the in-memory rows as they were, so nobody is told a
    /// move landed that a restart would not find.
    fn update<T>(&self, change: impl FnOnce(&mut State) -> Result<T, String>) -> Result<T, String> {
        let mut state = lock(&self.inner.state);
        let mut next = state.clone();
        let out = change(&mut next)?;
        prune(&mut next);
        self.write(&next)?;
        *state = next;
        let _ = self.inner.changed.send_modify(|n| *n = n.wrapping_add(1));
        Ok(out)
    }

    fn write(&self, state: &State) -> Result<(), String> {
        let path = &self.inner.path;
        let written = serde_json::to_vec(state)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, path)
            });
        written.map_err(|error| {
            tracing::error!(%error, "workflows weren't saved");
            format!("the workflow ledger could not be saved: {error}")
        })
    }
}

/// Whether a caller's `child` names this child: its id, its chat, or the label
/// the caller gave it.
fn slot_matches(slot: &WorkflowChild, named: &str) -> bool {
    slot.id == named || slot.chat_id == named || slot.label.eq_ignore_ascii_case(named)
}

/// How a join reads in a refusal: `join all`, or `join quorum 2/3`.
fn join_line(fanout: &WorkflowFanOut) -> String {
    match fanout.join {
        JoinRule::Quorum => format!("join quorum {}/{}", fanout.quorum, fanout.children.len()),
        other => format!("join {}", other.as_str()),
    }
}

/// A child's handover, bounded: the file is where the evidence lives.
fn bound_child(content: &str) -> String {
    if content.len() <= CHILD_BYTES {
        return content.to_string();
    }
    let mut end = CHILD_BYTES;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    content[..end].to_string()
}

/// Trimmed, non-empty, bounded: what a criterion may be.
fn clean_criteria(criteria: &[String]) -> Vec<String> {
    criteria
        .iter()
        .map(|criterion| criterion.trim())
        .filter(|criterion| !criterion.is_empty())
        .take(50)
        .map(|criterion| criterion.chars().take(500).collect::<String>())
        .collect()
}

/// A deliverable's content, bounded: the ledger keeps a handover, not a
/// transcript, and the file is where the evidence actually lives.
fn bound_artifact(content: &str) -> String {
    if content.len() <= ARTIFACT_BYTES {
        return content.to_string();
    }
    let mut end = ARTIFACT_BYTES;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    content[..end].to_string()
}

fn clean_note(note: Option<String>) -> Option<String> {
    note.map(|note| note.trim().to_string())
        .filter(|note| !note.is_empty())
        .map(|note| note.chars().take(2_000).collect())
}

/// The loop edge a caller named, trimmed and owned: `None` when it named none.
fn clean_edge(edge: Option<&str>) -> Option<String> {
    edge.map(str::trim)
        .filter(|edge| !edge.is_empty())
        .map(str::to_string)
}

/// The last gate a `confirm` run stands at, and the pull request the person's
/// own merge would settle it with (issue #354): what the caller asks the forge
/// about, and what it records the person's verdict for when the forge says yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonMerge {
    /// The pull request this run published.
    pub url: String,
    /// The stage the run is in (`merge-proposal` in the bundled template).
    pub stage: String,
    /// The stage the person's word moves it to, and the edge that crosses it.
    pub to: String,
    pub edge: Option<String>,
}

/// A move `advance` would accept: what the checks settled, before anything is
/// written (issue #292 — the engine publishes on this plan, then moves).
#[derive(Debug)]
struct PlannedMove {
    from: String,
    to: String,
    edge: Option<String>,
    /// The trigger the move is taken on, as the template declares it: what
    /// the publication gate reads to tell a conclusion from a proposal.
    on: TransitionOn,
    /// The judgment the move consumes, when the stage it leaves is judged.
    verdict: Option<String>,
}

/// The run as it would be with the person's `advance` recorded for `stage`: a
/// copy, so the caller can ask what a move would do after the decision without
/// writing a verdict nobody made (issue #338).
fn person_word(
    run: &WorkflowRun,
    stage: &str,
    outcome: Option<&str>,
    now: DateTime<Utc>,
) -> WorkflowRun {
    let mut given = run.clone();
    given.verdicts.push(WorkflowVerdict {
        id: "person-word".into(),
        stage: stage.to_string(),
        verdict: Verdict::Advance,
        outcome: outcome.map(str::to_string),
        reason: String::new(),
        inputs: Vec::new(),
        scores: Vec::new(),
        judge: "person".into(),
        thread: None,
        subbot: None,
        at: now,
    });
    given
}

/// Apply a checked move: the crossing is counted, the run stands in the new
/// stage, and the step joins the history. Open waits declared by the stage it
/// leaves are superseded without a wake — a wait from stage X never fires into
/// stage Y (issue #845).
fn apply_move(run: &mut WorkflowRun, plan: PlannedMove, note: Option<String>, now: DateTime<Utc>) {
    if let Some(edge) = &plan.edge {
        let count = run.loop_count(edge);
        run.loops.insert(edge.clone(), count.saturating_add(1));
    }
    for wait in run.waits.iter_mut().filter(|wait| wait.status.is_open()) {
        wait.status = WaitStatus::Superseded;
        wait.satisfied_at = Some(now);
        wait.evidence = Some(format!(
            "stage moved from `{}` to `{}`",
            plan.from, plan.to
        ));
        wait.superseded_by = Some(format!("stage:{}", plan.to));
    }
    run.stage = plan.to.clone();
    // A deposited destination belongs to the gate the run just passed; it is
    // consumed by the move and never leaks into the next stage (issue #1206).
    run.destination = None;
    // The exception the parent was woken about belonged to the stage the run
    // just left: a move is the answer, so a later visit raises its own (issue
    // #301).
    run.attention = None;
    run.history.push(WorkflowStep {
        from: Some(plan.from),
        to: plan.to,
        edge: plan.edge,
        note,
        verdict: plan.verdict,
        at: now,
    });
    if run.history.len() > KEEP_STEPS {
        let excess = run.history.len() - KEEP_STEPS;
        run.history.drain(..excess);
    }
    run.updated_at = now;
}

/// The first unfinished row a predicate matches, read straight from a state
/// that is already locked (what `start` refuses by).
fn unfinished<'a>(
    state: &'a State,
    matches: impl Fn(&WorkflowRun) -> bool,
) -> Option<&'a WorkflowRun> {
    state
        .runs
        .iter()
        .filter(|run| matches(run) && !template_of(run).is_finished(&run.stage))
        .next()
}

/// Keep the ledger bounded: unfinished runs always stay, finished ones go
/// oldest first past [`KEEP_FINISHED`].
/// Bound one run's wait rows, never dropping an open one.
fn trim_waits(run: &mut WorkflowRun) {
    while run.waits.len() > KEEP_WAITS {
        let Some(index) = run.waits.iter().position(|wait| !wait.status.is_open()) else {
            break;
        };
        run.waits.remove(index);
    }
}

fn prune(state: &mut State) {
    for run in state.runs.iter_mut() {
        trim_waits(run);
        if run.fanouts.len() > KEEP_FANOUTS {
            let excess = run.fanouts.len() - KEEP_FANOUTS;
            run.fanouts.drain(..excess);
        }
    }
    let finished: usize = state
        .runs
        .iter()
        .filter(|run| template_of(run).is_finished(&run.stage))
        .count();
    if finished <= KEEP_FINISHED {
        return;
    }
    let mut excess = finished - KEEP_FINISHED;
    state.runs.retain(|run| {
        if excess > 0 && template_of(run).is_finished(&run.stage) {
            excess -= 1;
            return false;
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::BotStore;
    use zeron_proto::workflow::{IMPLEMENTER_ROLE, REVIEWER_ROLE};

    fn store(dir: &Path) -> WorkflowStore {
        WorkflowStore::open(dir)
    }

    /// A minimal ledger row for selection tests: the template's entry stage
    /// or `stage`, with a frozen template and no history.
    fn row_for_template(template: &WorkflowTemplate, stage: &str) -> WorkflowRun {
        let now = Utc::now();
        WorkflowRun {
            id: "workflow-test".into(),
            task_id: "chat:test".into(),
            chat_id: Some("test".into()),
            cwd: None,
            workflow: template.id.clone(),
            path: None,
            destination: None,
            template: Some(template.clone()),
            stage: stage.into(),
            criteria_frozen_at: Some(now),
            criteria: vec!["tests pass".into()],
            loops: Default::default(),
            history: vec![WorkflowStep {
                from: None,
                to: stage.into(),
                edge: None,
                note: None,
                verdict: None,
                at: now,
            }],
            artifacts: Vec::new(),
            verdicts: Vec::new(),
            threads: Vec::new(),
            fanouts: Vec::new(),
            publications: Vec::new(),
            attention: None,
            waits: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    fn new_run(task: &str, chat: &str) -> NewRun {
        NewRun {
            task_id: task.into(),
            chat_id: Some(chat.into()),
            cwd: None,
            workflow: "development".into(),
            path: None,
            start: None,
            template: None,
            criteria: vec!["tests pass".into(), "the issue's list is covered".into()],
            note: None,
        }
    }

    /// Hand over every deliverable the run's current stage declares, as the
    /// work context does before it asks for a move.
    fn hand_over(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        let mut out = run.clone();
        for name in template_of(run).produces(&run.stage) {
            out = store
                .record_artifact(
                    &run.id,
                    name,
                    Some("what the stage produced"),
                    "the evidence, in full",
                    run.chat_id.as_deref().unwrap_or("chat"),
                    now,
                )
                .unwrap();
        }
        out
    }

    /// Leave an unjudged stage the way the engine will: hand over its
    /// deliverables, then take the `deliverables` transition it declares.
    fn walked(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        let run = hand_over(store, run, now);
        let template = template_of(&run);
        let step = template
            .transition(&run.stage, TransitionOn::Deliverables)
            .expect("the stage declares a deliverables step");
        store
            .advance(&run.id, &step.to, step.edge.as_deref(), None, now)
            .unwrap()
    }

    /// The reviewer thread's pass on a judged stage, without moving the run:
    /// what a test that hands the route a named outcome starts from.
    fn reviewed_impl(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        if !template_of(run).is_judged(&run.stage) {
            return run.clone();
        }
        if store
            .get(&run.id)
            .is_some_and(|now| now.unspent_verdict(&run.stage).is_none())
        {
            store
                .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
                .expect("a review is allowed");
        }
        run.clone()
    }

    /// A copy of a template with its entry `triage` gate bypassed for the
    /// behavior tests: they start at the subgraph stage they are exercising,
    /// while the gate itself is covered by its own tests against the real
    /// template (issue #810).
    fn without_triage(mut template: WorkflowTemplate) -> WorkflowTemplate {
        if !template.entry.eq_ignore_ascii_case("triage") {
            return template;
        }
        template.entry = "implement".into();
        for path in &mut template.paths {
            path.entry = match path.name.as_str() {
                "feature" | "visual-parity" => "implement",
                "bug-fix" => "reproduce",
                "perf" => "baseline",
                "why" => "observe",
                "refactoring" => "characterize",
                "swarm-race" => "attempt",
                "prototype" => "prototype",
                "spec" => "spec",
                "eval" => "eval",
                _ => path.entry.as_str(),
            }
            .to_string();
        }
        template
    }

    /// Start a run with the entry gate bypassed so a unit test lands on the
    /// stage it is about; the gate's own route is tested separately.
    fn start_routed(
        store: &WorkflowStore,
        mut new: NewRun,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let is_development = new.workflow.is_empty()
            || new.workflow.eq_ignore_ascii_case("development")
            || new.template.as_ref().is_some_and(|template| {
                template.id.eq_ignore_ascii_case("development")
                    || template.entry.eq_ignore_ascii_case("triage")
            });
        if is_development {
            match new.template.take() {
                Some(template) => new.template = Some(without_triage(template)),
                None => new.template = Some(without_triage(development_template())),
            }
        }
        store.start(new, now)
    }

    /// Ask for, and get, a pass from a context that is not this run's chat.
    fn judged(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        if !template_of(run).is_judged(&run.stage) {
            return run.clone();
        }
        if store
            .get(&run.id)
            .is_some_and(|now| now.unspent_verdict(&run.stage).is_none())
        {
            store
                .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
                .expect("a review is allowed");
        }
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "checked every frozen criterion",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap()
    }

    /// One full move: hand the stage over, get it judged when it declares a
    /// judgment, then advance. The verdict word and outcome follow the
    /// transition being crossed (issue #810).
    fn step(
        store: &WorkflowStore,
        run: &WorkflowRun,
        to: &str,
        edge: Option<&str>,
        now: DateTime<Utc>,
    ) -> WorkflowRun {
        let run = hand_over(store, run, now);
        if template_of(&run).is_judged(&run.stage) {
            if store
                .get(&run.id)
                .is_some_and(|now| now.unspent_verdict(&run.stage).is_none())
            {
                store
                    .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
                    .expect("a review is allowed");
                let template = template_of(&run);
                let step = template.transitions.iter().find(|step| {
                    step.from.eq_ignore_ascii_case(&run.stage)
                        && step.to.eq_ignore_ascii_case(to)
                        && match (edge, step.edge.as_deref()) {
                            (Some(asked), Some(declared)) => {
                                asked.eq_ignore_ascii_case(declared)
                            }
                            (None, _) => true,
                            (Some(_), None) => false,
                        }
                });
                let (verdict, outcome) = match step {
                    Some(step) if step.on == TransitionOn::LoopBack => {
                        (Verdict::LoopBack, None)
                    }
                    Some(step) if step.on == TransitionOn::Outcome => {
                        (Verdict::Advance, step.outcome.as_deref())
                    }
                    _ => (Verdict::Advance, None),
                };
                store
                    .record_verdict(
                        &run.id,
                        verdict,
                        outcome,
                        "checked every frozen criterion",
                        &[],
                        &[],
                        "judge-chat",
                        Some("judge-chat"),
                        Some("reviewer"),
                        now,
                    )
                    .unwrap();
            }
        }
        store.advance(&run.id, to, edge, None, now).unwrap()
    }

    #[test]
    fn a_run_starts_at_the_entry_stage_with_its_criteria_frozen() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        assert_eq!(run.stage, "implement");
        assert_eq!(run.workflow, "development");
        assert!(run.criteria_frozen());
        assert_eq!(run.criteria.len(), 2);
        assert_eq!(run.history.len(), 1);
        assert!(store.path().ends_with("workflows.json"));
    }

    #[test]
    fn a_frozen_run_refuses_to_rewrite_its_criteria() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let refused = store
            .freeze_criteria(&run.id, &["something easier".into()], now)
            .unwrap_err();
        assert!(refused.contains("read-only"), "{refused}");
        assert_eq!(store.get(&run.id).unwrap().criteria, run.criteria);
    }

    #[test]
    fn criteria_are_frozen_once_when_a_run_started_without_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut new = new_run("chat:t1", "t1");
        new.criteria = vec![];
        let run = start_routed(&store, new, now).unwrap();
        assert!(!run.criteria_frozen());
        let frozen = store
            .freeze_criteria(&run.id, &["tests pass".into()], now)
            .unwrap();
        assert!(frozen.criteria_frozen());
        assert!(
            store
                .freeze_criteria(&run.id, &["other".into()], now)
                .is_err()
        );
    }

    #[test]
    fn loop_counts_only_go_up_and_stages_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let run = step(&store, &run, "fix", Some("review-fix"), now);
        let run = step(&store, &run, "review", Some("fix-review"), now);
        let run = step(&store, &run, "fix", Some("review-fix"), now);
        assert_eq!(run.loop_count("review-fix"), 2);
        assert_eq!(run.stage, "fix");
        // A stage the workflow does not declare is refused by name.
        let refused = store
            .advance(&run.id, "shipping", None, None, now)
            .unwrap_err();
        assert!(refused.contains("is not a stage"), "{refused}");
        // The stage it is already in is not a move.
        assert!(store.advance(&run.id, "fix", None, None, now).is_err());
    }

    #[test]
    fn a_capped_loop_refuses_the_crossing_after_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let template = development_template();
        assert_eq!(template.loop_limit("review-fix"), Some(3));
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let mut run = step(&store, &run, "review", Some("implement-review"), now);
        // The skill's three rounds, and every one of them lands.
        for round in 1..=3 {
            run = step(&store, &run, "fix", Some("review-fix"), now);
            assert_eq!(run.loop_count("review-fix"), round);
            run = step(&store, &run, "review", Some("fix-review"), now);
        }
        // The fourth is refused by name, and nothing is counted or moved.
        let refused = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap_err();
        assert!(refused.contains("needs a judgment verdict"), "{refused}");
        assert!(refused.contains("reviewer thread"), "{refused}");
        let unchanged = store.get(&run.id).unwrap();
        assert_eq!(unchanged.stage, "review");
        assert_eq!(unchanged.loop_count("review-fix"), 3);
        // The entry step, implement → review, and three fix rounds of two moves.
        assert_eq!(unchanged.history.len(), 1 + 1 + 6);
        // A fourth LoopBack is not counted: the declared `on_exhaust:
        // review-merge` fallback moves the run to its proposal instead.
        let judged_again = store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                None,
                "the same finding is still open",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        assert_eq!(judged_again.loop_count("review-fix"), 3);
        let refused = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap_err();
        assert!(refused.contains("exhausted"), "{refused}");
        assert!(refused.contains("merge-proposal"), "{refused}");
        let moved = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "merge-proposal");
        assert_eq!(moved.loop_count("review-fix"), 3);
    }

    #[test]
    fn a_differently_cased_edge_counts_and_caps_on_the_workflows_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let mut run = step(&store, &run, "review", Some("Implement-Review"), now);
        assert_eq!(run.loop_count("implement-review"), 1);
        assert_eq!(
            run.history.last().unwrap().edge.as_deref(),
            Some("implement-review")
        );
        // Each round spelled the caller's way, stored the workflow's way: a
        // differently-cased edge is the same edge, so it is the one the cap
        // watches rather than a second key nothing limits.
        for round in 1..=3 {
            run = step(&store, &run, "fix", Some("Review-Fix"), now);
            assert_eq!(run.loop_count("review-fix"), round);
            assert!(!run.loops.contains_key("Review-Fix"), "{:?}", run.loops);
            assert_eq!(
                run.history.last().unwrap().edge.as_deref(),
                Some("review-fix")
            );
            run = step(&store, &run, "review", Some("Fix-Review"), now);
        }
        // A fourth round: the verdict is recorded (the judge spelled the edge
        // the caller's way) and the cap still refuses the crossing.
        store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                None,
                "still open",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let refused = store
            .advance(&run.id, "fix", Some("REVIEW-FIX"), None, now)
            .unwrap_err();
        assert!(refused.contains("exhausted"), "{refused}");
        assert!(refused.contains("merge-proposal"), "{refused}");
        let moved = store
            .advance(&run.id, "merge-proposal", Some("REVIEW-MERGE"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "merge-proposal");
        assert_eq!(moved.loop_count("review-fix"), 3);
        // Three canonical keys and nothing else: `implement-review`,
        // `review-fix`, `fix-review`, plus the proposal edge.
        assert!(!moved.loops.contains_key("Review-Fix"), "{:?}", moved.loops);
        assert!(!moved.loops.contains_key("REVIEW-MERGE"), "{:?}", moved.loops);
        assert_eq!(moved.history.len(), 1 + 1 + 6 + 1);
    }

    #[test]
    fn a_finished_run_does_not_move_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        // The bundled template is `auto` (issue #379): the reviewer's verdict
        // is the approval, the agent's receipt hands over the merge stage, and
        // the move into `done` goes through on its own.
        let run = at_the_merge_proposal(&store, now);
        let run = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap();
        let run = record_merge(&store, &run, now);
        let run = store
            .advance(&run.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert!(template_of(&run).is_finished(&run.stage));
        let refused = store
            .advance(&run.id, "implement", None, None, now)
            .unwrap_err();
        assert!(refused.contains("does not move again"), "{refused}");
    }

    /// Ask for, and get, a pass from the run's reviewer thread: the identity a
    /// judged stage actually moves on.
    fn reviewed(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        if !template_of(run).is_judged(&run.stage) {
            return run.clone();
        }
        if run.thread(REVIEWER_ROLE).is_none() {
            store
                .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
                .expect("a review is allowed");
        }
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "checked every frozen criterion",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap()
    }

    /// Walk the bundled workflow to `merge-proposal` with the reviewer's
    /// verdicts only: the state the last move is asked for from.
    fn at_the_merge_proposal(store: &WorkflowStore, now: DateTime<Utc>) -> WorkflowRun {
        at_the_merge_proposal_of(store, development_template(), now)
    }

    /// The same walk on a template the test chooses: what the two merge modes
    /// are compared on, one template apart.
    fn at_the_merge_proposal_of(
        store: &WorkflowStore,
        template: WorkflowTemplate,
        now: DateTime<Utc>,
    ) -> WorkflowRun {
        let mut new = new_run("chat:t1", "t1");
        new.template = Some(template);
        let run = start_routed(&store, new, now).unwrap();
        let run = hand_over(store, &run, now);
        let run = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        let run = reviewed(store, &run, now);
        let run = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap();
        let run = hand_over(store, &run, now);
        reviewed(store, &run, now)
    }

    /// The bundled template with its mode spelled `confirm`: what a template
    /// still asks for when the person must decide.
    fn confirm_template() -> WorkflowTemplate {
        let mut template = development_template();
        template.merge_mode = MergeMode::Confirm;
        template
    }

    /// Record the agent's verified merge receipt in the merge stage, with the
    /// approval verdict the test's walk already put on the run (issue #844).
    fn record_merge(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        store
            .record_merge_receipt(
                &run.id,
                "https://github.com/acme/zeron/pull/1",
                None,
                Some("scripted merge"),
                Some("chat:t1"),
                now,
            )
            .unwrap()
    }

    #[test]
    fn a_confirm_workflow_waits_for_the_person_and_takes_their_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = at_the_merge_proposal_of(&store, confirm_template(), now);
        assert_eq!(run.stage, "merge-proposal");
        // The reviewer passed the proposal; no person has spoken.
        let refused = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("confirm"), "{refused}");
        assert!(refused.contains("person"), "{refused}");
        assert_eq!(store.get(&run.id).unwrap().stage, "merge-proposal");
        // A person who says "not yet" keeps it there too, and their verdict is
        // the one the next move reads.
        let escalated = store
            .record_verdict(
                &run.id,
                Verdict::Escalate,
                None,
                "I have not looked at the numbers",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        assert_eq!(
            escalated
                .unspent_person_verdict("merge-proposal")
                .map(|v| v.verdict),
            Some(Verdict::Escalate)
        );
        let refused = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("escalate"), "{refused}");
        // A person's `loopBack` is a request for another round, never consent to
        // finish (issue #312 review): the move is refused by name and the run
        // stays put.
        let looped_back = store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                None,
                "not yet: rework the numbers",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        assert_eq!(
            looped_back
                .unspent_person_verdict("merge-proposal")
                .map(|v| v.verdict),
            Some(Verdict::LoopBack)
        );
        let refused = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("loopBack"), "{refused}");
        assert_eq!(store.get(&run.id).unwrap().stage, "merge-proposal");
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "I approve the merge",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let merging = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap();
        assert_eq!(merging.stage, "merge");
        assert_eq!(merging.loop_count("merge-proposal-merge"), 1);
        // The receipt is the handover; the person is not asked twice.
        let receipt = record_merge(&store, &merging, now);
        assert_eq!(receipt.stage, "merge");
        let expected_person = merging
            .verdicts
            .iter()
            .rev()
            .find(|verdict| verdict.is_person())
            .unwrap()
            .id
            .clone();
        assert_eq!(
            receipt
                .merge_approval_verdict(&template_of(&receipt))
                .ok()
                .map(|verdict| verdict.id.as_str()),
            Some(expected_person.as_str())
        );
        let done = store
            .advance(&run.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");
        assert_eq!(done.loop_count("merge-done"), 1);
    }

    #[test]
    fn a_merge_receipt_refuses_a_missing_or_wrong_mode_approval_and_a_second_receipt() {
        let now = Utc::now();

        // An `auto` run whose move into `merge` consumed a person's verdict
        // rather than the reviewer's: no receipt can stand on it.
        {
            let dir = tempfile::tempdir().unwrap();
            let workflows = store(dir.path());
            let run = at_the_merge_proposal(&workflows, now);
            workflows
                .record_verdict(
                    &run.id,
                    Verdict::Advance,
                    None,
                    "a person's word on an auto run",
                    &[],
                    &[],
                    "person",
                    None,
                    None,
                    now,
                )
                .unwrap();
            let merging = workflows
                .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
                .unwrap();
            let refused = workflows
                .record_merge_receipt(
                    &merging.id,
                    "https://github.com/acme/zeron/pull/1",
                    None,
                    Some("gh pr merge"),
                    Some("chat:t1"),
                    now,
                )
                .unwrap_err();
            assert!(refused.contains("auto"), "{refused}");
            assert!(refused.contains("reviewer"), "{refused}");
            assert!(
                workflows
                    .get(&merging.id)
                    .unwrap()
                    .publications
                    .iter()
                    .all(|row| row.step != PublicationStep::Merge),
                "a refused receipt writes nothing"
            );
        }

        // A clean auto run records once; a second receipt for the same visit is
        // refused by name and changes nothing.
        {
            let dir = tempfile::tempdir().unwrap();
            let workflows = store(dir.path());
            let run = at_the_merge_proposal(&workflows, now);
            let merging = workflows
                .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
                .unwrap();
            let first = record_merge(&workflows, &merging, now);
            assert_eq!(
                first
                    .publications
                    .iter()
                    .filter(|row| row.step == PublicationStep::Merge)
                    .count(),
                1
            );
            let second = workflows
                .record_merge_receipt(
                    &merging.id,
                    "https://github.com/acme/zeron/pull/1",
                    None,
                    Some("gh pr merge"),
                    Some("chat:t1"),
                    now,
                )
                .unwrap_err();
            assert!(second.contains("already has a merge receipt"), "{second}");
            assert_eq!(
                workflows
                    .get(&merging.id)
                    .unwrap()
                    .publications
                    .iter()
                    .filter(|row| row.step == PublicationStep::Merge)
                    .count(),
                1
            );
        }

        // A run in its merge stage with no approval verdict on the entry move:
        // no receipt without an approval.
        {
            let dir = tempfile::tempdir().unwrap();
            let workflows = store(dir.path());
            let (template, _) = parse_template(
                "title: Merge Only\nentry: merge\nterminal: done\nstages: [merge, done]\n\
                 contracts:\n  - stage: merge\n    produces: [merge-receipt]\n\
                 transitions:\n  - from: merge\n    on: deliverables\n    to: done\n",
                "merge-only",
            )
            .unwrap();
            let mut bare = new_run("chat:bare-merge", "bare-merge");
            bare.template = Some(template);
            let bare = workflows.start(bare, now).unwrap();
            let refused = workflows
                .record_merge_receipt(
                    &bare.id,
                    "https://github.com/acme/zeron/pull/1",
                    None,
                    None,
                    None,
                    now,
                )
                .unwrap_err();
            assert!(refused.contains("no approval verdict"), "{refused}");
        }
    }

    #[test]
    fn the_bundled_workflow_finishes_on_the_reviewers_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        // The bundled template declares `auto` (issue #379), so nothing needs
        // to be set for the reviewer's verdict to be the last word.
        let run = at_the_merge_proposal(&store, now);
        assert_eq!(run.stage, "merge-proposal");
        assert_eq!(template_of(&run).merge_mode, MergeMode::Auto);
        let merging = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap();
        assert_eq!(merging.stage, "merge");
        let receipt = record_merge(&store, &merging, now);
        assert_eq!(receipt.stage, "merge");
        let done = store
            .advance(&run.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");
        assert_eq!(done.loop_count("merge-done"), 1);
        assert!(done.verdicts.iter().all(|verdict| !verdict.is_person()));
    }

    #[test]
    fn an_auto_workflow_finishes_on_the_reviewers_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut template = development_template();
        template.merge_mode = MergeMode::Auto;
        let run = at_the_merge_proposal_of(&store, template, now);
        // No person verdict: the reviewer's is what `auto` declared enough.
        let merging = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap();
        let receipt = record_merge(&store, &merging, now);
        let done = store
            .advance(&receipt.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");
        assert!(done.verdicts.iter().all(|verdict| !verdict.is_person()));
    }

    /// A path's `mergeMode` overrides the template's in every merge gate
    /// (issue #784): a path can require the person on an auto template, and a
    /// path can finish on the reviewer on a confirm template.
    #[test]
    fn a_paths_merge_mode_overrides_the_templates_in_the_merge_gate() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();

        // Template `auto`, but the `feature` path is `confirm`.
        let mut cautious = development_template();
        cautious
            .paths
            .iter_mut()
            .find(|path| path.name == "feature")
            .unwrap()
            .merge_mode = Some(MergeMode::Confirm);
        let mut new = new_run("chat:t1", "t1");
        new.template = Some(cautious);
        new.path = Some("feature".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = hand_over(&store, &run, now);
        let run = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        let run = reviewed(&store, &run, now);
        let run = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap();
        let run = hand_over(&store, &run, now);
        let run = reviewed(&store, &run, now);
        assert_eq!(run.stage, "merge-proposal");
        let refused = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("confirm"), "{refused}");
        assert!(refused.contains("person"), "{refused}");
        assert!(
            store
                .awaiting_person(&run.id, "merge", Some("merge-proposal-merge"))
                .unwrap(),
            "the path's confirm wait is the person's gate"
        );
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "I approve",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let merging = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap();
        let receipt = record_merge(&store, &merging, now);
        let done = store
            .advance(&receipt.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");

        // Template `confirm`, but the `feature` path is `auto`.
        let mut quick = development_template();
        quick.merge_mode = MergeMode::Confirm;
        quick
            .paths
            .iter_mut()
            .find(|path| path.name == "feature")
            .unwrap()
            .merge_mode = Some(MergeMode::Auto);
        let mut new = new_run("chat:t2", "t2");
        new.template = Some(quick);
        new.path = Some("feature".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = hand_over(&store, &run, now);
        let run = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        let run = reviewed(&store, &run, now);
        let run = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap();
        let run = hand_over(&store, &run, now);
        let run = reviewed(&store, &run, now);
        assert!(
            !store
                .awaiting_person(&run.id, "merge", Some("merge-proposal-merge"))
                .unwrap()
        );
        assert_eq!(store.person_merge_pending(&run.id).unwrap(), None);
        let merging = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap();
        let receipt = record_merge(&store, &merging, now);
        let done = store
            .advance(&receipt.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");
        assert!(done.verdicts.iter().all(|verdict| !verdict.is_person()));
    }

    /// Issue #1206: the working AI decides the next node dynamically, so a
    /// move to a stage with no declared transition out of the current stage is
    /// allowed when the deliverables are in. Path-scoped transitions still
    /// resolve through the run's path; templates with no transitions keep the
    /// compatibility path.
    #[test]
    fn a_manual_advance_may_take_a_dynamic_destination() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        // `implement` declares only `implement -> review`; the working AI may
        // still choose `fix` dynamically (issue #1206).
        let moved = store
            .advance(&run.id, "fix", None, None, now)
            .unwrap();
        assert_eq!(moved.stage, "fix");

        // A path modifier overrides an unqualified edge: on `tiny`,
        // `review -> done` is replaced by `review -> fix`, so `done` is not a
        // declared move on that path even though both stages are in its set.
        let yaml = "\
title: Routes
entry: implement
terminal: done
stages: [implement, review, fix, done]
paths:
  - name: feature
    entry: implement
    stages: [implement, review, done]
  - name: tiny
    entry: implement
    stages: [implement, review, fix, done]
transitions:
  - { from: implement, on: deliverables, to: review }
  - { from: review, on: advance, to: done }
  - { from: review, on: advance, to: fix, path: tiny }
  - { from: fix, on: deliverables, to: done }
";
        let (template, _) = parse_template(yaml, "routes").expect("the routes template loads");
        let mut tiny = row_for_template(&template, "review");
        tiny.path = Some("tiny".into());
        let refused = WorkflowStore::check_move(&tiny, "done", None)
            .err()
            .expect("an undeclared path-scoped move is refused");
        assert!(refused.contains("declared transition"), "{refused}");
        assert!(refused.contains("fix"), "{refused}");
        let mut feature = row_for_template(&template, "review");
        feature.path = Some("feature".into());
        assert!(WorkflowStore::check_move(&feature, "done", None).is_ok());

        // A template that declares no transitions keeps the compatibility walk.
        let (legacy, _) = parse_template(
            "title: Legacy\nentry: implement\nterminal: done\nstages: [implement, review, done]\n",
            "legacy",
        )
        .expect("the legacy template loads");
        let legacy_run = row_for_template(&legacy, "implement");
        assert!(WorkflowStore::check_move(&legacy_run, "review", None).is_ok());
    }

    #[test]
    fn a_task_has_one_unfinished_run_and_a_restart_finds_it() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        {
            let store = store(dir.path());
            let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
            step(&store, &run, "review", Some("implement-review"), now);
        }
        let reopened = store(dir.path());
        let run = reopened.of_task("chat:t1").expect("the run survived");
        assert_eq!(run.stage, "review");
        assert_eq!(run.loop_count("implement-review"), 1);
        // The same task cannot be started twice while it is unfinished.
        let refused = reopened.start(new_run("chat:t1", "t1"), now).unwrap_err();
        assert!(refused.contains("already has a run"), "{refused}");
        // Another task is another position.
        assert!(reopened.start(new_run("chat:t2", "t2"), now).is_ok());
    }

    #[test]
    fn a_chat_walks_one_run_even_when_the_task_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        assert!(store.start(new_run("the invoice work", "t1"), now).is_ok());
        // A different task id in the same chat is a second position a read could
        // not tell apart: refused, so `of_chat` has one answer.
        let refused = store
            .start(new_run("another task entirely", "t1"), now)
            .unwrap_err();
        assert!(
            refused.contains("this chat already walks a run"),
            "{refused}"
        );
        // The same task in another chat is a second position for one task too.
        let refused = store
            .start(new_run("the invoice work", "t2"), now)
            .unwrap_err();
        assert!(refused.contains("already has a run"), "{refused}");
    }

    #[test]
    fn an_edge_the_workflow_does_not_count_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        let refused = store
            .advance(&run.id, "review", Some("implement-reveiw"), None, now)
            .unwrap_err();
        assert!(refused.contains("is not an edge"), "{refused}");
        assert!(refused.contains("implement-review"), "{refused}");
        // Nothing moved, and nothing was counted.
        let unchanged = store.get(&run.id).unwrap();
        assert_eq!(unchanged.stage, "implement");
        assert!(unchanged.loops.is_empty());
        // The declared edges are the skill's, and they all count.
        let template = development_template();
        for edge in template.edges() {
            assert!(template.knows_edge(edge), "{edge}");
        }
    }

    #[test]
    fn two_writers_racing_out_of_one_stage_move_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        let store = std::sync::Arc::new(store);
        let moved = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut racers = Vec::new();
        for _ in 0..8 {
            let store = store.clone();
            let moved = moved.clone();
            let id = run.id.clone();
            racers.push(std::thread::spawn(move || {
                if store
                    .advance(&id, "review", Some("implement-review"), None, now)
                    .is_ok()
                {
                    moved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }));
        }
        for racer in racers {
            racer.join().unwrap();
        }
        // Validation runs under the same lock as the move: exactly one caller
        // was told the stage moved, and the ledger holds one step and one count.
        assert_eq!(moved.load(std::sync::atomic::Ordering::SeqCst), 1);
        let run = store.get(&run.id).unwrap();
        assert_eq!(run.stage, "review");
        assert_eq!(run.loop_count("implement-review"), 1);
        assert_eq!(run.history.len(), 2);
        // And on disk, not only in memory.
        assert!(WorkflowStore::open(dir.path()).get(&run.id).is_some());
    }

    #[test]
    fn an_unknown_workflow_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut new = new_run("chat:t1", "t1");
        new.workflow = "release-train".into();
        let refused = store.start(new, Utc::now()).unwrap_err();
        assert!(
            refused.contains("no such workflow `release-train`"),
            "{refused}"
        );
        assert!(refused.contains("development"), "{refused}");
    }

    #[test]
    fn a_template_description_defaults_to_its_title() {
        let (without, _) = parse_template(
            "title: Lint\nentry: run\nterminal: done\nstages: [run, done]\n",
            "lint",
        )
        .unwrap();
        assert_eq!(without.description, "Lint");
        assert_eq!(without.view()["description"], "Lint");
        let (with, _) = parse_template(
            "title: Lint\ndescription: Use for style checks.\nentry: run\n\
             terminal: done\nstages: [run, done]\n",
            "lint",
        )
        .unwrap();
        assert_eq!(with.description, "Use for style checks.");
        assert_eq!(with.view()["description"], "Use for style checks.");
        let (untitled, _) = parse_template(
            "entry: run\nterminal: done\nstages: [run, done]\n",
            "lint",
        )
        .unwrap();
        assert_eq!(untitled.description, "lint");
    }

    /// The procedure's YAML frontmatter is the first place a template's title
    /// and description come from; an old YAML file keeps answering as the
    /// fallback, and a template with neither still defaults to id/title. The
    /// procedure handed to a bot excludes the frontmatter.
    #[test]
    fn a_template_reads_title_and_description_from_procedure_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let yaml = "title: Legacy title\ndescription: Legacy description\n\
                    entry: run\nterminal: done\nstages: [run, done]\n";
        std::fs::write(workflows.join("lint.yaml"), yaml).unwrap();
        std::fs::write(
            workflows.join("lint.md"),
            "---\ntitle: Frontmatter title\ndescription: Frontmatter description\n---\n\
             # Lint\n\nUse it.\n",
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        assert!(library.rejected().is_empty(), "{:?}", library.rejected());
        let entry = library.get("lint").expect("the lint template");
        assert_eq!(entry.template.title, "Frontmatter title");
        assert_eq!(entry.template.description, "Frontmatter description");
        assert_eq!(entry.skill.as_deref(), Some("# Lint\n\nUse it.\n"));

        // Each field falls back independently: a frontmatter with only a title
        // still takes the old YAML description.
        std::fs::write(
            workflows.join("lint.md"),
            "---\ntitle: Only frontmatter title\n---\n# Lint\n",
        )
        .unwrap();
        let entry = TemplateLibrary::for_bot_home(dir.path())
            .get("lint")
            .unwrap()
            .clone();
        assert_eq!(entry.template.title, "Only frontmatter title");
        assert_eq!(entry.template.description, "Legacy description");
        assert_eq!(entry.skill.as_deref(), Some("# Lint\n"));

        // A procedure without frontmatter keeps its old YAML metadata and its
        // whole body.
        std::fs::write(workflows.join("lint.md"), "# Old lint\n").unwrap();
        let entry = TemplateLibrary::for_bot_home(dir.path())
            .get("lint")
            .unwrap()
            .clone();
        assert_eq!(entry.template.title, "Legacy title");
        assert_eq!(entry.template.description, "Legacy description");
        assert_eq!(entry.skill.as_deref(), Some("# Old lint\n"));

        // With neither, title is the id and description is the title.
        std::fs::write(
            workflows.join("lint.yaml"),
            "entry: run\nterminal: done\nstages: [run, done]\n",
        )
        .unwrap();
        std::fs::remove_file(workflows.join("lint.md")).unwrap();
        let entry = TemplateLibrary::for_bot_home(dir.path())
            .get("lint")
            .unwrap()
            .clone();
        assert_eq!(entry.template.title, "lint");
        assert_eq!(entry.template.description, "lint");
        assert!(entry.skill.is_none());
    }

    /// A seeded procedure's marker sits before its frontmatter, so the marker
    /// is stripped before the block is parsed. An older seeded home — old YAML
    /// metadata plus a procedure with no frontmatter — still loads as it was.
    #[test]
    fn a_seeded_procedure_marker_precedes_frontmatter_and_old_seeds_load() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::write(
            workflows.join("development.yaml"),
            format!(
                "{SEED_MARKER}0ldyaml\ntitle: Old title\ndescription: Old description\n\
                 entry: run\nterminal: done\nstages: [run, done]\n"
            ),
        )
        .unwrap();
        std::fs::write(
            workflows.join("development.md"),
            format!("{SEED_MARKER}0ldskill\n# Old procedure\n"),
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        assert!(library.rejected().is_empty(), "{:?}", library.rejected());
        let entry = library.get("development").expect("the old seed");
        assert_eq!(entry.template.title, "Old title");
        assert_eq!(entry.template.description, "Old description");
        assert_eq!(entry.skill.as_deref(), Some("# Old procedure\n"));
        assert_eq!(entry.seeded_from.as_deref(), Some("0ldyaml"));
        assert_eq!(entry.skill_seeded_from.as_deref(), Some("0ldskill"));

        // New seed shape: marker, then frontmatter, then the body.
        std::fs::write(
            workflows.join("development.yaml"),
            format!(
                "{SEED_MARKER}newyaml\nentry: run\nterminal: done\nstages: [run, done]\n"
            ),
        )
        .unwrap();
        std::fs::write(
            workflows.join("development.md"),
            format!(
                "{SEED_MARKER}newskill\n---\ntitle: New title\ndescription: New description\n---\n\
                 # New procedure\n"
            ),
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        assert!(library.rejected().is_empty(), "{:?}", library.rejected());
        let entry = library.get("development").expect("the new seed");
        assert_eq!(entry.template.title, "New title");
        assert_eq!(entry.template.description, "New description");
        assert_eq!(entry.skill.as_deref(), Some("# New procedure\n"));
        assert_eq!(entry.seeded_from.as_deref(), Some("newyaml"));
        assert_eq!(entry.skill_seeded_from.as_deref(), Some("newskill"));

        // Malformed frontmatter refuses the file by name rather than silently
        // falling back to a default.
        std::fs::write(
            workflows.join("development.md"),
            "---\ntitle: [unclosed\n---\n# Procedure\n",
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        let rejected = library
            .rejection("development")
            .expect("the broken frontmatter is named");
        assert!(rejected.error.contains("frontmatter"), "{}", rejected.error);
        assert!(rejected.error.contains("YAML"), "{}", rejected.error);
    }

    #[test]
    fn a_run_resolves_by_id_prefix_and_task() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let run = store
            .start(new_run("the invoice work", "t1"), Utc::now())
            .unwrap();
        assert_eq!(store.resolve("the invoice work").unwrap().id, run.id);
        assert_eq!(store.resolve(&run.id[..12]).unwrap().id, run.id);
        assert_eq!(store.resolve(&run.id).unwrap().id, run.id);
        assert!(store.resolve("nothing like it").is_err());
    }

    #[test]
    fn the_shipped_development_skill_names_every_stage_it_has() {
        // The shipped pair (issue #420): `development.yaml` is the one copy of
        // the stage list, and `development.md` is the text seeded beside it.
        let template = development_template();
        let skill = DEVELOPMENT_SKILL;
        assert_eq!(template.id, "development");
        assert_eq!(template.title, "Development");
        assert_eq!(
            template.description,
            "Use by default for repository work (features, bug fixes, perf, \"why\", \
             refactoring, swarm-race, prototypes, specs, evals, visual parity): run via \
             start_task, not a plain thread. Skip only for quick Q&A or non-repo tasks; \
             clarify unclear criteria with the person before starting. Triage picks the path."
        );
        assert!(
            template.description.len() <= 360,
            "the prompt's workflow index keeps at most 360 bytes of the description: {}",
            template.description.len()
        );
        assert_eq!(template.description, template.view()["description"]);
        assert_eq!(template.entry, "triage");
        assert_eq!(template.terminal, "done");
        // Issue #810: every route starts at the entry `triage` gate and `tiny`
        // is no longer a start-time path; `review` decides it on the diff.
        assert_eq!(
            template.path_names(),
            [
                "feature",
                "bug-fix",
                "perf",
                "why",
                "refactoring",
                "swarm-race",
                "prototype",
                "spec",
                "eval",
                "visual-parity"
            ]
        );
        assert!(template.path("tiny").is_none());
        assert_eq!(
            template.path("feature").map(|path| path.stages.clone()),
            Some(
                ["triage", "implement", "review", "fix", "merge-proposal", "merge", "done"]
                    .iter()
                    .map(|stage| stage.to_string())
                    .collect::<Vec<String>>()
            )
        );
        for path in &template.paths {
            assert_eq!(path.entry, "triage", "path `{}` starts at triage", path.name);
        }
        assert_eq!(template.entry_of(Some("bug-fix")), Some("triage"));
        assert_eq!(template.entry_of(Some("why")), Some("triage"));
        assert_eq!(template.entry_of(Some("prototype")), Some("triage"));
        assert_eq!(template.entry_of(Some("spec")), Some("triage"));
        assert_eq!(template.entry_of(Some("eval")), Some("triage"));
        assert_eq!(template.entry_of(Some("visual-parity")), Some("triage"));
        assert_eq!(template.merge_mode, MergeMode::Auto);
        // The edges the markdown's procedure counts, with the one cap.
        // Every path's loop is counted, and only `review-fix` and the two
        // evidence loops are capped (ADR 0023).
        for edge in [
            "triage-implement",
            "triage-reproduce",
            "triage-baseline",
            "triage-observe",
            "triage-characterize",
            "triage-attempt",
            "triage-prototype",
            "triage-spec",
            "triage-eval",
            "implement-review",
            "review-fix",
            "fix-review",
            "review-merge",
            "merge-proposal-merge",
            "merge-done",
            "reproduce-root-cause",
            "root-cause-fix",
            "root-cause-done",
            "root-cause-reproduce",
            "baseline-change",
            "change-measure",
            "measure-change",
            "measure-merge",
            "measure-done",
            "observe-interrogate",
            "interrogate-cause",
            "cause-decide",
            "cause-done",
            "cause-interrogate",
            "decide-done",
            "decide-cause",
            "characterize-restructure",
            "restructure-review",
            "attempt-synthesize",
            "synthesize-review",
            "prototype-prototype-review",
            "prototype-review-done",
            "prototype-review-prototype",
            "spec-spec-review",
            "spec-review-implement",
            "spec-review-spec",
            "eval-eval-review",
            "eval-review-implement",
            "eval-review-done",
            "eval-review-eval",
            "implement-parity",
            "parity-visual-review",
            "visual-review-review",
            "visual-review-fix",
            "fix-parity",
        ] {
            assert!(
                template.knows_edge(edge),
                "the workflow does not count `{edge}`"
            );
        }
        assert_eq!(template.loop_limit("review-fix"), Some(3));
        assert_eq!(template.loop_limit("measure-change"), Some(3));
        assert_eq!(template.loop_limit("cause-interrogate"), Some(2));
        assert_eq!(template.loop_limit("decide-cause"), Some(2));
        assert_eq!(template.loop_limit("prototype-review-prototype"), Some(2));
        assert_eq!(template.loop_limit("spec-review-spec"), Some(2));
        assert_eq!(template.loop_limit("eval-review-eval"), Some(2));
        assert_eq!(template.loop_limit("visual-review-fix"), Some(2));
        assert_eq!(template.loop_limit("implement-review"), None);
        // The engine takes every transition the shipped file declares, so the
        // file is the whole orchestration and not a stage list with a walk in
        // code.
        assert_eq!(
            template.transitions.len(),
            56,
            "every stage's step is declared, routes included"
        );
        assert_eq!(template.contracts.len(), 28);
        // Issue #419: the named outcomes are the routes a judgment may take,
        // and each one has a transition of its own.
        assert_eq!(
            template.outcomes("triage"),
            [
                "feature".to_string(),
                "bug-fix".to_string(),
                "perf".to_string(),
                "why".to_string(),
                "refactoring".to_string(),
                "swarm-race".to_string(),
                "prototype".to_string(),
                "spec".to_string(),
                "eval".to_string(),
                "visual-parity".to_string(),
                "escalate".to_string(),
            ]
        );
        assert_eq!(
            template.outcomes("review"),
            [
                "trivial".to_string(),
                "standard".to_string(),
                "escalate".to_string(),
            ]
        );
        assert_eq!(
            template
                .outcome_transition("triage", "why")
                .map(|step| step.to.as_str()),
            Some("observe")
        );
        assert_eq!(
            template
                .outcome_transition("review", "trivial")
                .map(|step| step.to.as_str()),
            Some("merge")
        );
        assert_eq!(
            template
                .outcome_transition("review", "standard")
                .map(|step| step.to.as_str()),
            Some("merge-proposal")
        );
        assert_eq!(
            template.outcomes("root-cause"),
            [
                "defect".to_string(),
                "no-change".to_string(),
                "escalate".to_string(),
            ]
        );
        assert_eq!(
            template.outcomes("cause"),
            [
                "confirmed".to_string(),
                "no-change".to_string(),
                "escalate".to_string(),
            ]
        );
        assert_eq!(
            template.outcomes("eval-review"),
            [
                "implement".to_string(),
                "conclude".to_string(),
                "needs-more-evidence".to_string(),
                "escalate".to_string(),
            ]
        );
        assert_eq!(
            template
                .outcome_transition("root-cause", "no-change")
                .map(|step| step.to.as_str()),
            Some("done")
        );
        assert_eq!(
            template
                .outcome_transition("measure", "budget-met")
                .map(|step| step.to.as_str()),
            Some("done")
        );
        assert_eq!(
            template
                .outcome_transition("decide", "conclusion")
                .map(|step| step.to.as_str()),
            Some("done")
        );
        assert_eq!(
            template
                .outcome_transition("eval-review", "implement")
                .map(|step| step.to.as_str()),
            Some("implement")
        );
        assert_eq!(
            template
                .outcome_transition("eval-review", "conclude")
                .map(|step| step.to.as_str()),
            Some("done")
        );
        assert_eq!(
            template
                .outcome_transition("eval-review", "needs-more-evidence")
                .map(|step| step.to.as_str()),
            Some("eval")
        );
        // The refused cases the loader answers with a name.
        let mut broken = development_template();
        broken.transitions.push(WorkflowTransition {
            from: "measure".into(),
            on: TransitionOn::Outcome,
            outcome: Some("good-enough".into()),
            to: "done".into(),
            edge: None,
            path: None,
            when: None,
        });
        let refused = validate_template(&broken).expect_err("an undeclared outcome routes nothing");
        assert!(refused.contains("good-enough"), "{refused}");
        let mut broken = development_template();
        broken
            .transitions
            .retain(|step| !step.routes("measure", "budget-met"));
        let refused = validate_template(&broken)
            .expect_err("a declared outcome with no route is a load error");
        assert!(refused.contains("budget-met"), "{refused}");
        let mut broken = development_template();
        broken.paths.push(WorkflowPath {
            name: "nowhere".into(),
            entry: "implement".into(),
            stages: vec!["implement".into(), "shipping".into()],
            merge_mode: None,
            integration: None,
        });
        let refused = validate_template(&broken).expect_err("a path naming an undeclared stage");
        assert!(refused.contains("shipping"), "{refused}");
        for stage in &template.stages {
            assert!(
                skill.contains(stage.as_str()),
                "the skill never says `{stage}`"
            );
        }
        assert!(skill.contains("workflow_state"));
        assert!(skill.contains("advance"));
        assert!(skill.contains("workflow_criteria"));
        // Issue #87: the procedure names the machine's contracts and the tools
        // that satisfy them, so the markdown and the ledger cannot drift apart
        // without a test saying so.
        assert!(skill.contains("workflow_artifact"));
        assert!(skill.contains("workflow_verdict"));
        assert!(skill.contains("workflow_wait"));
        // Issue #414: the procedure carries pstack's norms, and a rewrite that
        // drops one of them fails here rather than quietly narrowing the method.
        for norm in [
            "Ground before you build",
            "smallest diff that meets the criteria",
            "A finding is a finding only when a run proves it",
            "A judgement names its principle",
        ] {
            assert!(skill.contains(norm), "the skill never states `{norm}`");
        }
        // Issue #578: the procedure speaks to both merge modes, so an `auto`
        // run is not told to wait for a person who is not the gate.
        assert!(skill.contains("`mergeMode: auto`"));
        assert!(skill.contains("`mergeMode: confirm`"));
        assert!(skill.contains("Read `mergeMode` before you write"));
        // The template's own shape says which moves finish a run, so a
        // renamed last stage gets the same `auto`/`confirm` answer — and a
        // branching stage is not mistaken for an unconditional last gate.
        assert_eq!(
            template.finishing_mode("merge-proposal", Some("feature")),
            Some(MergeMode::Auto)
        );
        // Issue #810: `review`'s `trivial` outcome is the finishing move on
        // every route that carries `review`, and not on a route that excludes it.
        assert_eq!(
            template.finishing_mode("review", Some("feature")),
            Some(MergeMode::Auto)
        );
        assert_eq!(template.finishing_mode("review", None), Some(MergeMode::Auto));
        // Issue #1206: the path's stage set no longer hard-blocks a destination,
        // so a finishing move declared from `review` is still a candidate on
        // any path; path modifiers still choose the edge.
        assert_eq!(
            template.finishing_mode("review", Some("why")),
            Some(MergeMode::Auto)
        );
        let words = |stage: &str, path: Option<&str>| {
            template
                .finishing_transitions(stage, path)
                .into_iter()
                .map(|step| step.outcome.as_deref().unwrap_or("advance"))
                .collect::<Vec<&str>>()
        };
        assert_eq!(words("merge-proposal", Some("feature")), ["advance"]);
        assert_eq!(words("review", Some("feature")), ["trivial"]);
        assert!(!words("review", Some("why")).is_empty());
        assert_eq!(words("root-cause", Some("bug-fix")), ["no-change"]);
        assert_eq!(words("measure", Some("perf")), ["budget-met"]);
        assert_eq!(words("decide", Some("why")), ["conclusion"]);
        assert_eq!(words("eval-review", Some("eval")), ["conclude"]);
        // Issue #783: the new paths are path-aware at the finishing gate and in
        // the stages `nextStages` offers. `prototype` ends unshipped, `spec` and
        // `eval` inherit `auto`, and `visual-parity` requires the person.
        assert_eq!(
            template.finishing_mode("prototype-review", Some("prototype")),
            Some(MergeMode::Auto)
        );
        assert_eq!(
            template.finishing_mode("review", Some("prototype")),
            Some(MergeMode::Auto)
        );
        assert_eq!(
            template.finishing_mode("merge-proposal", Some("visual-parity")),
            Some(MergeMode::Confirm)
        );
        assert_eq!(
            template.merge_mode_for(Some("visual-parity")),
            MergeMode::Confirm
        );
        assert_eq!(
            template.finishing_mode("merge-proposal", Some("spec")),
            Some(MergeMode::Auto)
        );
        assert_eq!(
            template.next_stages_on(Some("visual-parity"), "implement"),
            ["parity"],
            "a path-qualified transition replaces the unqualified fallback"
        );
        assert_eq!(
            template.next_stages_on(Some("visual-parity"), "fix"),
            ["parity"]
        );
        assert_eq!(
            template.next_stages_on(Some("feature"), "review"),
            ["merge", "merge-proposal", "fix"],
            "the trivial route, the standard route and the fix loop"
        );
        assert_eq!(
            template.next_stages_on(Some("visual-parity"), "review"),
            ["merge", "merge-proposal", "fix"]
        );
        // Issue #1206: the path's stage set no longer filters the destinations
        // offered; the working AI may choose any declared transition target.
        assert_eq!(
            template.next_stages_on(Some("why"), "triage"),
            [
                "implement",
                "reproduce",
                "baseline",
                "observe",
                "characterize",
                "attempt",
                "prototype",
                "spec",
                "eval"
            ]
        );
        assert_eq!(
            template.next_stages_on(Some("prototype"), "prototype-review"),
            ["done", "prototype"]
        );
        assert_eq!(
            template.next_stages_on(Some("spec"), "spec-review"),
            ["implement", "spec"]
        );
        assert_eq!(
            template.next_stages_on(Some("eval"), "eval-review"),
            ["implement", "done", "eval"]
        );
        // The issue is filed at `triage`, the shared entry, and `prototype`
        // publishes no pull request at all.
        assert_eq!(
            template
                .publishes("triage")
                .iter()
                .map(|declared| declared.step)
                .collect::<Vec<_>>(),
            [PublishStep::Issue]
        );
        assert!(template.publishes("prototype").is_empty());
        assert!(template.publishes("prototype-review").is_empty());
        for stage in template.stages_of(Some("prototype")) {
            assert!(
                !template
                    .publishes(stage)
                    .iter()
                    .any(|declared| declared.step == PublishStep::PullRequest),
                "the prototype path never publishes a pull request: `{stage}`"
            );
        }
        // The lightweight path keeps the forge steps: the issue and pull request
        // publish as before, and the terminal review advance merges.
        assert_eq!(
            template
                .publishes("review")
                .iter()
                .map(|declared| declared.step)
                .collect::<Vec<_>>(),
            [PublishStep::Review]
        );
        let mut confirming = template.clone();
        confirming.merge_mode = MergeMode::Confirm;
        assert_eq!(
            confirming.finishing_mode("merge-proposal", Some("feature")),
            Some(MergeMode::Confirm)
        );
        assert_eq!(
            confirming.finishing_mode("review", Some("feature")),
            Some(MergeMode::Confirm)
        );
        // Issue #301: the procedure no longer asks the bot to open the review —
        // the engine does, when the stage's deliverables are in.
        assert!(
            !skill.contains("`workflow_review`"),
            "the procedure still tells the bot to open the review itself"
        );
        for contract in &template.contracts {
            assert!(
                skill.contains(contract.stage.as_str()),
                "the skill never says `{}`",
                contract.stage
            );
            for name in &contract.produces {
                assert!(
                    skill.contains(name.as_str()),
                    "the skill never says what `{}` hands over: `{name}`",
                    contract.stage
                );
            }
        }
        assert!(template.is_judged("review"));
        assert!(template.is_judged("merge-proposal"));
        assert!(!template.is_judged("implement"));
        assert_eq!(
            template.produces("implement"),
            ["implementation-report".to_string()]
        );
        assert_eq!(template.produces("fix"), ["fix-report".to_string()]);
        // Issue #391: the procedure says the primary checkout is not a build
        // host either, and names the safe shape of a baseline comparison.
        assert!(
            skill.contains("build or run tests there"),
            "the skill never says the clone is not a build host"
        );
        assert!(
            skill.contains("git worktree add --detach <scratch path> <base>"),
            "the skill never names the baseline's throwaway worktree"
        );
    }

    /// Issue #810: the run starts at `triage`, and its judged outcome routes
    /// the run into the chosen subgraph — a `why` outcome reaches the
    /// investigation stages and cannot jump to implementation.
    #[test]
    fn the_entry_triage_gate_routes_the_run_into_its_subgraph() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        assert_eq!(run.stage, "triage");
        store
            .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        let decided = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                Some("why"),
                "the work is an investigation, not a change",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let why = store
            .advance(&run.id, "observe", Some("triage-observe"), None, now)
            .unwrap();
        assert_eq!(decided.verdicts.last().unwrap().outcome.as_deref(), Some("why"));
        assert_eq!(why.stage, "observe");
        // Issue #1206: the working AI decides the next node dynamically, so a
        // stage with no declared transition to `implement` can still move there
        // once its deliverables are in.
        let handed = hand_over(&store, &why, now);
        let moved = store
            .advance(&handed.id, "implement", None, None, now)
            .unwrap();
        assert_eq!(moved.stage, "implement");
    }

    /// Issue #1206: the starter names the start node directly — no triage gate
    /// is needed to pick a route, and a name the template does not declare is
    /// refused by name with nothing written.
    #[test]
    fn a_run_starts_at_the_start_node_the_starter_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut new = new_run("chat:t1", "t1");
        new.start = Some("Review".into());
        let run = start_routed(&store, new, now).unwrap();
        assert_eq!(run.stage, "review", "the named start node, case-insensitively");
        assert_eq!(run.path, None, "no path was named");
        assert_eq!(run.destination, None);

        let mut unknown = new_run("chat:t2", "t2");
        unknown.start = Some("shipping".into());
        let refused = store.start(unknown, now).unwrap_err();
        assert!(refused.contains("shipping"), "{refused}");
        assert!(refused.contains("implement"), "lists the stages: {refused}");
        assert!(store.of_task("chat:t2").is_none(), "no run was written");
    }

    /// Issue #1206: the parent deposits the intended destination with the
    /// engine before the reviewer judges. The reviewer's OK moves the run to
    /// that stage and clears the deposit; NG returns the work to the parent
    /// stage with the reviewer's notes and clears it too.
    #[test]
    fn a_deposited_destination_moves_on_ok_and_ng_returns_to_the_parent() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        let reviewing = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        assert_eq!(reviewing.stage, "review");
        store
            .begin_review(&reviewing.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        let deposited = store
            .deposit_destination(&reviewing.id, "merge-proposal", now)
            .unwrap();
        assert_eq!(
            deposited.destination.as_deref(),
            Some("merge-proposal")
        );
        store
            .record_verdict(
                &reviewing.id,
                Verdict::Advance,
                None,
                "the criteria hold",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let moved = store
            .advance(&reviewing.id, "merge-proposal", None, None, now)
            .unwrap();
        assert_eq!(
            moved.stage, "merge-proposal",
            "OK takes the deposited destination"
        );
        assert_eq!(moved.destination, None, "the deposit is consumed by the move");

        // NG: rejected work returns to the parent stage with its notes.
        let second = start_routed(&store, new_run("chat:t2", "t2"), now).unwrap();
        let second = hand_over(&store, &second, now);
        let reviewing = store
            .advance(&second.id, "review", Some("implement-review"), None, now)
            .unwrap();
        store
            .begin_review(&reviewing.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        store
            .deposit_destination(&reviewing.id, "merge-proposal", now)
            .unwrap();
        store
            .record_verdict(
                &reviewing.id,
                Verdict::LoopBack,
                None,
                "the edge case is untested",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let returned = store
            .advance(&reviewing.id, "implement", None, None, now)
            .unwrap();
        assert_eq!(returned.stage, "implement", "NG returns to the parent");
        assert_eq!(returned.destination, None);
        assert_eq!(
            returned.verdicts.last().unwrap().reason,
            "the edge case is untested",
            "the parent reads the reviewer's notes"
        );

        // A deposit for an unknown stage is refused by name, and a finished
        // run accepts none.
        let refused = store
            .deposit_destination(&reviewing.id, "shipping", now)
            .unwrap_err();
        assert!(refused.contains("shipping"), "{refused}");
        let (simple, _) = parse_template(
            "title: Simple\nentry: work\nterminal: done\nstages: [work, done]\n",
            "simple",
        )
        .unwrap();
        let mut simple_new = new_run("chat:t3", "t3");
        simple_new.workflow = "simple".into();
        simple_new.template = Some(simple);
        let simple_run = store.start(simple_new, now).unwrap();
        let done = store
            .advance(&simple_run.id, "done", None, None, now)
            .unwrap();
        let refused = store
            .deposit_destination(&done.id, "work", now)
            .unwrap_err();
        assert!(
            refused.contains("finished") || refused.contains("ends it"),
            "{refused}"
        );
    }

    /// Issue #1206 concerns: a deposit belongs to a judged gate that has a
    /// parent work stage to return an NG to; an unjudged stage, the current
    /// stage, and a run's entry judged stage (no parent) are refused by name.
    #[test]
    fn deposit_refuses_unjudged_current_and_entry_judged_stages() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let refused = store
            .deposit_destination(&run.id, "review", now)
            .unwrap_err();
        assert!(refused.contains("declares no judgment"), "{refused}");
        assert!(refused.contains("advance"), "{refused}");

        let run = hand_over(&store, &run, now);
        let reviewing = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        let refused = store
            .deposit_destination(&reviewing.id, "review", now)
            .unwrap_err();
        assert!(refused.contains("already in"), "{refused}");

        // The entry judged stage (`triage`) has no parent work stage: an NG
        // there would have nowhere to return, so no deposit is accepted.
        let entry = store
            .start(new_run("chat:t2", "t2"), now)
            .unwrap();
        assert_eq!(entry.stage, "triage");
        let refused = store
            .deposit_destination(&entry.id, "implement", now)
            .unwrap_err();
        assert!(refused.contains("where this run started"), "{refused}");
        assert!(refused.contains("parent work stage"), "{refused}");
    }

    /// Issue #1206 blocker: an NG on a deposited gate returns to the parent
    /// even when the verdict also carries a declared outcome; the outcome's
    /// own route must not take the rejected work forward.
    #[test]
    fn a_deposited_gates_ng_with_an_outcome_returns_to_the_parent() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        let reviewing = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        store
            .begin_review(&reviewing.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        store
            .deposit_destination(&reviewing.id, "merge-proposal", now)
            .unwrap();
        store
            .record_verdict(
                &reviewing.id,
                Verdict::LoopBack,
                Some("standard"),
                "the edge case is untested",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let returned = store
            .advance(&reviewing.id, "implement", None, None, now)
            .unwrap();
        assert_eq!(
            returned.stage, "implement",
            "NG returns to the parent, not along `standard`'s route"
        );
        assert_eq!(returned.destination, None);
    }

    /// Issue #1206 concerns: on a deposited gate a stage that declares named
    /// outcomes still takes bare OK/NG verdicts (the aliases of advance and
    /// loopBack) because the deposit supplies the destination and the parent
    /// return; without a deposit the stage still requires an outcome name.
    #[test]
    fn a_deposited_outcome_stage_accepts_bare_ok_and_ng() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let yaml = "\
title: Gate
entry: work
terminal: done
stages: [work, check, done]
contracts:
  - stage: work
    role: implementer
    produces: [report]
  - stage: check
    role: reviewer
    judged: true
    decisionRole: reviewer
    outcomes: [pass-route]
transitions:
  - { from: work, on: deliverables, to: check }
  - { from: check, on: outcome, outcome: pass-route, to: done }
";
        let (template, _) = parse_template(yaml, "gate").expect("the gate template loads");
        let mut new = new_run("chat:t1", "t1");
        new.workflow = "gate".into();
        new.template = Some(template.clone());
        let run = store.start(new, now).unwrap();
        let run = hand_over(&store, &run, now);
        let checking = store
            .advance(&run.id, "check", None, None, now)
            .unwrap();
        store
            .begin_review(&checking.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        let refused = store
            .record_verdict(
                &checking.id,
                Verdict::Advance,
                None,
                "the criteria hold",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap_err();
        assert!(refused.contains("declares the outcomes"), "{refused}");
        assert_eq!(Verdict::parse("OK"), Some(Verdict::Advance));
        assert_eq!(Verdict::parse("NG"), Some(Verdict::LoopBack));

        store
            .deposit_destination(&checking.id, "done", now)
            .unwrap();
        store
            .record_verdict(
                &checking.id,
                Verdict::Advance,
                None,
                "the criteria hold",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let moved = store.advance(&checking.id, "done", None, None, now).unwrap();
        assert_eq!(moved.stage, "done");
        assert_eq!(moved.destination, None);

        let mut new = new_run("chat:t2", "t2");
        new.workflow = "gate".into();
        new.template = Some(template);
        let run = store.start(new, now).unwrap();
        let run = hand_over(&store, &run, now);
        let checking = store
            .advance(&run.id, "check", None, None, now)
            .unwrap();
        store
            .begin_review(&checking.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        store
            .deposit_destination(&checking.id, "done", now)
            .unwrap();
        store
            .record_verdict(
                &checking.id,
                Verdict::LoopBack,
                None,
                "another round is needed",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let returned = store
            .advance(&checking.id, "work", None, None, now)
            .unwrap();
        assert_eq!(returned.stage, "work");
        assert_eq!(returned.destination, None);
    }

    /// Issue #1206 blocker: a dynamic move may not jump straight to the
    /// terminal stage when the template declares a merge stage; the run has
    /// to take the declared route through `merge` and record its receipt.
    #[test]
    fn a_dynamic_move_cannot_skip_a_declared_merge_stage() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        let reviewing = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        let fixing = step(&store, &reviewing, "fix", Some("review-fix"), now);
        let fixing = hand_over(&store, &fixing, now);
        let refused = store
            .advance(&fixing.id, "done", None, None, now)
            .unwrap_err();
        assert!(refused.contains("merge stage"), "{refused}");
        assert!(refused.contains("merge-receipt"), "{refused}");
        assert!(refused.contains("workflow_merge"), "{refused}");
        let still = store.get(&fixing.id).unwrap();
        assert_eq!(still.stage, "fix");
    }

    /// Issue #1206 blocker: repeated undeclared dynamic moves between the same
    /// two stages are capped like a loop, so arbitrary hops cannot repeat
    /// forever without a declared edge or its `on_exhaust` fallback.
    #[test]
    fn dynamic_transitions_are_capped_when_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let yaml = "\
title: Hops
entry: a
terminal: done
stages: [a, b, c, done]
transitions:
  - { from: a, on: deliverables, to: b }
  - { from: a, on: advance, to: c }
  - { from: b, on: deliverables, to: done }
  - { from: c, on: deliverables, to: done }
";
        let (template, _) = parse_template(yaml, "hops").unwrap();
        let mut new = new_run("chat:t1", "t1");
        new.workflow = "hops".into();
        new.template = Some(template);
        let initial = store.start(new, now).unwrap();
        let mut run = store
            .advance(&initial.id, "b", None, None, now)
            .unwrap();
        for _ in 0..MAX_DYNAMIC_HOPS {
            run = store.advance(&run.id, "c", None, None, now).unwrap();
            run = store.advance(&run.id, "b", None, None, now).unwrap();
        }
        let before = run.history.len();
        let refused = store.advance(&run.id, "c", None, None, now).unwrap_err();
        assert!(refused.contains("dynamic transition"), "{refused}");
        assert!(
            refused.contains(&format!("{MAX_DYNAMIC_HOPS}")),
            "{refused}"
        );
        let still = store.get(&run.id).unwrap();
        assert_eq!(still.stage, "b");
        assert_eq!(still.history.len(), before);
    }

    /// Issue #1206 re-review blocker: naming an existing edge on an undeclared
    /// dynamic move must not bypass the dynamic-hop cap or pollute the
    /// declared edge's count.
    #[test]
    fn a_named_edge_cannot_bypass_the_dynamic_hop_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let yaml = "\
title: Hops
entry: a
terminal: done
stages: [a, b, c, done]
loops:
  - edge: a-b
  - edge: a-c
  - edge: b-done
  - edge: c-done
transitions:
  - { from: a, on: deliverables, to: b, edge: a-b }
  - { from: a, on: advance, to: c, edge: a-c }
  - { from: b, on: deliverables, to: done, edge: b-done }
  - { from: c, on: deliverables, to: done, edge: c-done }
";
        let (template, _) = parse_template(yaml, "hops").unwrap();
        let mut new = new_run("chat:t1", "t1");
        new.workflow = "hops".into();
        new.template = Some(template);
        let initial = store.start(new, now).unwrap();
        let mut run = store
            .advance(&initial.id, "b", Some("a-b"), None, now)
            .unwrap();
        assert_eq!(run.loop_count("a-b"), 1);
        for _ in 0..MAX_DYNAMIC_HOPS {
            // `a-b` is a known edge, but neither of these moves is declared:
            // the edge name is not adopted and the hop cap still counts them.
            run = store
                .advance(&run.id, "c", Some("a-b"), None, now)
                .unwrap();
            assert_eq!(run.history.last().unwrap().edge, None);
            run = store
                .advance(&run.id, "b", Some("a-b"), None, now)
                .unwrap();
            assert_eq!(run.history.last().unwrap().edge, None);
        }
        let before = run.history.len();
        let refused = store
            .advance(&run.id, "c", Some("a-b"), None, now)
            .unwrap_err();
        assert!(refused.contains("dynamic transition"), "{refused}");
        assert!(
            refused.contains(&format!("{MAX_DYNAMIC_HOPS}")),
            "{refused}"
        );
        let still = store.get(&run.id).unwrap();
        assert_eq!(still.stage, "b");
        assert_eq!(still.history.len(), before);
        assert_eq!(
            still.loop_count("a-b"),
            1,
            "the dynamic moves did not count as the declared edge"
        );
    }

    /// Issue #810: the investigation subgraph is structurally separated from
    /// implementation and publication — no transition out of a `why` node
    /// reaches `implement`, `fix`, `merge-proposal`, `parity` or any stage that
    /// publishes a pull request.
    #[test]
    fn the_why_subgraph_has_no_edge_to_implementation_or_pull_requests() {
        let template = development_template();
        let why_nodes = ["observe", "interrogate", "cause", "decide"];
        let mut reachable: std::collections::BTreeSet<String> = why_nodes
            .iter()
            .map(|stage| stage.to_ascii_lowercase())
            .collect();
        let mut queue: Vec<String> = reachable.iter().cloned().collect();
        while let Some(stage) = queue.pop() {
            for step in &template.transitions {
                if step.from.eq_ignore_ascii_case(&stage) {
                    let to = step.to.to_ascii_lowercase();
                    if reachable.insert(to.clone()) {
                        queue.push(to);
                    }
                }
            }
        }
        for forbidden in [
            "implement",
            "fix",
            "merge-proposal",
            "parity",
            "restructure",
            "synthesize",
        ] {
            assert!(
                !reachable.contains(forbidden),
                "a `why` node reaches `{forbidden}`: {reachable:?}"
            );
        }
        for stage in &reachable {
            if let Some(known) = template.stage_name(stage) {
                assert!(
                    !template
                        .publishes(known)
                        .iter()
                        .any(|declared| declared.step == PublishStep::PullRequest),
                    "a `why` node reaches `{known}`, which publishes a pull request"
                );
            }
        }
        assert!(template.knows("triage"));
        assert_eq!(template.entry, "triage");
    }

    /// Issue #420: the shipped pair is on disk as build assets — the engine
    /// contains no Rust literal for the default's stages, and the file it seeds
    /// is the file it falls back to.
    #[test]
    fn the_shipped_development_is_a_build_asset_the_engine_reads() {
        // The constants are the crate's own files, so a change to the method is
        // a file edit rather than a Rust release.
        assert!(DEVELOPMENT_YAML.contains("stages:"));
        assert!(DEVELOPMENT_YAML.contains("  - implement\n"));
        assert!(DEVELOPMENT_YAML.contains("paths:"));
        assert!(
            DEVELOPMENT_YAML.contains(
                "stages: [triage, implement, review, fix, merge-proposal, merge, done]"
            ),
            "the default route starts at triage and walks the change subgraph"
        );
        assert!(DEVELOPMENT_YAML.contains("entry: triage"));
        assert!(DEVELOPMENT_YAML.contains("mergeMode: auto"));
        assert!(DEVELOPMENT_YAML.contains("edge: review-fix"));
        // The title and description moved to the procedure's frontmatter: the
        // shipped YAML carries neither, and the markdown starts with both.
        assert!(!DEVELOPMENT_YAML.contains("title:"));
        assert!(!DEVELOPMENT_YAML.contains("description:"));
        assert!(DEVELOPMENT_SKILL.starts_with("---\ntitle: Development\n"));
        assert!(DEVELOPMENT_SKILL.contains("\ndescription: >-\n"));
        assert!(DEVELOPMENT_SKILL.contains("\n---\n# Development workflow\n"));
        // The shipped YAML and the shipped markdown are the engine's copy, and
        // the seeded text is that same YAML behind a marker (issue #420).
        let seeded = seeded_template_text();
        assert!(seeded.starts_with(SEED_MARKER), "{seeded}");
        assert!(seeded.contains(development_checksum()), "{seeded}");
        assert!(seeded.ends_with(DEVELOPMENT_YAML), "the asset, unchanged");
        let raw = parse_raw_template(&seeded).expect("the seed loads");
        // The shipped YAML names no `skill:`, so the procedure beside it is the
        // `<id>.md` default — the same rule a bot's own file follows.
        assert!(declared_skill(&raw).is_none());
        let (frontmatter, body) =
            parse_procedure(DEVELOPMENT_SKILL).expect("the shipped procedure loads");
        let template = build_template(raw, DEFAULT_WORKFLOW, frontmatter.as_ref())
            .expect("the seed is valid");
        assert_eq!(template, development_template(), "the seed is the fallback");
        assert_eq!(body, development_skill_body());
        assert!(body.starts_with("# Development workflow\n"), "{body}");
        assert!(!body.starts_with("---"), "{body}");
        // Issue #849: an unmodified seeded copy from an older engine has
        // H_now == H_old != H_new: it is stale (auto-updatable), not locally
        // modified.
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let old_body = DEVELOPMENT_YAML.replace("    limit: 3", "    limit: 4");
        let old_yaml = format!(
            "{SEED_MARKER}{}\n{old_body}",
            zeron_engine_hash(&old_body)
        );
        std::fs::write(workflows.join("development.yaml"), &old_yaml).unwrap();
        std::fs::write(workflows.join("development.md"), DEVELOPMENT_SKILL).unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        let entry = library.get("development").expect("the bot's copy");
        assert!(!entry.bundled);
        assert_eq!(
            entry.seeded_from.as_deref(),
            Some(zeron_engine_hash(&old_body).as_str())
        );
        assert_eq!(entry.skill.as_deref(), Some(development_skill_body()));
        let listed = library.view();
        assert_eq!(listed["templates"][0]["bundled"], serde_json::json!(false));
        assert_eq!(
            listed["templates"][0]["staleSeeded"],
            serde_json::json!(true)
        );
        assert_eq!(
            listed["templates"][0]["updateAvailable"],
            serde_json::json!(true)
        );
        assert_eq!(
            listed["templates"][0]["locallyModified"],
            serde_json::json!(false)
        );

        // A marker naming another engine with a *current* body is already
        // current under content hashes: the marker alone is not drift.
        std::fs::write(
            workflows.join("development.yaml"),
            seeded.replace(development_checksum(), "0ld"),
        )
        .unwrap();
        let listed = TemplateLibrary::for_bot_home(dir.path()).view();
        assert_eq!(listed["templates"][0]["staleSeeded"], serde_json::json!(false));
        assert_eq!(listed["templates"][0]["locallyModified"], serde_json::json!(false));

        // Issue #578/#849: the procedure carries its own hash marker, so a
        // stale unmodified markdown is reported even when the template half
        // has not moved.
        std::fs::write(workflows.join("development.yaml"), seeded_template_text()).unwrap();
        let old_skill = format!(
            "{SEED_MARKER}{}\n{}",
            zeron_engine_hash(&DEVELOPMENT_SKILL.replace("One procedure", "Old procedure")),
            DEVELOPMENT_SKILL.replace("One procedure", "Old procedure")
        );
        std::fs::write(workflows.join("development.md"), &old_skill).unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        let expected_old_skill = parse_procedure(&old_skill)
            .expect("the old procedure loads")
            .1
            .to_string();
        assert_eq!(
            library.get("development").unwrap().skill.as_deref(),
            Some(expected_old_skill.as_str()),
            "the marker is not part of the procedure a bot reads"
        );
        let listed = library.view();
        assert_eq!(
            listed["templates"][0]["skillSeededFrom"],
            serde_json::json!(zeron_engine_hash(&DEVELOPMENT_SKILL.replace("One procedure", "Old procedure")))
        );
        assert_eq!(
            listed["templates"][0]["staleSeeded"],
            serde_json::json!(true),
            "the procedure came from another engine: {listed}"
        );
        assert_eq!(
            listed["templates"][0]["locallyModified"],
            serde_json::json!(false)
        );
    }

    fn zeron_engine_hash(text: &str) -> String {
        crate::seeded::content_hash(text)
    }

    /// Issue #420: the pair is seeded into a new home once, and a second seed —
    /// or a restart, which calls the same path — changes nothing.
    #[test]
    fn a_home_is_seeded_the_development_pair_once() {
        let dir = tempfile::tempdir().unwrap();
        let first = seed_development(dir.path()).unwrap();
        assert_eq!(first.written, ["development.yaml", "development.md"]);
        assert!(first.kept.is_empty());
        assert!(!first.recorded);
        let yaml = dir.path().join(WORKFLOWS_DIR).join("development.yaml");
        let md = dir.path().join(WORKFLOWS_DIR).join("development.md");
        assert_eq!(std::fs::read_to_string(&md).unwrap(), seeded_skill_text());
        assert_eq!(
            std::fs::read_to_string(&yaml).unwrap(),
            seeded_template_text()
        );
        // What a reader of the home finds: the same template the engine falls
        // back to, with the procedure beside it.
        let library = TemplateLibrary::for_bot_home(dir.path());
        assert!(library.rejected().is_empty(), "{:?}", library.rejected());
        let entry = library.get("development").expect("the seeded copy");
        assert_eq!(entry.template, development_template());
        assert!(!entry.bundled);
        assert_eq!(entry.skill.as_deref(), Some(development_skill_body()));
        assert_eq!(
            entry.skill_seeded_from.as_deref(),
            Some(development_skill_checksum())
        );
        // A second call (a restart's `ensure_home`) writes nothing and says so.
        let second = seed_development(dir.path()).unwrap();
        assert!(second.is_empty());
        assert!(second.recorded);
        assert_eq!(
            std::fs::read_to_string(&yaml).unwrap(),
            seeded_template_text()
        );
    }

    /// Issue #420, #80: an edited file is never overwritten, and a deleted one
    /// is never put back — the seed is a starting point, not a sync.
    #[test]
    fn a_seed_never_overwrites_an_edit_or_resurrects_a_delete() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(WORKFLOWS_DIR)).unwrap();
        let yaml = dir.path().join(WORKFLOWS_DIR).join("development.yaml");
        std::fs::write(
            &yaml,
            "title: Ours\nentry: write\nterminal: release\nstages: [write, release]\n",
        )
        .unwrap();
        let outcome = seed_development(dir.path()).unwrap();
        assert_eq!(outcome.written, ["development.md"]);
        assert_eq!(outcome.kept, ["development.yaml"]);
        assert_eq!(
            std::fs::read_to_string(&yaml).unwrap(),
            "title: Ours\nentry: write\nterminal: release\nstages: [write, release]\n"
        );
        // Editing the seeded file and then seeding again leaves the edit.
        std::fs::write(&yaml, std::fs::read_to_string(&yaml).unwrap() + "# mine\n").unwrap();
        std::fs::write(
            dir.path().join(WORKFLOWS_DIR).join("development.md"),
            "# ours\n",
        )
        .unwrap();
        let again = seed_development(dir.path()).unwrap();
        assert!(again.is_empty(), "{again:?}");
        assert!(
            std::fs::read_to_string(&yaml)
                .unwrap()
                .ends_with("# mine\n")
        );
        // Deleting the pair: the record is there, so nothing is written back —
        // and the engine's own copy answers, which the library says.
        std::fs::remove_file(&yaml).unwrap();
        std::fs::remove_file(dir.path().join(WORKFLOWS_DIR).join("development.md")).unwrap();
        let after = seed_development(dir.path()).unwrap();
        assert!(after.is_empty(), "{after:?}");
        assert!(!yaml.exists(), "a deleted file is not put back (issue #80)");
        let library = TemplateLibrary::for_bot_home(dir.path());
        let entry = library.get("development").expect("the engine's copy");
        assert!(entry.bundled);
        assert_eq!(entry.skill.as_deref(), Some(development_skill_body()));
        assert_eq!(
            library.view()["templates"][0]["bundled"],
            serde_json::json!(true)
        );
    }

    /// Issue #444: a home that predates the pair — its `workflows/` folder is
    /// there and empty, or absent entirely — is seeded by the walk, and the
    /// `.seeded` record keeps a second walk, and a deleted pair, as they are.
    #[test]
    fn an_existing_home_is_seeded_and_a_deleted_pair_stays_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::new(dir.path());
        // The shape a pre-#421 home has: a home with no `workflows/` at all.
        let old = store.home("old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(crate::bots::INSTRUCTIONS_FILE), "mine").unwrap();
        // And one with an empty `workflows/`, which is the shape this device
        // shows for a home made by a path that does not seed.
        let bare = store.home("bare");
        std::fs::create_dir_all(bare.join(WORKFLOWS_DIR)).unwrap();
        // A subbot's own home is bot-shaped and seeded the same way.
        let subbot_home = store.home("ada-reviewer");
        std::fs::create_dir_all(&subbot_home).unwrap();

        let bots = [test_bot("old"), test_bot("bare")];
        // The worker is a row on a configured bot; its home is its parent's, so
        // the walk must not treat `<bot>:worker` as a folder of its own.
        let mut worker = test_subbot("ada:worker");
        worker.name = zeron_proto::WORKER_NAME.into();
        let subbots = [test_subbot("ada-reviewer"), worker];
        let seeded = seed_development_for_bots(&store, &bots, &subbots);
        assert_eq!(seeded.len(), 3, "{seeded:?}");
        assert!(
            !store.home("ada:worker").exists(),
            "a worker has no home of its own"
        );
        for home in [&old, &bare, &subbot_home] {
            assert!(home.join(WORKFLOWS_DIR).join("development.yaml").is_file());
            assert!(home.join(WORKFLOWS_DIR).join("development.md").is_file());
            assert!(home.join(WORKFLOWS_DIR).join(SEED_RECORD).is_file());
        }
        assert_eq!(
            std::fs::read_to_string(old.join(crate::bots::INSTRUCTIONS_FILE)).unwrap(),
            "mine",
            "a seed leaves the home's instructions alone"
        );
        assert!(
            !old.join(crate::bots::MEMORY_FILE).exists(),
            "the seed makes no file it was not given"
        );

        // A second walk — the next boot, or the next turn — writes nothing.
        assert!(seed_development_for_bots(&store, &bots, &subbots).is_empty());

        // Deleting the pair after the seed is the person choosing the engine's
        // own copy: the record is there, and nothing puts the files back.
        std::fs::remove_file(bare.join(WORKFLOWS_DIR).join("development.yaml")).unwrap();
        std::fs::remove_file(bare.join(WORKFLOWS_DIR).join("development.md")).unwrap();
        assert!(seed_development_for_bots(&store, &bots, &subbots).is_empty());
        assert!(!bare.join(WORKFLOWS_DIR).join("development.yaml").exists());
        let library = TemplateLibrary::for_bot_home(&bare);
        assert!(
            library
                .get("development")
                .expect("the engine's copy")
                .bundled
        );

        // A home the walk is told about but that does not exist is not made.
        let missing = store.home("nowhere");
        seed_development_for_bots(&store, &[test_bot("nowhere")], &[]);
        assert!(!missing.exists(), "the seed never makes a home");
    }

    /// Issue #444: the walk seeds the home of the identity it is given — a
    /// subbot's own, not its parent bot's.
    #[test]
    fn a_walk_seeds_the_home_of_the_identity_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::new(dir.path());
        // An existing bot and an existing subbot, neither seeded: exactly what
        // a pre-#421 profile holds.
        let bot_home = store.home("ada");
        let subbot_home = store.home("ada-reviewer");
        std::fs::create_dir_all(&bot_home).unwrap();
        std::fs::create_dir_all(&subbot_home).unwrap();
        // A run standing in the subbot's home is told the subbot, so that is
        // the home the seed reaches.
        seed_development_for_bots(&store, &[test_bot("ada-reviewer")], &[]);
        assert!(
            subbot_home
                .join(WORKFLOWS_DIR)
                .join("development.yaml")
                .is_file()
        );
        assert!(
            !bot_home
                .join(WORKFLOWS_DIR)
                .join("development.yaml")
                .exists()
        );
    }

    /// One bot row for a walk, with nothing but the id the home is named after.
    fn test_bot(id: &str) -> zeron_proto::Bot {
        zeron_proto::Bot {
            id: id.into(),
            name: id.into(),
            device_id: "dev".into(),
            home: None,
            backend: zeron_proto::BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: None,
                reasoning: None,
            },
            conversation_chat_id: None,
            projects: Vec::new(),
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            thread_limits: Default::default(),
            threads: Default::default(),
            decision_model: None,
            title_model: None,
            send_mode: None,
            tool_profile: Default::default(),
            development_workflow: true,
            created_at: chrono::Utc::now(),
            updated_at: None,
            archived_at: None,
        }
    }

    /// One subbot row for a walk: its id is its home's folder.
    fn test_subbot(id: &str) -> zeron_proto::Subbot {
        zeron_proto::Subbot {
            id: id.into(),
            name: "reviewer".into(),
            description: Some("Reviews the diff and the run's evidence.".into()),
            scope: zeron_proto::SubbotScope::Own,
            owner_bot_id: Some("ada".into()),
            device_id: "dev".into(),
            home: None,
            model: zeron_proto::SubbotModel::default(),
            memory: zeron_proto::SubbotMemory::Inherit,
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            read_only: false,
            done_at: None,
            created_at: chrono::Utc::now(),
            updated_at: None,
        }
    }

    /// Issue #420: a broken seeded file is refused by name with its reason, and
    /// the engine's own copy still answers for `development` — so a typo never
    /// takes the default away.
    #[test]
    fn a_broken_seeded_file_is_named_and_the_engine_copy_answers() {
        let dir = tempfile::tempdir().unwrap();
        seed_development(dir.path()).unwrap();
        std::fs::write(
            dir.path().join(WORKFLOWS_DIR).join("development.yaml"),
            "title: Development\nstages: [implement, review\n",
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        let rejected = library.rejection("development").expect("the broken file");
        assert!(rejected.error.contains("YAML"), "{}", rejected.error);
        let entry = library.get("development").expect("the fallback");
        assert!(entry.bundled, "the engine's copy answered");
        assert_eq!(entry.template, development_template());
        assert_eq!(entry.skill.as_deref(), Some(development_skill_body()));
        let listed = library.view();
        assert_eq!(listed["templates"][0]["bundled"], serde_json::json!(true));
        assert_eq!(
            listed["rejected"][0]["id"],
            serde_json::json!("development")
        );
        // A caller naming it is told the file and the reason, not "no such
        // workflow".
        let refusal = library.unknown("development");
        assert!(refusal.contains("does not load"), "{refusal}");
        assert!(refusal.contains("YAML"), "{refusal}");
    }

    /// Issue #420: an edit to the seeded file changes the next template the bot
    /// is offered, with no restart — the same `for_bot_home` read the five
    /// hand-written methods already get.
    #[test]
    fn an_edited_seeded_template_is_what_the_next_run_reads() {
        let dir = tempfile::tempdir().unwrap();
        seed_development(dir.path()).unwrap();
        let before = TemplateLibrary::for_bot_home(dir.path());
        assert_eq!(
            before
                .get("development")
                .unwrap()
                .template
                .loop_limit("review-fix"),
            Some(3)
        );
        let yaml = dir.path().join(WORKFLOWS_DIR).join("development.yaml");
        let edited = std::fs::read_to_string(&yaml)
            .unwrap()
            .replace("    limit: 3", "    limit: 5");
        std::fs::write(&yaml, edited).unwrap();
        let after = TemplateLibrary::for_bot_home(dir.path());
        let entry = after.get("development").expect("the bot's edited copy");
        assert!(!entry.bundled);
        assert_eq!(entry.template.loop_limit("review-fix"), Some(5));
        // Issue #849: the edit is locally modified, not merely stale. Its
        // marker still records the current bundled copy, so no update is
        // available yet.
        assert_eq!(entry.seeded_from.as_deref(), Some(development_checksum()));
        assert_eq!(
            after.view()["templates"][0]["staleSeeded"],
            serde_json::json!(false)
        );
        assert_eq!(
            after.view()["templates"][0]["locallyModified"],
            serde_json::json!(true)
        );
        assert_eq!(
            after.view()["templates"][0]["updateAvailable"],
            serde_json::json!(false)
        );
        // An older seed that the person also edited: locally modified AND
        // update available (the bundled copy moved), never plain stale.
        std::fs::write(
            &yaml,
            std::fs::read_to_string(&yaml)
                .unwrap()
                .replace(development_checksum(), "0ld"),
        )
        .unwrap();
        let older = TemplateLibrary::for_bot_home(dir.path());
        assert_eq!(
            older
                .get("development")
                .unwrap()
                .template
                .loop_limit("review-fix"),
            Some(5),
            "the edited file is still what runs"
        );
        assert_eq!(
            older.view()["templates"][0]["staleSeeded"],
            serde_json::json!(false)
        );
        assert_eq!(
            older.view()["templates"][0]["locallyModified"],
            serde_json::json!(true)
        );
        assert_eq!(
            older.view()["templates"][0]["updateAvailable"],
            serde_json::json!(true)
        );
    }

    /// Issue #849: seeded workflows auto-update only when unmodified, never
    /// overwrite a local edit, keep deleted files deleted, and leave unmarked
    /// person files alone.
    #[test]
    fn the_seeded_workflow_state_matrix_auto_updates_only_unmodified_copies() {
        // Unmodified old seed -> auto-updated body and marker.
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let yaml = workflows.join("development.yaml");
        let md = workflows.join("development.md");
        let old_body = DEVELOPMENT_YAML.replace("    limit: 3", "    limit: 4");
        let old_yaml = format!(
            "{SEED_MARKER}{}\n{old_body}",
            zeron_engine_hash(&old_body)
        );
        std::fs::write(&yaml, &old_yaml).unwrap();
        std::fs::write(&md, seeded_skill_text()).unwrap();
        let outcome = seed_development(dir.path()).unwrap();
        assert_eq!(outcome.written, ["development.yaml"]);
        assert_eq!(std::fs::read_to_string(&yaml).unwrap(), seeded_template_text());
        assert_eq!(std::fs::read_to_string(&md).unwrap(), seeded_skill_text());
        let listed = TemplateLibrary::for_bot_home(dir.path()).view();
        assert_eq!(listed["templates"][0]["staleSeeded"], serde_json::json!(false));

        // Locally modified old seed -> never overwritten, surfaced.
        let edited = old_yaml.replace("    limit: 4", "    limit: 6");
        std::fs::write(&yaml, &edited).unwrap();
        let outcome = seed_development(dir.path()).unwrap();
        assert!(outcome.written.is_empty(), "{outcome:?}");
        assert_eq!(outcome.locally_modified, ["development.yaml"]);
        assert_eq!(outcome.update_available, ["development.yaml"]);
        assert_eq!(std::fs::read_to_string(&yaml).unwrap(), edited);
        let listed = TemplateLibrary::for_bot_home(dir.path()).view();
        assert_eq!(listed["templates"][0]["locallyModified"], serde_json::json!(true));
        assert_eq!(listed["templates"][0]["updateAvailable"], serde_json::json!(true));
        assert_eq!(listed["templates"][0]["staleSeeded"], serde_json::json!(false));

        // Deleted files stay deleted (issue #80).
        std::fs::remove_file(&yaml).unwrap();
        std::fs::remove_file(&md).unwrap();
        let outcome = seed_development(dir.path()).unwrap();
        assert!(outcome.is_empty(), "{outcome:?}");
        assert!(!yaml.exists());
        assert!(!md.exists());

        // A person's unmarked file is never touched, even on an unseeded home.
        let own = tempfile::tempdir().unwrap();
        let own_workflows = own.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&own_workflows).unwrap();
        let own_yaml = own_workflows.join("development.yaml");
        let mine = "title: Ours\nentry: write\nterminal: release\nstages: [write, release]\n";
        std::fs::write(&own_yaml, mine).unwrap();
        let outcome = seed_development(own.path()).unwrap();
        assert_eq!(outcome.person_owned, ["development.yaml"]);
        assert_eq!(outcome.written, ["development.md"]);
        assert_eq!(std::fs::read_to_string(&own_yaml).unwrap(), mine);
    }

    /// Issue #849: listing a locally modified pair gives a reviewable diff,
    /// "Keep mine" silences it for exactly those hashes, and an explicit
    /// Update overwrites with the bundled pair without resurrecting deletions.
    #[test]
    fn seeded_workflow_updates_report_keep_and_explicitly_update() {
        let dir = tempfile::tempdir().unwrap();
        seed_development(dir.path()).unwrap();
        let yaml = dir.path().join(WORKFLOWS_DIR).join("development.yaml");
        let old_body = DEVELOPMENT_YAML.replace("    limit: 3", "    limit: 4");
        let edited = format!(
            "{SEED_MARKER}{}\n{}",
            zeron_engine_hash(&old_body),
            old_body.replace("    limit: 4", "    limit: 6")
        );
        std::fs::write(&yaml, &edited).unwrap();

        let updates = list_updates(dir.path(), "ada", "Ada");
        let update = updates.first().expect("one locally modified update");
        assert_eq!(update.bot_id, "ada");
        assert_eq!(update.bot_name, "Ada");
        assert_eq!(update.template_id, "development");
        assert!(update.locally_modified);
        assert!(update.update_available);
        assert!(!update.kept);
        assert_eq!(update.bundled_hash, bundled_pair_hash());
        let file = update
            .files
            .iter()
            .find(|file| file.kind == "template")
            .expect("the template file");
        assert!(file.diff.added > 0 || file.diff.removed > 0);
        assert!(file.diff.lines.iter().any(|line| line.kind == "+" || line.kind == "-"));

        keep_seeded_workflow(dir.path(), "development").unwrap();
        let kept = list_updates(dir.path(), "ada", "Ada");
        assert!(kept[0].kept, "kept for the current hashes");
        // The local file is untouched.
        assert_eq!(std::fs::read_to_string(&yaml).unwrap(), edited);

        // A local edit changes the local hash, so the notice resurfaces.
        let edited_again = edited.replace("    limit: 6", "    limit: 7");
        std::fs::write(&yaml, &edited_again).unwrap();
        assert!(!list_updates(dir.path(), "ada", "Ada")[0].kept);

        // Explicit Update overwrites the locally modified file with the bundled
        // pair and clears the kept stamp.
        let updated = update_seeded_workflow(dir.path(), "development").unwrap();
        assert_eq!(updated, ["development.yaml"]);
        assert_eq!(std::fs::read_to_string(&yaml).unwrap(), seeded_template_text());
        assert!(list_updates(dir.path(), "ada", "Ada").is_empty());
        assert!(!dir.path().join(WORKFLOWS_DIR).join(SEED_KEPT_RECORD).exists());

        // A deleted file stays deleted when Update runs.
        std::fs::remove_file(&yaml).unwrap();
        update_seeded_workflow(dir.path(), "development").unwrap();
        assert!(!yaml.exists());
    }

    /// A bot's own workflow is a file in its home (issue #145): the stem is
    /// the id, `skill:` names the procedure beside it, and the library reads it
    /// the same way it reads the bundled one.
    #[test]
    fn a_bot_home_template_is_loaded_with_its_procedure() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::write(
            workflows.join("arena.yaml"),
            r"title: Arena
entry: draft
terminal: shipped
stages: [draft, shipped]
loops:
  - edge: draft-shipped
contracts:
  - stage: draft
    produces: [draft-report]
skill: procedure.md
",
        )
        .unwrap();
        std::fs::write(workflows.join("procedure.md"), "# Arena\n").unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        assert!(library.rejected().is_empty(), "{:?}", library.rejected());
        let entry = library.get("arena").expect("the bot's own template");
        assert_eq!(entry.template.id, "arena");
        assert_eq!(entry.template.title, "Arena");
        assert_eq!(entry.template.entry, "draft");
        assert_eq!(entry.template.terminal, "shipped");
        assert_eq!(
            entry.template.produces("draft"),
            ["draft-report".to_string()]
        );
        assert!(entry.template.knows_edge("draft-shipped"));
        assert_eq!(entry.skill.as_deref(), Some("# Arena\n"));
        assert_eq!(entry.skill_file.as_deref(), Some("procedure.md"));
        // The case a caller typed is not the case it has to be.
        assert_eq!(
            library.get("Arena").map(|entry| entry.template.id.as_str()),
            Some("arena")
        );
        // A file that says nothing about the merge mode is `auto` (ADR 0058,
        // issue #379): the reviewer's verdict is enough, as it was before the
        // field existed.
        assert_eq!(entry.template.merge_mode, MergeMode::Auto);
        assert_eq!(
            entry.template.view()["mergeMode"],
            serde_json::json!("auto")
        );
        assert_eq!(library.ids(), ["development", "arena"]);
        // A caller naming something else is told what this bot offers.
        let refused = library.unknown("shipping");
        assert!(refused.contains("no such workflow `shipping`"), "{refused}");
        assert!(refused.contains("development, arena"), "{refused}");
        // A bot with no `workflows/` folder still gets the bundled template.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            TemplateLibrary::for_bot_home(empty.path()).ids(),
            ["development"]
        );
    }

    /// Issue #999: a bot's `development` workflow is a per-bot setting. Turning
    /// it off hides the seeded or bundled entry (and any refused file under
    /// that id) without touching the home; other workflows stay offered, and
    /// naming `development` says it is disabled rather than unknown.
    #[test]
    fn a_bot_with_development_disabled_is_not_offered_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        seed_development(home).unwrap();
        let workflows = home.join(WORKFLOWS_DIR);
        std::fs::write(
            workflows.join("studio.yaml"),
            "title: Studio\nentry: critique\nterminal: shipped\nstages:\n  - critique\n  - shipped\nloops:\n  - edge: critique-shipped\ncontracts:\n  - stage: critique\n    role: critic\n  - stage: shipped\n",
        )
        .unwrap();

        let mut bot = test_bot("ada");
        let enabled = TemplateLibrary::for_bot(&bot, home);
        assert_eq!(enabled.ids(), ["development", "studio"]);
        assert!(enabled.get("development").is_some());

        bot.development_workflow = false;
        let disabled = TemplateLibrary::for_bot(&bot, home);
        assert_eq!(disabled.ids(), ["studio"]);
        assert!(disabled.get("development").is_none());
        assert!(disabled.get("Studio").is_some(), "other workflows stay offered");
        let refused = disabled.unknown("development");
        assert!(refused.contains("disabled for this bot"), "{refused}");
        assert!(refused.contains("Development workflow"), "{refused}");
        let view = disabled.view();
        let ids: Vec<&str> = view["templates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|template| template["id"].as_str())
            .collect();
        assert_eq!(ids, ["studio"], "{view}");

        // The home is untouched: turning it back on restores the seeded copy.
        assert!(workflows.join("development.yaml").is_file());
        bot.development_workflow = true;
        let again = TemplateLibrary::for_bot(&bot, home);
        assert_eq!(again.ids(), ["development", "studio"]);

        // A home with no file at all loses the bundled fallback too, while the
        // bot's own workflow still loads.
        let bare = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(bare.path().join(WORKFLOWS_DIR)).unwrap();
        std::fs::write(
            bare.path().join(WORKFLOWS_DIR).join("studio.yaml"),
            "title: Studio\nentry: critique\nterminal: shipped\nstages:\n  - critique\n  - shipped\nloops:\n  - edge: critique-shipped\ncontracts:\n  - stage: critique\n    role: critic\n  - stage: shipped\n",
        )
        .unwrap();
        bot.development_workflow = false;
        let bare_disabled = TemplateLibrary::for_bot(&bot, bare.path());
        assert_eq!(bare_disabled.ids(), ["studio"]);
        assert!(
            bare_disabled.unknown("development").contains("disabled for this bot"),
            "{}",
            bare_disabled.unknown("development")
        );
    }

    /// Issue #301: a template the bot wrote declares the same transitions the
    /// bundled one does, and a misspelled trigger is a load error naming the
    /// valid ones rather than a step the engine silently never takes.
    #[test]
    fn a_bot_home_template_declares_its_transitions() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let file = |name: &str, on: &str| {
            std::fs::write(
                workflows.join(name),
                format!(
                    "title: T\nentry: draft\nterminal: shipped\n\
                     stages: [draft, audit, shipped]\n\
                     contracts:\n  - stage: draft\n    produces: [draft-report]\n\
                     loops:\n  - edge: draft-audit\n\
                     transitions:\n\
                     \x20 - from: draft\n    on: {on}\n    to: audit\n    edge: draft-audit\n\
                     \x20 - from: audit\n    on: deliverables\n    to: shipped\n"
                ),
            )
            .unwrap();
        };
        file("carried.yaml", "deliverables");
        file("mangled.yaml", "whenever");
        file("unknown-edge.yaml", "deliverables");
        std::fs::write(
            workflows.join("unknown-edge.yaml"),
            "title: T\nentry: draft\nterminal: shipped\n\
             stages: [draft, audit, shipped]\n\
             loops:\n  - edge: draft-audit\n\
             transitions:\n  - from: draft\n    on: deliverables\n    to: audit\n    edge: draft-shipped\n\
             \x20 - from: audit\n    on: deliverables\n    to: shipped\n",
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        let template = &library.get("carried").expect("it loads").template;
        let step = template
            .transition("draft", TransitionOn::Deliverables)
            .expect("the declared step");
        assert_eq!(step.to, "audit");
        assert_eq!(step.edge.as_deref(), Some("draft-audit"));
        // The same declaration is what `nextStages` reads: an entry stage with a
        // declared step no longer offers every other stage.
        assert_eq!(template.next_stages("draft"), vec!["audit".to_string()]);
        let rejected = library.rejection("mangled").expect("the unknown trigger");
        assert!(rejected.error.contains("whenever"), "{}", rejected.error);
        assert!(
            rejected.error.contains("deliverables"),
            "{}",
            rejected.error
        );
        assert!(rejected.error.contains("advance"), "{}", rejected.error);
        let rejected = library
            .rejection("unknown-edge")
            .expect("the uncounted edge");
        assert!(
            rejected.error.contains("draft-shipped"),
            "{}",
            rejected.error
        );
    }

    /// The merge mode is the template's, spelled in its YAML (ADR 0058, issue
    /// #298): `auto` finishes on the reviewer's verdict, an omitted field is
    /// `auto` too (issue #379), an explicit `confirm` waits for the person, and
    /// an unknown word is a load error rather than a template that silently
    /// means something else.
    #[test]
    fn a_bot_home_template_declares_who_says_done() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let file = |name: &str, merge: &str| {
            std::fs::write(
                workflows.join(name),
                format!(
                    "title: T\nentry: draft\nterminal: shipped\n{merge}\n\
                     stages: [draft, shipped]\n"
                ),
            )
            .unwrap();
        };
        file("by-reviewer.yaml", "mergeMode: auto");
        file("by-person.yaml", "mergeMode: confirm");
        file("unsaid.yaml", "");
        file("by-nobody.yaml", "mergeMode: sometimes");
        let library = TemplateLibrary::for_bot_home(dir.path());
        assert_eq!(
            library.get("by-reviewer").unwrap().template.merge_mode,
            MergeMode::Auto
        );
        assert_eq!(
            library.get("by-person").unwrap().template.merge_mode,
            MergeMode::Confirm
        );
        // A template that says nothing takes the reviewer's verdict (issue
        // #379): `auto` is the default now. `confirm` is kept for the
        // templates that declare it.
        assert_eq!(
            library.get("unsaid").unwrap().template.merge_mode,
            MergeMode::Auto
        );
        let rejected = library.rejection("by-nobody").expect("the unknown mode");
        assert!(
            rejected.error.contains("mergeMode") || rejected.error.contains("variant"),
            "{}",
            rejected.error
        );
    }

    /// A path can override the template's merge mode (issue #784): YAML parses
    /// `mergeMode` on each path, the view reports it, and an unset path falls
    /// back to the template's mode.
    #[test]
    fn a_path_can_declare_its_own_merge_mode() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let yaml = "\
title: T
entry: draft
terminal: shipped
mergeMode: auto
stages: [draft, review, shipped]
paths:
  - name: quick
    entry: draft
    stages: [draft, review, shipped]
  - name: careful
    entry: draft
    stages: [draft, review, shipped]
    mergeMode: confirm
transitions:
  - { from: draft, on: deliverables, to: review }
  - { from: review, on: advance, to: shipped }
";
        std::fs::write(workflows.join("routed.yaml"), yaml).unwrap();
        std::fs::write(
            workflows.join("bad-path.yaml"),
            yaml.replace("mergeMode: confirm", "mergeMode: sometimes"),
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        let template = &library
            .get("routed")
            .expect("the path mergeMode loads")
            .template;
        assert_eq!(template.merge_mode, MergeMode::Auto);
        assert_eq!(template.path("quick").unwrap().merge_mode, None);
        assert_eq!(
            template.path("careful").unwrap().merge_mode,
            Some(MergeMode::Confirm)
        );
        assert_eq!(
            template.finishing_mode("review", Some("quick")),
            Some(MergeMode::Auto)
        );
        assert_eq!(
            template.finishing_mode("review", Some("careful")),
            Some(MergeMode::Confirm)
        );
        let listed = library.view();
        let routed = listed["templates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "routed")
            .expect("the routed template is listed");
        assert_eq!(routed["paths"][1]["mergeMode"], "confirm");
        let rejected = library
            .rejection("bad-path")
            .expect("an unknown path merge mode is refused");
        assert!(
            rejected.error.contains("mergeMode") || rejected.error.contains("variant"),
            "{}",
            rejected.error
        );
    }

    /// Issue #1146: a template selects the integration strategy and a path can
    /// override it, so one stage graph expresses both the GitHub PR merge and
    /// the PR-less local fast-forward landing; an unknown strategy is refused.
    #[test]
    fn a_template_and_path_can_declare_the_integration_strategy() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let yaml = "\
title: T
entry: draft
terminal: shipped
integration: local-ff
stages: [draft, review, shipped]
paths:
  - name: solo
    entry: draft
    stages: [draft, review, shipped]
  - name: external
    entry: draft
    stages: [draft, review, shipped]
    integration: github-pr
transitions:
  - { from: draft, on: deliverables, to: review }
  - { from: review, on: advance, to: shipped }
";
        std::fs::write(workflows.join("landing.yaml"), yaml).unwrap();
        std::fs::write(
            workflows.join("bad-landing.yaml"),
            yaml.replace("integration: local-ff", "integration: carrier-pigeon"),
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        let template = &library
            .get("landing")
            .expect("the integration strategy loads")
            .template;
        assert_eq!(
            template.integration,
            zeron_proto::workflow::Integration::LocalFastForward
        );
        assert_eq!(
            template.integration_for(None),
            zeron_proto::workflow::Integration::LocalFastForward
        );
        assert_eq!(
            template.integration_for(Some("solo")),
            zeron_proto::workflow::Integration::LocalFastForward
        );
        assert_eq!(
            template.integration_for(Some("external")),
            zeron_proto::workflow::Integration::GitHubPullRequest
        );
        // The default for a template that says nothing is the existing PR path.
        assert_eq!(
            development_template().integration_for(None),
            zeron_proto::workflow::Integration::GitHubPullRequest
        );
        let listed = library.view();
        let landing = listed["templates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "landing")
            .expect("the landing template is listed");
        assert_eq!(landing["integration"], "local-ff");
        assert_eq!(landing["paths"][1]["integration"], "github-pr");
        let rejected = library
            .rejection("bad-landing")
            .expect("an unknown integration is refused");
        assert!(
            rejected.error.contains("integration") || rejected.error.contains("variant"),
            "{}",
            rejected.error
        );
    }

    /// A template declares its forge steps by name, and each way of getting
    /// that wrong is a load error: a step the engine does not take and a
    /// `post-review` on a stage that never declares a judgment — a review of
    /// nothing (issue #292). A `publish-issue` may be declared on any stage
    /// because any stage can be named as the start (issue #1206), but it only
    /// runs when a run actually starts there.
    #[test]
    fn a_bot_home_template_declares_the_forge_steps_it_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        let file = |name: &str, contracts: &str| {
            let header = concat!(
                "title: T\n",
                "entry: draft\n",
                "terminal: shipped\n",
                "stages: [draft, review, shipped]\n",
                "contracts:\n",
            );
            std::fs::write(workflows.join(name), format!("{header}{contracts}")).unwrap();
        };
        file(
            "publishing.yaml",
            concat!(
                "  - stage: draft\n",
                "    produces: [draft-report]\n",
                "    publishes: [publish-pr]\n",
                "  - stage: review\n",
                "    judged: true\n",
                "    publishes: [post-review]\n",
            ),
        );
        file(
            "typo.yaml",
            concat!(
                "  - stage: draft\n",
                "    publishes: [publish-pr, push-to-forge]\n",
            ),
        );
        file(
            "judged-nowhere.yaml",
            concat!("  - stage: draft\n", "    publishes: [post-review]\n"),
        );
        file(
            "strict.yaml",
            concat!(
                "  - stage: draft\n",
                "    publishes:\n",
                "      - step: publish-pr\n",
                "        on_unavailable: fail\n",
            ),
        );
        file(
            "issue-late.yaml",
            concat!(
                "  - stage: review\n",
                "    judged: true\n    publishes: [publish-issue]\n"
            ),
        );
        file(
            "policy-typo.yaml",
            concat!(
                "  - stage: draft\n",
                "    publishes:\n",
                "      - step: publish-pr\n",
                "        on_unavailable: sometimes\n",
            ),
        );
        // Issue #844: a template still declaring `merge-pr` is refused at load
        // with the agent-merge replacement named, never silently ignored.
        file(
            "merge-pr-legacy.yaml",
            concat!(
                "  - stage: draft\n",
                "    produces: [draft-report]\n",
                "    publishes: [publish-pr]\n",
                "  - stage: review\n",
                "    judged: true\n",
                "    publishes: [post-review, merge-pr]\n",
            ),
        );
        let library = TemplateLibrary::for_bot_home(dir.path());
        let publishing = library
            .get("publishing")
            .unwrap_or_else(|| panic!("the declared steps: {:?}", library.rejected()));
        // A name alone is the step with the default policy: `skip`, because a
        // run with no checkout is a legitimate run (ADR 0061).
        assert_eq!(
            publishing.template.publishes("draft"),
            [PublishDeclaration::skip(PublishStep::PullRequest)]
        );
        assert_eq!(
            publishing.template.publishes("review"),
            [PublishDeclaration::skip(PublishStep::Review)]
        );
        assert!(publishing.template.publishes("shipped").is_empty());
        assert_eq!(
            publishing.template.view()["contracts"][0]["publishes"],
            serde_json::json!([{ "step": "publish-pr", "onUnavailable": "skip" }])
        );
        // The policy is declared per step (ADR 0061), and a template that says
        // nothing means `skip`: a run with no checkout is a legitimate run.
        let strict = library.get("strict").expect("the declared policy");
        assert_eq!(
            strict.template.publishes("draft"),
            [PublishDeclaration {
                step: PublishStep::PullRequest,
                on_unavailable: PublishAvailability::Fail,
            }]
        );
        assert_eq!(
            strict.template.view()["contracts"][0]["publishes"],
            serde_json::json!([{ "step": "publish-pr", "onUnavailable": "fail" }])
        );
        let policy = library
            .rejection("policy-typo")
            .expect("the unknown policy");
        assert!(policy.error.contains("sometimes"), "{}", policy.error);
        assert!(policy.error.contains("skip"), "{}", policy.error);
        assert!(policy.error.contains("fail"), "{}", policy.error);
        let typo = library.rejection("typo").expect("the unknown step");
        assert!(typo.error.contains("push-to-forge"), "{}", typo.error);
        assert!(typo.error.contains("publish-pr"), "{}", typo.error);
        let judged = library.rejection("judged-nowhere").expect("the review");
        assert!(
            judged.error.contains("declares no judgment"),
            "{}",
            judged.error
        );
        let late = library
            .get("issue-late")
            .expect("a publish-issue on a stage that can be a start is allowed");
        assert_eq!(
            late.template.publishes("review"),
            [PublishDeclaration::skip(PublishStep::Issue)]
        );
        assert_eq!(
            late.template.publishes("draft"),
            []
        );
        // Issue #844: `merge-pr` is refused at load, naming the `merge` stage
        // and `workflow_merge`, and the template is not offered.
        let legacy = library
            .rejection("merge-pr-legacy")
            .expect("the legacy merge-pr template is refused");
        assert!(legacy.error.contains("merge-pr"), "{}", legacy.error);
        assert!(
            legacy.error.contains("`merge` stage"),
            "the migration names the stage: {}",
            legacy.error
        );
        assert!(
            legacy.error.contains("workflow_merge"),
            "the migration names the receipt call: {}",
            legacy.error
        );
        assert!(library.get("merge-pr-legacy").is_none());
    }

    /// Issue #844: the bundled `development` has a dedicated `merge` stage
    /// whose deliverable is the verified `merge-receipt`, and no stage declares
    /// `merge-pr` any more.
    #[test]
    fn the_bundled_development_has_a_merge_stage_and_no_merge_pr_step() {
        let template = development_template();
        assert_eq!(
            template.publishes("merge-proposal"),
            [PublishDeclaration::skip(PublishStep::Review)]
        );
        assert_eq!(
            template.publishes("review"),
            [PublishDeclaration::skip(PublishStep::Review)]
        );
        assert_eq!(template.produces("merge"), ["merge-receipt"]);
        assert!(template.is_merge_stage("merge"));
        assert_eq!(template.role_of("merge"), Some("implementer"));
        assert!(!template.is_judged("merge"));
        assert!(template.publishes("merge").is_empty());
        for contract in &template.contracts {
            assert!(
                !contract
                    .publishes
                    .iter()
                    .any(|declared| declared.step.as_str() == "merge-pr"),
                "stage `{}` still declares merge-pr",
                contract.stage
            );
        }
        assert_eq!(
            template
                .outcome_transition("review", "trivial")
                .map(|step| (step.to.as_str(), step.edge.as_deref())),
            Some(("merge", Some("review-merge"))),
            "a trivial diff enters the merge stage, not done directly"
        );
        assert_eq!(
            template
                .transition_on_path("merge-proposal", TransitionOn::Advance, Some("feature"))
                .map(|step| (step.to.as_str(), step.edge.as_deref())),
            Some(("merge", Some("merge-proposal-merge")))
        );
        assert_eq!(
            template
                .transition_on_path("merge", TransitionOn::Deliverables, Some("feature"))
                .map(|step| (step.to.as_str(), step.edge.as_deref())),
            Some(("done", Some("merge-done")))
        );
        // Every change path routes through merge; the conclusion paths do not.
        for path in ["feature", "bug-fix", "perf", "refactoring", "swarm-race", "spec", "eval", "visual-parity"] {
            assert!(
                template.path_includes(Some(path), "merge"),
                "path `{path}` must include merge"
            );
        }
        for path in ["why", "prototype"] {
            assert!(
                !template.path_includes(Some(path), "merge"),
                "conclusion path `{path}` must not include merge"
            );
        }
        let view = template.view();
        let proposal = view["contracts"]
            .as_array()
            .expect("the contracts")
            .iter()
            .find(|contract| contract["stage"] == "merge-proposal")
            .expect("the proposal's contract");
        assert_eq!(
            proposal["publishes"],
            serde_json::json!([{ "step": "post-review", "onUnavailable": "skip" }])
        );
    }

    /// A file that does not load is kept with its reason and never offered: the
    /// engine does not crash on a bot's file, and the bundled default stays
    /// whatever the file says (issue #145).
    #[test]
    fn a_bot_file_that_does_not_load_is_reported_and_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::write(
            workflows.join("broken.yaml"),
            "title: Broken\nstages: [draft\n",
        )
        .unwrap();
        std::fs::write(
            workflows.join("noentry.yaml"),
            "stages: [draft]\nterminal: draft\n",
        )
        .unwrap();
        // The bot also edited the bundled id's own file into a broken one: the
        // default survives, because a typo may not take `development` away.
        std::fs::write(workflows.join("development.yaml"), "stages: []\n").unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        for id in ["broken", "noentry", "development"] {
            assert!(
                library.rejection(id).is_some(),
                "`{id}` is reported: {:?}",
                library.rejected()
            );
            let entry = library.get(id);
            if id == "development" {
                assert!(entry.is_some(), "the bundled default is still offered");
            } else {
                assert!(entry.is_none(), "`{id}` is not offered");
            }
        }
        assert!(library.rejection("broken").unwrap().error.contains("YAML"));
        assert!(
            library
                .rejection("noentry")
                .unwrap()
                .error
                .contains("entry")
        );
        assert!(
            library
                .rejection("development")
                .unwrap()
                .error
                .contains("no stages")
        );
        let refusal = library.unknown("broken");
        assert!(refusal.contains("broken.yaml"), "{refusal}");
        assert!(refusal.contains("not valid workflow YAML"), "{refusal}");
    }

    /// A bot's own file wins over the bundled template with the same id — but
    /// only once it loads, so the default is never an accident.
    #[test]
    fn a_bot_template_replaces_the_bundled_one_of_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let workflows = dir.path().join(WORKFLOWS_DIR);
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::write(
            workflows.join("development.yaml"),
            "title: Development, ours\nentry: write\nterminal: release\nstages: [write, release]\n",
        )
        .unwrap();
        let library = TemplateLibrary::for_bot_home(dir.path());
        assert!(library.rejected().is_empty(), "{:?}", library.rejected());
        let entry = library.get("development").expect("offered once");
        assert_eq!(entry.template.title, "Development, ours");
        assert_eq!(entry.template.entry, "write");
        // The file had no procedure, so the markdown the bot reads is missing —
        // said by name rather than served as the bundled prose.
        assert!(entry.skill.is_none());
        assert_eq!(entry.skill_file.as_deref(), Some("development.md"));
        // Provenance is where the entry was made, not what it is called: a file
        // that took the bundled id and its default procedure name is still the
        // bot's file, and the list must not call it the compiled-in one.
        assert!(!entry.bundled);
        let listed = library.view();
        assert_eq!(listed["templates"][0]["bundled"], serde_json::json!(false));
        assert_eq!(library.ids(), ["development"]);
        assert!(TemplateLibrary::bundled().entries[0].bundled);
    }

    /// The structural checks a template has to pass (issue #145): each one
    /// refuses by name, and none of them is graph analysis.
    #[test]
    fn an_unwalkable_template_is_refused_with_its_reason() {
        let refused = |change: fn(&mut WorkflowTemplate)| {
            let mut template = development_template();
            change(&mut template);
            validate_template(&template).expect_err("the template should be refused")
        };
        assert!(refused(|t| t.stages.clear()).contains("no stages"));
        assert!(refused(|t| t.entry = "nowhere".into()).contains("`nowhere` as its entry"));
        assert!(refused(|t| t.terminal = "never".into()).contains("`never` as its terminal"));
        assert!(refused(|t| t.stages.push("review".into())).contains("`review` twice"));
        let dangling = refused(|t| {
            t.loops.push(WorkflowLoop {
                edge: "review-nowhere".into(),
                limit: None,
                on_exhaust: None,
            })
        });
        assert!(dangling.contains("review-nowhere"), "{dangling}");
        assert!(
            refused(|t| t.loops.push(WorkflowLoop {
                edge: "review-fix".into(),
                limit: None,
                on_exhaust: None,
            }))
            .contains("twice")
        );
        assert!(
            refused(|t| t.loops.push(WorkflowLoop {
                edge: "done-done".into(),
                limit: Some(0),
                on_exhaust: None,
            }))
            .contains("caps `done-done` at 0")
        );
        assert!(
            refused(|t| t.contracts.push(StageContract {
                stage: "shipping".into(),
                role: Some(IMPLEMENTER_ROLE.to_string()),
                decision_role: None,
                produces: vec!["report".into()],
                judged: false,
                fanout: false,
                outcomes: Vec::new(),
                publishes: Vec::new(),
            }))
            .contains("`shipping`")
        );
        assert!(
            refused(|t| t.contracts.push(StageContract {
                stage: "fix".into(),
                role: Some(IMPLEMENTER_ROLE.to_string()),
                decision_role: None,
                produces: vec!["duplicate".into()],
                judged: false,
                fanout: false,
                outcomes: Vec::new(),
                publishes: Vec::new(),
            }))
            .contains("two contracts")
        );
        assert!(
            refused(|t| t.contracts[0].produces = vec![String::new()])
                .contains("unnamed deliverable")
        );
        // A stage may name the role that decides it, and only a judged stage
        // has a decision to route: the default is the reviewer role.
        let mut decided = development_template();
        assert_eq!(decided.decision_role_of("triage"), "triage");
        assert_eq!(decided.declared_decision_role("triage"), Some("triage"));
        assert_eq!(decided.decision_role_of("review"), "reviewer");
        assert_eq!(decided.declared_decision_role("review"), None);
        decided
            .contracts
            .iter_mut()
            .find(|contract| contract.stage == "triage")
            .unwrap()
            .decision_role = Some("decision".into());
        validate_template(&decided).expect("a judged stage may name its decision role");
        assert_eq!(decided.decision_role_of("triage"), "decision");
        assert!(
            refused(|t| t
                .contracts
                .iter_mut()
                .find(|contract| contract.stage == "done")
                .unwrap()
                .decision_role = Some("decision".into()))
            .contains("declares no judgment"),
            "a decision role on an unjudged stage is refused by name"
        );
        // Declared transitions (issue #301): the engine takes them without a
        // bot to notice a typo, so a step that names a stage or an edge that does
        // not exist is refused when the template loads rather than when it is
        // walked.
        assert!(
            refused(|t| t.transitions.push(WorkflowTransition {
                from: "nowhere".into(),
                on: TransitionOn::Advance,
                outcome: None,
                to: "done".into(),
                edge: None,
                path: None,
                when: None,
            }))
            .contains("`nowhere`")
        );
        assert!(
            refused(|t| t.transitions.push(WorkflowTransition {
                from: "review".into(),
                on: TransitionOn::Advance,
                outcome: None,
                to: "later".into(),
                edge: None,
                path: None,
                when: None,
            }))
            .contains("`later`")
        );
        assert!(
            refused(|t| t.transitions.push(WorkflowTransition {
                from: "merge-proposal".into(),
                on: TransitionOn::Advance,
                outcome: None,
                to: "done".into(),
                edge: None,
                path: None,
                when: None,
            }))
            .contains("two `advance` transitions")
        );
        assert!(
            refused(|t| t.transitions.push(WorkflowTransition {
                from: "done".into(),
                on: TransitionOn::Deliverables,
                outcome: None,
                to: "fix".into(),
                edge: Some("done-nowhere".into()),
                path: None,
                when: None,
            }))
            .contains("done-nowhere")
        );
        // A judged stage moves on its verdict, so a `deliverables` step out of
        // one is data the engine would never take: refused at load rather than
        // carried as a declaration nothing executes.
        assert!(
            refused(|t| t.transitions.push(WorkflowTransition {
                from: "review".into(),
                on: TransitionOn::Deliverables,
                outcome: None,
                to: "fix".into(),
                edge: Some("review-fix".into()),
                path: None,
                when: None,
            }))
            .contains("which is judged")
        );
        // The bundled template passes the same rules it imposes on a file — an
        // edge's halves may be the skill's short word (`review-merge` is
        // `review` → `merge-proposal`), so enforcing "the endpoints exist" does
        // not cost the workflow this engine ships.
        assert!(validate_template(&development_template()).is_ok());
        // A stage whose name has a hyphen is still an edge endpoint: the split
        // tries every hyphen, so `review-merge-proposal` is `review` +
        // `merge-proposal`.
        let mut template = development_template();
        template.loops.push(WorkflowLoop {
            edge: "review-merge-proposal".into(),
            limit: None,
            on_exhaust: None,
        });
        assert!(
            validate_template(&template).is_ok(),
            "{:?}",
            validate_template(&template)
        );
    }

    /// Issue #301: the step the engine could not take is the run's, not the
    /// caller's — it is written down, survives a restart, and is cleared by the
    /// move that finally happens.
    #[test]
    fn a_refused_step_is_recorded_on_the_run_until_it_moves() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let mut run = step(&store, &run, "review", Some("implement-review"), now);
        assert!(run.attention.is_none(), "a fresh stage has nothing waiting");
        // The engine's step is refused (the stage is judged and has no verdict),
        // and the reason is kept with the stage it happened in.
        let reason = "the loop `review-fix` is exhausted after 3 rounds";
        let noted = store
            .note_attention(&run.id, &run.stage, reason, true, now)
            .unwrap();
        let attention = noted
            .attention_at("review")
            .expect("the attention is recorded");
        assert_eq!(attention.reason, reason);
        assert_eq!(attention.stage, "review");
        assert!(
            attention.for_person,
            "an exhausted loop is the person's to answer"
        );
        // It is a row in `workflows.json`, not a wake: reading the ledger again
        // in a new process finds it.
        let reopened = WorkflowStore::open(dir.path());
        assert_eq!(
            reopened
                .get(&run.id)
                .unwrap()
                .attention_at("review")
                .map(|row| row.reason.clone()),
            Some(reason.to_string())
        );
        // Someone retries with an over-long reason: it is trimmed to the size a
        // row may hold rather than written whole.
        let long = "x".repeat(4_000);
        let noted = store
            .note_attention(&run.id, "review", &format!("  {long}  "), false, now)
            .unwrap();
        let attention = noted.attention_at("review").expect("recorded");
        assert_eq!(attention.reason.len(), 2_000);
        assert!(!attention.reason.starts_with(' '), "the reason is trimmed");
        // The move the engine finally takes clears it: the exception described
        // the stage the run has left.
        run = step(&store, &run, "fix", Some("review-fix"), now);
        assert!(
            run.attention.is_none(),
            "a run that moved is not still waiting: {run:?}"
        );
        // A page that is not a run is refused by name, not by panic.
        assert!(
            store
                .note_attention("workflow-nope", "review", reason, true, now)
                .is_err()
        );
    }

    /// Issue #1041: closing a task clears the run's attention in place without
    /// moving the run or losing its history.
    #[test]
    fn clearing_attention_keeps_the_runs_stage_and_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let noted = store
            .note_attention(&run.id, &run.stage, "the person decides", true, now)
            .unwrap();
        assert!(noted.attention.is_some());
        let history = noted.history.clone();

        let cleared = store.clear_attention(&run.id, now).unwrap();
        assert!(cleared.attention.is_none(), "{cleared:?}");
        assert_eq!(cleared.stage, noted.stage, "the run stays where it was");
        assert_eq!(cleared.history, history, "the history is kept");
        let reopened = WorkflowStore::open(dir.path()).get(&run.id).unwrap();
        assert!(reopened.attention.is_none(), "the clear is on disk");
        assert_eq!(reopened.history, history);
        assert_eq!(reopened.stage, noted.stage);
        assert!(store.clear_attention("workflow-nope", now).is_err());
    }

    #[test]
    fn a_stage_refuses_to_move_while_its_declared_deliverable_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let refused = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap_err();
        assert!(refused.contains("has not handed over"), "{refused}");
        assert!(
            refused.contains("implementation-report"),
            "the refusal names the missing deliverable: {refused}"
        );
        assert_eq!(store.get(&run.id).unwrap().stage, "implement");
        // A name the contract does not declare is refused too, naming what it
        // does declare.
        let refused = store
            .record_artifact(&run.id, "notes", None, "scratch", "chat:t1", now)
            .unwrap_err();
        assert!(refused.contains("is not a deliverable"), "{refused}");
        assert!(refused.contains("implementation-report"), "{refused}");
        // The declared one is written to the run's directory, recorded, and read
        // back after a restart.
        let run = hand_over(&store, &run, now);
        let artifact = run
            .artifact("implement", "implementation-report")
            .expect("recorded");
        assert!(artifact.file.starts_with(&run.id), "{}", artifact.file);
        assert!(artifact.bytes > 0);
        assert_eq!(artifact.author, "t1");
        let reopened = WorkflowStore::open(dir.path());
        let again = reopened.get(&run.id).unwrap();
        let artifact = again
            .artifact("implement", "implementation-report")
            .expect("the deliverable survived the restart");
        let path = reopened.artifact_root().join(&artifact.file);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "the evidence, in full"
        );
        // One deliverable per stage and name: a second hand-over is refused.
        let refused = store
            .record_artifact(
                &run.id,
                "implementation-report",
                None,
                "a different story",
                "chat:t1",
                now,
            )
            .unwrap_err();
        assert!(refused.contains("already handed over"), "{refused}");
        // And the move is allowed now.
        let moved = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "review");
    }

    #[test]
    fn a_judged_stage_refuses_to_move_without_a_verdict_and_never_takes_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        assert_eq!(run.stage, "review");
        // No verdict: the move is refused and names how one is obtained.
        let refused = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap_err();
        assert!(refused.contains("needs a judgment verdict"), "{refused}");
        assert!(refused.contains("reviewer thread"), "{refused}");
        // The context that did the work cannot produce it — not by instruction,
        // by identity.
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "looks good to me",
                &[],
                &[],
                "t1",
                Some("t1"),
                Some("reviewer"),
                now,
            )
            .unwrap_err();
        assert!(refused.contains("cannot judge it"), "{refused}");
        assert!(store.get(&run.id).unwrap().verdicts.is_empty());
        store
            .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        let judged = store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                None,
                "one finding to fix",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let verdict = judged.verdicts.last().unwrap();
        assert_eq!(verdict.stage, "review");
        assert_eq!(verdict.judge, "judge-chat");
        assert_eq!(verdict.verdict, Verdict::LoopBack);
        assert_eq!(
            verdict.inputs,
            ["implementation-report"],
            "the evidence it judged"
        );
        // The move spends it, and the step records which verdict allowed it.
        let moved = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "fix");
        assert_eq!(
            moved.history.last().unwrap().verdict.as_deref(),
            Some(verdict.id.as_str())
        );
        // A non-judged stage needs no verdict: the fix hands over its report and
        // moves.
        let run = hand_over(&store, &moved, now);
        let run = store
            .advance(&run.id, "review", Some("fix-review"), None, now)
            .unwrap();
        assert_eq!(run.stage, "review");
        assert_eq!(run.verdicts.len(), 1, "no verdict was needed for `fix`");
        // Entering review again needs a fresh one: the first was spent.
        let refused = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("needs a judgment verdict"), "{refused}");
    }

    #[test]
    fn an_escalated_judgment_waits_for_the_person_and_a_person_verdict_moves_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        store
            .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        let escalated = store
            .record_verdict(
                &run.id,
                Verdict::Escalate,
                None,
                "the criterion about data loss cannot be checked here",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let escalation = escalated.verdicts.last().unwrap().id.clone();
        assert_eq!(
            escalated.verdicts.last().unwrap().verdict,
            Verdict::Escalate
        );
        let refused = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("escalated"), "{refused}");
        assert!(refused.contains("waits for the person"), "{refused}");
        assert_eq!(store.get(&run.id).unwrap().stage, "review");
        // The person answers the escalation with their own verdict: that one is
        // the verdict the move reads, and the escalation stays in the ledger as
        // the record of what could not be judged here.
        let answered = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "I read the report and accept it",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        assert_eq!(answered.verdicts.len(), 2);
        assert_eq!(
            answered
                .unspent_verdict("review")
                .map(|verdict| verdict.id.as_str()),
            answered.verdicts.last().map(|verdict| verdict.id.as_str()),
            "the person's answer is the one a move can be made on"
        );
        let moved = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "merge-proposal");
        assert_eq!(
            moved.history.last().unwrap().verdict.as_deref(),
            answered.verdicts.last().map(|verdict| verdict.id.as_str())
        );
        let kept = moved
            .verdicts
            .iter()
            .find(|verdict| verdict.id == escalation)
            .expect("the escalation is still readable after the move");
        assert_eq!(kept.judge, "judge-chat");
    }

    #[test]
    fn a_review_thread_is_recorded_for_one_stage_and_read_back_by_its_chat() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        // The entry stage runs as the implementer (issue #240): the run's own
        // chat, recorded by role, so the review thread is never that chat.
        let implementer = run.thread(IMPLEMENTER_ROLE).expect("the entry thread");
        assert_eq!(implementer.chat_id, "t1");
        assert_eq!(implementer.started_at, now);
        // `implement` declares no judgment: asking for a review is refused by
        // name.
        let refused = store
            .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap_err();
        assert!(refused.contains("declares no judgment"), "{refused}");
        let run = step(&store, &run, "review", Some("implement-review"), now);
        // The run's own chat is not a review thread.
        let refused = store
            .begin_review(&run.id, "t1", Some("reviewer".into()), now)
            .unwrap_err();
        assert!(refused.contains("cannot judge it"), "{refused}");
        let assigned = store
            .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        let thread = assigned.thread(REVIEWER_ROLE).expect("assigned");
        assert_eq!(thread.chat_id, "judge-chat");
        assert_eq!(thread.subbot_id.as_deref(), Some("reviewer"));
        assert!(thread.sent_at.is_none());
        assert_eq!(
            store.of_review("judge-chat").map(|run| run.id),
            Some(run.id.clone())
        );
        assert!(store.of_review("t1").is_none());
        // Asking again for the same thread is the same thread, not a second
        // one.
        let again = store
            .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        assert_eq!(again.threads.len(), assigned.threads.len());
        // A different thread is refused by name: the reviewer's continuity is
        // the thread it already has.
        let refused = store
            .begin_review(&run.id, "another-judge", Some("reviewer".into()), now)
            .unwrap_err();
        assert!(refused.contains("already reviews in thread"), "{refused}");
        let sent = store.mark_thread_sent(&run.id, REVIEWER_ROLE, now).unwrap();
        assert!(sent.thread(REVIEWER_ROLE).unwrap().sent_at.is_some());
    }

    #[test]
    fn a_decision_role_may_not_adopt_the_work_chat_as_its_thread() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut template = development_template();
        template
            .contracts
            .iter_mut()
            .find(|contract| contract.stage == "triage")
            .unwrap()
            .decision_role = Some("implementer".into());
        let mut new = new_run("chat:t1", "t1");
        new.template = Some(template);
        let run = store.start(new, now).unwrap();
        // The work chat is not recorded as the decision role: it cannot judge
        // the work it did, so the reviewer thread is opened separately.
        assert!(run.thread("implementer").is_none());
        let refused = store
            .begin_review(&run.id, "t1", Some("implementer".into()), now)
            .unwrap_err();
        assert!(
            refused.contains("cannot judge it") && refused.contains("t1"),
            "{refused}"
        );
        let opened = store
            .begin_review(&run.id, "another-judge", Some("implementer".into()), now)
            .unwrap();
        assert_eq!(opened.stage, "triage");
        assert_eq!(
            opened.thread("implementer").map(|thread| thread.chat_id.as_str()),
            Some("another-judge")
        );
    }

    #[test]
    fn a_verdict_counts_only_from_the_runs_recorded_review_thread() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        store
            .begin_review(&run.id, "judge-chat", Some("reviewer".into()), now)
            .unwrap();
        // An agent's verdict from a chat that is not the recorded review thread
        // is refused by name, thread and subbot both.
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "read the report",
                &[],
                &[],
                "stranger",
                Some("stranger"),
                Some("reviewer"),
                now,
            )
            .unwrap_err();
        assert!(
            refused.contains("counts only from the run's `reviewer` thread"),
            "{refused}"
        );
        // The work chat is refused by name, not merely "not the reviewer".
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "looks good to me",
                &[],
                &[],
                "t1",
                Some("t1"),
                Some("implementer"),
                now,
            )
            .unwrap_err();
        assert!(refused.contains("cannot judge it"), "{refused}");
        // The recorded thread's verdict is accepted, and the row says which
        // thread and subbot wrote it (ADR 0046 §8).
        let accepted = store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                None,
                "read the report",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let verdict = accepted.verdicts.last().expect("recorded");
        assert_eq!(verdict.thread.as_deref(), Some("judge-chat"));
        assert_eq!(verdict.subbot.as_deref(), Some("reviewer"));
        // A verdict from the review thread that claims another subbot is
        // refused: identity is the row, not the claim.
        let run = step(&store, &run, "fix", Some("review-fix"), now);
        let run = step(&store, &run, "review", Some("fix-review"), now);
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "read the report",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("someone-else"),
                now,
            )
            .unwrap_err();
        assert!(refused.contains("`reviewer` subbot"), "{refused}");
        let _ = run;
    }

    /// Two independent children of the current stage, built as the RPC does.
    fn two_children() -> Vec<NewChildSlot> {
        ["verifier-a", "verifier-b"]
            .into_iter()
            .map(|label| NewChildSlot {
                label: label.into(),
                chat_id: format!("chat-{label}"),
                read_only: true,
                cwd: None,
                brief: format!("verify it, as {label}"),
            })
            .collect()
    }

    #[test]
    fn a_fanout_waits_for_every_child_on_an_all_join() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let started = store
            .begin_fanout(&run.id, two_children(), JoinRule::All, 0, now)
            .unwrap();
        let fanout = started.live_fanout().cloned().expect("open");
        assert_eq!(fanout.children.len(), 2);
        assert_eq!(fanout.children[0].slot, 1);
        assert!(!fanout.satisfied());
        // The stage does not move on an unjoined fan-out, and the refusal names
        // the children the join is waiting on.
        let refused = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("unjoined fan-out"), "{refused}");
        assert!(refused.contains("verifier-a"), "{refused}");
        assert!(refused.contains("verifier-b"), "{refused}");
        // One child is not the all-join yet.
        let one = store
            .record_child_outcome(
                &run.id,
                "verifier-a",
                ChildOutcome::Succeeded,
                Some("checked the diff"),
                Some("no findings"),
                None,
                &[],
                "chat-verifier-a",
                now,
            )
            .unwrap();
        assert!(!one.live_fanout().unwrap().satisfied());
        let refused = store.join_fanout(&run.id, "t1", now).unwrap_err();
        assert!(refused.contains("verifier-b"), "{refused}");
        // The second reports, and the join collects both.
        let two = store
            .record_child_outcome(
                &run.id,
                "verifier-b",
                ChildOutcome::Succeeded,
                Some("ran the suite"),
                Some("green"),
                None,
                &[],
                "chat-verifier-b",
                now,
            )
            .unwrap();
        let joined = store.join_fanout(&run.id, "t1", now).unwrap();
        let fanout = joined.fanouts.last().unwrap();
        assert!(fanout.joined_at.is_some());
        assert!(joined.live_fanout().is_none());
        assert!(two.live_fanout().is_some());
    }

    #[test]
    fn a_quorum_join_cancels_the_children_it_does_not_wait_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let started = store
            .begin_fanout(&run.id, two_children(), JoinRule::Quorum, 1, now)
            .unwrap();
        assert!(started.live_fanout().is_some());
        store
            .record_child_outcome(
                &run.id,
                "verifier-a",
                ChildOutcome::Succeeded,
                Some("done"),
                Some("findings"),
                None,
                &[],
                "chat-verifier-a",
                now,
            )
            .unwrap();
        let joined = store.join_fanout(&run.id, "t1", now).unwrap();
        let fanout = joined.fanouts.last().unwrap();
        assert!(fanout.joined_at.is_some());
        let cancelled = fanout
            .children
            .iter()
            .find(|child| child.label == "verifier-b")
            .unwrap();
        let cancelled = cancelled.outcome.as_ref().expect("cancelled by the join");
        assert_eq!(cancelled.outcome, ChildOutcome::Cancelled);
        assert!(
            cancelled.reason.contains("still running"),
            "{:?}",
            cancelled.reason
        );
    }

    #[test]
    fn a_child_reports_once_and_only_the_stages_that_declare_a_fanout_have_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        // `implement` fans out; `done` does not. A fan-out is at least two
        // children, labelled apart.
        let refused = store
            .begin_fanout(
                &run.id,
                two_children().into_iter().take(1).collect(),
                JoinRule::All,
                0,
                now,
            )
            .unwrap_err();
        assert!(refused.contains("at least two"), "{refused}");
        let mut same = two_children();
        same[1].label = "Verifier-A".into();
        let refused = store
            .begin_fanout(&run.id, same, JoinRule::All, 0, now)
            .unwrap_err();
        assert!(refused.contains("twice"), "{refused}");
        let started = store
            .begin_fanout(&run.id, two_children(), JoinRule::All, 0, now)
            .unwrap();
        // The store refuses a second fan-out in the same stage and visit; the
        // tool layer is what turns "already running" into the same children.
        let refused = store
            .begin_fanout(&run.id, two_children(), JoinRule::All, 0, now)
            .unwrap_err();
        assert!(refused.contains("already has a fan-out"), "{refused}");
        assert_eq!(started.live_fanout().unwrap().children.len(), 2);
        assert_eq!(
            store
                .child_of_chat("chat-verifier-a")
                .map(|(_, child)| child.label),
            Some("verifier-a".into())
        );
        store
            .record_child_outcome(
                &run.id,
                "verifier-a",
                ChildOutcome::Failed,
                Some("the sandbox refused the migration"),
                None,
                None,
                &[],
                "chat-verifier-a",
                now,
            )
            .unwrap();
        // One outcome per child is final: the child does not rewrite it.
        let refused = store
            .record_child_outcome(
                &run.id,
                "verifier-a",
                ChildOutcome::Succeeded,
                Some("actually fine"),
                None,
                None,
                &[],
                "chat-verifier-a",
                now,
            )
            .unwrap_err();
        assert!(refused.contains("already ended"), "{refused}");
        // A name the fan-out does not have is refused, not invented.
        let refused = store
            .record_child_outcome(
                &run.id,
                "verifier-c",
                ChildOutcome::Failed,
                Some("?"),
                None,
                None,
                &[],
                "t1",
                now,
            )
            .unwrap_err();
        assert!(refused.contains("no child"), "{refused}");
    }

    #[test]
    fn a_label_reused_by_a_later_round_resolves_to_that_rounds_child() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let mut first = two_children();
        first[0].label = "checker".into();
        first[1].label = "other".into();
        store
            .begin_fanout(&run.id, first.clone(), JoinRule::All, 0, now)
            .unwrap();
        // The round is given up on, and the stage moves to one that fans out
        // again with the same labels: a round of a loop is not a new vocabulary.
        store
            .abandon_fanout(&run.id, "the round stalled", "t1", now)
            .unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        store
            .begin_fanout(&run.id, first, JoinRule::All, 0, now)
            .unwrap();
        // The outcome belongs to this round's `checker`, not the abandoned one.
        let stored = store
            .record_child_outcome(
                &run.id,
                "checker",
                ChildOutcome::Cancelled,
                Some("its session died"),
                None,
                None,
                &[],
                "t1",
                now,
            )
            .unwrap();
        assert_eq!(stored.fanouts.len(), 2, "{stored:?}");
        let earlier = stored.fanouts[0].children[0]
            .outcome
            .as_ref()
            .expect("the abandonment already cancelled that round's children");
        assert!(
            earlier.reason.starts_with("the fan-out was abandoned"),
            "the earlier round keeps its own rows: {earlier:?}"
        );
        let this_round = stored.live_fanout().expect("the second fan-out is open");
        assert_eq!(
            this_round.children[0]
                .outcome
                .as_ref()
                .map(|outcome| outcome.outcome),
            Some(ChildOutcome::Cancelled)
        );
    }

    #[test]
    fn an_abandoned_fanout_stops_the_stage_and_keeps_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        store
            .begin_fanout(&run.id, two_children(), JoinRule::All, 0, now)
            .unwrap();
        // Giving up needs a reason, on the record.
        let refused = store.abandon_fanout(&run.id, "  ", "t1", now).unwrap_err();
        assert!(refused.contains("reason"), "{refused}");
        let abandoned = store
            .abandon_fanout(&run.id, "the verifiers hit a broken sandbox", "t1", now)
            .unwrap();
        let fanout = abandoned.fanouts.last().unwrap();
        assert_eq!(
            fanout.abandoned.as_deref(),
            Some("the verifiers hit a broken sandbox")
        );
        assert!(abandoned.live_fanout().is_none());
        // The stage may move now, but its deliverable is still owed.
        let refused = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("verdict"), "{refused}");
    }

    #[test]
    fn a_verdicts_scored_criteria_and_a_childs_findings_survive_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let (run_id, verdict_id);
        {
            let store = store(dir.path());
            let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
            let run = step(&store, &run, "review", Some("implement-review"), now);
            let scored = store
                .record_verdict(
                    &run.id,
                    Verdict::LoopBack,
                    None,
                    "one criterion fails and one is only partly met",
                    &[],
                    &[
                        WorkflowScore {
                            criterion: "tests pass".into(),
                            pass: Some(true),
                            score: None,
                            note: "the suite is green".into(),
                        },
                        WorkflowScore {
                            criterion: "the issue's list is covered".into(),
                            pass: Some(false),
                            score: Some(40),
                            note: "1 of 4 items".into(),
                        },
                    ],
                    "person",
                    None,
                    None,
                    now,
                )
                .unwrap();
            let verdict = scored.verdicts.last().unwrap();
            assert_eq!(verdict.scores.len(), 2);
            verdict_id = verdict.id.clone();
            run_id = run.id.clone();
        }
        // Reopened from disk: the rows are the ledger's, not this process's.
        let store = store(dir.path());
        let run = store.get(&run_id).expect("the run survives");
        let verdict = run
            .verdicts
            .iter()
            .find(|verdict| verdict.id == verdict_id)
            .expect("the verdict survives");
        assert_eq!(verdict.scores.len(), 2);
        assert_eq!(verdict.scores[0].criterion, "tests pass");
        assert_eq!(verdict.scores[0].pass, Some(true));
        assert_eq!(verdict.scores[0].score, None);
        assert_eq!(verdict.scores[0].note, "the suite is green");
        assert_eq!(verdict.scores[1].score, Some(40));
        assert_eq!(verdict.scores[1].pass, Some(false));
    }

    #[test]
    fn a_childs_status_and_findings_survive_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let run_id;
        {
            let store = store(dir.path());
            let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
            let run = step(&store, &run, "review", Some("implement-review"), now);
            store
                .begin_fanout(&run.id, two_children(), JoinRule::All, 0, now)
                .unwrap();
            store
                .record_child_outcome(
                    &run.id,
                    "verifier-a",
                    ChildOutcome::Succeeded,
                    Some("read the diff"),
                    Some("the diff, in full"),
                    Some(ChildStatus::Issues),
                    &[
                        "the guard is missing a test".into(),
                        "  ".into(),
                        "the error path is untested".into(),
                    ],
                    "chat-verifier-a",
                    now,
                )
                .unwrap();
            run_id = run.id.clone();
        }
        let store = store(dir.path());
        let run = store.get(&run_id).expect("the run survives");
        let outcome = run.fanouts[0].children[0]
            .outcome
            .as_ref()
            .expect("the outcome survives");
        assert_eq!(outcome.outcome, ChildOutcome::Succeeded);
        assert_eq!(outcome.status, Some(ChildStatus::Issues));
        assert_eq!(
            outcome.findings,
            vec![
                "the guard is missing a test".to_string(),
                "the error path is untested".to_string(),
            ],
            "empty findings are dropped, the real ones kept in order"
        );
    }

    #[test]
    fn a_score_row_without_a_result_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = start_routed(&store, new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "scored it",
                &[],
                &[WorkflowScore {
                    criterion: "tests pass".into(),
                    pass: None,
                    score: None,
                    note: "trust me".into(),
                }],
                "person",
                None,
                None,
                now,
            )
            .unwrap_err();
        assert!(refused.contains("tests pass"), "{refused}");
        assert!(
            refused.contains("pass") && refused.contains("score"),
            "{refused}"
        );
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "scored it",
                &[],
                &[WorkflowScore {
                    criterion: "tests pass".into(),
                    pass: None,
                    score: Some(120),
                    note: "above the scale".into(),
                }],
                "person",
                None,
                None,
                now,
            )
            .unwrap_err();
        assert!(refused.contains("0-100"), "{refused}");
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "scored it",
                &[],
                &[WorkflowScore {
                    criterion: "  ".into(),
                    pass: Some(true),
                    score: None,
                    note: String::new(),
                }],
                "person",
                None,
                None,
                now,
            )
            .unwrap_err();
        assert!(refused.contains("criterion"), "{refused}");
        assert!(
            store.get(&run.id).unwrap().verdicts.is_empty(),
            "nothing was recorded"
        );
    }

    /// The route a run takes (issue #419): a named path starts the run where it
    /// starts, freezes the name, and a stage it excludes is refused by name with
    /// nothing moved or counted.
    #[test]
    fn a_run_on_a_path_starts_where_it_starts_and_walks_only_its_stages() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut new = new_run("chat:t1", "t1");
        new.path = Some("Bug-Fix".into());
        let run = start_routed(&store, new, now).unwrap();
        assert_eq!(
            run.stage, "reproduce",
            "the path's entry, not the template's"
        );
        assert_eq!(run.path.as_deref(), Some("bug-fix"), "canonical spelling");
        let template = template_of(&run);
        // `next_stages` on the path offers only what the path contains.
        assert_eq!(
            template.next_stages_on(run.path.as_deref(), &run.stage),
            vec!["root-cause"]
        );
        assert!(
            !template
                .next_stages_on(run.path.as_deref(), &run.stage)
                .iter()
                .any(|stage| *stage == "measure" || *stage == "characterize"),
            "a `bug-fix` run is never offered another route's stage"
        );
        // Issue #1206: the path no longer hard-blocks a destination stage; the
        // working AI may choose a stage the path did not list dynamically, once
        // the stage's deliverables are in.
        let handed = hand_over(&store, &run, now);
        let moved = store.advance(&handed.id, "measure", None, None, now).unwrap();
        assert_eq!(moved.stage, "measure");
        assert_eq!(moved.path.as_deref(), Some("bug-fix"));
        // A path the template does not declare is refused at start, by name.
        let mut unknown = new_run("chat:t2", "t2");
        unknown.path = Some("hotfix".into());
        let refused = store.start(unknown, now).unwrap_err();
        assert!(refused.contains("hotfix"), "{refused}");
        assert!(
            refused.contains("bug-fix"),
            "the refusal lists the paths: {refused}"
        );
        assert!(store.of_task("chat:t2").is_none(), "no run was written");
        // A run that names no path walks every stage, as it always did.
        let feature = start_routed(&store, new_run("chat:t3", "t3"), now).unwrap();
        assert_eq!(feature.path, None);
        assert_eq!(feature.stage, "implement");
    }

    /// Issue #783: the four new paths move only through their path-qualified
    /// transitions and keep `check_move`, `next_stages` and `finishing_mode`
    /// on the run's route.
    #[test]
    fn the_new_paths_stay_path_aware_through_their_declared_transitions() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();

        // `prototype`: prototype → prototype-review → done, with no shipping
        // stage and no `publish-pr`.
        let mut new = new_run("chat:proto", "chat:proto");
        new.path = Some("prototype".into());
        let run = start_routed(&store, new, now).unwrap();
        let template = template_of(&run);
        assert_eq!(run.stage, "prototype");
        assert_eq!(
            template.next_stages_on(run.path.as_deref(), &run.stage),
            ["prototype-review"]
        );
        assert_eq!(
            template.finishing_mode("prototype-review", Some("prototype")),
            Some(MergeMode::Auto)
        );
        assert!(
            template
                .stages_of(Some("prototype"))
                .iter()
                .all(|stage| template
                    .publishes(stage)
                    .iter()
                    .all(|declared| declared.step != PublishStep::PullRequest)),
            "the prototype path never publishes a pull request"
        );
        let run = hand_over(&store, &run, now);
        let run = store
            .advance(
                &run.id,
                "prototype-review",
                Some("prototype-prototype-review"),
                None,
                now,
            )
            .unwrap();
        assert_eq!(run.stage, "prototype-review");
        let refused = store
            .advance(&run.id, "review", Some("prototype-review-done"), None, now)
            .unwrap_err();
        assert!(
            refused.contains("review") && refused.contains("prototype"),
            "{refused}"
        );
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "the experiment answers the question",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let done = store
            .advance(&run.id, "done", Some("prototype-review-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");

        // `spec`: the spec/review loop is capped and hands its approval to
        // `implement`.
        let mut new = new_run("chat:spec", "chat:spec");
        new.path = Some("spec".into());
        let run = start_routed(&store, new, now).unwrap();
        assert_eq!(run.stage, "spec");
        let template = template_of(&run);
        assert_eq!(template.loop_limit("spec-review-spec"), Some(2));
        let run = hand_over(&store, &run, now);
        let run = store
            .advance(&run.id, "spec-review", Some("spec-spec-review"), None, now)
            .unwrap();
        store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                None,
                "name the invariant",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let run = store
            .advance(&run.id, "spec", Some("spec-review-spec"), None, now)
            .unwrap();
        assert_eq!(run.stage, "spec");
        assert_eq!(run.loop_count("spec-review-spec"), 1);
        let run = hand_over(&store, &run, now);
        let run = store
            .advance(&run.id, "spec-review", Some("spec-spec-review"), None, now)
            .unwrap();
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "the plan is approved",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let run = store
            .advance(
                &run.id,
                "implement",
                Some("spec-review-implement"),
                None,
                now,
            )
            .unwrap();
        assert_eq!(run.stage, "implement");

        // `eval`: its judged review can conclude the run without implementation.
        let mut new = new_run("chat:eval", "chat:eval");
        new.path = Some("eval".into());
        let run = start_routed(&store, new, now).unwrap();
        assert_eq!(run.stage, "eval");
        let template = template_of(&run);
        assert_eq!(template.loop_limit("eval-review-eval"), Some(2));
        let run = hand_over(&store, &run, now);
        let run = store
            .advance(&run.id, "eval-review", Some("eval-eval-review"), None, now)
            .unwrap();
        assert_eq!(
            template.next_stages_on(run.path.as_deref(), &run.stage),
            ["implement", "done", "eval"]
        );
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                Some("conclude"),
                "the numbers miss the decision criteria",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let done = store
            .advance(&run.id, "done", Some("eval-review-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");
        assert_eq!(
            template.finishing_mode("eval-review", Some("eval")),
            Some(MergeMode::Auto)
        );

        // `visual-parity`: implement and fix leave through the path-qualified
        // parity exits, and the merge is the person's (`confirm`).
        let mut new = new_run("chat:visual", "chat:visual");
        new.path = Some("visual-parity".into());
        let run = start_routed(&store, new, now).unwrap();
        assert_eq!(run.stage, "implement");
        let template = template_of(&run);
        assert_eq!(
            template.next_stages_on(run.path.as_deref(), &run.stage),
            ["parity"]
        );
        assert_eq!(
            template.merge_mode_for(run.path.as_deref()),
            MergeMode::Confirm
        );
        assert_eq!(
            template.finishing_mode("merge-proposal", Some("visual-parity")),
            Some(MergeMode::Confirm)
        );
        let run = hand_over(&store, &run, now);
        let refused = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap_err();
        assert!(
            refused.contains("declared transition") && refused.contains("parity"),
            "{refused}"
        );
        let run = store
            .advance(&run.id, "parity", Some("implement-parity"), None, now)
            .unwrap();
        let run = hand_over(&store, &run, now);
        let run = store
            .advance(
                &run.id,
                "visual-review",
                Some("parity-visual-review"),
                None,
                now,
            )
            .unwrap();
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "the parity evidence matches the reference",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let run = store
            .advance(&run.id, "review", Some("visual-review-review"), None, now)
            .unwrap();
        store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                None,
                "one visual finding",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let run = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap();
        let run = hand_over(&store, &run, now);
        let refused = store
            .advance(&run.id, "review", Some("fix-review"), None, now)
            .unwrap_err();
        assert!(
            refused.contains("declared transition") && refused.contains("parity"),
            "fix returns to parity before review on this path: {refused}"
        );
        let run = store
            .advance(&run.id, "parity", Some("fix-parity"), None, now)
            .unwrap();
        assert_eq!(run.stage, "parity");
    }

    /// A named outcome routes a judged stage's verdict to its declared next
    /// stage (issue #419), including a terminal one; a word the stage does not
    /// declare is refused by name with nothing written.
    #[test]
    fn a_named_outcome_routes_the_judged_stage_and_an_undeclared_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut new = new_run("chat:t1", "t1");
        new.path = Some("bug-fix".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = walked(&store, &run, now);
        assert_eq!(run.stage, "root-cause");
        let run = hand_over(&store, &run, now);
        let run = reviewed_impl(&store, &run, now);
        assert_eq!(run.stage, "root-cause", "the review is what moves it");
        // The word the stage does not declare is refused, and nothing changes.
        let refused = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                Some("good-enough"),
                "it will do",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap_err();
        assert!(refused.contains("good-enough"), "{refused}");
        assert!(refused.contains("no-change"), "{refused}");
        assert!(
            store.get(&run.id).unwrap().verdicts.is_empty(),
            "nothing recorded"
        );
        // A declared `no-change` ends the run at `done`, through the route.
        let recorded = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                Some("no-change"),
                "nothing is broken; the report is the answer",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let verdict = recorded.verdicts.last().unwrap();
        assert_eq!(verdict.outcome.as_deref(), Some("no-change"));
        assert_eq!(verdict.word(), "no-change");
        let template = template_of(&recorded);
        let step = template
            .outcome_transition(&recorded.stage, "no-change")
            .expect("the route");
        assert_eq!(step.to, "done");
        let done = store
            .advance(&recorded.id, &step.to, step.edge.as_deref(), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");
        assert_eq!(done.loop_count("root-cause-done"), 1);
        assert!(
            done.history.iter().all(|step| step.to != "fix"),
            "a no-change run never enters `fix`: {:?}",
            done.history
        );
    }

    /// A verdict naming a stage's outcome takes only the step that name routes
    /// to (issue #419): a hand `advance` to some other stage is refused by name.
    #[test]
    fn a_named_outcome_only_moves_the_run_where_it_routes() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut new = new_run("chat:t1", "t1");
        new.path = Some("perf".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = walked(&store, &run, now);
        assert_eq!(run.stage, "change");
        let run = walked(&store, &run, now);
        assert_eq!(run.stage, "measure");
        let run = hand_over(&store, &run, now);
        let run = reviewed_impl(&store, &run, now);
        let judged = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                Some("budget-met"),
                "the baseline was already inside the budget",
                &[],
                &[],
                "judge-chat",
                Some("judge-chat"),
                Some("reviewer"),
                now,
            )
            .unwrap();
        let refused = store
            .advance(
                &judged.id,
                "merge-proposal",
                Some("measure-merge"),
                None,
                now,
            )
            .unwrap_err();
        assert!(refused.contains("budget-met"), "{refused}");
        assert!(refused.contains("done"), "{refused}");
        assert_eq!(store.get(&judged.id).unwrap().stage, "measure");
        let done = store
            .advance(&judged.id, "done", Some("measure-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done");
        assert!(done.history.iter().all(|step| step.to != "merge-proposal"));
    }

    /// Issue #653: a `path:` modifier is a branch in the same graph — the
    /// exact path wins, an unqualified edge is the fallback, and validation
    /// refuses a modifier that names an undeclared path, leaves a stage out, or
    /// duplicates a key.
    #[test]
    fn path_modifiers_select_their_path_and_are_validated() {
        let yaml = "\
title: Routes
entry: implement
terminal: done
stages: [implement, review, fix, done]
paths:
  - name: feature
    entry: implement
    stages: [implement, review, fix, done]
  - name: tiny
    entry: implement
    stages: [implement, review, done]
contracts:
  - stage: implement
    produces: [implementation-report]
  - stage: review
    judged: true
transitions:
  - { from: implement, on: deliverables, to: review }
  - { from: review, on: advance, to: fix }
  - { from: review, on: advance, to: done, path: tiny }
  - { from: fix, on: deliverables, to: done }
";
        let (template, _) = parse_template(yaml, "routes").expect("the paths template loads");
        let mut run = row_for_template(&template, "review");
        run.path = Some("tiny".into());
        run.verdicts.push(WorkflowVerdict {
            id: "v1".into(),
            stage: "review".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "done".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "reviewer".into(),
            thread: Some("reviewer".into()),
            subbot: None,
            at: run.created_at,
        });
        match select_transition(&template, &run, TransitionOn::Advance, None) {
            TransitionSelection::Take(chosen) => assert_eq!(chosen.step.to, "done"),
            other => panic!("expected the tiny edge, got {other:?}"),
        }
        run.path = Some("feature".into());
        match select_transition(&template, &run, TransitionOn::Advance, None) {
            TransitionSelection::Take(chosen) => assert_eq!(chosen.step.to, "fix"),
            other => panic!("expected the unqualified fallback, got {other:?}"),
        }
        // No path named walks only unqualified edges.
        run.path = None;
        match select_transition(&template, &run, TransitionOn::Advance, None) {
            TransitionSelection::Take(chosen) => assert_eq!(chosen.step.to, "fix"),
            other => panic!("expected the unqualified edge, got {other:?}"),
        }

        // A path modifier naming an undeclared path is refused by name.
        let mut broken = template.clone();
        broken.transitions[2].path = Some("hotfix".into());
        let refused = validate_template(&broken).expect_err("an undeclared path modifier");
        assert!(refused.contains("hotfix"), "{refused}");
        // A path modifier whose path does not contain both endpoints is refused.
        let mut broken = template.clone();
        broken.transitions[1].path = Some("tiny".into());
        let refused = validate_template(&broken).expect_err("a path missing the endpoint");
        assert!(
            refused.contains("tiny") && refused.contains("fix"),
            "{refused}"
        );
        // The same key twice with the same path is still a duplicate; a different
        // path makes it a distinct key.
        let mut broken = template.clone();
        let duplicate = broken.transitions[2].clone();
        broken.transitions.push(duplicate);
        let refused = validate_template(&broken).expect_err("duplicate path key");
        assert!(refused.contains("two `advance` transitions"), "{refused}");
        assert!(refused.contains("tiny"), "{refused}");
        let mut branched = template.clone();
        let mut feature_edge = branched.transitions[1].clone();
        feature_edge.path = Some("feature".into());
        branched.transitions.push(feature_edge);
        validate_template(&branched).expect("different path modifiers are distinct keys");
    }

    /// Every declared path is validated as a walk of its own: its entry must
    /// reach each named stage and each named stage must reach the terminal
    /// using only the transitions eligible on that path.
    #[test]
    fn every_declared_path_has_to_be_a_walkable_route() {
        let unreachable = "\
title: Broken path
entry: draft
terminal: done
stages: [draft, review, dead, done]
paths:
  - name: main
    entry: draft
    stages: [draft, review, dead, done]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
transitions:
  - { from: draft, on: deliverables, to: review }
  - { from: review, on: advance, to: done }
";
        let refused = parse_template(unreachable, "broken").expect_err("unreachable path stage");
        assert!(
            refused.contains("path `main`") && refused.contains("`dead`"),
            "{refused}"
        );
        let no_terminal = "\
title: Broken path
entry: draft
terminal: done
stages: [draft, review, done]
paths:
  - name: main
    entry: draft
    stages: [draft, review]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
transitions:
  - { from: draft, on: deliverables, to: review }
  - { from: review, on: advance, to: done }
";
        let refused =
            parse_template(no_terminal, "broken").expect_err("a path without its terminal");
        assert!(
            refused.contains("path `main`") && refused.contains("terminal stage `done`"),
            "{refused}"
        );
    }

    /// A manual advance is bound to the verdict's own trigger: an `advance`
    /// verdict cannot take the `loopBack` edge, and a `loopBack` cannot take
    /// the `advance` edge, even when both targets are declared from the stage.
    #[test]
    fn a_manual_advance_is_bound_to_the_verdict_word() {
        let template = development_template();
        let mut run = row_for_template(&template, "review");
        run.verdicts.push(WorkflowVerdict {
            id: "v-advance".into(),
            stage: "review".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "the change is complete".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "reviewer".into(),
            thread: Some("reviewer".into()),
            subbot: None,
            at: run.created_at,
        });
        let refused = WorkflowStore::check_move(&run, "fix", None).unwrap_err();
        assert!(
            refused.contains("routes that word to `merge-proposal`"),
            "{refused}"
        );
        assert!(WorkflowStore::check_move(&run, "merge-proposal", None).is_ok());

        run.verdicts.clear();
        run.verdicts.push(WorkflowVerdict {
            id: "v-loop".into(),
            stage: "review".into(),
            verdict: Verdict::LoopBack,
            outcome: None,
            reason: "one finding".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "reviewer".into(),
            thread: Some("reviewer".into()),
            subbot: None,
            at: run.created_at,
        });
        let refused = WorkflowStore::check_move(&run, "merge-proposal", None).unwrap_err();
        assert!(
            refused.contains("routes that word to `fix`"),
            "{refused}"
        );
        assert!(WorkflowStore::check_move(&run, "fix", None).is_ok());
    }

    /// The `refactoring` and `swarm-race` paths walk their own entry stages to
    /// `done` through their declared transitions, with the ordinary review and
    /// proposal gates at the end.
    #[test]
    fn refactoring_and_swarm_race_paths_reach_done() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        for (path, first, second, first_edge, second_edge) in [
            (
                "refactoring",
                "characterize",
                "restructure",
                "characterize-restructure",
                "restructure-review",
            ),
            (
                "swarm-race",
                "attempt",
                "synthesize",
                "attempt-synthesize",
                "synthesize-review",
            ),
        ] {
            let mut new = new_run(&format!("chat:{path}"), &format!("chat:{path}"));
            new.path = Some(path.into());
            let run = start_routed(&store, new, now).unwrap();
            assert_eq!(run.stage, first, "{path}");
            let run = step(&store, &run, second, Some(first_edge), now);
            let run = step(&store, &run, "review", Some(second_edge), now);
            let run = step(
                &store,
                &run,
                "merge-proposal",
                Some("review-merge"),
                now,
            );
            let run = step(&store, &run, "merge", Some("merge-proposal-merge"), now);
            assert_eq!(run.stage, "merge", "{path}");
            let run = record_merge(&store, &run, now);
            let done = store
                .advance(&run.id, "done", Some("merge-done"), None, now)
                .unwrap();
            assert_eq!(done.stage, "done", "{path}");
            assert!(template_of(&done).is_finished(&done.stage), "{path}");
        }
    }

    /// The remaining development paths — `prototype`, `spec`, `eval` and
    /// `visual-parity` — each walk to `done` through their declared stages, so
    /// every path in the shipped template has a verified full round.
    #[test]
    fn prototype_spec_eval_and_visual_paths_reach_done() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();

        // prototype → prototype-review → done.
        let mut new = new_run("chat:p", "chat:p");
        new.path = Some("prototype".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = step(
            &store,
            &run,
            "prototype-review",
            Some("prototype-prototype-review"),
            now,
        );
        let run = step(&store, &run, "done", Some("prototype-review-done"), now);
        assert_eq!(run.stage, "done", "prototype");

        // spec → spec-review → implement → review → merge-proposal → done.
        let mut new = new_run("chat:s", "chat:s");
        new.path = Some("spec".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = step(&store, &run, "spec-review", Some("spec-spec-review"), now);
        let run = step(
            &store,
            &run,
            "implement",
            Some("spec-review-implement"),
            now,
        );
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let run = step(
            &store,
            &run,
            "merge-proposal",
            Some("review-merge"),
            now,
        );
        let run = step(&store, &run, "merge", Some("merge-proposal-merge"), now);
        let run = record_merge(&store, &run, now);
        let run = store
            .advance(&run.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(run.stage, "done", "spec");

        // eval → eval-review → implement → review → merge-proposal → done.
        let mut new = new_run("chat:e", "chat:e");
        new.path = Some("eval".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = step(&store, &run, "eval-review", Some("eval-eval-review"), now);
        let run = step(
            &store,
            &run,
            "implement",
            Some("eval-review-implement"),
            now,
        );
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let run = step(
            &store,
            &run,
            "merge-proposal",
            Some("review-merge"),
            now,
        );
        let run = step(&store, &run, "merge", Some("merge-proposal-merge"), now);
        let run = record_merge(&store, &run, now);
        let run = store
            .advance(&run.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(run.stage, "done", "eval");

        // visual-parity → parity → visual-review → review → merge-proposal →
        // done, with the person's verdict on the confirm path.
        let mut new = new_run("chat:v", "chat:v");
        new.path = Some("visual-parity".into());
        let run = start_routed(&store, new, now).unwrap();
        let run = step(&store, &run, "parity", Some("implement-parity"), now);
        let run = step(
            &store,
            &run,
            "visual-review",
            Some("parity-visual-review"),
            now,
        );
        let run = step(
            &store,
            &run,
            "review",
            Some("visual-review-review"),
            now,
        );
        let run = step(
            &store,
            &run,
            "merge-proposal",
            Some("review-merge"),
            now,
        );
        let run = hand_over(&store, &run, now);
        let run = reviewed(&store, &run, now);
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                None,
                "the person approves the visual result",
                &[],
                &[],
                "person",
                None,
                None,
                now,
            )
            .unwrap();
        let run = store
            .advance(&run.id, "merge", Some("merge-proposal-merge"), None, now)
            .unwrap();
        let run = record_merge(&store, &run, now);
        let done = store
            .advance(&run.id, "done", Some("merge-done"), None, now)
            .unwrap();
        assert_eq!(done.stage, "done", "visual-parity");
    }

    /// Issue #653: a `when` condition is declarative data over ledger facts
    /// only, and selection refuses zero or multiple eligible edges rather than
    /// choosing declaration order.
    #[test]
    fn when_conditions_branch_on_ledger_facts() {
        let yaml = "\
title: Conditional
entry: draft
terminal: shipped
stages: [draft, review, shipped]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
loops:
  - edge: review-draft
    limit: 2
  - edge: review-shipped
transitions:
  - { from: draft, on: deliverables, to: review }
  - from: review
    on: loopBack
    to: draft
    edge: review-draft
    when:
      loop: { edge: review-draft, less_than: 2 }
  - from: review
    on: loopBack
    to: shipped
    edge: review-shipped
    when: loops.review-draft >= 2
";
        let (template, _) = parse_template(yaml, "conditional").expect("the when template loads");
        let mut run = row_for_template(&template, "review");
        run.loops.insert("review-draft".into(), 1);
        match select_transition(&template, &run, TransitionOn::LoopBack, None) {
            TransitionSelection::Take(chosen) => {
                assert_eq!(chosen.step.to, "draft");
                assert_eq!(chosen.exhausted_loop, None);
            }
            other => panic!("expected the conditional loop edge, got {other:?}"),
        }
        run.loops.insert("review-draft".into(), 2);
        match select_transition(&template, &run, TransitionOn::LoopBack, None) {
            TransitionSelection::Take(chosen) => assert_eq!(chosen.step.to, "shipped"),
            other => panic!("expected the second branch, got {other:?}"),
        }
        // Both branches true is ambiguous and refuses rather than picking one.
        let mut ambiguous = template.clone();
        ambiguous.transitions[2].when = Some(WorkflowWhen::Any(vec![
            WorkflowWhen::Loop {
                edge: "review-draft".into(),
                comparison: WhenComparison::Ge,
                count: 0,
            },
            WorkflowWhen::PathEquals("x".into()),
        ]));
        ambiguous.paths.push(WorkflowPath {
            name: "x".into(),
            entry: "draft".into(),
            stages: vec!["draft".into(), "review".into(), "shipped".into()],
            merge_mode: None,
            integration: None,
        });
        let mut ambiguous_run = run.clone();
        ambiguous_run.loops.insert("review-draft".into(), 1);
        match select_transition(&ambiguous, &ambiguous_run, TransitionOn::LoopBack, None) {
            TransitionSelection::Refused { reason, .. } => {
                assert!(reason.contains("more than one eligible"), "{reason}")
            }
            other => panic!("expected ambiguity refusal, got {other:?}"),
        }
        // Validation refuses a condition naming facts the template does not have.
        let mut broken = template.clone();
        broken.transitions[1].when = Some(WorkflowWhen::loop_count(
            "missing-edge",
            WhenComparison::Ge,
            2,
        ));
        let refused = validate_template(&broken).expect_err("an undeclared loop edge");
        assert!(refused.contains("missing-edge"), "{refused}");
        let mut broken = template.clone();
        broken.transitions[1].when = Some(WorkflowWhen::path("missing-path"));
        let refused = validate_template(&broken).expect_err("an undeclared path condition");
        assert!(refused.contains("missing-path"), "{refused}");
        let mut broken = template.clone();
        broken.transitions[1].when = Some(WorkflowWhen::artifact(None, "missing-artifact"));
        let refused = validate_template(&broken).expect_err("an undeclared artifact condition");
        assert!(refused.contains("missing-artifact"), "{refused}");
    }

    /// Issue #653: an exhausted loop with a declared `on_exhaust` fallback moves
    /// automatically along that declared edge; without one, or when the
    /// fallback cannot be taken, it remains a refusal for the person.
    #[test]
    fn an_exhausted_loop_takes_its_declared_fallback() {
        let yaml = "\
title: Exhaust
entry: draft
terminal: shipped
stages: [draft, review, fix, shipped]
contracts:
  - stage: draft
    produces: [draft-report]
  - stage: review
    judged: true
  - stage: fix
    produces: [fix-report]
loops:
  - edge: draft-review
  - edge: review-fix
    limit: 2
    on_exhaust: review-shipped
  - edge: fix-review
  - edge: review-shipped
transitions:
  - { from: draft, on: deliverables, to: review, edge: draft-review }
  - { from: review, on: loopBack, to: fix, edge: review-fix }
  - { from: review, on: advance, to: shipped, edge: review-shipped }
  - { from: fix, on: deliverables, to: review, edge: fix-review }
";
        let (template, _) = parse_template(yaml, "exhaust").expect("the exhausted template loads");
        let mut run = row_for_template(&template, "review");
        run.loops.insert("review-fix".into(), 1);
        match select_transition(&template, &run, TransitionOn::LoopBack, None) {
            TransitionSelection::Take(chosen) => {
                assert_eq!(chosen.step.to, "fix");
                assert_eq!(chosen.exhausted_loop, None);
            }
            other => panic!("expected the loop edge under its cap, got {other:?}"),
        }
        run.loops.insert("review-fix".into(), 2);
        match select_transition(&template, &run, TransitionOn::LoopBack, None) {
            TransitionSelection::Take(chosen) => {
                assert_eq!(chosen.step.to, "shipped");
                assert_eq!(chosen.step.edge.as_deref(), Some("review-shipped"));
                assert_eq!(chosen.exhausted_loop.as_deref(), Some("review-fix"));
                assert!(
                    chosen
                        .note
                        .as_deref()
                        .is_some_and(|note| note.contains("fallback")),
                    "{:?}",
                    chosen.note
                );
            }
            other => panic!("expected the declared fallback, got {other:?}"),
        }
        // Without an on_exhaust fallback the exhaustion still waits for the person.
        let mut capped = template.clone();
        capped.loops[1].on_exhaust = None;
        match select_transition(&capped, &run, TransitionOn::LoopBack, None) {
            TransitionSelection::Refused { reason, for_person } => {
                assert!(reason.contains("exhausted"), "{reason}");
                assert!(for_person, "an exhausted loop is the person's to decide");
            }
            other => panic!("expected an exhaustion refusal, got {other:?}"),
        }
        // The fallback may also be named by its destination stage.
        let by_stage = yaml.replace("on_exhaust: review-shipped", "on_exhaust: shipped");
        let (by_stage, _) = parse_template(&by_stage, "exhaust").expect("by-stage fallback loads");
        match select_transition(&by_stage, &run, TransitionOn::LoopBack, None) {
            TransitionSelection::Take(chosen) => assert_eq!(chosen.step.to, "shipped"),
            other => panic!("expected the by-stage fallback, got {other:?}"),
        }
        // Validation refuses an on_exhaust that is uncapped, unknown, on the
        // same counter, or leaves a different stage than the loop's origin.
        let mut broken = template.clone();
        broken.loops[1].limit = None;
        let refused = validate_template(&broken).expect_err("an uncapped on_exhaust");
        assert!(
            refused.contains("on_exhaust") && refused.contains("limit"),
            "{refused}"
        );
        let mut broken = template.clone();
        broken.loops[1].on_exhaust = Some(WorkflowLoopExhaust {
            edge: "nope".into(),
        });
        let refused = validate_template(&broken).expect_err("an unknown on_exhaust edge");
        assert!(refused.contains("nope"), "{refused}");
        let mut broken = template.clone();
        broken.loops[1].on_exhaust = Some(WorkflowLoopExhaust {
            edge: "review-fix".into(),
        });
        let refused = validate_template(&broken).expect_err("a same-counter on_exhaust");
        assert!(refused.contains("same counter"), "{refused}");
        let mut broken = template.clone();
        broken.loops[1].on_exhaust = Some(WorkflowLoopExhaust {
            edge: "fix-review".into(),
        });
        let refused = validate_template(&broken).expect_err("a fallback from another stage");
        assert!(refused.contains("same stage"), "{refused}");
    }

    /// Issue #653: a template that declares transitions is validated as a graph
    /// at load — all stages reachable from an entry, all stages able to reach the
    /// terminal stage — while an edge-less template remains the compatibility
    /// path the bot walks.
    #[test]
    fn declared_transitions_have_to_form_a_reachable_graph() {
        let unreachable = "\
title: Unreachable
entry: draft
terminal: shipped
stages: [draft, orphan, shipped]
transitions:
  - { from: draft, on: deliverables, to: shipped }
";
        let refused = parse_template(unreachable, "unreachable").expect_err("an orphan stage");
        assert!(refused.contains("orphan"), "{refused}");
        assert!(refused.contains("reachable"), "{refused}");

        let dead_end = "\
title: Dead End
entry: draft
terminal: shipped
stages: [draft, dead, shipped]
transitions:
  - { from: draft, on: deliverables, to: shipped }
  - { from: draft, on: advance, to: dead }
";
        let refused = parse_template(dead_end, "dead-end").expect_err("a stage with no exit");
        assert!(refused.contains("dead"), "{refused}");
        assert!(refused.contains("terminal"), "{refused}");

        // A template with no declared transitions is still offered: the bot
        // walks it, so there is no graph to check.
        let bot_walked = "\
title: Bot Walked
entry: draft
terminal: shipped
stages: [draft, shipped]
";
        parse_template(bot_walked, "bot-walked").expect("edge-less templates keep loading");
    }
}
