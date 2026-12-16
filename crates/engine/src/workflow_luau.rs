//! Workflow templates written as Luau data, with pure guard routing (ADR 0089).
//!
//! A template is one `.luau` chunk returning a plain data table plus a
//! top-level `guards` table of functions. The chunk is executed in the small
//! sandbox below (safe stdlib only, no IO/OS/require/print, memory and time
//! caps), converted strictly into the canonical [`WorkflowTemplate`], and
//! validated with the §9 checks. Guards are never interpreted by the engine:
//! each is looked up by id in the returned table and called with a plain facts
//! table built only from durable ledger facts.
//!
//! Every evaluation uses a fresh `Lua`: a guard cannot observe another guard's
//! locals or a previous call's mutations, and the table a file returns is a
//! function of its own source text alone.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::c_void;
use std::time::{Duration, Instant};

use mlua::chunk::ChunkMode;
use mlua::{Lua, LuaOptions, StdLib, Table, Value, VmState};
use zeron_proto::workflow::{
    ChildOutcome, JoinDeclaration, JoinRule, PublishAvailability, PublishDeclaration, PublishStep,
    StageContract, TransitionOn, WorkflowLoop, WorkflowLoopExhaust, WorkflowPath, WorkflowRun,
    WorkflowTemplate, WorkflowTransition, WorkflowVerdict,
};

/// The largest template source accepted (ADR 0089 §8).
pub const MAX_SOURCE_BYTES: usize = 128 * 1024;
/// The deepest converted table nesting accepted.
pub const MAX_TABLE_DEPTH: usize = 8;
/// The most stages a template may declare.
pub const MAX_STAGES: usize = 256;
/// The most edges a template may declare.
pub const MAX_EDGES: usize = 1024;
/// The most guards a template may declare.
pub const MAX_GUARDS: usize = 256;
/// The longest string any template field may hold.
pub const MAX_STRING_BYTES: usize = 1024;
/// The longest edge label (`§9.3`).
pub const MAX_LABEL_CHARS: usize = 80;
/// The Lua heap cap for one fresh evaluation.
pub const MAX_MEMORY_BYTES: usize = 8 * 1024 * 1024;
/// Wall-clock budget for loading one template (executing its top level).
pub const LOAD_BUDGET: Duration = Duration::from_millis(100);
/// Wall-clock budget for one guard call.
pub const GUARD_BUDGET: Duration = Duration::from_millis(10);

/// The safe standard libraries a template sees; everything else (io, os,
/// coroutine, debug, require, load, print) is absent.
fn stdlib() -> StdLib {
    StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::BIT
}

/// Guard bindings held beside a loaded template (ADR 0089 §10 step 1, §11):
/// the source hash the functions were loaded from and the guard ids they bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardBindings {
    pub source_hash: String,
    pub guards: BTreeSet<String>,
}

/// A Luau template after strict conversion and validation.
#[derive(Debug, Clone)]
pub struct LoadedTemplate {
    pub template: WorkflowTemplate,
    pub source: String,
    pub bindings: GuardBindings,
    /// The sibling procedure file named by `skill`, when the template names one.
    pub skill: Option<String>,
}

/// SHA-256 of a template's exact source text, lowercase hex.
pub fn source_hash(source: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(source.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Facts about the stage under evaluation (ADR 0089 §2): the exact v1 surface,
/// durable ledger facts copied for the guard and nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub stage: String,
    /// `""` when the run named no path.
    pub path: String,
    /// Visits to `stage` so far; the entry step is visit 1.
    pub visit: u32,
    pub judged: bool,
    pub terminal: bool,
    /// `"deliverables"` or `"verdict"`.
    pub event: String,
    pub verdict: Option<VerdictFacts>,
    pub deliverables: DeliverablesFacts,
    /// Every declared counter, even at zero.
    pub loops: BTreeMap<String, LoopFacts>,
    /// Present iff the current visit fanned out.
    pub fanout: Option<FanoutFacts>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictFacts {
    /// `"advance"`, `"loopBack"` or `"escalate"`.
    pub verdict: String,
    /// The named outcome, or `""`.
    pub outcome: String,
    /// Outcome if named, else verdict.
    pub word: String,
    /// `"reviewer"` or `"person"`.
    pub judge_kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliverablesFacts {
    pub complete: bool,
    /// Deliverable names produced in the current visit.
    pub produced: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopFacts {
    pub count: u32,
    pub limit: Option<u32>,
    pub exhausted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FanoutFacts {
    /// `"all"`, `"any"` or `"quorum"`.
    pub join: String,
    pub quorum: u32,
    pub total: u32,
    pub succeeded: u32,
    pub failed: u32,
    pub cancelled: u32,
    pub running: u32,
    pub satisfied: bool,
    pub joined: bool,
    pub abandoned: bool,
    pub succeeded_labels: Vec<String>,
}

/// Which event made the stage exitable.
#[derive(Debug, Clone, Copy)]
pub enum FactsEvent<'a> {
    Deliverables,
    Verdict(&'a WorkflowVerdict),
}

impl Facts {
    /// Build the snapshot from a run's durable rows (ADR 0089 §2).
    pub fn from_run(run: &WorkflowRun, template: &WorkflowTemplate, event: FactsEvent<'_>) -> Self {
        let stage = template
            .stage_name(&run.stage)
            .unwrap_or(run.stage.as_str())
            .to_string();
        let visit = run.visit_of(&stage);
        let judged = template.is_judged(&stage);
        let terminal = template.is_finished(&stage);
        let path = run.path.clone().unwrap_or_default();
        let (event_kind, verdict) = match event {
            FactsEvent::Deliverables => ("deliverables".to_string(), None),
            FactsEvent::Verdict(verdict) => (
                "verdict".to_string(),
                Some(VerdictFacts {
                    verdict: verdict.verdict.as_str().to_string(),
                    outcome: verdict.outcome.clone().unwrap_or_default(),
                    word: verdict.word().to_string(),
                    judge_kind: if verdict.is_person() {
                        "person".to_string()
                    } else {
                        "reviewer".to_string()
                    },
                }),
            ),
        };
        let produced: BTreeSet<String> = run
            .artifacts
            .iter()
            .filter(|artifact| {
                artifact.stage.eq_ignore_ascii_case(&stage) && artifact.visit == visit
            })
            .map(|artifact| artifact.name.clone())
            .collect();
        let complete = template
            .produces(&stage)
            .iter()
            .all(|name| produced.contains(name));
        let loops = template
            .loops
            .iter()
            .map(|looped| {
                let count = run.loop_count(&looped.edge);
                (
                    looped.edge.clone(),
                    LoopFacts {
                        count,
                        limit: looped.limit,
                        exhausted: looped.limit.is_some_and(|limit| count >= limit),
                    },
                )
            })
            .collect();
        let fanout = run
            .fanouts
            .iter()
            .rev()
            .find(|fanout| fanout.visit == visit && fanout.stage.eq_ignore_ascii_case(&stage))
            .map(|fanout| {
                let succeeded_labels: Vec<String> = fanout
                    .children
                    .iter()
                    .filter(|child| child.succeeded())
                    .map(|child| child.label.clone())
                    .collect();
                let failed = fanout
                    .children
                    .iter()
                    .filter(|child| {
                        child
                            .outcome
                            .as_ref()
                            .is_some_and(|outcome| outcome.outcome == ChildOutcome::Failed)
                    })
                    .count() as u32;
                let cancelled = fanout
                    .children
                    .iter()
                    .filter(|child| {
                        child
                            .outcome
                            .as_ref()
                            .is_some_and(|outcome| outcome.outcome == ChildOutcome::Cancelled)
                    })
                    .count() as u32;
                FanoutFacts {
                    join: fanout.join.as_str().to_string(),
                    quorum: fanout.quorum,
                    total: fanout.children.len() as u32,
                    succeeded: fanout.succeeded() as u32,
                    failed,
                    cancelled,
                    running: fanout.running().len() as u32,
                    satisfied: fanout.satisfied(),
                    joined: fanout.joined_at.is_some(),
                    abandoned: fanout.abandoned.is_some(),
                    succeeded_labels,
                }
            });
        Self {
            stage,
            path,
            visit,
            judged,
            terminal,
            event: event_kind,
            verdict,
            deliverables: DeliverablesFacts { complete, produced },
            loops,
            fanout,
        }
    }

    /// The synthetic facts §9.4 smoke-calls a guard with: for the edge's
    /// `from` stage, verdict present iff that stage is judged, with
    /// `verdict = "advance"`.
    pub fn smoke(template: &WorkflowTemplate, stage: &str) -> Self {
        let canonical = template.stage_name(stage).unwrap_or(stage).to_string();
        let judged = template.is_judged(&canonical);
        let produced: BTreeSet<String> = template.produces(&canonical).iter().cloned().collect();
        let mut facts = Self {
            stage: canonical.clone(),
            path: String::new(),
            visit: 1,
            judged,
            terminal: template.is_finished(&canonical),
            event: if judged { "verdict" } else { "deliverables" }.to_string(),
            verdict: judged.then(|| VerdictFacts {
                verdict: "advance".to_string(),
                outcome: String::new(),
                word: "advance".to_string(),
                judge_kind: "reviewer".to_string(),
            }),
            deliverables: DeliverablesFacts {
                complete: true,
                produced,
            },
            loops: template
                .loops
                .iter()
                .map(|looped| {
                    (
                        looped.edge.clone(),
                        LoopFacts {
                            count: 0,
                            limit: looped.limit,
                            exhausted: false,
                        },
                    )
                })
                .collect(),
            fanout: None,
        };
        if template.is_finished(&canonical) {
            facts.deliverables.complete = true;
        }
        facts
    }

    /// Render the snapshot as a plain Luau table (no metatables) for one call.
    fn to_lua(&self, lua: &Lua) -> mlua::Result<Table> {
        let root = lua.create_table()?;
        root.set("stage", self.stage.as_str())?;
        root.set("path", self.path.as_str())?;
        root.set("visit", self.visit)?;
        root.set("judged", self.judged)?;
        root.set("terminal", self.terminal)?;
        let event = lua.create_table()?;
        event.set("kind", self.event.as_str())?;
        root.set("event", event)?;
        if let Some(verdict) = &self.verdict {
            let table = lua.create_table()?;
            table.set("verdict", verdict.verdict.as_str())?;
            table.set("outcome", verdict.outcome.as_str())?;
            table.set("word", verdict.word.as_str())?;
            table.set("judgeKind", verdict.judge_kind.as_str())?;
            root.set("verdict", table)?;
        }
        let deliverables = lua.create_table()?;
        deliverables.set("complete", self.deliverables.complete)?;
        let produced = lua.create_table()?;
        for name in &self.deliverables.produced {
            produced.set(name.as_str(), true)?;
        }
        deliverables.set("produced", produced)?;
        root.set("deliverables", deliverables)?;
        let loops = lua.create_table()?;
        for (name, facts) in &self.loops {
            let table = lua.create_table()?;
            table.set("count", facts.count)?;
            if let Some(limit) = facts.limit {
                table.set("limit", limit)?;
            }
            table.set("exhausted", facts.exhausted)?;
            loops.set(name.as_str(), table)?;
        }
        root.set("loops", loops)?;
        if let Some(fanout) = &self.fanout {
            let table = lua.create_table()?;
            table.set("join", fanout.join.as_str())?;
            table.set("quorum", fanout.quorum)?;
            table.set("total", fanout.total)?;
            table.set("succeeded", fanout.succeeded)?;
            table.set("failed", fanout.failed)?;
            table.set("cancelled", fanout.cancelled)?;
            table.set("running", fanout.running)?;
            table.set("satisfied", fanout.satisfied)?;
            table.set("joined", fanout.joined)?;
            table.set("abandoned", fanout.abandoned)?;
            let labels = lua.create_table()?;
            for (index, label) in fanout.succeeded_labels.iter().enumerate() {
                labels.set(index + 1, label.as_str())?;
            }
            table.set("succeededLabels", labels)?;
            root.set("fanout", table)?;
        }
        Ok(root)
    }
}

/// The outcome of selecting an edge out of a stage for one facts snapshot.
#[derive(Debug, Clone)]
pub enum GuardDecision {
    /// Exactly one eligible edge: take it.
    Take {
        edge: WorkflowTransition,
        /// The counter that was exhausted when `onExhaust` chose a fallback.
        exhausted_loop: Option<String>,
        /// The step note recording an exhaustion fallback, when one was taken.
        note: Option<String>,
    },
    /// No move: zero/multiple eligible edges, a guard failure, or an exhausted
    /// loop with no takeable fallback. The reason is the attention text.
    Wait { reason: String, for_person: bool },
}

/// Parse, strictly convert and load-validate one Luau template (ADR 0089 §1,
/// §8, §9). `id` is the file stem the engine names the template by.
pub fn load_template(source: &str, id: &str) -> Result<LoadedTemplate, String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "`{id}` is {} bytes, over the {MAX_SOURCE_BYTES}-byte template source limit",
            source.len()
        ));
    }
    let lua = fresh_lua(LOAD_BUDGET).map_err(|error| format!("`{id}`: {error}"))?;
    let value: Value = execute_chunk(&lua, source, id)?;
    if !matches!(value, Value::Table(_)) {
        return Err(format!(
            "`{id}`: the chunk must return one table, not {}",
            value.type_name()
        ));
    }
    let raw = convert_value(&value, "template", 1, &mut HashSet::new(), id)?;
    let (template, guards, skill) = convert_template(raw, id)?;
    let hash = source_hash(source);
    let bindings = GuardBindings {
        source_hash: hash,
        guards,
    };
    validate_template(&template, &bindings, source)?;
    Ok(LoadedTemplate {
        template,
        source: source.to_string(),
        bindings,
        skill,
    })
}

/// Evaluate one guard against a facts snapshot using a fresh Lua instance.
pub fn evaluate_guard(
    source: &str,
    template_id: &str,
    guard_id: &str,
    facts: &Facts,
) -> Result<bool, String> {
    let lua = fresh_lua(GUARD_BUDGET).map_err(|error| format!("{template_id}: {error}"))?;
    let value = execute_chunk(&lua, source, template_id)?;
    let table = match value {
        Value::Table(table) => table,
        other => {
            return Err(format!(
                "{template_id}: the template must return a table, not {}",
                other.type_name()
            ));
        }
    };
    let guards: Table = table
        .get("guards")
        .map_err(|error| format!("{template_id}: {error}"))?;
    let guard: mlua::Function = guards.get(guard_id).map_err(|_| {
        format!("{template_id}: guard `{guard_id}` is not a function in the `guards` table")
    })?;
    let defined_line = guard.info().line_defined;
    let args = facts
        .to_lua(&lua)
        .map_err(|error| format!("{template_id}: {error}"))?;
    let result: Value = guard
        .call(args)
        .map_err(|error| lua_error(&error, template_id))?;
    match result {
        Value::Boolean(value) => Ok(value),
        other => Err(match defined_line {
            Some(line) => format!(
                "{template_id}:{line}: guard `{guard_id}` returned {}, not a boolean",
                other.type_name()
            ),
            None => format!(
                "{template_id}: guard `{guard_id}` returned {}, not a boolean",
                other.type_name()
            ),
        }),
    }
}

/// Select the edge out of `facts.stage` for one snapshot (ADR 0089 §3, §4, §5).
pub fn select_edge(template: &WorkflowTemplate, source: &str, facts: &Facts) -> GuardDecision {
    let template_id = template.id.as_str();
    if let Some(verdict) = &facts.verdict
        && verdict.verdict.eq_ignore_ascii_case("escalate")
    {
        return GuardDecision::Wait {
            reason: format!(
                "stage `{}` escalated: the person decides, and no guard routes an escalate",
                facts.stage
            ),
            for_person: true,
        };
    }
    let path = (!facts.path.trim().is_empty()).then_some(facts.path.trim());
    let stage_edges: Vec<&WorkflowTransition> = template
        .transitions
        .iter()
        .filter(|edge| {
            edge.on == TransitionOn::Guard
                && edge.from.eq_ignore_ascii_case(facts.stage.trim())
                && template.path_includes(path, &edge.to)
        })
        .collect();
    let candidates: Vec<&WorkflowTransition> = if let Some(named) = path {
        let on_path: Vec<&WorkflowTransition> = stage_edges
            .iter()
            .copied()
            .filter(|edge| edge.path.as_deref() == Some(named))
            .collect();
        if on_path.is_empty() {
            stage_edges
                .iter()
                .copied()
                .filter(|edge| edge.path.is_none())
                .collect()
        } else {
            on_path
        }
    } else {
        stage_edges
            .iter()
            .copied()
            .filter(|edge| edge.path.is_none())
            .collect()
    };
    let described = |edges: &[&WorkflowTransition]| -> String {
        if edges.is_empty() {
            return "(no candidate edges)".to_string();
        }
        edges
            .iter()
            .map(|edge| {
                format!(
                    "`{}` (\"{}\")",
                    edge.edge.as_deref().unwrap_or("?"),
                    edge.label.as_deref().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut eligible: Vec<&WorkflowTransition> = Vec::new();
    for edge in &candidates {
        let guard_id = edge.guard.as_deref().unwrap_or("");
        match evaluate_guard(source, template_id, guard_id, facts) {
            Ok(true) => eligible.push(edge),
            Ok(false) => {}
            Err(error) => {
                return GuardDecision::Wait {
                    reason: format!(
                        "guard `{guard_id}` on edge `{}` (\"{}\") failed: {error}",
                        edge.edge.as_deref().unwrap_or("?"),
                        edge.label.as_deref().unwrap_or("")
                    ),
                    for_person: false,
                };
            }
        }
    }
    match eligible.as_slice() {
        [] => GuardDecision::Wait {
            reason: format!(
                "stage `{}` has no eligible edge on {} (path `{}`): candidates {}",
                facts.stage,
                facts.event,
                facts.path,
                described(&candidates)
            ),
            for_person: false,
        },
        [only] => take_or_exhaust(template, source, facts, only, path),
        many => GuardDecision::Wait {
            reason: format!(
                "stage `{}` has more than one eligible edge on {} (path `{}`): {}",
                facts.stage,
                facts.event,
                facts.path,
                described(many)
            ),
            for_person: false,
        },
    }
}

fn take_or_exhaust(
    template: &WorkflowTemplate,
    source: &str,
    facts: &Facts,
    edge: &WorkflowTransition,
    path: Option<&str>,
) -> GuardDecision {
    let Some(counter) = edge.loop_name.as_deref() else {
        return GuardDecision::Take {
            edge: edge.clone(),
            exhausted_loop: None,
            note: None,
        };
    };
    let exhausted = facts
        .loops
        .get(counter)
        .is_some_and(|looped| looped.exhausted);
    if !exhausted {
        return GuardDecision::Take {
            edge: edge.clone(),
            exhausted_loop: None,
            note: None,
        };
    }
    let looped = template
        .loops
        .iter()
        .find(|looped| looped.edge.eq_ignore_ascii_case(counter));
    let limit = looped.and_then(|looped| looped.limit).unwrap_or(0);
    let Some(fallback_id) = looped
        .and_then(|looped| looped.on_exhaust.as_ref())
        .map(|exhaust| exhaust.edge.as_str())
    else {
        return GuardDecision::Wait {
            reason: format!(
                "`{counter}` is exhausted ({} of {limit} crossings) and declares no `onExhaust` \
                 edge: refusing the move on edge `{}` (\"{}\") for the person to decide",
                facts.loops.get(counter).map_or(0, |facts| facts.count),
                edge.edge.as_deref().unwrap_or("?"),
                edge.label.as_deref().unwrap_or("")
            ),
            for_person: true,
        };
    };
    let fallback = template.transitions.iter().find(|candidate| {
        candidate.on == TransitionOn::Guard
            && candidate
                .edge
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(fallback_id))
    });
    let Some(fallback) = fallback else {
        return GuardDecision::Wait {
            reason: format!(
                "`{counter}` is exhausted ({} of {limit} crossings) and its `onExhaust` edge \
                 `{fallback_id}` is not declared out of `{}`",
                facts.loops.get(counter).map_or(0, |facts| facts.count),
                facts.stage
            ),
            for_person: true,
        };
    };
    let path_ok = fallback
        .path
        .as_deref()
        .is_none_or(|_| path.is_some_and(|named| fallback.path.as_deref() == Some(named)));
    let stage_ok = fallback.from.eq_ignore_ascii_case(&facts.stage)
        && template.path_includes(path, &fallback.to);
    let fallback_counter_ok = fallback.loop_name.as_deref().is_none_or(|other| {
        !facts
            .loops
            .get(other)
            .is_some_and(|looped| looped.exhausted)
    });
    let guard_id = fallback.guard.as_deref().unwrap_or("");
    if !path_ok || !stage_ok || !fallback_counter_ok {
        return GuardDecision::Wait {
            reason: format!(
                "`{counter}` is exhausted ({} of {limit} crossings): its `onExhaust` edge \
                 `{fallback_id}` cannot be taken (path or stage not eligible, or its own counter \
                 is exhausted); the edge `{}` (\"{}\") stays untaken",
                facts.loops.get(counter).map_or(0, |facts| facts.count),
                edge.edge.as_deref().unwrap_or("?"),
                edge.label.as_deref().unwrap_or("")
            ),
            for_person: true,
        };
    }
    match evaluate_guard(source, &template.id, guard_id, facts) {
        Ok(true) => GuardDecision::Take {
            note: Some(format!(
                "`{counter}` was exhausted at its limit of {limit}: took fallback \
                 `{fallback_id}` instead of `{}`",
                edge.edge.as_deref().unwrap_or("?")
            )),
            exhausted_loop: Some(counter.to_string()),
            edge: fallback.clone(),
        },
        Ok(false) => GuardDecision::Wait {
            reason: format!(
                "`{counter}` is exhausted ({} of {limit} crossings): its `onExhaust` edge \
                 `{fallback_id}` (\"{}\") is not eligible under the same facts, and the edge \
                 `{}` (\"{}\") is not taken either — neither route is open, so the person \
                 decides",
                facts.loops.get(counter).map_or(0, |facts| facts.count),
                fallback.label.as_deref().unwrap_or(""),
                edge.edge.as_deref().unwrap_or("?"),
                edge.label.as_deref().unwrap_or("")
            ),
            for_person: true,
        },
        Err(error) => GuardDecision::Wait {
            reason: format!(
                "`{counter}` is exhausted and its `onExhaust` edge `{fallback_id}` (\"{}\") \
                 failed: {error}; the edge `{}` (\"{}\") is not taken either — the person decides",
                fallback.label.as_deref().unwrap_or(""),
                edge.edge.as_deref().unwrap_or("?"),
                edge.label.as_deref().unwrap_or("")
            ),
            for_person: true,
        },
    }
}

/// Whether a template carries guard-routed edges (ADR 0089 §6).
pub fn is_guard_template(template: &WorkflowTemplate) -> bool {
    template
        .transitions
        .iter()
        .any(|transition| transition.on == TransitionOn::Guard)
}

/// Verify a frozen source against its recorded hash, returning the source when
/// it matches (ADR 0089 §11). A missing or mismatched hash is a refusal, never
/// a silent rebind.
pub fn frozen_source<'a>(
    template_source: Option<&'a str>,
    recorded_hash: Option<&str>,
    template_id: &str,
) -> Result<&'a str, String> {
    let Some(source) = template_source else {
        return Err(format!(
            "workflow `{template_id}` is a guard template but this run froze no template source: \
             its guards cannot be rebound"
        ));
    };
    let actual = source_hash(source);
    match recorded_hash {
        Some(recorded) if recorded.eq_ignore_ascii_case(&actual) => Ok(source),
        Some(recorded) => Err(format!(
            "workflow `{template_id}` template source hash mismatch: frozen hash is `{recorded}`, \
             the frozen source hashes to `{actual}` — the ledger row was edited, so no guard is \
             rebound from it"
        )),
        None => Err(format!(
            "workflow `{template_id}` is a guard template but this run froze no template source \
             hash: refusing to rebind guards from an unverified source"
        )),
    }
}

// ── Sandbox ────────────────────────────────────────────────────────────────

fn fresh_lua(budget: Duration) -> Result<Lua, mlua::Error> {
    let lua = Lua::new_with(stdlib(), LuaOptions::default())?;
    lua.set_memory_limit(MAX_MEMORY_BYTES)?;
    let ticks = Cell::new(0u32);
    let deadline = Cell::new(Some(Instant::now() + budget));
    lua.set_interrupt(move |_| {
        let tick = ticks.get().wrapping_add(1);
        ticks.set(tick);
        if tick.is_multiple_of(256)
            && let Some(until) = deadline.get()
            && Instant::now() > until
        {
            return Err(mlua::Error::RuntimeError(
                "the template ran past its time budget".into(),
            ));
        }
        Ok(VmState::Continue)
    });
    let globals = lua.globals();
    for name in [
        "load",
        "loadstring",
        "dofile",
        "loadfile",
        "require",
        "getfenv",
        "setfenv",
        "print",
        "warn",
    ] {
        globals.raw_set(name, Value::Nil)?;
    }
    if let Ok(math) = globals.get::<Table>("math") {
        let _ = math.raw_set("random", Value::Nil);
        let _ = math.raw_set("randomseed", Value::Nil);
    }
    lua.sandbox(true)?;
    Ok(lua)
}

fn execute_chunk(lua: &Lua, source: &str, template_id: &str) -> Result<Value, String> {
    lua.load(source)
        .set_name(format!("={template_id}"))
        .set_mode(ChunkMode::Text)
        .call(())
        .map_err(|error| lua_error(&error, template_id))
}

fn lua_error(error: &mlua::Error, template_id: &str) -> String {
    let message = match error {
        mlua::Error::CallbackError { cause, .. } => return lua_error(cause, template_id),
        mlua::Error::MemoryError(_) => {
            "not enough memory (the template exceeded its 8 MiB cap)".into()
        }
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::RuntimeError(message) => message.clone(),
        other => other.to_string(),
    };
    let message = match message.split_once("\nstack traceback:") {
        Some((head, _)) => head,
        None => message.as_str(),
    };
    let message = message.trim();
    if message.starts_with(&format!("{template_id}:")) {
        message.to_string()
    } else if let Some((location, rest)) = message.rsplit_once(": ") {
        // mlua may render a chunk location as `[string "=id"]:line: message`;
        // normalize it to `<template-id>:<line>: message` (ADR 0089 §9).
        if let Some(line) = source_line(location) {
            format!("{template_id}:{line}: {rest}")
        } else {
            format!("{template_id}: {message}")
        }
    } else {
        format!("{template_id}: {message}")
    }
}

fn source_line(location: &str) -> Option<String> {
    let trimmed = location.trim();
    let rest = trimmed
        .strip_prefix("[string \"")
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    let (_, line) = rest.rsplit_once(':')?;
    if !line.is_empty() && line.chars().all(|character| character.is_ascii_digit()) {
        Some(line.to_string())
    } else {
        None
    }
}

// ── Strict conversion ───────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum LKey {
    Str(String),
    Int(i64),
    Other(String),
}

#[derive(Debug, Clone)]
enum LVal {
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    Function,
    Table(Vec<(LKey, LVal)>),
}

impl LVal {
    fn kind(&self) -> &'static str {
        match self {
            LVal::Bool(_) => "boolean",
            LVal::Int(_) | LVal::Num(_) => "number",
            LVal::Str(_) => "string",
            LVal::Function => "function",
            LVal::Table(_) => "table",
        }
    }

    fn table(&self) -> Option<&[(LKey, LVal)]> {
        match self {
            LVal::Table(entries) => Some(entries),
            _ => None,
        }
    }
}

fn convert_value(
    value: &Value,
    path: &str,
    depth: usize,
    active: &mut HashSet<*const c_void>,
    template_id: &str,
) -> Result<LVal, String> {
    if depth > MAX_TABLE_DEPTH {
        return Err(format!(
            "`{template_id}`: table nesting exceeds the depth limit of {MAX_TABLE_DEPTH} at `{path}`"
        ));
    }
    match value {
        Value::Boolean(boolean) => Ok(LVal::Bool(*boolean)),
        Value::Integer(integer) => Ok(LVal::Int(*integer)),
        Value::Number(number) => Ok(LVal::Num(*number)),
        Value::String(string) => {
            let text = string.to_string_lossy();
            if text.len() > MAX_STRING_BYTES {
                return Err(format!(
                    "`{template_id}`: `{path}` is {} bytes, over the {MAX_STRING_BYTES}-byte \
                     string limit",
                    text.len()
                ));
            }
            Ok(LVal::Str(text))
        }
        Value::Function(_) => Ok(LVal::Function),
        Value::Table(table) => {
            let pointer = table.to_pointer();
            if !active.insert(pointer) {
                return Err(format!(
                    "`{template_id}`: `{path}` contains a cycle (a table that refers to itself)"
                ));
            }
            let mut entries = Vec::new();
            for pair in table.pairs::<Value, Value>() {
                let (key, value) = pair.map_err(|error| {
                    format!(
                        "`{template_id}`: could not read `{path}`: {}",
                        lua_error(&error, template_id)
                    )
                })?;
                let converted_key = match &key {
                    Value::String(string) => {
                        let text = string.to_string_lossy();
                        if text.len() > MAX_STRING_BYTES {
                            return Err(format!(
                                "`{template_id}`: key in `{path}` is over the \
                                 {MAX_STRING_BYTES}-byte string limit"
                            ));
                        }
                        LKey::Str(text)
                    }
                    Value::Integer(integer) => LKey::Int(*integer),
                    Value::Number(number) if number.fract() == 0.0 => LKey::Int(*number as i64),
                    other => LKey::Other(other.type_name().to_string()),
                };
                let key_label = match &converted_key {
                    LKey::Str(key) => format!("{path}.{key}"),
                    LKey::Int(index) => format!("{path}[{index}]"),
                    LKey::Other(kind) => format!("{path}[<{kind} key>]"),
                };
                let converted = convert_value(&value, &key_label, depth + 1, active, template_id)?;
                entries.push((converted_key, converted));
            }
            active.remove(&pointer);
            entries.sort_by(|(left, _), (right, _)| key_order(left, right));
            Ok(LVal::Table(entries))
        }
        other => Err(format!(
            "`{template_id}`: `{path}` holds {} which is not plain data (strings, integers, \
             booleans and tables only; functions only as top-level `guards` entries)",
            other.type_name()
        )),
    }
}

fn key_order(left: &LKey, right: &LKey) -> std::cmp::Ordering {
    fn rank(key: &LKey) -> u8 {
        match key {
            LKey::Str(_) => 0,
            LKey::Int(_) => 1,
            LKey::Other(_) => 2,
        }
    }
    rank(left)
        .cmp(&rank(right))
        .then_with(|| match (left, right) {
            (LKey::Str(left), LKey::Str(right)) => left.cmp(right),
            (LKey::Int(left), LKey::Int(right)) => left.cmp(right),
            (LKey::Other(left), LKey::Other(right)) => left.cmp(right),
            _ => std::cmp::Ordering::Equal,
        })
}

fn object_entries<'a>(
    value: &'a LVal,
    path: &str,
    template_id: &str,
) -> Result<BTreeMap<&'a str, &'a LVal>, String> {
    let Some(entries) = value.table() else {
        return Err(format!(
            "`{template_id}`: `{path}` must be a table, not {}",
            value.kind()
        ));
    };
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        let LKey::Str(name) = key else {
            return Err(format!(
                "`{template_id}`: `{path}` must use string keys (found a non-string key)"
            ));
        };
        map.insert(name.as_str(), value);
    }
    Ok(map)
}

fn reject_unknown(
    object: &BTreeMap<&str, &LVal>,
    allowed: &[&str],
    path: &str,
    template_id: &str,
) -> Result<(), String> {
    for key in object.keys() {
        if !allowed.contains(key) {
            let where_ = if path.is_empty() {
                (*key).to_string()
            } else {
                format!("{path}.{key}")
            };
            return Err(format!(
                "`{template_id}`: unknown key `{key}` at `{where_}` (allowed: {})",
                allowed.join(", ")
            ));
        }
    }
    Ok(())
}

fn as_str<'a>(value: &'a LVal, path: &str, template_id: &str) -> Result<&'a str, String> {
    match value {
        LVal::Str(text) => Ok(text.as_str()),
        other => Err(format!(
            "`{template_id}`: `{path}` must be a string, not {}",
            other.kind()
        )),
    }
}

fn opt_str<'a>(
    object: &BTreeMap<&str, &'a LVal>,
    key: &str,
    path: &str,
    template_id: &str,
) -> Result<Option<&'a str>, String> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => as_str(value, &format!("{path}.{key}"), template_id).map(Some),
    }
}

fn as_bool(value: &LVal, path: &str, template_id: &str) -> Result<bool, String> {
    match value {
        LVal::Bool(boolean) => Ok(*boolean),
        other => Err(format!(
            "`{template_id}`: `{path}` must be a boolean, not {}",
            other.kind()
        )),
    }
}

fn as_i64(value: &LVal, path: &str, template_id: &str) -> Result<i64, String> {
    match value {
        LVal::Int(integer) => Ok(*integer),
        LVal::Num(number) if number.is_finite() && number.fract() == 0.0 => Ok(*number as i64),
        LVal::Num(_) => Err(format!(
            "`{template_id}`: `{path}` must be an integer, not a fractional number"
        )),
        other => Err(format!(
            "`{template_id}`: `{path}` must be an integer, not {}",
            other.kind()
        )),
    }
}

fn as_u32(value: &LVal, path: &str, template_id: &str) -> Result<u32, String> {
    let integer = as_i64(value, path, template_id)?;
    u32::try_from(integer).map_err(|_| {
        format!("`{template_id}`: `{path}` must be a non-negative integer that fits 32 bits, not {integer}")
    })
}

fn as_array<'a>(value: &'a LVal, path: &str, template_id: &str) -> Result<Vec<&'a LVal>, String> {
    let Some(entries) = value.table() else {
        return Err(format!(
            "`{template_id}`: `{path}` must be an array, not {}",
            value.kind()
        ));
    };
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let mut indexed: BTreeMap<i64, &LVal> = BTreeMap::new();
    for (key, value) in entries {
        match key {
            LKey::Int(index) => {
                indexed.insert(*index, value);
            }
            LKey::Str(name) => {
                return Err(format!(
                    "`{template_id}`: `{path}` must be an array, found string key `{name}`"
                ));
            }
            LKey::Other(kind) => {
                return Err(format!(
                    "`{template_id}`: `{path}` must be an array, found a {kind} key"
                ));
            }
        }
    }
    let length = indexed.len() as i64;
    if indexed.keys().next().copied() != Some(1) || indexed.keys().last().copied() != Some(length) {
        return Err(format!(
            "`{template_id}`: `{path}` must be a contiguous array starting at 1"
        ));
    }
    indexed
        .into_values()
        .map(Some)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            format!("`{template_id}`: `{path}` must be a contiguous array starting at 1")
        })
}

fn str_array(
    object: &BTreeMap<&str, &LVal>,
    key: &str,
    path: &str,
    template_id: &str,
) -> Result<Vec<String>, String> {
    let Some(value) = object.get(key) else {
        return Ok(Vec::new());
    };
    let array_path = format!("{path}.{key}");
    let items = as_array(value, &array_path, template_id)?;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            as_str(item, &format!("{array_path}[{}]", index + 1), template_id).map(str::to_string)
        })
        .collect()
}

fn convert_template(
    raw: LVal,
    id: &str,
) -> Result<(WorkflowTemplate, BTreeSet<String>, Option<String>), String> {
    let root = object_entries(&raw, "template", id)?;
    reject_unknown(
        &root,
        &[
            "id",
            "title",
            "entry",
            "terminal",
            "mergeMode",
            "stages",
            "paths",
            "guards",
            "edges",
            "loops",
            "contracts",
            "skill",
        ],
        "",
        id,
    )?;
    if let Some(value) = root.get("id") {
        let declared = as_str(value, "id", id)?;
        if declared.trim().is_empty() {
            return Err(format!("`{id}`: `id` must not be empty"));
        }
    }
    let title = opt_str(&root, "title", "template", id)?
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or(id)
        .to_string();
    let entry = opt_str(&root, "entry", "template", id)?
        .unwrap_or("")
        .trim()
        .to_string();
    let terminal = opt_str(&root, "terminal", "template", id)?
        .unwrap_or("")
        .trim()
        .to_string();
    let merge_mode = match opt_str(&root, "mergeMode", "template", id)? {
        None => zeron_proto::workflow::MergeMode::Auto,
        Some(mode) => match mode.trim().to_ascii_lowercase().as_str() {
            "auto" => zeron_proto::workflow::MergeMode::Auto,
            "confirm" => zeron_proto::workflow::MergeMode::Confirm,
            other => {
                return Err(format!(
                    "`{id}`: `mergeMode` is `{other}`: use `auto` or `confirm`"
                ));
            }
        },
    };
    let stages = str_array(&root, "stages", "template", id)?;
    if stages.len() > MAX_STAGES {
        return Err(format!(
            "`{id}` declares {} stages, over the limit of {MAX_STAGES}",
            stages.len()
        ));
    }
    let skill = opt_str(&root, "skill", "template", id)?
        .map(str::trim)
        .filter(|skill| !skill.is_empty())
        .map(str::to_string);

    // Guards: functions only, named by string keys.
    let mut guards = BTreeSet::new();
    if let Some(value) = root.get("guards") {
        let guard_table = object_entries(value, "guards", id)?;
        if guard_table.len() > MAX_GUARDS {
            return Err(format!(
                "`{id}` declares {} guards, over the limit of {MAX_GUARDS}",
                guard_table.len()
            ));
        }
        for (name, value) in guard_table {
            if name.trim().is_empty() {
                return Err(format!("`{id}`: `guards` has an empty guard id"));
            }
            if !matches!(value, LVal::Function) {
                return Err(format!(
                    "`{id}`: `guards.{name}` must be a function, not {}",
                    value.kind()
                ));
            }
            guards.insert(name.to_string());
        }
    }

    // Paths.
    let mut paths = Vec::new();
    if let Some(value) = root.get("paths") {
        for (index, item) in as_array(value, "paths", id)?.iter().enumerate() {
            let path_name = format!("paths[{}]", index + 1);
            let object = object_entries(item, &path_name, id)?;
            reject_unknown(&object, &["name", "entry", "stages"], &path_name, id)?;
            let name = match object.get("name") {
                Some(value) => as_str(value, &format!("{path_name}.name"), id)?.to_string(),
                None => {
                    return Err(format!(
                        "`{id}`: `{path_name}.name` is missing: a path needs its name"
                    ));
                }
            };
            let path_entry = opt_str(&object, "entry", &path_name, id)?
                .unwrap_or("")
                .trim()
                .to_string();
            let path_stages = str_array(&object, "stages", &path_name, id)?;
            paths.push(WorkflowPath {
                name,
                entry: path_entry,
                stages: path_stages,
            });
        }
    }

    // Loops (counters).
    let mut loops = Vec::new();
    if let Some(value) = root.get("loops") {
        for (index, item) in as_array(value, "loops", id)?.iter().enumerate() {
            let loop_path = format!("loops[{}]", index + 1);
            let object = object_entries(item, &loop_path, id)?;
            reject_unknown(&object, &["name", "limit", "onExhaust"], &loop_path, id)?;
            let name = match object.get("name") {
                Some(value) => as_str(value, &format!("{loop_path}.name"), id)?.to_string(),
                None => {
                    return Err(format!(
                        "`{id}`: `{loop_path}.name` is missing: a counter needs its key"
                    ));
                }
            };
            let limit = match object.get("limit") {
                Some(value) => Some(as_u32(value, &format!("{loop_path}.limit"), id)?),
                None => None,
            };
            let on_exhaust = match object.get("onExhaust") {
                None => None,
                Some(value) => {
                    let exhaust_path = format!("{loop_path}.onExhaust");
                    let exhaust = object_entries(value, &exhaust_path, id)?;
                    reject_unknown(&exhaust, &["edge"], &exhaust_path, id)?;
                    let edge = match exhaust.get("edge") {
                        Some(value) => {
                            as_str(value, &format!("{exhaust_path}.edge"), id)?.to_string()
                        }
                        None => {
                            return Err(format!(
                                "`{id}`: `{exhaust_path}.edge` is missing: name the fallback edge"
                            ));
                        }
                    };
                    Some(WorkflowLoopExhaust { edge })
                }
            };
            loops.push(WorkflowLoop {
                edge: name,
                limit,
                on_exhaust,
            });
        }
    }

    // Contracts.
    let mut contracts = Vec::new();
    if let Some(value) = root.get("contracts") {
        for (index, item) in as_array(value, "contracts", id)?.iter().enumerate() {
            let contract_path = format!("contracts[{}]", index + 1);
            let object = object_entries(item, &contract_path, id)?;
            reject_unknown(
                &object,
                &[
                    "stage",
                    "role",
                    "produces",
                    "judged",
                    "fanout",
                    "join",
                    "outcomes",
                    "publishes",
                ],
                &contract_path,
                id,
            )?;
            let stage = match object.get("stage") {
                Some(value) => as_str(value, &format!("{contract_path}.stage"), id)?
                    .trim()
                    .to_string(),
                None => {
                    return Err(format!(
                        "`{id}`: `{contract_path}.stage` is missing: a contract belongs to a stage"
                    ));
                }
            };
            let role = opt_str(&object, "role", &contract_path, id)?
                .map(str::trim)
                .filter(|role| !role.is_empty())
                .map(str::to_string);
            let produces = str_array(&object, "produces", &contract_path, id)?;
            let judged = match object.get("judged") {
                Some(value) => as_bool(value, &format!("{contract_path}.judged"), id)?,
                None => false,
            };
            let fanout = match object.get("fanout") {
                Some(value) => as_bool(value, &format!("{contract_path}.fanout"), id)?,
                None => false,
            };
            let join = match object.get("join") {
                None => None,
                Some(value) => {
                    let join_path = format!("{contract_path}.join");
                    let join_object = object_entries(value, &join_path, id)?;
                    reject_unknown(&join_object, &["rule", "quorum"], &join_path, id)?;
                    let rule_text = match join_object.get("rule") {
                        Some(value) => as_str(value, &format!("{join_path}.rule"), id)?,
                        None => {
                            return Err(format!(
                                "`{id}`: `{join_path}.rule` is missing: use `all`, `any` or `quorum`"
                            ));
                        }
                    };
                    let rule = JoinRule::parse(rule_text).ok_or_else(|| {
                        format!(
                            "`{id}`: `{join_path}.rule` is `{rule_text}`: use `all`, `any` or `quorum`"
                        )
                    })?;
                    let quorum = match join_object.get("quorum") {
                        Some(value) => as_u32(value, &format!("{join_path}.quorum"), id)?,
                        None => 0,
                    };
                    if !fanout {
                        return Err(format!(
                            "`{id}`: `{contract_path}.join` is declared on stage `{stage}`, which \
                             declares no `fanout`: a join default only belongs to a stage that can \
                             fan out"
                        ));
                    }
                    if (rule == JoinRule::Quorum) != (quorum > 0) {
                        return Err(format!(
                            "`{id}`: `{join_path}.quorum` is {quorum}, but `rule` is `{}`: quorum \
                             must be > 0 exactly when the rule is `quorum`",
                            rule.as_str()
                        ));
                    }
                    Some(JoinDeclaration { rule, quorum })
                }
            };
            let outcomes = str_array(&object, "outcomes", &contract_path, id)?;
            let mut publishes = Vec::new();
            if let Some(value) = object.get("publishes") {
                let publishes_path = format!("{contract_path}.publishes");
                for (position, item) in as_array(value, &publishes_path, id)?.iter().enumerate() {
                    let item_path = format!("{publishes_path}[{}]", position + 1);
                    let (step_name, policy_name) = match item {
                        LVal::Str(step) => (step.clone(), None),
                        LVal::Table(_) => {
                            let publish = object_entries(item, &item_path, id)?;
                            reject_unknown(&publish, &["step", "on_unavailable"], &item_path, id)?;
                            let step = match publish.get("step") {
                                Some(value) => {
                                    as_str(value, &format!("{item_path}.step"), id)?.to_string()
                                }
                                None => {
                                    return Err(format!(
                                        "`{id}`: `{item_path}.step` is missing: name the publish step"
                                    ));
                                }
                            };
                            let policy = opt_str(&publish, "on_unavailable", &item_path, id)?
                                .map(str::to_string);
                            (step, policy)
                        }
                        other => {
                            return Err(format!(
                                "`{id}`: `{item_path}` must be a step name or a table, not {}",
                                other.kind()
                            ));
                        }
                    };
                    let step = PublishStep::named(&step_name).ok_or_else(|| {
                        format!(
                            "`{id}`: `{item_path}` names `{step_name}`, which is not a step this \
                             engine takes: it publishes {}",
                            PublishStep::all()
                                .iter()
                                .map(|step| step.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?;
                    let on_unavailable = match policy_name {
                        None => PublishAvailability::Skip,
                        Some(policy) => PublishAvailability::named(&policy).ok_or_else(|| {
                            format!(
                                "`{id}`: `{item_path}.on_unavailable` is `{policy}`, which is not \
                                 a policy this engine keeps: it keeps skip, fail"
                            )
                        })?,
                    };
                    publishes.push(PublishDeclaration {
                        step,
                        on_unavailable,
                    });
                }
            }
            contracts.push(StageContract {
                stage,
                role,
                produces,
                judged,
                fanout,
                outcomes,
                publishes,
                join,
            });
        }
    }

    // Edges: converted to canonical guard transitions.
    let mut transitions = Vec::new();
    if let Some(value) = root.get("edges") {
        let edges = as_array(value, "edges", id)?;
        if edges.len() > MAX_EDGES {
            return Err(format!(
                "`{id}` declares {} edges, over the limit of {MAX_EDGES}",
                edges.len()
            ));
        }
        for (index, item) in edges.iter().enumerate() {
            let edge_path = format!("edges[{}]", index + 1);
            let object = object_entries(item, &edge_path, id)?;
            reject_unknown(
                &object,
                &["id", "from", "to", "guard", "label", "loop", "path"],
                &edge_path,
                id,
            )?;
            let required = |key: &str| -> Result<String, String> {
                match object.get(key) {
                    Some(value) => {
                        Ok(as_str(value, &format!("{edge_path}.{key}"), id)?.to_string())
                    }
                    None => Err(format!(
                        "`{id}`: `{edge_path}.{key}` is missing: every edge needs it"
                    )),
                }
            };
            let to = required("to")?;
            let from = required("from")?;
            let edge_id = required("id")?;
            let guard = required("guard")?;
            let label = required("label")?;
            let loop_name = opt_str(&object, "loop", &edge_path, id)?.map(str::to_string);
            let path_modifier = opt_str(&object, "path", &edge_path, id)?.map(str::to_string);
            transitions.push(WorkflowTransition {
                from,
                on: TransitionOn::Guard,
                outcome: None,
                to,
                edge: Some(edge_id),
                guard: Some(guard),
                label: Some(label),
                path: path_modifier,
                loop_name,
            });
        }
    }

    let template = WorkflowTemplate {
        id: id.to_string(),
        title,
        entry,
        terminal,
        stages,
        merge_mode,
        loops,
        paths,
        transitions,
        contracts,
    };
    Ok((template, guards, skill))
}

// ── §9 load-time validation and smoke calls ─────────────────────────────────

fn validate_template(
    template: &WorkflowTemplate,
    bindings: &GuardBindings,
    source: &str,
) -> Result<(), String> {
    let id = template.id.as_str();
    // The stage/path/contract/publish shape checks shared with YAML (with the
    // legacy trigger checks skipped for guard transitions by the shared
    // validator).
    crate::workflows::validate_template(template)?;

    // Edge checks (§9.3).
    let mut edge_ids: BTreeSet<String> = BTreeSet::new();
    let mut tuples: BTreeSet<(String, String, Option<String>, String)> = BTreeSet::new();
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    for (index, edge) in template.transitions.iter().enumerate() {
        let where_ = format!("edges[{}]", index + 1);
        let edge_id = edge.edge.as_deref().unwrap_or("");
        if edge_id.is_empty() {
            return Err(format!("`{id}`: `{where_}.id` must not be empty"));
        }
        if !valid_edge_id(edge_id) {
            return Err(format!(
                "`{id}`: `{where_}.id` is `{edge_id}`: an edge id is `[a-z0-9][a-z0-9-]*`"
            ));
        }
        if !edge_ids.insert(edge_id.to_ascii_lowercase()) {
            return Err(format!(
                "`{id}`: edge id `{edge_id}` is declared twice: edge ids are stable keys"
            ));
        }
        if !template.knows(&edge.from) {
            return Err(format!(
                "`{id}`: `{where_}.from` names `{}`, which is not a declared stage: its stages \
                 are {}",
                edge.from,
                template.stages.join(", ")
            ));
        }
        if !template.knows(&edge.to) {
            return Err(format!(
                "`{id}`: `{where_}.to` names `{}`, which is not a declared stage: its stages \
                 are {}",
                edge.to,
                template.stages.join(", ")
            ));
        }
        let label = edge.label.as_deref().unwrap_or("");
        if label.trim().is_empty() {
            return Err(format!("`{id}`: `{where_}.label` is missing or empty"));
        }
        if label.chars().count() > MAX_LABEL_CHARS {
            return Err(format!(
                "`{id}`: `{where_}.label` is {} characters, over the {MAX_LABEL_CHARS}-character \
                 limit",
                label.chars().count()
            ));
        }
        let guard = edge.guard.as_deref().unwrap_or("");
        if !bindings.guards.contains(guard) {
            return Err(format!(
                "`{id}`: `{where_}.guard` names `{guard}`, which is not in `guards`: declared \
                 guards are {}",
                bindings
                    .guards
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        referenced.insert(guard.to_string());
        if let Some(path) = edge.path.as_deref() {
            if template.path(path).is_none() {
                return Err(format!(
                    "`{id}`: `{where_}.path` names `{path}`, which is not a declared path: its \
                     paths are {}",
                    template
                        .path_names()
                        .iter()
                        .map(|name| format!("`{name}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !template.path_includes(Some(path), &edge.from)
                || !template.path_includes(Some(path), &edge.to)
            {
                return Err(format!(
                    "`{id}`: `{where_}.path` names `{path}`, whose stage set must contain both \
                     `{}` and `{}`",
                    edge.from, edge.to
                ));
            }
        }
        if let Some(loop_name) = edge.loop_name.as_deref() {
            if !template
                .loops
                .iter()
                .any(|looped| looped.edge.eq_ignore_ascii_case(loop_name))
            {
                return Err(format!(
                    "`{id}`: `{where_}.loop` names `{loop_name}`, which is not a declared counter: \
                     its loops are {}",
                    template.edges().join(", ")
                ));
            }
        }
        let tuple = (
            edge.from.to_ascii_lowercase(),
            edge.to.to_ascii_lowercase(),
            edge.path.as_ref().map(|path| path.to_ascii_lowercase()),
            guard.to_ascii_lowercase(),
        );
        if !tuples.insert(tuple) {
            return Err(format!(
                "`{id}`: edge `{edge_id}` duplicates another edge with the same (from, to, path, \
                 guard): `{}` -> `{}` guard `{guard}`",
                edge.from, edge.to
            ));
        }
    }

    // Dead guards (§9.4).
    for guard in &bindings.guards {
        if !referenced.contains(guard) {
            return Err(format!(
                "`{id}`: guard `{guard}` is declared in `guards` and no edge references it: a \
                 guard nobody can fire is a lie in the graph"
            ));
        }
    }

    // Loop counters (§9.5).
    for (index, looped) in template.loops.iter().enumerate() {
        let where_ = format!("loops[{}]", index + 1);
        if looped.edge.trim().is_empty() {
            return Err(format!("`{id}`: `{where_}.name` must not be empty"));
        }
        if looped.on_exhaust.is_some() && looped.limit.is_none() {
            return Err(format!(
                "`{id}`: `{where_}` (`{}`) declares `onExhaust` without a `limit`: an uncapped \
                 counter never exhausts, so it must not declare an exhaustion edge",
                looped.edge
            ));
        }
        let Some(exhaust) = &looped.on_exhaust else {
            continue;
        };
        let fallback = template.transitions.iter().find(|edge| {
            edge.edge
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&exhaust.edge))
        });
        let Some(fallback) = fallback else {
            return Err(format!(
                "`{id}`: `{where_}.onExhaust.edge` names `{}`, which is not a declared edge",
                exhaust.edge
            ));
        };
        if fallback
            .loop_name
            .as_deref()
            .is_some_and(|other| other.eq_ignore_ascii_case(&looped.edge))
        {
            return Err(format!(
                "`{id}`: `{where_}.onExhaust.edge` names `{}`, which is on the same counter \
                 `{}`: an exhaustion fallback must be on a different counter (or none)",
                exhaust.edge, looped.edge
            ));
        }
        let counter_stages: Vec<&str> = template
            .transitions
            .iter()
            .filter(|edge| {
                edge.loop_name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&looped.edge))
            })
            .map(|edge| edge.from.as_str())
            .collect();
        if !counter_stages
            .iter()
            .any(|stage| stage.eq_ignore_ascii_case(&fallback.from))
        {
            let stages = if counter_stages.is_empty() {
                "(no edge uses this counter)".to_string()
            } else {
                counter_stages.join(", ")
            };
            return Err(format!(
                "`{id}`: `{where_}.onExhaust.edge` names `{}` from stage `{}`, but the counter \
                 `{}` is used from stage(s) {}: the fallback must leave the same stage",
                exhaust.edge, fallback.from, looped.edge, stages
            ));
        }
    }

    // Reachability (§9.6): only when edges are declared. Ignore guards, path
    // modifiers and path sets — reachability is the minimum honest graph claim.
    if !template.transitions.is_empty() {
        let entry = template
            .stage_name(&template.entry)
            .unwrap_or(template.entry.as_str())
            .to_string();
        let terminal = template
            .stage_name(&template.terminal)
            .unwrap_or(template.terminal.as_str())
            .to_string();
        let mut reachable: BTreeSet<String> = BTreeSet::new();
        let mut queue = vec![entry.to_ascii_lowercase()];
        while let Some(stage) = queue.pop() {
            if !reachable.insert(stage.clone()) {
                continue;
            }
            for edge in &template.transitions {
                if edge.from.eq_ignore_ascii_case(&stage)
                    && let Some(to) = template.stage_name(&edge.to)
                {
                    queue.push(to.to_ascii_lowercase());
                }
            }
        }
        for stage in &template.stages {
            if !reachable.contains(&stage.to_ascii_lowercase()) {
                return Err(format!(
                    "`{id}`: stage `{stage}` is not reachable from entry `{entry}` over its \
                     declared edges"
                ));
            }
        }
        for stage in &template.stages {
            let mut seen: BTreeSet<String> = BTreeSet::new();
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
                for edge in &template.transitions {
                    if edge.from.eq_ignore_ascii_case(&current)
                        && let Some(to) = template.stage_name(&edge.to)
                    {
                        queue.push(to.to_ascii_lowercase());
                    }
                }
            }
            if !reaches {
                return Err(format!(
                    "`{id}`: terminal stage `{terminal}` is not reachable from stage `{stage}` \
                     over its declared edges"
                ));
            }
        }
    }

    // Smoke calls (§9.4): every guard must answer a boolean for a synthetic
    // snapshot of its edge's `from` stage. Check every distinct from stage a
    // guard is referenced on, so a guard used by both judged and unjudged
    // stages is shown to be total over both shapes.
    for guard in &bindings.guards {
        let mut from_stages: Vec<&str> = Vec::new();
        for edge in &template.transitions {
            if edge.guard.as_deref() == Some(guard.as_str())
                && !from_stages
                    .iter()
                    .any(|stage| stage.eq_ignore_ascii_case(&edge.from))
            {
                from_stages.push(edge.from.as_str());
            }
        }
        for stage in from_stages {
            let facts = Facts::smoke(template, stage);
            if let Err(error) = evaluate_guard(source, id, guard, &facts) {
                return Err(format!(
                    "`{id}`: guard `{guard}` failed its smoke call for stage `{}`: {error}",
                    facts.stage
                ));
            }
        }
    }
    Ok(())
}

fn valid_edge_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
return {
  id = "fixture",
  title = "Fixture",
  entry = "draft",
  terminal = "shipped",
  mergeMode = "auto",
  stages = { "draft", "audit", "shipped" },
  paths = {
    { name = "main", entry = "draft", stages = { "draft", "audit", "shipped" } },
  },
  guards = {
    always = function(f) return true end,
    onAdvance = function(f)
      return f.verdict ~= nil and f.verdict.verdict == "advance"
    end,
    noChange = function(f)
      return f.verdict ~= nil and f.verdict.outcome == "no-change"
    end,
  },
  edges = {
    { id = "draft-audit", from = "draft", to = "audit", guard = "always", label = "handover" },
    { id = "audit-shipped", from = "audit", to = "shipped", guard = "onAdvance", label = "passed" },
    { id = "audit-draft", from = "audit", to = "draft", guard = "noChange", loop = "rounds", label = "no change" },
  },
  loops = { { name = "rounds", limit = 2 } },
  contracts = {
    { stage = "draft", role = "implementer", produces = { "report" }, judged = false, fanout = false },
    { stage = "audit", role = "reviewer", judged = true, fanout = false },
    { stage = "shipped", judged = false, fanout = false },
  },
}
"#;

    fn load(source: &str) -> Result<LoadedTemplate, String> {
        super::load_template(source, "fixture")
    }

    fn refused(source: &str, needles: &[&str]) -> String {
        let error = load(source).expect_err("the template should be refused");
        for needle in needles {
            assert!(
                error.contains(needle),
                "expected `{needle}` in the load error, got: {error}"
            );
        }
        error
    }

    fn changed(from: &str, to: &str) -> String {
        assert!(BASE.contains(from), "base fixture has no `{from}`");
        BASE.replacen(from, to, 1)
    }

    #[test]
    fn a_valid_luau_template_converts_to_the_canonical_graph_and_binds_guards() {
        let loaded = load(BASE).expect("base fixture loads");
        assert_eq!(loaded.template.id, "fixture");
        assert_eq!(loaded.template.title, "Fixture");
        assert_eq!(loaded.template.entry, "draft");
        assert_eq!(loaded.template.terminal, "shipped");
        assert_eq!(loaded.template.stages, ["draft", "audit", "shipped"]);
        assert_eq!(loaded.template.transitions.len(), 3);
        assert!(
            loaded
                .template
                .transitions
                .iter()
                .all(|edge| edge.on == TransitionOn::Guard)
        );
        let edge = &loaded.template.transitions[2];
        assert_eq!(edge.edge.as_deref(), Some("audit-draft"));
        assert_eq!(edge.guard.as_deref(), Some("noChange"));
        assert_eq!(edge.label.as_deref(), Some("no change"));
        assert_eq!(edge.loop_name.as_deref(), Some("rounds"));
        assert_eq!(loaded.template.loops[0].on_exhaust, None);
        assert_eq!(loaded.bindings.source_hash, source_hash(BASE));
        assert_eq!(
            loaded
                .bindings
                .guards
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["always", "noChange", "onAdvance"]
        );
    }

    #[test]
    fn source_and_sandbox_limits_are_enforced() {
        // Source size.
        let mut oversized = " ".repeat(MAX_SOURCE_BYTES + 1);
        oversized.push_str("return {}");
        refused(&oversized, &["template source limit"]);

        // Not a table.
        refused("return 42", &["must return one table", "integer"]);

        // Unknown top-level and per-entry keys, naming the key path.
        refused(
            &changed("mergeMode = \"auto\",", "mergeMode = \"auto\", extra = 1,"),
            &["unknown key `extra`"],
        );
        refused(
            &changed(
                "guard = \"always\", label = \"handover\"",
                "guard = \"always\", label = \"handover\", mystery = true",
            ),
            &["edges[1].mystery"],
        );

        // Functions are accepted only under top-level `guards`.
        refused(
            &changed("entry = \"draft\",", "entry = function() return 1 end,"),
            &["template.entry", "must be a string", "function"],
        );
        refused(
            &changed(
                "guard = \"always\", label = \"handover\"",
                "guard = function() return true end, label = \"handover\"",
            ),
            &["edges[1].guard", "must be a string", "function"],
        );

        // Non-integral numbers, overlong strings and cycles.
        refused(
            &changed("limit = 2", "limit = 1.5"),
            &["loops[1].limit", "fractional"],
        );
        refused(
            &changed("title = \"Fixture\",", "title = string.rep(\"x\", 2000),"),
            &["template.title", "string limit"],
        );
        refused("local t = {} t.self = t return t", &["cycle"]);

        // The sandbox exposes no IO/OS/require/print and no math.random.
        let probe = r#"
return {
  entry = "draft", terminal = "shipped", stages = { "draft", "shipped" },
  guards = { probe = function(f)
    return io == nil and os == nil and coroutine == nil and debug == nil
      and require == nil and load == nil and loadstring == nil and print == nil
      and math.random == nil and math.randomseed == nil
  end },
  edges = {
    { id = "draft-shipped", from = "draft", to = "shipped", guard = "probe", label = "probe" },
  },
  contracts = { { stage = "draft" }, { stage = "shipped" } },
}
"#;
        let loaded = load(probe).expect("probe template loads");
        let facts = Facts::smoke(&loaded.template, "draft");
        assert_eq!(
            evaluate_guard(probe, "fixture", "probe", &facts).expect("probe runs"),
            true
        );
        // A guard cannot reach the host: a forbidden global stops the guard.
        let forbidden = probe.replace(
            "io == nil and os == nil and coroutine == nil and debug == nil",
            "io.open ~= nil or os.getenv ~= nil",
        );
        let error = evaluate_guard(
            &forbidden,
            "fixture",
            "probe",
            &Facts::smoke(&loaded.template, "draft"),
        )
        .expect_err("io/os are absent");
        assert!(error.contains("fixture:"), "{error}");
    }

    #[test]
    fn stage_shape_is_refused_by_name() {
        refused(
            &changed(
                "stages = { \"draft\", \"audit\", \"shipped\" }",
                "stages = {}",
            ),
            &["no stages"],
        );
        refused(
            &changed(
                "stages = { \"draft\", \"audit\", \"shipped\" }",
                "stages = { \"draft\", \"audit\", \"Draft\", \"shipped\" }",
            ),
            &["`draft` twice"],
        );
        refused(
            &changed("entry = \"draft\",", "entry = \"nowhere\","),
            &["`nowhere` as its entry"],
        );
        refused(
            &changed("terminal = \"shipped\",", "terminal = \"never\","),
            &["`never` as its terminal"],
        );
    }

    #[test]
    fn edge_shape_is_refused_by_name() {
        // Duplicate id.
        let duplicate_id = BASE.replacen(
            "    { id = \"audit-draft\", from = \"audit\", to = \"draft\", guard = \"noChange\", loop = \"rounds\", label = \"no change\" },\n",
            "    { id = \"audit-draft\", from = \"audit\", to = \"draft\", guard = \"noChange\", loop = \"rounds\", label = \"no change\" },\n    { id = \"audit-draft\", from = \"audit\", to = \"shipped\", guard = \"onAdvance\", label = \"dup\" },\n",
            1,
        );
        refused(&duplicate_id, &["edge id `audit-draft` is declared twice"]);

        refused(
            &changed(
                "from = \"draft\", to = \"audit\"",
                "from = \"nowhere\", to = \"audit\"",
            ),
            &["`nowhere`", "does not declare that stage"],
        );
        refused(
            &changed(
                "from = \"draft\", to = \"audit\"",
                "from = \"draft\", to = \"later\"",
            ),
            &["`later`", "does not declare that stage"],
        );
        // Missing label, overlong label, unknown guard.
        refused(
            &changed(", label = \"handover\"", ""),
            &["edges[1].label", "missing"],
        );
        refused(
            &changed("label = \"handover\"", "label = string.rep(\"x\", 81)"),
            &["edges[1].label", "80-character"],
        );
        refused(
            &changed(
                "guard = \"always\", label = \"handover\"",
                "guard = \"nope\", label = \"handover\"",
            ),
            &["edges[1].guard", "`nope`", "not in `guards`"],
        );
        // Unknown path and path whose stage set excludes an endpoint.
        refused(
            &changed(
                "guard = \"always\", label = \"handover\"",
                "guard = \"always\", path = \"other\", label = \"handover\"",
            ),
            &["edges[1].path", "`other`", "not a declared path"],
        );
        let small_path = changed(
            "stages = { \"draft\", \"audit\", \"shipped\" } },",
            "stages = { \"draft\", \"shipped\" } },",
        );
        refused(
            &small_path.replacen(
                "guard = \"always\", label = \"handover\"",
                "guard = \"always\", path = \"main\", label = \"handover\"",
                1,
            ),
            &["edges[1].path", "stage set must contain both", "audit"],
        );
        refused(
            &changed(
                "guard = \"noChange\", loop = \"rounds\"",
                "guard = \"noChange\", loop = \"missing\"",
            ),
            &["edges[3].loop", "`missing`", "not a declared counter"],
        );
        // Duplicate (from, to, path, guard) tuple.
        let duplicate_tuple = BASE.replacen(
            "    { id = \"audit-shipped\", from = \"audit\", to = \"shipped\", guard = \"onAdvance\", label = \"passed\" },\n",
            "    { id = \"audit-shipped\", from = \"audit\", to = \"shipped\", guard = \"onAdvance\", label = \"passed\" },\n    { id = \"audit-shipped-2\", from = \"audit\", to = \"shipped\", guard = \"onAdvance\", label = \"again\" },\n",
            1,
        );
        refused(
            &duplicate_tuple,
            &["duplicates another edge", "audit-shipped"],
        );
        // Edge id grammar (§1).
        refused(
            &changed("id = \"draft-audit\"", "id = \"Draft_Audit\""),
            &["edges[1].id", "[a-z0-9][a-z0-9-]*"],
        );
    }

    #[test]
    fn guards_are_dead_checked_and_smoke_called() {
        // Every declared guard must be referenced by at least one edge.
        refused(
            &changed(
                "    noChange = function(f)",
                "    unused = function(f) return true end,\n    noChange = function(f)",
            ),
            &["guard `unused`", "no edge references it"],
        );
        // A guard that errors on its edge's synthetic smoke facts (unjudged
        // draft has no verdict) names the guard and the chunk line.
        let smoke_error = changed(
            "always = function(f) return true end",
            "always = function(f) return f.verdict.verdict == \"advance\" end",
        );
        refused(
            &smoke_error,
            &["guard `always` failed its smoke call", "draft", "fixture:"],
        );
        // A non-boolean return is a load error, not truthiness.
        refused(
            &changed(
                "always = function(f) return true end",
                "always = function(f) return 1 end",
            ),
            &[
                "guard `always` failed its smoke call",
                "not a boolean",
                "integer",
            ],
        );
    }

    #[test]
    fn loop_counters_are_refused_by_name() {
        refused(
            &changed(
                "loops = { { name = \"rounds\", limit = 2 } }",
                "loops = { { name = \"rounds\", limit = 2 }, { name = \"Rounds\", limit = 2 } }",
            ),
            &["`Rounds` twice"],
        );
        refused(&changed("limit = 2", "limit = 0"), &["caps `rounds` at 0"]);
        let uncapped = changed(
            "loops = { { name = \"rounds\", limit = 2 } }",
            "loops = { { name = \"rounds\", onExhaust = { edge = \"audit-shipped\" } } }",
        );
        refused(&uncapped, &["loops[1]", "onExhaust", "without a `limit`"]);
        refused(
            &changed(
                "loops = { { name = \"rounds\", limit = 2 } }",
                "loops = { { name = \"rounds\", limit = 2, onExhaust = { edge = \"nope\" } } }",
            ),
            &["loops[1].onExhaust.edge", "`nope`", "not a declared edge"],
        );
        refused(
            &changed(
                "loops = { { name = \"rounds\", limit = 2 } }",
                "loops = { { name = \"rounds\", limit = 2, onExhaust = { edge = \"audit-draft\" } } }",
            ),
            &["same counter `rounds`"],
        );
        refused(
            &changed(
                "loops = { { name = \"rounds\", limit = 2 } }",
                "loops = { { name = \"rounds\", limit = 2, onExhaust = { edge = \"draft-audit\" } } }",
            ),
            &["must leave the same stage", "draft-audit", "audit"],
        );
    }

    #[test]
    fn graph_reachability_names_the_stage() {
        // A stage no edge reaches from entry.
        let unreachable = changed(
            "stages = { \"draft\", \"audit\", \"shipped\" },",
            "stages = { \"draft\", \"audit\", \"shipped\", \"island\" },",
        );
        refused(
            &unreachable,
            &["stage `island` is not reachable from entry `draft`"],
        );
        // A stage reachable from entry, but from which the terminal is not.
        let dead_end = BASE.replacen(
            "    { id = \"draft-audit\", from = \"draft\", to = \"audit\", guard = \"always\", label = \"handover\" },\n",
            "    { id = \"draft-audit\", from = \"draft\", to = \"audit\", guard = \"always\", label = \"handover\" },\n    { id = \"draft-dead\", from = \"draft\", to = \"dead-end\", guard = \"always\", label = \"dead end\" },\n",
            1,
        )
        .replacen(
            "stages = { \"draft\", \"audit\", \"shipped\" },",
            "stages = { \"draft\", \"audit\", \"dead-end\", \"shipped\" },",
            1,
        );
        refused(
            &dead_end,
            &["terminal stage `shipped` is not reachable from stage `dead-end`"],
        );
    }

    #[test]
    fn contract_join_and_publish_shape_are_refused_by_name() {
        let with_join = |join: &str| {
            changed(
                "contracts = {\n    { stage = \"draft\", role = \"implementer\", produces = { \"report\" }, judged = false, fanout = false },",
                &format!(
                    "contracts = {{\n    {{ stage = \"draft\", role = \"implementer\", produces = {{ \"report\" }}, judged = false, fanout = false, join = {join} }},"
                ),
            )
        };
        refused(
            &with_join("{ rule = \"all\" }"),
            &["contracts[1].join", "no `fanout`"],
        );
        let fanout_at = |join: &str| {
            changed(
                "contracts = {\n    { stage = \"draft\", role = \"implementer\", produces = { \"report\" }, judged = false, fanout = false },",
                &format!(
                    "contracts = {{\n    {{ stage = \"draft\", role = \"implementer\", produces = {{ \"report\" }}, judged = false, fanout = true, join = {join} }},"
                ),
            )
        };
        refused(
            &fanout_at("{ rule = \"sometimes\" }"),
            &["contracts[1].join.rule", "`all`, `any` or `quorum`"],
        );
        refused(
            &fanout_at("{ rule = \"quorum\" }"),
            &["contracts[1].join.quorum", "must be > 0"],
        );
        refused(
            &fanout_at("{ rule = \"all\", quorum = 2 }"),
            &["contracts[1].join.quorum", "must be > 0"],
        );
        assert!(load(&fanout_at("{ rule = \"quorum\", quorum = 2 }")).is_ok());
        // Outcomes belong to judged stages; publish-issue belongs to an entry stage.
        refused(
            &changed(
                "produces = { \"report\" }, judged = false, fanout = false",
                "produces = { \"report\" }, judged = false, fanout = false, outcomes = { \"done\" }",
            ),
            &["outcomes", "draft", "no judgment"],
        );
        refused(
            &changed(
                "contracts = {\n    { stage = \"draft\", role = \"implementer\", produces = { \"report\" }, judged = false, fanout = false },\n    { stage = \"audit\", role = \"reviewer\", judged = true, fanout = false },",
                "contracts = {\n    { stage = \"draft\", role = \"implementer\", produces = { \"report\" }, judged = false, fanout = false },\n    { stage = \"audit\", role = \"reviewer\", judged = true, fanout = false, publishes = { \"publish-issue\" } },",
            ),
            &["publish-issue", "entry stage"],
        );
        refused(
            &changed(
                "contracts = {\n    { stage = \"draft\", role = \"implementer\", produces = { \"report\" }, judged = false, fanout = false },",
                "contracts = {\n    { stage = \"draft\", role = \"implementer\", produces = { \"report\" }, judged = false, fanout = false, publishes = { \"merge-pr\" } },",
            ),
            &["merge-pr", "never publishes a pull request"],
        );
    }

    #[test]
    fn selection_reports_zero_multiple_and_guard_errors_by_edge_and_label() {
        let loaded = load(BASE).expect("base loads");
        let facts = Facts::smoke(&loaded.template, "draft");
        match select_edge(&loaded.template, &loaded.source, &facts) {
            GuardDecision::Take { edge, .. } => {
                assert_eq!(edge.edge.as_deref(), Some("draft-audit"))
            }
            other => panic!("expected one edge, got {other:?}"),
        }

        // Zero eligible: both guards false under the verdict.
        let mut draft_facts = Facts::smoke(&loaded.template, "audit");
        draft_facts.verdict = Some(VerdictFacts {
            verdict: "loopBack".into(),
            outcome: "no-change".into(),
            word: "no-change".into(),
            judge_kind: "person".into(),
        });
        // `noChange` is true and `onAdvance` is false: exactly one (loop edge).
        match select_edge(&loaded.template, &loaded.source, &draft_facts) {
            GuardDecision::Take { edge, .. } => {
                assert_eq!(edge.edge.as_deref(), Some("audit-draft"))
            }
            other => panic!("expected the no-change edge, got {other:?}"),
        }
        // Make both guards true: multiple eligible is refused naming both.
        let both = BASE.replace(
            "    noChange = function(f)\n      return f.verdict ~= nil and f.verdict.outcome == \"no-change\"\n    end,",
            "    noChange = function(f) return true end,",
        );
        let both_loaded = load(&both).expect("both-guard fixture loads");
        let mut verdict_facts = Facts::smoke(&both_loaded.template, "audit");
        verdict_facts.verdict = Some(VerdictFacts {
            verdict: "advance".into(),
            outcome: "".into(),
            word: "advance".into(),
            judge_kind: "reviewer".into(),
        });
        match select_edge(&both_loaded.template, &both_loaded.source, &verdict_facts) {
            GuardDecision::Wait { reason, for_person } => {
                assert!(!for_person);
                assert!(reason.contains("more than one eligible edge"), "{reason}");
                assert!(reason.contains("audit-shipped"), "{reason}");
                assert!(reason.contains("audit-draft"), "{reason}");
                assert!(
                    reason.contains("passed") && reason.contains("no change"),
                    "{reason}"
                );
            }
            other => panic!("expected multiple-match refusal, got {other:?}"),
        }
        // A guard that errors aborts selection naming guard id, label and chunk line.
        let broken = BASE.replace(
            "    onAdvance = function(f)\n      return f.verdict ~= nil and f.verdict.verdict == \"advance\"\n    end,",
            "    onAdvance = function(f) return f.verdict.verdict == \"advance\" end,",
        );
        let broken_loaded = load(&broken);
        // Smoke facts for a judged stage have verdict present, so this loads;
        // an unjudged snapshot would error. Call it with no verdict explicitly.
        let broken_loaded = broken_loaded.expect("judged smoke has a verdict");
        let mut no_verdict = Facts::smoke(&broken_loaded.template, "audit");
        no_verdict.verdict = None;
        match select_edge(&broken_loaded.template, &broken_loaded.source, &no_verdict) {
            GuardDecision::Wait { reason, for_person } => {
                assert!(!for_person);
                assert!(reason.contains("guard `onAdvance`"), "{reason}");
                assert!(reason.contains("audit-shipped"), "{reason}");
                assert!(reason.contains("passed"), "{reason}");
                assert!(reason.contains("fixture:"), "{reason}");
            }
            other => panic!("expected a guard error refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_runaway_template_or_guard_stops_at_its_budget() {
        let started = Instant::now();
        let error = load("while true do end").expect_err("a runaway chunk is refused");
        assert!(error.contains("time budget"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the load budget stopped it rather than hanging: {:?}",
            started.elapsed()
        );
        let runaway_guard = BASE.replace(
            "always = function(f) return true end",
            "always = function(f) while true do end end",
        );
        let started = Instant::now();
        let error = load(&runaway_guard).expect_err("a runaway guard fails its smoke call");
        assert!(
            error.contains("guard `always` failed its smoke call"),
            "{error}"
        );
        assert!(error.contains("time budget"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the guard budget stopped it rather than hanging: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn frozen_source_hash_mismatch_refuses_rebinding() {
        let hash = source_hash(BASE);
        assert_eq!(
            frozen_source(Some(BASE), Some(&hash), "fixture").unwrap(),
            BASE
        );
        let mismatch =
            frozen_source(Some(BASE), Some("deadbeef"), "fixture").expect_err("mismatch refuses");
        assert!(mismatch.contains("hash mismatch"), "{mismatch}");
        assert!(mismatch.contains("deadbeef"), "{mismatch}");
        assert!(frozen_source(None, Some(&hash), "fixture").is_err());
        assert!(frozen_source(Some(BASE), None, "fixture").is_err());
    }
}
