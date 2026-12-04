//! Subbots: the identity a thread runs as (ADR 0046).
//!
//! A subbot is a bot entity that never speaks to the person. It has an
//! identity of its own — name, model configuration (with an explicit
//! "inherit the parent bot's model" choice), its own home directory of plain
//! markdown (instructions, `MEMORY.md` and `memory/`), attached shared skills,
//! MCP servers and a capability flag — and it acts only inside threads it is
//! given, speaking to other bots. It owns no user-facing chat and is never a
//! row of the sidebar.
//!
//! Every bot carries a default subbot, `worker`, that cannot be removed. It is
//! **implicit**: [`Subbot::worker`] synthesizes it, its home is the parent
//! bot's, it inherits the parent's model and capability, and a thread that
//! names no other subbot runs it — which is what an ordinary bot thread already
//! does. A bot that never configures a subbot therefore reads as it did before
//! the entity existed.
//!
//! Ownership is scope, like the model registry's shared/own entries: a bot's
//! own subbot answers only for that bot, a shared one answers for every bot
//! that binds it (one identity and one memory across those bots). The parent
//! bot stays the ceiling — the runner intersects a subbot's skills and MCP
//! servers with the acting bot's, so a shared subbot can never reach past the
//! bot it is running for.
//!
//! Retiring is a lifecycle, not a delete: [`Subbot::done_at`] keeps the row,
//! its home and its memory readable as reference, and a run that names a done
//! subbot is refused by name rather than quietly falling back to `worker`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{Bot, BotBinding};

/// How long a role name may be, in **bytes** (what the row actually holds). A
/// role is one short word (`implementer`, `reviewer`) a workflow template names
/// its stages by — never a sentence, and never a subbot's name.
pub const MAX_ROLE_BYTES: usize = 64;

/// One role a bot's workflows run, and the subbot that fills it (ADR 0046 §5,
/// issue #310).
///
/// The binding lives with the bot, not with a template: the template declares
/// the roles its stages need (`implementer`, `reviewer`), the bot says which
/// subbot answers for each, and a role with no binding falls back to the bot's
/// [`WORKER_NAME`] — which is what every thread did before subbots existed.
///
/// A binding is per workflow as well as per role, because two templates may
/// each name a `reviewer` and mean two different identities (issue #310): a
/// binding naming a template answers for that template alone, and one naming
/// none is the bot-wide fallback for that role name. Resolution is
/// `(template, role)` → `(role)` → the worker, so a template with no binding of
/// its own still runs what the bot said for the role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleBinding {
    /// The role, as a template spells it (`implementer`).
    pub role: String,
    /// The subbot that fills it: a bot's own, a shared one, or its implicit
    /// worker (`<botId>:worker`).
    pub subbot_id: String,
    /// The workflow template this binding answers for (its id, `development`
    /// or a template the bot wrote). Absent is the bot-wide fallback for the
    /// role name — what every template without a binding of its own runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

impl RoleBinding {
    /// The role as the row keeps it: trimmed, and refused by name when empty or
    /// longer than [`MAX_ROLE_BYTES`].
    pub fn clean_role(role: &str) -> Result<String, String> {
        let role = role.trim();
        if role.is_empty() {
            return Err("a role binding needs the role it fills (one word, like `reviewer`)".into());
        }
        if role.len() > MAX_ROLE_BYTES {
            return Err(format!(
                "`{role}` is longer than a role name may be ({MAX_ROLE_BYTES} bytes): a role is one \
                 short word a template names a stage by"
            ));
        }
        Ok(role.to_string())
    }

    /// The template a binding answers for, as the row keeps it: trimmed, and
    /// `None` when nothing was named — the bot-wide fallback, never a template
    /// called `""`. The id is the template file's stem (`development`), so it is
    /// one short word like a role; an empty or over-long one is refused by name
    /// rather than written as a binding that can never match.
    pub fn clean_template(template: Option<&str>) -> Result<Option<String>, String> {
        let Some(template) = template.map(str::trim).filter(|template| !template.is_empty()) else {
            return Ok(None);
        };
        if template.len() > MAX_ROLE_BYTES {
            return Err(format!(
                "`{template}` is longer than a workflow id may be ({MAX_ROLE_BYTES} bytes): a \
                 template is named by its file stem, one short word"
            ));
        }
        Ok(Some(template.to_string()))
    }

    /// Whether this binding answers for `template` (a template id) and `role`:
    /// both trimmed and case-insensitive, the way every person-typed name here
    /// matches. `template` of `None` asks for the bot-wide fallback alone.
    pub fn answers(&self, template: Option<&str>, role: &str) -> bool {
        if !self.role.trim().eq_ignore_ascii_case(role.trim()) {
            return false;
        }
        match (
            template.map(str::trim).filter(|template| !template.is_empty()),
            self.template.as_deref().map(str::trim).filter(|template| !template.is_empty()),
        ) {
            (Some(asked), Some(bound)) => asked.eq_ignore_ascii_case(bound),
            (None, None) => true,
            _ => false,
        }
    }
}

/// The name of the subbot every bot has and none can remove.
pub const WORKER_NAME: &str = "worker";

/// The separator between a bot's id and its implicit worker's id
/// (`<botId>:worker`): the worker is per bot, so its id is too.
pub const WORKER_ID_SEPARATOR: &str = ":worker";

/// Who a subbot answers for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubbotScope {
    /// One bot's own subbot: it answers only for the bot that owns it.
    Own,
    /// Account-level, like the registry's shared entries: it answers for every
    /// bot that binds it, with one identity and one memory.
    Shared,
}

impl SubbotScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Shared => "shared",
        }
    }
}

/// How a subbot is configured to run (ADR 0046 §2–3).
///
/// `inherit_parent` is an explicit choice, not the absence of one: a subbot
/// runs the parent bot's binding until somebody says otherwise, and saying so
/// switches it to `binding`, which is checked against the device's catalog when
/// it is written and again when a thread starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubbotModel {
    /// Run the parent bot's model configuration (the default, and what the
    /// implicit `worker` does).
    #[serde(default = "inherit_parent_default")]
    pub inherit_parent: bool,
    /// The model configuration this subbot runs instead, when it does not
    /// inherit. `None` with `inherit_parent: false` is a misconfigured subbot:
    /// the run is refused by name, never guessed at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<BotBinding>,
}

/// `true`: a subbot inherits the parent bot's model unless configured not to.
fn inherit_parent_default() -> bool {
    true
}

impl Default for SubbotModel {
    fn default() -> Self {
        Self {
            inherit_parent: true,
            binding: None,
        }
    }
}

impl SubbotModel {
    /// The binding this configuration runs under `bot`, or `None` when it says
    /// "not the parent's" without naming its own — refused by the caller, by
    /// name.
    pub fn resolve<'a>(&'a self, bot: &'a Bot) -> Option<&'a BotBinding> {
        if self.inherit_parent {
            Some(&bot.backend)
        } else {
            self.binding.as_ref()
        }
    }
}

/// What a subbot remembers between tasks (ADR 0046, amendment 2026-12-03).
///
/// Memory is part of the definition, not an afterthought: it is what makes a
/// subbot an identity rather than a prompt. The default is [`Self::Inherit`],
/// which is today's thread behaviour — the run reads and writes the parent
/// bot's `MEMORY.md` and `memory/` — so a subbot nobody configured costs the
/// bot nothing and knows what the bot knows.
///
/// The asymmetry is deliberate and restrictive-first: loosening a subbot's
/// memory later is one write, tightening one that has already read a bot's
/// knowledge is not undoable. Which policy a role gets is the role's business
/// (an implementer accumulates craft, a reviewer judges each task clean), and
/// that assignment lands with the management surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubbotMemory {
    /// The parent bot's memory: one folder, one knowledge base (the implicit
    /// `worker` always has this, and it is what a plain thread always had).
    #[default]
    Inherit,
    /// Its own memory, kept for as long as the subbot lives: what it learns
    /// about the work itself (craft) is its own, and knowledge specific to what
    /// one bot works on is scoped per (subbot × parent bot) under
    /// `memory/<parentBotId>/`, so a shared subbot never carries one bot's site
    /// facts into another's task.
    Own,
    /// No memory at all: nothing read, nothing written, every task judged from
    /// the evidence in front of it. Continuity *within* a task still lives in
    /// the task's own thread, which is transcript history, not memory.
    Off,
}

impl SubbotMemory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Own => "own",
            Self::Off => "off",
        }
    }
}

/// A subbot row: an identity that acts in threads and never talks to the
/// person (ADR 0046).
///
/// Its content — `BOTS.md` (instructions) and `MEMORY.md` + `memory/`
/// (knowledge) — stays plain files under `home`, exactly like a bot's, so a
/// person can edit them with any editor. The row syncs like a bot's, and `home`
/// points at the device-local folder that holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subbot {
    pub id: String,
    pub name: String,
    pub scope: SubbotScope,
    /// The bot that owns an [`SubbotScope::Own`] subbot. `None` on a shared one,
    /// and never changed after the row is made: ownership is what the row
    /// answers for, and re-scoping it would silently change who may use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_bot_id: Option<String>,
    /// The device that holds the subbot's home (and runs threads it acts in).
    pub device_id: String,
    /// Absolute path of the subbot's home directory on `device_id`. `None` on a
    /// row whose home has not been made there yet, and on every row written
    /// before the field existed (the engine falls back to
    /// `{data_dir}/bots/{id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// What it runs. A row from before the field existed inherits its parent,
    /// which is what every subbot did until somebody said otherwise.
    #[serde(default)]
    pub model: SubbotModel,
    /// What it remembers between tasks (ADR 0046, amendment 2026-12-03). A row
    /// from before the field existed inherits its parent's memory, which is
    /// what every subbot did until somebody said otherwise.
    #[serde(default)]
    pub memory: SubbotMemory,
    /// The shared skill library entries this subbot may use, by id, written
    /// whole. Clamped to the acting bot's own set at run time (ADR 0023/0046):
    /// a subbot is never wider than the bot it runs for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// The MCP servers this subbot may use, by server id, written whole and
    /// clamped to the acting bot's set at run time, like the skills.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<String>,
    /// The narrowest capability this subbot may be given: a read-only subbot
    /// builds its runs in a read-only sandbox (a reviewer's least capability,
    /// ADR 0025/0046). A subbot may be narrower than its parent, never wider.
    ///
    /// Enforced where the run is made (`DocHost::harness_for_turn`), not read
    /// hopefully: the thread it acts in is born `ReadOnly` and every turn is
    /// clamped to it, so nothing that reaches the chat can widen it.
    #[serde(default)]
    pub read_only: bool,
    /// Retired: kept as reference (row, home and memory readable), never a
    /// fallback. A run that names it is refused by name (ADR 0046 §1, #239).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

impl Subbot {
    /// The default `worker` subbot of `bot`: implicit, unremovable, inheriting
    /// the bot's home, model and capability. Never a stored row by itself —
    /// [`Self::is_worker`] is how the rest of the engine recognizes it, and a
    /// configured worker is this row re-asserted with overrides on top.
    pub fn worker(bot: &Bot) -> Self {
        Self {
            id: Self::worker_id(&bot.id),
            name: WORKER_NAME.to_owned(),
            scope: SubbotScope::Own,
            owner_bot_id: Some(bot.id.clone()),
            device_id: bot.device_id.clone(),
            // The worker's home is the parent bot's: one folder, one memory.
            home: bot.home.clone(),
            model: SubbotModel::default(),
            memory: SubbotMemory::Inherit,
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            read_only: false,
            done_at: None,
            created_at: bot.created_at,
            updated_at: None,
        }
    }

    /// The id of `bot_id`'s implicit worker.
    pub fn worker_id(bot_id: &str) -> String {
        format!("{bot_id}{WORKER_ID_SEPARATOR}")
    }

    /// Whether this is a bot's default `worker` — the reframing of today's
    /// plain thread execution.
    ///
    /// The reserved name says so, and so does the id it is given
    /// (`<botId>:worker`): a row carrying the worker's id is the worker even if
    /// its name was written to something else, so no stored row can ever become
    /// a second identity under the same id.
    pub fn is_worker(&self) -> bool {
        self.scope == SubbotScope::Own
            && (self.name == WORKER_NAME || self.id.ends_with(WORKER_ID_SEPARATOR))
    }

    /// Retired: kept for reference, refused as a run's actor.
    pub fn is_done(&self) -> bool {
        self.done_at.is_some()
    }

    /// Whether this subbot may act for `bot_id`: its own, or a shared one.
    pub fn serves(&self, bot_id: &str) -> bool {
        match self.scope {
            SubbotScope::Own => self.owner_bot_id.as_deref() == Some(bot_id),
            SubbotScope::Shared => true,
        }
    }

    /// The id whose home (and memory index key) this subbot runs in: the
    /// worker shares its parent bot's, every other subbot has its own.
    pub fn home_owner_id<'a>(&'a self, bot: &'a Bot) -> &'a str {
        if self.is_worker() {
            &bot.id
        } else {
            &self.id
        }
    }

    /// The id of the folder whose `MEMORY.md` and `memory/` a run of this
    /// subbot reads and writes, or `None` when it keeps no memory (ADR 0046,
    /// amendment 2026-12-03): the parent bot for [`SubbotMemory::Inherit`], its
    /// own home for [`SubbotMemory::Own`], nothing for [`SubbotMemory::Off`].
    pub fn memory_owner_id<'a>(&'a self, bot: &'a Bot) -> Option<&'a str> {
        match self.memory {
            SubbotMemory::Inherit => Some(&bot.id),
            SubbotMemory::Own => Some(&self.id),
            SubbotMemory::Off => None,
        }
    }

    /// Whether this subbot keeps knowledge about one bot's work apart per bot:
    /// an `own` subbot that is shared accumulates craft of its own but files
    /// what it learns about one bot's sites under that bot's id, so it cannot
    /// carry them into another bot's task.
    pub fn scopes_memory_by_bot(&self) -> bool {
        self.memory == SubbotMemory::Own && self.scope == SubbotScope::Shared
    }

    /// The binding this subbot runs under `bot`, or `None` when it is
    /// misconfigured (it named no model and refused the parent's) — the caller
    /// refuses the run by name rather than guessing.
    pub fn binding<'a>(&'a self, bot: &'a Bot) -> Option<&'a BotBinding> {
        self.model.resolve(bot)
    }

    /// The shared skills this subbot may use when it acts for `bot`: its own
    /// list, intersected with the bot's, so a shared subbot can never reach a
    /// skill its parent bot does not hold. The worker inherits the bot's set.
    pub fn skills_for(&self, bot: &Bot) -> Vec<String> {
        if self.is_worker() {
            return bot.skills.clone();
        }
        self.skills
            .iter()
            .filter(|id| bot.uses_skill(id))
            .cloned()
            .collect()
    }

    /// The MCP servers this subbot may use when it acts for `bot`, clamped like
    /// [`Self::skills_for`]. The worker inherits the bot's set.
    pub fn mcp_servers_for(&self, bot: &Bot) -> Vec<String> {
        if self.is_worker() {
            return bot.mcp_servers.clone();
        }
        self.mcp_servers
            .iter()
            .filter(|id| bot.uses_mcp_server(id))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HarnessId;

    fn bot() -> Bot {
        Bot {
            id: "ada".into(),
            name: "Ada".into(),
            device_id: "device-1".into(),
            home: None,
            backend: BotBinding {
                harness: HarnessId::Mock,
                model: Some("mock-1".into()),
                reasoning: None,
            },
            conversation_chat_id: None,
            projects: Vec::new(),
            skills: vec!["rust".into()],
            mcp_servers: vec!["github".into()],
            roles: Vec::new(),
            created_at: Utc::now(),
            updated_at: None,
            archived_at: None,
        }
    }

    #[test]
    fn a_model_inherits_the_parent_unless_it_says_otherwise() {
        let bot = bot();
        let worker = Subbot::worker(&bot);
        assert_eq!(worker.binding(&bot), Some(&bot.backend));
        let inherited: SubbotModel = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(inherited.inherit_parent);
        let owned = SubbotModel {
            inherit_parent: false,
            binding: None,
        };
        assert_eq!(owned.resolve(&bot), None, "refused, never guessed");
    }

    #[test]
    fn the_worker_is_per_bot_and_owns_the_parents_home() {
        let bot = bot();
        let worker = Subbot::worker(&bot);
        assert_eq!(worker.id, "ada:worker");
        assert_eq!(Subbot::worker_id("bob"), "bob:worker");
        assert!(worker.is_worker());
        assert!(worker.serves("ada"));
        assert!(!worker.serves("bob"));
        assert_eq!(worker.home_owner_id(&bot), "ada");
        assert_eq!(worker.skills_for(&bot), vec!["rust".to_string()]);
        assert_eq!(worker.mcp_servers_for(&bot), vec!["github".to_string()]);
    }

    #[test]
    fn a_shared_subbot_is_clamped_to_the_acting_bot() {
        let bot = bot();
        let shared = Subbot {
            id: "reviewer".into(),
            name: "reviewer".into(),
            scope: SubbotScope::Shared,
            owner_bot_id: None,
            device_id: "device-2".into(),
            home: None,
            model: SubbotModel::default(),
            memory: SubbotMemory::Inherit,
            skills: vec!["rust".into(), "go".into()],
            mcp_servers: vec!["github".into(), "jira".into()],
            read_only: true,
            done_at: None,
            created_at: Utc::now(),
            updated_at: None,
        };
        assert!(shared.serves("anyone"));
        assert_eq!(shared.home_owner_id(&bot), "reviewer");
        assert_eq!(shared.skills_for(&bot), vec!["rust".to_string()]);
        assert_eq!(shared.mcp_servers_for(&bot), vec!["github".to_string()]);
    }

    #[test]
    fn memory_is_part_of_the_definition_and_defaults_to_the_parents() {
        let bot = bot();
        // The worker, and any subbot nobody configured: one knowledge base with
        // the bot, which is what a plain thread always read (amendment
        // 2026-12-03).
        assert_eq!(Subbot::worker(&bot).memory, SubbotMemory::Inherit);
        assert_eq!(Subbot::worker(&bot).memory_owner_id(&bot), Some("ada"));
        let unconfigured: SubbotMemory = serde_json::from_value(serde_json::json!(null))
            .unwrap_or_default();
        assert_eq!(unconfigured, SubbotMemory::Inherit);

        let mut subbot = Subbot::worker(&bot);
        subbot.id = "implementer".into();
        subbot.name = "implementer".into();
        subbot.scope = SubbotScope::Shared;
        subbot.memory = SubbotMemory::Own;
        // Its own memory, and — because it is shared — site knowledge kept
        // apart per bot it works for.
        assert_eq!(subbot.memory_owner_id(&bot), Some("implementer"));
        assert!(subbot.scopes_memory_by_bot());

        // An own subbot belongs to one bot, so its knowledge has nowhere else
        // to travel: one folder, no per-bot split.
        subbot.scope = SubbotScope::Own;
        subbot.owner_bot_id = Some("ada".into());
        assert!(!subbot.scopes_memory_by_bot());

        // A reviewer-type subbot remembers nothing: nothing to read, nothing to
        // write, every task judged from the evidence in front of it.
        subbot.memory = SubbotMemory::Off;
        assert_eq!(subbot.memory_owner_id(&bot), None);
        assert!(!subbot.scopes_memory_by_bot());

        // The wire spelling, camelCase like the rest of the row.
        assert_eq!(
            serde_json::to_value(SubbotMemory::Own).unwrap(),
            serde_json::json!("own")
        );
        assert_eq!(
            serde_json::to_value(SubbotMemory::Off).unwrap(),
            serde_json::json!("off")
        );
        assert_eq!(SubbotMemory::Inherit.as_str(), "inherit");
    }

    #[test]
    fn the_row_uses_wire_safe_names_and_tolerates_older_peers() {
        let subbot = Subbot {
            id: "reviewer".into(),
            name: "reviewer".into(),
            scope: SubbotScope::Own,
            owner_bot_id: Some("ada".into()),
            device_id: "device-1".into(),
            home: None,
            model: SubbotModel::default(),
            memory: SubbotMemory::Inherit,
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            read_only: true,
            done_at: None,
            created_at: Utc::now(),
            updated_at: None,
        };
        let value = serde_json::to_value(&subbot).unwrap();
        assert_eq!(value["scope"], serde_json::json!("own"));
        assert_eq!(value["readOnly"], serde_json::json!(true));
        assert!(value.get("doneAt").is_none());
        // A row from before `readOnly`/`model` existed still decodes.
        let old: Subbot = serde_json::from_value(serde_json::json!({
            "id": "reviewer",
            "name": "reviewer",
            "scope": "shared",
            "deviceId": "device-1",
            "createdAt": "2026-12-03T00:00:00Z",
        }))
        .unwrap();
        assert!(old.model.inherit_parent);
        assert!(!old.read_only);
        assert!(old.owner_bot_id.is_none());
    }
}
