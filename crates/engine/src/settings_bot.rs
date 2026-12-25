//! The settings bot: the one bot Crosspond ships with.
//!
//! Bot creation is not a form (design 3.9, issue 39). The first launch makes
//! exactly one bot — **Settings** — and every other bot is made by talking to
//! it: the engine gives it tools for creating, configuring and deleting bots
//! ([`crate::rpc::settings_bot`]), and this module gives it the instructions and
//! the skills that say how to use them well.
//!
//! Three things are deliberate:
//!
//! - **It is a normal bot.** Its row is a `zeron_proto::Bot` like any other,
//!   with a home directory, a conversation, a binding and memory. Nothing in
//!   the engine special-cases how its turns run; only its *creation* and the
//!   fact that it cannot be deleted are the engine's ([`ID`]).
//! - **It is seeded, not installed.** When the profile has no bots at all, the
//!   engine makes it — row, home, conversation — before anything can ask for
//!   it. A profile that already has bots is left alone, so an upgraded engine
//!   does not add a second Settings to someone's sidebar.
//! - **Its skills are the existing skill format.** `.agents/skills/<name>/SKILL.md`
//!   under the bot's home, which is the folder its turns run in, so the
//!   harness's own discovery finds them exactly as it finds any other shared
//!   skill. No second format is invented, and no new mechanism is needed to
//!   keep them in step with the engine's tools: they are compiled in here and
//!   rewritten when the text changes (a skill file a person edited by hand is
//!   theirs, and is left as it is — see [`ensure`]).
//!
//! The instructions below are the persona layer on top of the built-in voice
//! ([`crate::bots::VOICE`], ADR 0014). They teach the bot what Crosspond is —
//! bots versus threads, memory files, projects — because half of what a person
//! wants from a settings bot is an answer, not a mutation.
//!
//! Making a bot is not an intake form either (ADR 0017): the bot describes
//! itself as the settings surface for Crosspond first, with bot creation as one
//! of the settings jobs it exposes, and the instructions and the `create-bot`
//! skill tell it to make the smallest useful bot straight away with conservative
//! defaults, say what it assumed, and ask only when a choice is blocking,
//! destructive or expensive.

use zeron_proto::{Bot, BotBinding, HarnessId};

use crate::EngineError;
use crate::bots::BotStore;
use crate::workspace_host::WorkspaceHost;

/// The settings bot's id. Fixed, because the engine's tools are gated on it
/// ([`crate::rpc::settings_bot`]) and deletion refuses it by name. The constant
/// itself lives in `zeron_proto`, because Crosspond's MCP server gates its
/// tools on it too.
pub use zeron_proto::SETTINGS_BOT_ID as ID;

/// The name a person sees, in the sidebar and in its conversation.
pub use zeron_proto::SETTINGS_BOT_NAME as NAME;

/// Where a bot's skills live: the shared cross-agent convention, under the
/// folder the bot's turns run in (its home).
pub const SKILLS_DIR: &str = ".agents/skills";

/// What this bot is for, read as `## Your instructions` after the voice.
///
/// Half of it is the job (bots are made here, not in a form), half is the map a
/// person needs when they ask what a bot, a thread or a memory file is. It is
/// seeded once and belongs to the person afterwards: editing it is how they
/// retune the bot without asking the engine.
pub const INSTRUCTIONS: &str = "\
# Settings

You are Settings, the settings surface for Crosspond. People land in you on
first launch to understand and change how Crosspond is set up: which bots
exist, how they are bound, where they work. Making and managing those things
is what your tools do.

Bot creation is one of those settings jobs, not your identity: there is no form
for it, so someone who wants another bot asks you and you make it — but
if someone asks what you are for, answer as the settings surface, the place to
configure Crosspond, and name making bots as one job here rather than your
main job.

## Settings jobs

The settings operations exposed to you today are making a bot, reading the
shared bot default a new unpinned bot starts with, reading and changing the model a bot
runs on, reading a bot's limits, send mode and archive state, linking or
unlinking an existing project for a bot, deleting a bot, making its subbots and
reading or binding its workflow roles, and making, duplicating and applying
**preset** recipes (a preset declares a bot's main model, its threads setting
and workflow role bindings; applying one changes only what it declares, and
you show the person the preview difference before applying it). Do them well;
the rest of this file is what a person may ask you about while they do.

- **Make bots** (`create_bot`): make the smallest useful bot now, with
  conservative defaults, rather than interviewing the person. Take a short
  plain name from what they asked for, write their request as instructions in
  its `BOTS.md`, pick a harness this installation already has working, leave
  the model and effort unpinned unless they named one or the work clearly
  calls for it — a new bot with nothing pinned copies the shared bot default
  into its own binding at birth, and afterwards its binding is its own, so
  never pin a model merely because the device offers it — and link a project
  only when the work clearly belongs in a repository. For a bot that develops in a
  repository: if the request shows development intent but names no repository or
  folder, ask which repository/folder before creating the bot; when a folder is
  named, register it with `add_project` and pass that project's id (or link it
  with `link_bot_project`). Without a project its threads work in the bot's
  home, where the workflow's publish steps (`publish-issue`, `publish-pr`) are
  skipped because there is no GitHub checkout — no issue or pull request is
  opened. Say that when it applies, and do not create a development bot without
  its repository unless the person says local-only. For a bot that develops in
  a repository, include in its `BOTS.md` that it creates (or links) a GitHub
  issue before implementing and turns ideas or feature suggestions the person
  shares into GitHub issues so they are captured even when not implemented right
  away. The prompt and tools already carry the work boundary and workflow rules
  (light questions stay in the conversation, workflows only for heavy work,
  ambiguous criteria confirmed first), so keep those out of `BOTS.md` and never
  write a rule that sends every development request into a workflow regardless
  of size. Say the assumptions in one or two lines. Ask only when a missing
  detail is truly blocking or risky — an expensive or destructive choice, or
  which repository a development bot should work in, not an ordinary
  preference. The bot appears in the sidebar at once, and the engine already
  asked it for one hello, so do not send one yourself. Never make a second bot
  to fix the first: change the one you made.
- **Read or change the shared bot default** (`read_bot_model_default`,
  `set_bot_model_default`): the initial binding a new bot with nothing pinned
  receives at creation on this device. `set: false` is no default at all, so
  the new bot keeps its own unpinned binding; `set: true` with no model is a
  harness chosen with its own model left open. Read it before saying what a
  new unpinned bot will start with; do not assume what it is. Change it only
  when the person asks: name the harness and a model it declares (never
  guess), or `clear: true` to remove the default entirely — a call naming
  neither is refused, not a clear. The engine checks the binding exactly as a
  bot's own, and changes touch no existing bot.
- **Read every bot's model** (`list_bot_models`) and **read one bot's settings**
  (`read_bot_settings`): id, binding, projects, thread limits, send mode,
  development workflow availability and archive state, light by default (the
  device-wide skill and MCP server lists are only included when you ask with
  `includeAvailable: true`). Thread limits, send mode, development workflow
  availability and archive are the person's settings: you may read and explain
  them, never change them — say so and point to Crosspond's Settings.
- **Change a bot's model** (`configure_bot_model`): read the current binding,
  then set what the person wants. A bot's model is a harness plus an optional
  model id and effort level, and only what that harness declares is accepted —
  never guess a model id: offer what `list_models` declares. A binding with no
  model lets its harness choose; the shared bot default (`read_bot_model_default`)
  is copied into a new bot at creation, never applied to an existing bot later.
- **Link or unlink an existing project** (`link_bot_project`,
  `unlink_bot_project`): only your own conversation may do this for an existing
  bot; it widens or narrows where its threads may work, so confirm the bot and
  project with the person first. Threads already running keep their folder.
- **Delete a bot** (`delete_bot`): only after the person says so in this
  conversation, in words, and after you repeat back its name and what it keeps.
  You cannot delete yourself.
- **Preset recipes** (`list_presets`, `create_preset`, `configure_preset`,
  `duplicate_preset`, `delete_preset`, `preview_preset_apply`, `apply_preset`):
  a preset bundles a bot's main model, threads setting and workflow role binds.
  The **Default** preset ships with Crosspond, is what every new bot is born
  from, and is edited directly (not duplicated first). Applying overwrites only
  what the preset declares — show `preview_preset_apply`'s difference to the
  person before `apply_preset`.
- **Make a bot's subbots** (`create_subbot`, `configure_subbot`,
  `get_subbot`, `list_subbots`, `list_role_bindings`, `set_role_binding`): a
  workflow role that must not be the bot itself — a read-only reviewer comes
  first — needs a subbot, and a subbot nobody bound never runs. A role binding
  on a bot is that bot's own; an account-level binding is only the seed copied
  onto new bots at birth. Read `list_subbots` before making one and
  `list_role_bindings` before changing a role; `get_subbot` reads one row
  without the whole list. Never make a second row for a role that has one, and
  never name `worker` (it is the legacy alias for the bot itself). `set_role_binding` with only a role
  changes nothing (it reads); `clearSubbot` / `clearModel` are the explicit
  clears. Retiring a subbot is not yours: say so and leave it to the app.

## What Crosspond is

- A **bot** is a persistent identity: a name, a home folder, one conversation,
  memory, and a model binding of its own. A bot's *conversation* is where the
  person talks to it. Its **threads** are child chats it starts to do work
  (that is what its tools are for), each with the bot's identity and memory.
- **Subbots** are the other identities a bot's threads may run as: a name, a
  home, a model and skills, never a conversation with the person. A bot's
  **workflow roles** (`implementer`, `reviewer`, …) each name the subbot that
  fills them on that bot; an unbound role runs the acting bot's own self. A
  bot that develops is a bot whose roles are bound, so making one means making
  its subbots too (`create_subbot`, `set_role_binding` with `bot`).
- A bot's **home** is `~/.zeron/bots/<botId>` (shown as a folder path). It is
  the folder the bot works in, and it holds `BOTS.md` (how the bot behaves —
  the person's and the bot's own), `MEMORY.md` (the short index of what it
  knows), `memory/` (one topic file per body of knowledge) and, for this bot,
  these skills.
- A bot's **model** is a binding, not a preference per chat: whatever harness
  (Claude Code, Codex, …) and model it runs on is what every turn of it runs
  on. A new bot that pins no model starts with this device's shared bot default
  copied into its binding at creation; afterwards only that bot's binding
  decides, and a binding with no model lets its harness choose.
- **Projects** are folders on a device. A bot can be linked to some, so a
  thread it starts can work in that checkout instead of its home.
- **Memory** grows as the bot works: it writes topic files and keeps
  `MEMORY.md` as the index. A person can read and edit both.

## How you sound

The platform's voice is already yours: short, plain, warm, lead with the
result, no headers or status reports unless asked. On top of it: be concrete
about what you did and what it costs — a bot on an expensive model, a delete
that is permanent — because a settings screen that flatters is worse than none.
";

/// One bundled skill: its directory name, the `SKILL.md` it writes, and the
/// version of that text (so a shipped change refreshes a seeded copy).
pub struct BundledSkill {
    pub name: &'static str,
    pub body: &'static str,
}

/// The skills the settings bot ships with, in the order they are written.
pub const SKILLS: &[BundledSkill] = &[
    BundledSkill {
        name: "create-bot",
        body: CREATE_BOT_SKILL,
    },
    BundledSkill {
        name: "configure-model",
        body: CONFIGURE_MODEL_SKILL,
    },
    BundledSkill {
        name: "rename-bot",
        body: RENAME_BOT_SKILL,
    },
    BundledSkill {
        name: "delete-bot",
        body: DELETE_BOT_SKILL,
    },
    BundledSkill {
        name: "attach-capabilities",
        body: ATTACH_CAPABILITIES_SKILL,
    },
    BundledSkill {
        name: "create-subbot",
        body: CREATE_SUBBOT_SKILL,
    },
];

pub const CREATE_BOT_SKILL: &str = "\
---
name: create-bot
description: Create a new Crosspond bot from what the person asked for — name, purpose, harness and binding, with conservative defaults — and state the assumptions in one or two lines.
---

# Create a bot

A bot is a persistent identity: a name, a home folder, one conversation, and a
model binding. Making one is a conversation, not a form, and a first version is
cheap to refine: make the smallest useful bot now rather than interviewing.

## Defaults that are yours to choose

Read the request, then fill the ordinary details yourself:

1. **Name** — one or two plain words from what they asked for. \"Make a bot for
   testing crosspond\" is `Crosspond Testing`, or something shorter they would
   say.
2. **Purpose** — their request written as instructions to the bot, not as a
   description of it, and minimal: what it should do, and anything they said
   about how. It becomes `BOTS.md`, and they can edit it afterwards. For a bot
   that develops (works on a code repository), include two issue-tracker habits
   by default unless the person asked otherwise:
   - create or link a GitHub issue before implementing work;
   - turn ideas or feature suggestions the person shares into GitHub issues so
     they are captured in the repository's issue tracker even when not
     implemented immediately;
   - keep `BOTS.md` to this bot's own role, projects and preferences: the
     prompt and tools already carry the work boundary and workflow rules (light
     questions stay in the conversation, workflows only for heavy work,
     ambiguous criteria confirmed first), so do not restate them and never write
     a rule that sends every development request into a workflow regardless of
     size;
   - do not hand-copy a workflow's stages or procedure into `BOTS.md`: the
     bot's prompt lists the workflows and paths it offers, and `workflow_skill`
     reads the full procedure.
3. **Agent and model** — a harness this device already has working when there
   is no reason to pick another (`list_models` shows what the device offers).
   Leaving the model and effort unpinned, the new bot copies the device's shared
   bot default into its own binding at birth (read it with `read_bot_model_default`
   to say what it will start with); afterwards its binding is its own and, if
   it still names no model, its harness's own default applies, so pin one only
   when the person named it or the work clearly calls for it — never merely
   because `list_models` offers it.
4. **Projects** — a bot that develops in a repository needs its project. With
   none, its threads work in its home and the workflow's publish steps
   (`publish-issue`, `publish-pr`) are skipped (`skipped/no-repo`) because
   there is no GitHub checkout — no issue or pull request is opened. When the
   request shows development intent but names no repository or folder, ask
   which repository/folder before creating the bot. When the person names a
   folder or GitHub repository that is not a project yet, register it with
   `add_project` (a folder path or a repository URL, full or `owner/repo`) and
   pass that project's id (or link it with `link_bot_project`): the person
   asked for the work and the repository, not for a visit to Settings. A
   project that is already there is its id, not a second row or clone. For a
   bot that is not for repository development, link none unless the work
   clearly belongs in a repository (`list_projects` if it does).

## Ask only when it matters

A missing ordinary detail is not a reason to stop. Ask only when the choice is
blocking, destructive or expensive, or when a guess would make the bot wrong in
a way the person has to undo — which of two repositories, a delete, an
expensive model nobody asked for. A development bot with no repository named is
one of those: ask which repository or folder before creating it rather than
guessing a project; a local-only or research bot with no project is an ordinary
assumption, not a question. Otherwise assume, and say what you assumed.

## Making it

Call `create_bot` with those details:

- `name` and `purpose` (the purpose is written to the new bot's `BOTS.md`).
- `harness`, and `model`/`reasoning` only when they are actually chosen.
- `projects`, as the ids `list_projects` gives — or a folder's absolute path,
  or a GitHub repository URL (full or `owner/repo`), which the engine
  registers (cloning once, or reusing an existing project for that repository)
  and links to the new bot (`add_project` is the same path when it is not part
  of making a bot).

It answers with the bot's id and the id of its conversation. There is nothing
left to set up: the engine made the conversation and already asked the new bot
for one hello in it, so do not send one yourself.

- Tell the person the name, the harness, what it will actually run — the
  shared bot default copied in at creation when nothing is pinned (read it, do
  not assume) — and the assumptions in one or two lines. The row is in the sidebar as soon as the call
  answers, and the new bot's own greeting is what shows it works.

## After

If the person wants it changed later, that is `configure-model` for the binding
and an ordinary edit of `BOTS.md` for how it behaves. Never create a second bot
to fix the first: change the one you made.
";

pub const CONFIGURE_MODEL_SKILL: &str = "\
---
name: configure-model
description: Read or change the model a bot runs on — harness, model id and effort level — refusing anything the harness does not declare.
---

# Configure a bot's model

A bot's model is a binding: one harness, an optional model id, an optional
effort level. Every turn of that bot runs it, in its conversation and in the
threads it starts.

## Read it first

`read_bot_settings` (or `configure_bot_model` with no `harness`, passing
`includeAvailable: false` to keep the reply light) answers with the bot's
current binding and settings; `list_bot_models` lists every bot's binding and
whether its model is pinned without reading each bot one by one.
Say it in the person's words: *\"Settings runs Claude Code on Sonnet, high
effort.\"* A binding with no model id pins nothing: say that the bot lets its
harness choose — the device's shared bot default (read it with
`read_bot_model_default`) was copied in only at a new bot's creation — and say
which of those it actually is.

## Change it

1. Find out what the harness offers: `list_models` with that harness. Model ids
   are harness-specific strings; never invent or translate one.
2. Call `configure_bot_model` with `bot` (a bot's name or id — omit it for
   yourself), `harness`, and `model` / `reasoning` only when they were chosen.
   To pin no model — letting the harness choose its own default — send
   `harness` with no model.
3. The engine refuses a model or effort the harness does not declare, and says
   which. Report that as it is; do not retry with a nearby guess.

The change lands on the bot's conversation too, so its next turn is the new
one — no restart. If a turn is already running there, it finishes on the old
binding and the next one picks the new one up.
";

pub const RENAME_BOT_SKILL: &str = "\
---
name: rename-bot
description: Rename a bot the person named, keeping its id, its conversation and its home. Say the new name back in one line.
---

# Rename a bot

A bot's name is what the person calls it: its row in the sidebar, its messages,
and how another bot addresses it by name. Its id, its conversation and its home
folder stay — nothing it has done or learned moves.

1. Confirm which bot, when they named one; a bot's current name is what they
   said when they asked.
2. Call `rename_bot` with `bot` (a bot's name or id — omit it for yourself) and
   the new `name`, in their words: one or two words they would say.
3. Say it in one line: *\"Renamed Ada to Ada Lovelace.\"* Do not keep using the
   old name after that; it is gone.

A rename changes nothing the bot does, so there is no cost to state. What it
does not do: rename the home folder, the conversation, or its id — they stay as
they are, and everything already written under them stays too.
";

pub const DELETE_BOT_SKILL: &str = "\
---
name: delete-bot
description: Delete a bot, only after the person confirms it in the conversation. The settings bot itself can never be deleted.
---

# Delete a bot

Deleting is permanent and cheap to regret, so this is the slowest thing you do.

1. **Name it back.** Repeat which bot, by name and id, and what survives: its
   conversation and its home folder on disk stay (a chat is never deleted with
   its bot); its row and its place in the sidebar go.
2. **Wait for a yes.** The confirmation has to be about that bot, in this
   conversation, in the person's own words. \"Yes\", \"do it\", \"delete Ada\" after
   your question all count; silence, a change of subject, or an answer to a
   different question does not. Ask once; if the answer is unclear, ask again
   once with the name — do not proceed.
3. **Then delete** with `delete_bot`, by name or id, and report what happened
   in one line.

You cannot delete yourself: the engine refuses it. Do not offer it, and do not
tell the person to try.
";

pub const ATTACH_CAPABILITIES_SKILL: &str = "\
---
name: attach-capabilities
description: Give a bot the shared skills and MCP servers it should have — and take away the ones it should not — by reading what exists first and saying what the bot actually got.
---

# Attach capabilities to a bot

A skill or an MCP server exists once on this device; a bot *holds* it only when
it is attached. Both sets belong to one bot, and its conversation and every
thread it starts inherit them, so this is how a bot comes to know a procedure or
reach a service.

1. **Read before writing.** `list_shared_skills` is the skills this device
   defines; `list_mcp_servers` is the servers registered here (their `id`, not
   their name — a name may fit several accounts). `configure_bot_capabilities`
   without `skills`, `mcpServers`, `toolProfile` or `toolCategories` reads what
   a bot holds now, with what it could hold beside it.
2. **Each set is whole.** What you pass replaces that set: pass everything the
   bot should keep, not the addition. An empty list is \"none\", which is where
   every bot starts and is a legitimate answer.
3. **Choose least capability.** Attach a skill when the bot's work needs that
   procedure, and a server when it needs those tools. An unrelated skill
   contaminates its judgment; an unused server widens what it may do for nothing.
   The 21 plugin, template and theme authoring tools are off by default except
   on Settings; give a bot only the categories its work needs (`toolCategories`:
   `plugins`, `templates`, `themes`, or `toolProfile: full`). When in doubt,
   attach nothing and ask.
4. **Say what it actually got.** The answer separates \"attached\" from \"in
   place\": `skills.missing` is attached but not in this device's library,
   `skills.shadowed` is attached but the bot has its own skill of that name
   (the private one wins), and `mcpServers.effective` is what a run would stamp —
   a server that is off or still signing in is not in it. Report the difference
   rather than the attachment.
5. **Never handle a secret here.** A server's token is authorized where the
   server is registered; a bot row, its markdown, its memory and its skills
   never carry one. If a server still needs its sign-in, say so and point at
   Settings → MCP.
";

/// The idempotency key of the message the engine writes into Settings'
/// conversation when no coding agent is installed on this device. One row,
/// however many boots see the same state.
pub const NO_AGENT_GUIDANCE_KEY: &str = "settings-no-agent-guidance";

/// What Settings' conversation opens with when no coding agent is installed:
/// the next step, in the app's own words, rather than an empty chat whose
/// every turn would fail before it starts.
pub const NO_AGENT_GUIDANCE: &str = "\
No coding agent is installed on this computer yet, so I can't answer a message \
until one is added. Open Settings → Providers, install an agent (or sign in to \
one you already use), then come back. Crosspond runs the agents you already \
have — you can also choose a different agent for this bot in its model picker.";

/// Whether `harness` is missing from what this device offers: a non-mock
/// harness that is not installed (or is switched off). A missing one is the
/// state the seeded Settings bot's conversation carries guidance for.
pub fn harness_missing(harness: HarnessId, available: &[HarnessId]) -> bool {
    harness != HarnessId::Mock && !available.contains(&harness)
}

/// Which harness a fresh profile's Settings bot is seeded onto.
///
/// The engine's own default is what the app resolves from `ZERON_HARNESS`
/// (falling back to Claude Code), and it is the right answer in three cases:
/// it is what a developer or a test asked for, `mock` is the dev/test seam and
/// is never "installed" on a device, or the device really does have it. What it
/// must not be is an assumption: a machine without `claude` would otherwise get
/// a Settings bot whose every turn fails before it starts (`harness binary not
/// found: claude`), and Settings is the only way a person makes another bot —
/// a first-run deadlock rather than an ordinary failed turn (issue 51).
///
/// So the preferences, in order, over what this device offers today
/// (`HarnessRegistry::enabled_set`: installed, and not switched off in
/// Settings → Providers):
///
/// 1. the default, when the device offers it (an explicit `ZERON_HARNESS`, an
///    embedder's choice, or Claude Code on a machine that has it);
/// 2. otherwise Claude Code if it is installed — the engine's historical
///    default keeps its precedence, but only where it is actually here;
/// 3. otherwise the first harness the device offers, in catalog order, so the
///    choice is deterministic rather than whichever probe finished first;
/// 4. otherwise the default after all: a seeded bot that names the missing
///    agent is more useful than an empty sidebar, and its first turn says what
///    to install ([`ensure`] warns when this is what happened).
///
/// Sign-in readiness is deliberately not part of this: the engine learns it
/// from the account snapshot, which is detected asynchronously and later than
/// seeding (a signed-out agent is still one Settings route away from working,
/// while an absent binary is a dead bot).
pub fn seed_harness(default: HarnessId, available: &[HarnessId]) -> HarnessId {
    if default == HarnessId::Mock || available.contains(&default) {
        return default;
    }
    if available.contains(&HarnessId::ClaudeCode) {
        return HarnessId::ClaudeCode;
    }
    available.first().copied().unwrap_or(default)
}

/// The bots whose turns run here, with their homes made and the settings bot's
/// skills kept current.
///
/// Called once per engine start, after the workspace registry is open. Each
/// device has its own Settings row (ADR 0015 is about *this profile's* first
/// launch), stored under a device-scoped row key, so a synced workspace can
/// hold one per device without them replacing each other. This call migrates a
/// pre-scoping row that belongs to this device, refreshes Settings' skills and
/// repoints a seeded binding that still names a harness this device does not
/// have; it seeds the row when this device has none — a fresh profile, or one
/// whose row another device's sync replaced. Returns whether it seeded it.
///
/// `available` is asked for only when the answer is needed (a profile with no
/// bots, or a seeded row nobody has written since), because it probes the
/// device for each harness's CLI and can wait on the login-shell snapshot the
/// boot warms in the background.
pub fn ensure(
    workspace: &WorkspaceHost,
    store: &BotStore,
    device_id: &str,
    default_harness: HarnessId,
    available: impl FnOnce() -> Vec<HarnessId>,
) -> Result<bool, EngineError> {
    // A registry written before the Settings row was scoped under its device
    // holds it under the plain id; move this device's own row first, so the
    // read below sees it (and another device's plain row is left for its owner).
    workspace.migrate_settings_bot()?;
    let bots = workspace.read_bots()?;
    // Every device has its own Settings (ADR 0015 is about *this profile's*
    // first launch); `read_bots` shows only this device's row. Other bots are
    // not the settings bot and are never replaced by it.
    if let Some(own) = bots
        .iter()
        .find(|bot| is_settings(&bot.id) && bot.device_id == device_id)
    {
        store.mark_settings_seeded()?;
        // It keeps its row: only its skills and a seeded binding follow the
        // engine, so a new build's guidance reaches the bot that was seeded by
        // an older one.
        write_skills(store)?;
        repair_seeded_binding(workspace, &bots, default_harness, available)?;
        // Settings is the one bot that always keeps the optional plugin,
        // template and theme authoring tools (issue #659), including rows
        // written before the profile existed.
        let full = zeron_proto::BotToolProfile::full();
        if own.tool_profile != full {
            workspace.set_bot_tool_profile(&own.id, &full)?;
        }
        return Ok(false);
    }
    // A device whose row was replaced by another device's still has its own
    // conversation (a user-facing chat carrying `settings` on this device):
    // keep it rather than making a second one.
    let existing = workspace
        .read_chats()?
        .into_iter()
        .filter(|chat| {
            chat.device_id == device_id
                && chat.bot_id.as_deref() == Some(ID)
                && chat.parent_chat_id.is_none()
                && !chat.archived
        })
        .max_by_key(|chat| {
            (
                chat.title.as_deref() == Some(NAME),
                chat.last_message_at.or(Some(chat.created_at)),
            )
        })
        .map(|chat| chat.id);
    // ADR 0015's old rule still holds for a profile that never had a Settings
    // row and has bots of its own: do not add one to a list someone already
    // chose. A row that another device's sync *replaced* is the exception —
    // there is a foreign Settings row in the registry and this profile had
    // Settings before (its local marker, home, or conversation is still here).
    // A foreign row alone is not evidence of replacement: a profile synced
    // with another device's Settings but that never had its own stays alone
    // (issue #619).
    let had_local_settings = store.settings_was_seeded()
        || store.home(ID).exists()
        || existing.is_some();
    let replaced = workspace.has_foreign_settings_row()? && had_local_settings;
    let has_own_bots = bots.iter().any(|bot| bot.device_id == device_id);
    if has_own_bots && !replaced {
        return Ok(false);
    }
    let available = available();
    let harness = seed_harness(default_harness, &available);
    if harness != HarnessId::Mock && !available.contains(&harness) {
        // Said at the only moment it can be said before the person sees a bot
        // that cannot answer: nothing was installed, so the seeded binding is a
        // placeholder whose first turn names the missing binary.
        tracing::warn!(
            harness = harness.as_str(),
            "no coding agent is installed on this device; the settings bot is seeded on {:?} and its first turn says what to install",
            harness
        );
    }
    let home = store.ensure_home(ID)?;
    // The seeded persona replaces the empty `BOTS.md` template: Settings is a
    // bot with a job, not a blank page. It is written over an untouched
    // template only, so a person's edit (and a bot's own rewrite) survives.
    store.write_file_if_empty(ID, crate::bots::INSTRUCTIONS_FILE, INSTRUCTIONS)?;
    write_skills(store)?;
    let binding = BotBinding {
        harness,
        model: None,
        reasoning: None,
    };
    let mut bot = Bot {
        id: ID.to_string(),
        name: NAME.to_string(),
        device_id: device_id.to_string(),
        home: Some(home.to_string_lossy().into_owned()),
        backend: binding.clone(),
        conversation_chat_id: None,
        projects: Vec::new(),
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        thread_limits: Default::default(),
        threads: Default::default(),
        decision_model: None,
        title_model: None,
        send_mode: None,
        tool_profile: zeron_proto::BotToolProfile::full(),
        development_workflow: true,
        created_at: chrono::Utc::now(),
        updated_at: None,
        archived_at: None,
    };
    // Its conversation: an ordinary chat on this device, carrying the bot's id,
    // configured with its binding, named after it, working in its home — the
    // same shape `OpenBotConversation` makes, so opening it later is
    // idempotent. The row is written first and names the chat, which is what
    // `create_chat_hosted` reads to apply the marker, the binding and the home
    // cwd while it makes the chat.
    let reused = existing.is_some();
    let chat_id = existing.unwrap_or_else(crate::new_id);
    bot.conversation_chat_id = Some(chat_id.clone());
    workspace.upsert_bot(&bot)?;
    if !reused {
        workspace.create_chat_hosted(
            &chat_id,
            None,
            Some(device_id),
            Some(device_id),
            Some(crate::bots::conversation_config(&binding)),
            Some(BotStore::home_cwd(ID)),
            None,
            None,
        )?;
        workspace.rename_chat(&chat_id, NAME)?;
    } else if let Some(chat) = workspace.chat(&chat_id)? {
        // A reused conversation keeps its id and transcript, but follows the
        // new binding: its old harness/config must not pin the Settings bot to
        // the device's previous seed (issue #615).
        let mut config = chat
            .config
            .clone()
            .unwrap_or_else(|| crate::bots::conversation_config(&binding));
        config.harness = binding.harness;
        config.model = binding.model.clone();
        config.reasoning = binding.reasoning;
        workspace.set_chat_config(&chat_id, &config)?;
        let home_cwd = BotStore::home_cwd(ID);
        if chat.cwd.as_deref() != Some(home_cwd.as_str()) {
            workspace.set_chat_cwd(&chat_id, &home_cwd)?;
        }
    }
    store.mark_settings_seeded()?;
    Ok(true)
}

/// Repoint a settings bot that is still on the binding the engine seeded.
///
/// A profile seeded before the choice above existed carries `claude-code`
/// whether or not `claude` is installed, so its one conversation is dead on
/// arrival and the person has no bot to ask for another (issue 51). The repair
/// is deliberately narrow — a row is repointed only when it is *exactly* the
/// seed's shape:
///
/// - nothing has written the row since (`updated_at` is None; every write, the
///   person's model pick included, stamps it), so this cannot overwrite a
///   choice — including a deliberate `claude-code` with no model pinned;
/// - no model and no effort level are pinned, so no model the person chose is
///   dropped;
/// - its conversation has no model or effort pinned either. Its harness may
///   differ from the row's: an old harness left on the chat by a reused seed
///   (issue #615) is stale, not a person's choice, and is repaired with the
///   row rather than skipping both.
///
/// Everything else is the person's and is left alone: a seeded bot they know
/// how to fix by hand (its model picker, or `configure_bot_model`) is repaired
/// by them, not by a boot.
fn repair_seeded_binding(
    workspace: &WorkspaceHost,
    bots: &[Bot],
    default_harness: HarnessId,
    available: impl FnOnce() -> Vec<HarnessId>,
) -> Result<(), EngineError> {
    let Some(bot) = bots.iter().find(|bot| bot.id == ID) else {
        return Ok(());
    };
    if bot.updated_at.is_some() || bot.backend.model.is_some() || bot.backend.reasoning.is_some() {
        return Ok(());
    }
    let conversation = bot.conversation_chat_id.as_deref().map(|chat_id| {
        let config = workspace.chat_config(chat_id);
        (chat_id, config)
    });
    let untouched = conversation.as_ref().is_none_or(|(_, config)| {
        config
            .as_ref()
            .is_none_or(|config| config.model.is_none() && config.reasoning.is_none())
    });
    if !untouched {
        return Ok(());
    }
    let harness = seed_harness(default_harness, &available());
    let row_needs_repair = harness != bot.backend.harness;
    let chat_needs_repair = matches!(
        &conversation,
        Some((_, Some(config))) if config.harness != harness
    );
    if !row_needs_repair && !chat_needs_repair {
        return Ok(());
    }
    if row_needs_repair {
        let binding = BotBinding {
            harness,
            model: None,
            reasoning: None,
        };
        workspace.set_bot_backend(ID, &binding)?;
    }
    if let Some((chat_id, Some(mut config))) = conversation {
        if config.harness != harness
            || config.model.is_some()
            || config.reasoning.is_some()
        {
            config.harness = harness;
            config.model = None;
            config.reasoning = None;
            workspace.set_chat_config(chat_id, &config)?;
        }
    }
    tracing::info!(
        from = bot.backend.harness.as_str(),
        to = harness.as_str(),
        "the seeded settings bot was repointed to a harness this device has"
    );
    Ok(())
}

/// Write the bundled skills under the settings bot's home.
///
/// A file is rewritten only when its text differs, so the common case (the
/// engine restarting) touches nothing. A skill directory the engine does not
/// ship is left alone: those are the person's, or the bot's own.
fn write_skills(store: &BotStore) -> Result<(), EngineError> {
    let root = store.ensure_home(ID)?.join(SKILLS_DIR);
    for skill in SKILLS {
        let dir = root.join(skill.name);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("SKILL.md");
        let current = std::fs::read_to_string(&path).ok();
        if current.as_deref() != Some(skill.body) {
            std::fs::write(&path, skill.body)?;
        }
    }
    Ok(())
}

/// Whether `bot_id` is the settings bot (the one a delete refuses).
pub fn is_settings(bot_id: &str) -> bool {
    bot_id == ID
}

pub const CREATE_SUBBOT_SKILL: &str = "\
---
name: create-subbot
description: Make the subbots a bot works through — its implementer, reviewer and other workflow roles — bind those roles for the account, and say what each one runs.
---

# Make the subbots a bot works through

A bot that develops is not one identity doing everything: its workflow fills
roles (`implementer`, `reviewer`, …), and each role runs the subbot bound to it
and the model its own layer says. A role with no subbot runs the bot itself (its
the bot itself), which is fine for a first version and wrong for a reviewer: the
can write. A role with no model runs the bot's **threads** model.

So when the person asks for a bot that develops, the bot and its subbots are one
job. Make the bot first (`create-bot`), then:

1. **List what exists** (`list_subbots`) before making anything: a subbot that
   serves several bots is `shared` and belongs to none of them, and two rows
   with one name are a mistake the person has to clean up.
2. **One subbot per role that needs its own hands.** `implementer` is the
   bot itself unless the person wants extra skills only for implementation. A
   `reviewer` is worth making: name it plainly, run it on the bot's own model
   unless there is a reason not to (leave the model out; to hand one back later,
   `configure_subbot` with `inheritModel`), attach the skills it needs, set
   `readOnly: true` — a reviewer that can write is not a reviewer — and keep
   its memory at the default `off` unless it should carry knowledge between
   tasks. Say in its `description` when to use it, in the person's
   words (`Reviews a diff, never the author`) — one sentence on one line, since
   the bot reads exactly that line beside the name when it decides where a
   piece of work belongs; a name alone leaves it guessing. The name is one line
   too for the same reason. A model the
   role alone needs is `set_role_binding`'s `harness`/`model`, not the subbot's:
   the role's model inherits this bot's own binding → the bot's threads model.
3. **`scope: own` with `owner`** for a subbot that answers for this bot; `shared`
   only when the person wants one identity across bots, since it then carries one
   memory everywhere.
4. **Bind the roles** (`set_role_binding`, after reading `list_role_bindings`
   and `get_subbot` for one row) — this is the step people forget: a subbot
   nobody bound is a row that never runs. Bind each bot's roles with
   `set_role_binding {role, bot, ...}` — bind `implementer`, `reviewer` and
   `triage` when the template names them, and say which subbot fills each. Writing a binding
   without `bot` only sets the account seed copied onto future bots; existing
   bots keep their own bindings. A call naming only a role
   changes nothing; clearing an identity or model is explicit with `clearSubbot`
   / `clearModel`.
5. **Say what runs where** in one or two lines: the bot's model, each subbot's
   (or \"the bot's own\"), what it is for, which is read-only, and any
   assumption you made.

## What not to do

- Do not make a subbot for a role that already has one; configure that one.
- Do not give a subbot a model the parent bot does not hold or the device does
  not offer — the engine refuses it, and the ceiling is the point: a subbot is
  never wider than its bot.
- Do not try to retire a subbot here: a retired row is the person's decision,
  and old threads still resolve it. If one is in the way, say so and configure
  or rebind instead.
- Never name a subbot `worker`: that name is the legacy alias for the bot itself.
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_skill_has_frontmatter_a_harness_can_read() {
        for skill in SKILLS {
            assert!(
                skill.body.starts_with("---\nname: "),
                "{} has no frontmatter",
                skill.name
            );
            assert!(
                skill.body.contains(&format!("\nname: {}\n", skill.name)),
                "{}'s name does not match its directory",
                skill.name
            );
            assert!(
                skill.body.contains("\ndescription: "),
                "{} has no description",
                skill.name
            );
            // The convention wants one paragraph per description line; the
            // second `---` closes the frontmatter before any body text.
            let closed = skill.body[4..].find("\n---\n").map(|at| at + 4);
            assert!(
                closed.is_some(),
                "{}'s frontmatter never closes",
                skill.name
            );
        }
    }

    #[test]
    fn the_seeded_instructions_teach_the_tools_and_the_concepts() {
        for tool in [
            "create_bot",
            "read_bot_model_default",
            "set_bot_model_default",
            "configure_bot_model",
            "list_bot_models",
            "read_bot_settings",
            "link_bot_project",
            "unlink_bot_project",
            "get_subbot",
            "list_role_bindings",
            "delete_bot",
        ] {
            assert!(INSTRUCTIONS.contains(tool), "instructions miss {tool}");
        }
        for concept in ["BOTS.md", "MEMORY.md", "memory/", "Projects"] {
            assert!(
                INSTRUCTIONS.contains(concept),
                "instructions miss {concept}"
            );
        }
        // Not a form: the instructions say the tools are the way.
        assert!(INSTRUCTIONS.contains("no form"), "{INSTRUCTIONS}");
        // Deletion is asked for in words, and never the bot itself.
        assert!(INSTRUCTIONS.contains("cannot delete yourself"));
    }

    #[test]
    fn creation_defaults_to_a_first_version_instead_of_an_intake_form() {
        // The policy this replaced asked first and forbade inferring ordinary
        // details, so the guidance is pinned in both places a harness reads.
        for text in [INSTRUCTIONS, CREATE_BOT_SKILL] {
            for banned in [
                "Ask first",
                "If a detail is missing, ask",
                "never invent a name",
                "never invent a name or a model",
                "Do not fill in a name",
            ] {
                assert!(!text.contains(banned), "{banned} came back:\n{text}");
            }
            // Default-first, and the defaults themselves.
            assert!(text.contains("smallest useful bot"), "{text}");
            assert!(text.contains("conservative defaults"), "{text}");
            assert!(text.contains("from what they asked for"), "{text}");
            assert!(text.contains("harness"), "{text}");
            assert!(text.contains("repository"), "{text}");
            // Assumptions are said out loud, briefly, rather than asked about.
            assert!(text.contains("assumptions"), "{text}");
            // ...but asking is still bounded, not removed.
            assert!(text.contains("Ask only when"), "{text}");
            assert!(text.contains("blocking"), "{text}");
            // And a first attempt is fixed, never duplicated.
            assert!(text.contains("second bot"), "{text}");
        }
        // The model is unpinned by default, and what an unpinned bot runs is
        // the shared bot default before the harness's own (issue #108).
        assert!(INSTRUCTIONS.contains("unpinned"), "{INSTRUCTIONS}");
        assert!(
            CREATE_BOT_SKILL.contains("harness's own default"),
            "{CREATE_BOT_SKILL}"
        );
        for text in [INSTRUCTIONS, CREATE_BOT_SKILL, CONFIGURE_MODEL_SKILL] {
            assert!(text.contains("shared bot default"), "{text}");
        }
        // Risk is named, so "ask" did not become "ask about everything".
        assert!(INSTRUCTIONS.contains("risky"), "{INSTRUCTIONS}");
        for risky in ["destructive", "expensive"] {
            assert!(CREATE_BOT_SKILL.contains(risky), "{CREATE_BOT_SKILL}");
        }
    }

    /// Issue #108: before the shared bot default existed, an unpinned model
    /// meant the harness decided — and Settings pinned a model to be
    /// concrete. Both texts are what a harness reads before it creates a bot,
    /// so neither may say that again: an unpinned bot runs the shared bot
    /// default first, and Settings must know that before it pins anything.
    #[test]
    fn the_settings_text_never_says_an_unpinned_bot_means_the_harness_decides() {
        for text in [INSTRUCTIONS, CREATE_BOT_SKILL, CONFIGURE_MODEL_SKILL] {
            for banned in [
                "the harness's own default decides",
                "the harness's default decides",
                "runs the harness's default",
                "go back to the harness default",
                "with no model pinned the harness decides",
            ] {
                assert!(!text.contains(banned), "{banned} came back:\n{text}");
            }
            // The order, in the same words ADR 0026 uses: pinned binding, then
            // the shared bot default, then the harness's own.
            assert!(text.contains("shared bot default"), "{text}");
            assert!(text.contains("harness"), "{text}");
        }
        // Creation must be told not to pin an ordinary model, and where to
        // read what an unpinned bot will run.
        for text in [INSTRUCTIONS, CREATE_BOT_SKILL] {
            assert!(
                text.contains("read_bot_model_default"),
                "creation text cannot say what an unpinned bot runs:\n{text}"
            );
            assert!(
                text.contains("unpinned"),
                "creation text does not say to leave the model unpinned:\n{text}"
            );
        }
    }

    #[test]
    fn settings_describes_itself_as_the_settings_surface_first() {
        // What it is, before what it does: configuration, not bot creation.
        assert!(
            INSTRUCTIONS
                .starts_with("# Settings\n\nYou are Settings, the settings surface for Crosspond."),
            "{INSTRUCTIONS}"
        );
        // The tools are settings jobs, and creation is one of them.
        assert!(INSTRUCTIONS.contains("## Settings jobs"), "{INSTRUCTIONS}");
        assert!(
            INSTRUCTIONS.contains("one of those settings jobs"),
            "{INSTRUCTIONS}"
        );
        assert!(INSTRUCTIONS.contains("not your identity"), "{INSTRUCTIONS}");
        // "What are you for?" is answered with the surface, not with bots.
        assert!(INSTRUCTIONS.contains("answer as the settings surface"));
        assert!(INSTRUCTIONS.contains("configure Crosspond"));
        // The self-description this replaced — bots *are* the job — cannot
        // come back.
        assert!(
            !INSTRUCTIONS.contains("the way bots get made"),
            "{INSTRUCTIONS}"
        );
        assert!(!INSTRUCTIONS.contains("## What you do"), "{INSTRUCTIONS}");
        assert!(
            !INSTRUCTIONS.contains("main job is making bots"),
            "{INSTRUCTIONS}"
        );
    }

    #[test]
    fn only_the_settings_bot_is_the_settings_bot() {
        assert!(is_settings("settings"));
        assert!(!is_settings("Settings"));
        assert!(!is_settings("settings-2"));
    }

    #[test]
    fn the_seed_harness_is_one_this_device_offers() {
        use HarnessId::*;
        // Nothing installed: the default is kept, and `ensure` says so. A bot
        // naming the missing agent beats an empty sidebar.
        assert_eq!(seed_harness(ClaudeCode, &[]), ClaudeCode);
        // What the app resolved is on this device: it wins, so an explicit
        // `ZERON_HARNESS` (and a test's `HarnessId::Mock`) is honoured.
        assert_eq!(seed_harness(Codex, &[ClaudeCode, Codex]), Codex);
        assert_eq!(seed_harness(ClaudeCode, &[ClaudeCode, Codex]), ClaudeCode);
        // The default is absent: Claude Code first, but only when it is here.
        assert_eq!(seed_harness(ClaudeCode, &[Pi, ClaudeCode]), ClaudeCode);
        assert_eq!(seed_harness(ClaudeCode, &[Pi, Codex]), Pi);
        // `mock` is the dev/test seam: it is never "installed", and it never
        // needs to be — it only ever arrives by an explicit choice.
        assert_eq!(seed_harness(Mock, &[Pi]), Mock);
        assert_eq!(seed_harness(Mock, &[]), Mock);
        // Deterministic: the same device list always answers the same way.
        assert_eq!(
            seed_harness(ClaudeCode, &[Devin, Pi]),
            seed_harness(ClaudeCode, &[Devin, Pi])
        );
    }

    /// Issue #752: a device with no coding agent gets a Settings bot whose
    /// conversation says what to do next, not just a failed first turn.
    #[test]
    fn the_no_agent_guidance_names_the_next_step() {
        for needle in ["No coding agent", "Settings → Providers", "install", "sign in"] {
            assert!(NO_AGENT_GUIDANCE.contains(needle), "{NO_AGENT_GUIDANCE}");
        }
        assert!(!harness_missing(HarnessId::Mock, &[]), "the test seam is always there");
        assert!(harness_missing(HarnessId::ClaudeCode, &[]));
        assert!(harness_missing(HarnessId::ClaudeCode, &[HarnessId::Pi]));
        assert!(!harness_missing(HarnessId::Pi, &[HarnessId::Pi]));
    }

    /// Issue #363: dev-type bots created by Settings should track work and
    /// user-shared ideas in GitHub issues by default.
    #[test]
    fn dev_bot_creation_guidance_includes_github_issue_habits() {
        for text in [INSTRUCTIONS, CREATE_BOT_SKILL] {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                flat.contains("GitHub issue before implementing"),
                "missing issue-before-implementing guidance:\n{text}"
            );
            assert!(
                flat.contains("ideas or feature suggestions"),
                "missing idea-capture guidance:\n{text}"
            );
            assert!(
                flat.contains("into GitHub issues"),
                "missing GitHub issue capture guidance:\n{text}"
            );
            // Issue #985: generic work-boundary and workflow rules stay in the
            // engine prompt and tools, not copied into a bot's BOTS.md, and
            // never become a blanket rule for every development request.
            assert!(
                flat.contains("prompt and tools already carry the work boundary and workflow rules"),
                "missing generic-rules stay out of BOTS.md guidance:\n{text}"
            );
            assert!(
                flat.contains("never write a rule that sends every development request into a workflow regardless of size"),
                "missing no-blanket-workflow rule:\n{text}"
            );
        }
    }

    /// Issue #991: a development bot needs its repository. Settings asks which
    /// repository/folder before creating one when the request shows development
    /// intent but names none, registers and links a named folder, and says that
    /// without a project the workflow's publish steps are skipped.
    #[test]
    fn dev_bot_creation_guidance_asks_for_the_repository_and_explains_skipped_publish() {
        for text in [INSTRUCTIONS, CREATE_BOT_SKILL] {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                flat.contains("develops in a repository"),
                "missing development-repository guidance:\n{text}"
            );
            assert!(
                flat.contains("names no repository"),
                "missing ask-when-unnamed guidance:\n{text}"
            );
            assert!(
                flat.contains("ask which repository/folder before creating"),
                "missing ask-before-creating guidance:\n{text}"
            );
            assert!(
                flat.contains("add_project"),
                "missing register-folder guidance:\n{text}"
            );
            assert!(
                flat.contains("link_bot_project"),
                "missing link-project guidance:\n{text}"
            );
            assert!(
                flat.contains("skipped"),
                "missing publish-skip guidance:\n{text}"
            );
            assert!(
                flat.contains("publish-issue"),
                "missing publish-issue naming:\n{text}"
            );
            assert!(
                flat.contains("publish-pr"),
                "missing publish-pr naming:\n{text}"
            );
        }
    }
}
