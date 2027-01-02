//! zeron-proto — wire types shared by engine, UI, and RPC.
//!
//! Ported from zeron's `packages/control/src/wire.ts` + `packages/harness/src/types.ts`.
//! Context occupancy is replicated per chat; billing `Usage` remains a harness passthrough.

pub mod agent;
pub mod agent_messages;
pub mod annotation;
pub mod approval;
pub mod attachment_mentions;
pub mod authority;
pub mod automation;
pub mod bot_mention;
pub mod bot_thread;
pub mod bot_turn;
pub mod browser;
pub mod change_request_assessment;
pub mod chat_mentions;
pub mod cloud;
pub mod collaboration;
pub mod commitment;
pub mod decision;
pub mod delegation;
pub mod device_paths;
pub mod entities;
pub mod file_mentions;
pub mod invocation;
pub mod mcp;
pub mod motion;
pub mod plan_usage;
pub mod preset;
pub mod preview;
pub mod program_status;
pub mod projectless;
pub mod providers;
pub mod redact;
pub mod relay_gen;
pub mod reply_expectation;
pub mod run_errors;
pub mod send_mode;
pub mod shared_bot;
pub mod shared_redaction;
pub mod sidebar_pins;
pub mod skill;
pub mod spawn;
pub mod subbot;
pub mod tab_mentions;
pub mod task;
pub mod tool_output;
pub mod usage;
pub mod user_identity;
pub mod vault;
pub mod view;
pub mod voice;
pub mod workflow;
pub mod workspace;

pub use agent::*;
pub use approval::*;
pub use authority::*;
pub use automation::{
    Automation, AutomationRun, AutomationRunStatus, AutomationStatus, EventFilter, ExecutionThread,
    MISSED_GRACE_MINUTES, Trigger, TriggerKind, WhenMissed,
};
pub use bot_thread::{
    BotThreadLimits, LimitRange, MAX_PER_TASK_RANGE, OPEN_PER_BOT_RANGE, ResolvedThreadLimits,
};
pub use bot_turn::{TurnLabel, label_discipline, quote_labels};
pub use cloud::*;
pub use collaboration::{Collaboration, CollaborationStatus, DEFAULT_TURN_BUDGET, OutcomeMode};
pub use delegation::{
    CohortDisposition, CompletionWake, DelegatedInput, DelegatedStatus, DelegatedTask,
    DelegatedTaskView, DelegationBaseline, DelegationMode, DeliveryState, WakeItem, WakeKind,
    WakeNotice,
};
pub use entities::*;
pub use mcp::*;
pub use preset::*;
pub use preview::*;
pub use program_status::*;
pub use send_mode::{SendMode, SendModeStatus};
pub use shared_bot::*;
pub use shared_redaction::*;
pub use sidebar_pins::*;
pub use skill::{MAX_SHARED_SKILL_ID, SharedSkill, valid_shared_skill_id};
pub use spawn::*;
pub use subbot::{
    MAX_DESCRIPTION_BYTES, MAX_ROLE_BYTES, RoleBinding, Subbot, SubbotMemory, SubbotModel,
    SubbotScope, WORKER_ID_SEPARATOR, WORKER_NAME,
};
pub use task::{Task, TaskIssue, TaskStatus, TaskThread};
pub use usage::*;
pub use user_identity::*;
pub use vault::*;
pub use workflow::{
    ChildStatus, IMPLEMENTER_ROLE, MergeMode, REVIEWER_ROLE, Verdict, WorkflowArtifact,
    WorkflowRun, WorkflowScore, WorkflowStep, WorkflowThread, WorkflowVerdict,
};
pub use workspace::*;

/// Parse "0.2.12" (tolerating a `-suffix`/`+build` tail on the last part)
/// into a comparable triple — the fleet feature-gate primitive (device rows
/// stamp `Device::version` at boot). `None` for anything that doesn't lead
/// with three dotted integers, and gates treat `None` as "too old".
pub fn version_triple(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.trim().splitn(3, '.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch = parts.next()?;
    let patch: u64 = patch
        .split(['-', '+'])
        .next()
        .unwrap_or(patch)
        .parse()
        .ok()?;
    Some((major, minor, patch))
}
