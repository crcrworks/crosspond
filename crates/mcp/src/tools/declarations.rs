//! Fitting a tool declaration to the harness that reads it (issue #107).
//!
//! Antigravity drops a tool declaration it finds too large instead of
//! surfacing an error: a live Settings bot was handed 75 MCP tools and its
//! model-facing function table held 67. The eight it lost were exactly the
//! largest declarations it was offered (measured as name + description +
//! serialized input schema):
//!
//! | dropped               | bytes | | kept                | bytes |
//! |-----------------------|-------|---|---------------------|-------|
//! | `update_theme`        |  2783 | | `start_task`        |  2340 |
//! | `create_theme`        |  2862 | | `request_mcp_change`|  2155 |
//! | `create_thread`       |  3070 | | ...                 |       |
//! | `commitment`          |  3207 | |                     |       |
//! | `automation`          |  3556 | |                     |       |
//! | `create_chats`        |  3820 | |                     |       |
//! | `create_chat`         |  4109 | |                     |       |
//! | `show_visual`         | 12016 | |                     |       |
//!
//! (The counts are the issue's; measuring the same way here lands within a few
//! dozen bytes of them, the surface a run is offered differing slightly.)
//!
//! That budget was not enough. In issue #174 a live Settings bot — after a
//! session restart, not in a fresh one — was handed every tool by the engine
//! and its model-facing table still lacked `create_bot`, `automation` and the
//! rest of the largest declarations: exactly the group that had been sitting
//! just under 2048 (`create_bot` 2038, `show_visual` 2038, `workflow_fanout`
//! 2027, `automation` 2014, `create_theme` 1975, as the issue measured them;
//! measuring the same way here lands within a few dozen bytes). The tool that
//! cannot create bots is the one a system needs most, so the budget below was
//! lowered to leave real margin, and the settings bot's own conversation
//! became one of the shapes the guard measures.
//!
//! Nothing in either split says whether the harness counts bytes, characters,
//! tokens or schema complexity, so the budget below is conservative on
//! purpose: it sits below the smallest declaration that was *dropped*
//! (`create_theme`, 1975 bytes in issue #174), rather than near the largest
//! one observed.
//!
//! A compacted declaration says the same thing in fewer words: the tool's
//! description keeps the behaviour a caller must know, and each property keeps
//! its name, type, enum, default and `required` membership — only the prose
//! moves out (into the shorter descriptions, the tool's own error replies,
//! and the tools that list what it acts on). Nothing about the call itself
//! changes: the handlers and their validation are untouched.
//!
//! Every eager named harness is handed the compact form of a declaration over
//! the budget: the full reference is worth its words only where it is not paid
//! on every request, and a bot conversation pays for the whole surface each
//! turn (issue #509). Antigravity additionally has its whole surface fitted,
//! because it silently drops declarations until the sum fits (issue #282).
//!
//! Pi is the exception since its bridge loads tools lazily (issue #691): only
//! [`PI_DIRECT_TOOLS`] are registered with Pi up front, compacted like any
//! eager declaration, while every other tool stays full and is fetched through
//! `tool_search` only when a model asks for it. Keeping the full schema there
//! is what lets the search result be called without a second describe step
//! (the same reason OpenBot keeps original schemas on strong search matches).

use serde_json::Value;

use zeron_proto::HarnessId;

use super::ToolDef;
use crate::zeron::Delegation;

/// The most bytes one declaration may take before every harness is handed its
/// compact form: the name, the description, and the serialized input schema,
/// the same measure the evidence above uses. The line began as Antigravity's
/// per-declaration budget (issue #107); it now also decides what every runtime
/// pays for a declaration (issue #509).
///
/// The limit has moved as the surface grew, which is why this budget is read
/// from the newest record rather than the oldest: issue #107 lost the
/// declarations over 2783 bytes, issue #174 lost the ones over 1975, and the
/// live run of issue #282 lost exactly four — `request_mcp_change` (1532),
/// `create_theme` (1531), `show_visual` (1519) and `update_theme` (1515) —
/// while keeping `automation` at 1512. Read as characters the same four are
/// 1487/1486/1470/1472 with `automation` at 1465 kept, so the harness's line
/// sits between 1465 and 1470 characters, or 1512 and 1515 bytes; what it
/// measures is still unknown.
///
/// What issue #282 also showed is that the *sum* is what the harness holds to:
/// those four went because they were the largest, and 71 declarations of
/// 54,803 bytes were kept — see [`DROPPED_SURFACE_BUDGET`], which is the guard
/// that now keeps the whole surface under the harness's line. This budget stays
/// where the #174 evidence put it, deciding which declarations get the compact
/// text first; the surface budget decides how many.
pub(super) const COMPACT_DECLARATION_BUDGET: usize = 1536;

/// The tools the Pi MCP bridge registers directly (issue #691). They are paid
/// for on every Pi request, so oversized ones get the compact form above; the
/// remaining offered tools are deferred behind the bridge's search/call pair
/// and keep their full declarations for the model that fetches them.
///
/// Keep in exact sync with `CORE_TOOL_NAMES` in
/// `crates/harness/src/pi/mcp.mjs`; `pi_direct_tools_match_the_bridge_list`
/// fails if either side drifts.
pub(super) const PI_DIRECT_TOOLS: &[&str] = &[
    "whoami",
    "list_devices",
    "list_projects",
    "list_chats",
    "get_chat",
    "read_chat",
    "send_message",
    "send_messages",
    "wait_for_turn",
    "create_chat",
    "create_chats",
    "create_thread",
    "start_task",
    "update_task",
    "tasks",
    "list_bots",
    "message_bot",
    "new_bot_conversation",
    "memory_search",
    "run_command",
    "command_output",
    "stop_command",
    "list_commands",
    "workflow_state",
    "advance",
    "workflow_criteria",
    "workflow_skill",
    "workflow_templates",
    "workflow_artifact",
    "workflow_merge",
    "workflow_review",
    "workflow_verdict",
    "workflow_fanout",
    "workflow_wait",
    "workflow_child_report",
];

/// The most bytes the *whole* surface may take on a harness that sheds
/// declarations (issue #282).
///
/// Antigravity does not stop at one declaration: the live run of issue #282 was
/// handed 75 declarations totalling 60,900 bytes and the model's function table
/// held 71 of them, totalling 54,803 — the four largest gone, no tool's schema
/// distorted. The same reading explains the two earlier losses: issue #107 shed
/// eight declarations (35,423 bytes) and issue #174 five (10,092), each time the
/// largest ones, each time just enough to fit. So the harness holds a budget for
/// the surface, and dropping the largest declarations is how it gets under it;
/// the per-declaration budget above only decides which declarations go first.
///
/// 53,200 is the bot conversation's surface with every property description
/// taken — the smallest this server can make it while still offering all 75
/// tools — plus 558 bytes of headroom, and sits 1,603 bytes (2.9%) under the
/// 54,803 the harness was seen to keep, so a measure that is not bytes is still
/// given room. The bot conversation's floor moved from 52,528 to 52,642 when
/// `wait_for_turn` took a sentence saying a wait is a poll (issue #390); the
/// budget follows it rather than leaving the plainest shape to the harness's own
/// tolerance. Shapes with more tools (the settings bot's) may need more than
/// words can save: [`fit_surface`] then says so in the log rather than letting
/// the harness shed in silence.
pub(super) const DROPPED_SURFACE_BUDGET: usize = 53_200;

/// Does this harness drop a tool declaration it finds too large (issue #107)?
///
/// Antigravity does, silently: the tool is simply absent from the model's
/// function table. No other harness has been seen doing it, and an unknown one
/// (no `ZERON_HARNESS`, e.g. a human running `zeron mcp`) gets the full text.
pub(super) fn drops_oversized_declarations(harness: Option<HarnessId>) -> bool {
    matches!(harness, Some(HarnessId::Antigravity))
}

/// The bytes a declaration costs its reader: the whole declaration as the
/// harness receives it (its name, its description and its input schema, with
/// the JSON around them and every escape in it), the measure the evidence
/// above uses.
pub(super) fn declaration_bytes(tool: &ToolDef) -> usize {
    serde_json::to_string(&serde_json::json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": &tool.input_schema,
    }))
    .map_or(0, |declaration| declaration.len())
}

/// Hand each oversized declaration to any eager harness in a form that costs
/// less: over budget only, and never the tools that already fit.
///
/// Antigravity drops a declaration it cannot carry, so its compact form must
/// also fit the per-declaration budget. Other runtimes would keep an oversized
/// declaration, but every request pays for its words, so the compact form is
/// theirs too. Pi pays each request only for [`PI_DIRECT_TOOLS`]; its deferred
/// declarations stay full for `tool_search` to hand over intact.
///
/// `delegation` is the shape the tools were adapted to (as [`offered`] decided
/// it), because a delegating parent is offered a different `create_chat` /
/// `create_chats`: `mode` and `wake` stand where `wait` did. The compact text
/// has to describe the schema that ships with it, not the default one.
pub(super) fn adapt(
    tools: &mut [ToolDef],
    harness: Option<HarnessId>,
    delegation: Delegation,
) {
    // No harness name (a human running `zeron mcp`): there is no per-request
    // model bill to trim, so the full reference is what they get.
    let Some(harness) = harness else {
        return;
    };
    let must_fit = drops_oversized_declarations(Some(harness));
    let pi_lazy = harness == HarnessId::Pi;
    for tool in tools.iter_mut() {
        if declaration_bytes(tool) <= COMPACT_DECLARATION_BUDGET {
            continue;
        }
        // The Pi bridge registers only PI_DIRECT_TOOLS eagerly; the rest are
        // fetched on demand through tool_search and keep their full schema.
        if pi_lazy && !PI_DIRECT_TOOLS.contains(&tool.name) {
            continue;
        }
        let mut compacted = compact(tool, delegation);
        if must_fit && declaration_bytes(&compacted) > COMPACT_DECLARATION_BUDGET {
            // Nothing left to say briefly: the fields keep their names, types
            // and choices, and the tool's own replies say what it needs.
            strip_descriptions(&mut compacted.input_schema);
        }
        *tool = compacted;
    }
}

/// The bytes the whole surface costs its reader: every declaration as the
/// harness receives it, summed.
pub(super) fn surface_bytes(tools: &[ToolDef]) -> usize {
    tools.iter().map(declaration_bytes).sum()
}

/// Bring the whole surface under [`DROPPED_SURFACE_BUDGET`], the way the
/// harness would: from the largest declaration down, taking the words of each
/// one — never the tool, never a field, never a type or a choice — until the
/// total fits.
///
/// The harness sheds whole declarations, silently and largest first (issue
/// #282). Taking their prose instead keeps every tool in the model's hands: a
/// declaration whose description went is still a declaration the model can
/// call, with every field it may pass, while a declaration the harness shed
/// cannot be called at all. The tool's own description stays, so the words
/// that say what the tool is for and what its fields are called survive; what
/// goes is the per-property prose, from the largest ones first — the same
/// order the harness uses, so the tools it would have taken keep their place.
///
/// A surface that is still over after every description is gone (a shape with
/// more tools than the bot conversation) is left as small as words can make
/// it, and the log says so: from there the harness is the one deciding, and a
/// maintainer should hear about it rather than find out from a bot that lost a
/// tool.
pub(super) fn fit_surface(tools: &mut [ToolDef], harness: Option<HarnessId>) {
    if !drops_oversized_declarations(harness) {
        return;
    }
    let mut total = surface_bytes(tools);
    if total <= DROPPED_SURFACE_BUDGET {
        return;
    }
    let mut largest: Vec<usize> = (0..tools.len()).collect();
    largest.sort_by_key(|index| std::cmp::Reverse(declaration_bytes(&tools[*index])));
    for index in largest {
        if total <= DROPPED_SURFACE_BUDGET {
            break;
        }
        let before = declaration_bytes(&tools[index]);
        strip_descriptions(&mut tools[index].input_schema);
        let after = declaration_bytes(&tools[index]);
        total = total - before + after;
    }
    if total > DROPPED_SURFACE_BUDGET {
        tracing::warn!(
            declarations = tools.len(),
            bytes = total,
            budget = DROPPED_SURFACE_BUDGET,
            "tool surface is over the budget the harness sheds to; every property description is \
             already gone"
        );
    }
}

/// The same declaration in fewer words: the compact description, and a schema
/// whose property descriptions are the short ones (or none).
fn compact(tool: &ToolDef, delegation: Delegation) -> ToolDef {
    let mut compacted = ToolDef {
        name: tool.name,
        description: compact_description(tool.name, delegation).unwrap_or(tool.description),
        input_schema: tool.input_schema.clone(),
    };
    compact_schema(&mut compacted.input_schema, tool.name);
    compacted
}

/// A delegating parent's `create_chat`: the same schema as the default one
/// except that `mode` and `wake` stand where `wait` did (the full parent text
/// is `delegation::CREATE_CHAT`), so the words here say that and not `wait`.
const CREATE_CHAT_PARENT: &str = "A child chat for work you hand off: `prompt` holds the whole \
     task, `kind` subagent (default), side or chat, and it runs in the background, so the result \
     wakes you (`mode`, `wake`). Also `project`, `device`, `harness`, `model`, `reasoning`, \
     `sandbox`, `access`, `plan`, `title`, `branch`, `cwd`, `cloud`, `parent`, `timeout_secs`. \
     For several at once use `create_chats`.";

/// A delegating parent's `create_chats`: one `wake` per request, so the text
/// has to say what `all` means.
const CREATE_CHATS_PARENT: &str = "Several children at once: `requests` holds one per chat, each \
     taking `create_chat`'s arguments — `prompt`, `kind`, `project`, `device`, `harness`, `model`, \
     `reasoning`, `sandbox`, `access`, `plan`, `title`, `branch`, `cwd`, `cloud`, `parent`, \
     `mode`, `wake`, `timeout_secs` — and `wake: \"all\"` on each wakes you once, when every one has \
     settled. Results keep request order and carry per-request errors.";

/// The compact description of a tool whose full one is over budget. `None`
/// leaves the description as it is (the schema alone is what made it large).
///
/// Keyed by delegation only where the delegation adaptation rewrote the tool's
/// own description (`crates/mcp/src/tools/delegation.rs`): that text describes
/// the schema of its own shape, so a compact form borrowed from the other one
/// would name properties the caller is not offered.
fn compact_description(name: &str, delegation: Delegation) -> Option<&'static str> {
    if delegation == Delegation::Parent {
        match name {
            "create_chat" => return Some(CREATE_CHAT_PARENT),
            "create_chats" => return Some(CREATE_CHATS_PARENT),
            _ => {}
        }
    }
    Some(match name {
        super::AUTOMATION => {
            "A standing wiring: `kind` is `once` (a moment), `recurring` (a schedule) or `event` \
             (outside happens), waking you with a `prompt` — a run has none of this conversation, \
             so write it as a goal and link state. It works in a `thread` of its own (`main`: this \
             one) and comes back as a `[result for …]` turn. `at` is RFC 3339 in `timezone`; \
             `cron` is five fields, minute first; `source` is `mail` or `ci`; `filters` are \
             `{ field, is }` or `{ field, contains }`, all matching; `whenMissed` says what a slot \
             the engine slept through does (`catchUp` once, `skip` lets it go); `keepRunning` \
             fires while the person is away. `action` is `create`/`list`/`pause`/`resume`/`delete` \
             on one `automation` by `name` or id; `automations` lists them; `automation_runs` \
             shows what one did."
        }
        super::COMMITMENT => {
            "A durable obligation you still owe, kept in the engine's ledger. \
             `create` with `title`, optional `description`, `checkAt` (when the watchdog looks; an \
             hour if omitted) and `refs`; `update` moves `checkAt` or says `waitingUser`; `close` \
             takes a resolution — `done`, `cancelled`, or `superseded` when another object carries \
             it. A due check wakes you with an `[owed]` turn. When the work has a shape — an \
             `automation`, a `create_thread`, a task, a decision — use that instead."
        }
        super::MESSAGE_BOT => {
            "Write to one other bot in one of its chats (`bot` / `name`, `chat`), in `text`. A \
             one-to-one delegation defaults to this, not a collaboration thread; with no `chat` a \
             new user-facing chat of that bot is opened and its `chatId` returned — pass it as \
             `chat` on follow-ups. A new `chat` id with `createChat` makes that chat. Returns at \
             once: the answer comes later as a `[reply from …]` turn. \
             Pass `reply` when answering, `expects_reply` to ask for a durable answer, and \
             `expectation_id` to close the wait a `[reply requested: …]` block names. A thread \
             (`start_collaboration`) is for several bots or the person following along."
        }
        super::NEW_BOT_CONVERSATION => {
            "Open one more top-level conversation of your own: a new chat the person talks to \
             you in, running as you. Not a thread (work to hand off is `create_thread`). \
             Bounded: a few held, a few opened for yourself a day. Each call makes one chat; \
             name `chatId` only for a retry. Say which chat you opened and why."
        }
        super::CREATE_THREAD => {
            "Start a thread of your own only when the work is heavy enough to warrant one: code \
             or file changes, multi-file investigation and diagnosis, running commands and \
             tests, creating an artifact, long-running research beyond a quick lookup, anything \
             long-running. \
             Keep light questions, consultation, clarifying questions, quick answers, decisions, \
             coordination and auditing in the conversation. Ask in the conversation first when \
             the request is ambiguous. One thread per independent task, never one per step. Put \
             the whole task in `brief` (what to achieve and how you will know it is done; link \
             state instead of copying it). Start it first: a line with no call behind it starts \
             nothing. Then end your turn; its result comes back as a `[result for …]` turn. Name \
             a `project` when the work belongs to a repository. What it runs is the `subbot` it \
             runs as (leave it out for your `worker`, which is you): a subbot carries its own \
             model configuration, so name the subbot rather than a model."
        }
        super::START_TASK => {
            "Start one unit of work: a task — the container the person sees, holding the thread \
             that does it. Use it for one thing they asked for and will want to see settled. \
             Name it in `title`, put the whole task in `brief` (link state instead of \
             copying it), name `start` for the stage to begin in, and name a `project` for a \
             repository. With \
             `workflow: \"development\"` the engine freezes your `criteria` and walks implement → \
             review → fix loop (three rounds at most) → merge-proposal → merge → done; omit it for a plain \
             one-off. Confirm ambiguous criteria in the conversation first when they cannot be \
             restated without guessing; do not start a workflow then. The thread runs and its \
             result comes back as a `[result for …]` turn: end your turn \
             rather than polling, and close the task with `update_task`."
        }
        "create_chat" => {
            "Create a child chat to delegate work to: `prompt` holds the whole task, `kind` is \
             subagent (default), side or chat, and `wait` blocks for the first reply. Also \
             `project`, `device`, `harness`, `model`, `reasoning`, `sandbox`, `access`, `plan`, \
             `title`, `branch`, `cwd`, `cloud`, `parent`, `timeout_secs`. Delegation is one level \
             deep; for several at once use `create_chats`."
        }
        "create_chats" => {
            "Create several chats at once: `requests` holds one per chat, each taking \
             `create_chat`'s arguments — `prompt`, `kind`, `project`, `device`, `harness`, `model`, \
             `reasoning`, `sandbox`, `access`, `plan`, `title`, `branch`, `cwd`, `cloud`, `parent`, \
             `wait`, `timeout_secs` — and they start together. Results keep request order and carry \
             per-request errors; successful requests are not rolled back."
        }
        super::commands::RUN_COMMAND => {
            "Run a shell command here or on any other online device of the person's \
             (`list_devices`; a Cloud machine must be awake): builds, tests, git, package \
             managers, scripts, servers. It runs in their shell (PowerShell on \
             Windows) with the PATH their login shell sets, and no input. The working directory \
             carries over between commands (`cd` sticks; variables don't); it starts in `cwd`, \
             your chat's folder, or home. Returns `output` (stdout and stderr; long output keeps \
             its start and end), `exitCode` and `timedOut`: what still runs at `timeout_secs` \
             (default 30 in main chat, 600 in a thread, 120 outside; max 600) is killed with \
             everything it started, and anything it left running ends with it. For \
             something that keeps running — a dev server, a watcher, a long build — pass \
             `background: true`: it returns an `id` at once; read its output with command_output and \
             stop it with stop_command, and it stops when this chat is archived or deleted. Only a \
             chat with full access may use this; move long or periodic work to a thread or an \
             existing automation (`thread: child`)."
        }
        super::browser::BROWSER => {
            "Crosspond's own browser tabs (not external). `list` every tab in the window (the person's \
             and other chats'); `open` at `url`; `snapshot` a tab's bounded ref tree (`e12@3`) + \
             `text` (narrow with `scope`/`role`/`nameContains`); `click`/`fill`/`press`/`scroll`, \
             `navigate`/`back`/`forward`/`reload`/`wait`/`close`/`status`. Name another chat's tab by \
             its `tab` id. `goal` runs the opt-in Decision Model click/scroll/wait loop and escalates \
             with snapshot and `trace`. `screenshot` is refused. Stale refs need a new snapshot. \
             Passwords/payments/confirmations and taken-over tabs are the person's. No JavaScript."
        }
        // Shorter than the text it replaces, and naming `recipe`/`mounts`,
        // because those fields (issue #572) left the compact declaration at
        // 1724 bytes over the 1536 budget (issue #754): the schema skeleton
        // alone is 989 bytes, so the words have ~547 to spend.
        super::desktop::DESKTOP => {
            "Linux VM: `start` `isolation` bot (persistent default) or isolated; \
             `profile` headless/desktop. GUI via a11y `tree`/`find`/`activate`/`set_text`/\
             `set_value`/`focus`/`scroll`, `key`, `click`, `screenshot`; headless refuses \
             them. `exec`/`run` shell (`cwd`, `stdin`), `reset` deletes disk; `start` takes \
             `recipe`/`mounts`/`worktree`."
        }
        super::SHOW_VISUAL => {
            "Show an interactive visual (chart, table, dashboard, diagram, simulation, 3D view) \
             inline in this chat, above your final text reply: call it before that reply. For an \
             image file use `show_image`.\n\n\
             `script` is Luau in a sandbox with no I/O: state and data at the top level \
             (`ui.state { … }`), ending with `return function() return ui.column { … } end`. \
             Crosspond calls the view again after every handler: a handler only assigns to state. \
             Nodes are props tables (children in the array part); unknown props are errors: `ui.` \
             column, row, grid, text, span, stat, table, chart, rule, space, link, tabs, toggle, \
             slider, button, canvas, scene, shader. A canvas draws with `g:` line, polyline, \
             polygon, rect, circle, arc, text; a scene with `s:` box, sphere, cylinder, surface, \
             mesh, line, path, point, label, grid, axes, model; a shader is Shadertoy-style \
             `mainImage` with `iResolution`, `iTime`, `iMouse`, `iChannelN`, `inputs`. Colors are \
             theme tokens, never hex (scene materials excepted); an unknown one lists them. \
             Layout nodes carry no fill, border, shadow or padding. Hover must not change its \
             height. Crosspond returns the first error with its line: fix it and call again."
        }
        super::START_COLLABORATION => {
            "Open a collaboration thread — one shared chat you host, the bots you invite working \
             there as themselves — with `title`, `brief` (the whole ask) and `members` (ids or exact \
             names). Their answers come back as `[collaboration from …]` turns. `outcomeMode` says \
             what the outcome is for: `input` (default) wakes you on close to integrate and report; \
             `passthrough` for a pure delegation — the close posts your last words to the person \
             and no turn of yours follows, so say the answer in the thread before you close."
        }
        super::themes::CREATE_THEME => {
            "Make a theme: `name` with a `light` and/or `dark` palette of \"#rrggbb\" \
             colours, or `vscode` (a VS Code colour theme's JSON). `syntax` is the 12 syntax \
             colours in this order: comment, keyword, string, number, type, function, property, \
             variable, punctuation, tag, attribute, invalid. Returns its `id` and `adjusted`."
        }
        super::themes::UPDATE_THEME => {
            "Change a theme of yours (`list_themes`: editable): its `name`, a `light`/`dark` \
             palette, or a scheme taken away with null (palette keys are `create_theme`'s). Its \
             `id` stays, so while it is worn the window restyles at once. Built-in and template \
             themes are read-only: copy one with `create_theme`."
        }
        super::bots_admin::CONFIGURE_BOT_CAPABILITIES => {
            "Read or change a bot's `skills`, `mcpServers`, and optional Crosspond tool categories \
             (`toolProfile`: `default`, `full`, or `{profile?, categories?}`; `toolCategories`: \
             `plugins`, `templates`, `themes`). Each set is whole: pass everything to keep; omit to \
             leave it. The 21 plugin/template/theme authoring tools are off by default except on \
             Settings. `includeAvailable: false` leaves device-wide lists out. Check \
             `skills.missing`/`skills.shadowed` and `mcpServers.effective`; never put secrets here."
        }
        super::WORKFLOW_STATE => {
            "Where this task stands in its workflow: the stage, its history, loop counts and the \
             frozen criteria. `action` `get` (default) reads it; `start` opens a run — `workflow` \
             (default `development`), the person's `criteria`, a `task` (default this chat) and a \
             `note`; confirm ambiguous criteria with the person in the conversation first. A chat \
             that holds no task is told where one is walked, and `start` there is refused."
        }
        super::WORKFLOW_WAIT => {
            "A durable wait on an external fact: `start` declares (`kind`, `reason`, `expect`, \
             and `branch`/`headOid` for CI, `at`, or `source`+`filters` for an event; optional \
             `expiresInSecs`, default 2h), `status` reads the open waits and the watcher's last \
             observation without a fresh forge call, `cancel` records a `reason` and disarms. \
             The engine watches it and wakes this run's chat once when it resolves, fails, is \
             superseded or times out — end your turn after start, do not poll."
        }
        super::WORKFLOW_MERGE => {
            "Record the engine-verified merge receipt in the `merge` stage after merging with \
             the checkout remote's forge CLI: `url` (https, in this run's repository), optional \
             `headOid` (must match checkout HEAD) and `method` (the CLI used). With \
             `integration: local-ff`, omit `url` and pass `method: \"local-ff\"`: the engine \
             rebases and fast-forward pushes locally. Refused by name with nothing written \
             unless the approval, stage and repository checks hold; recording it hands over \
             `merge-receipt` and moves the run to `done`."
        }
        super::WORKFLOW_FANOUT => {
            "Fan this stage out into independent children, then join them. `action` is `start`, \
             `join`, `record` or `abandon`. `start` with two or more `children` (`label`, `brief` \
             each) builds one chat per child — read-only unless `readOnly: false` — and sends it \
             that brief; `cwd` is the worktree it runs in, and a child runs this chat's model \
             (naming a `model` is refused by name). `join` is `all` (default), \
             `any`, or `quorum` (`quorum` says how many). `join` waits a bounded time and refuses \
             while a child runs or the rule is unmet. `record` writes down a `child` that cannot \
             report for itself (`outcome` `failed` or `cancelled`; only the child says it \
             succeeded), and `abandon` gives up on the rest (`reason`). One fan-out per stage \
             visit."
        }
        // The verdict is the longest workflow declaration, and the merge-mode
        // sentences that issue #578 added to it left no room under the budget
        // (issue #583): said briefly here, with both modes still named.
        super::WORKFLOW_VERDICT => {
            "The verdict on the stage this thread was opened for. `verdict`: `advance` (complete \
             against the frozen criteria), `loopBack` (another round) or `escalate` (not judgeable \
             here, or the person decides); a stage listing `outcomes` also takes `outcome`, one of \
             its names, routing the next step. On a move that ends the run, `mergeMode` decides who \
             says the last word: on `auto` this verdict or outcome finishes the run and lets the \
             engine merge; on `confirm` it certifies the stage, and the run waits for the person's. \
             Read the deliverables themselves, not summaries. `reason` says what you checked and \
             found; `inputs` names the deliverables it rests on; `scores` is one row per criterion \
             (`criterion`, `pass` or 0-100 `score`, `note`); leave it out only when they cannot be \
             scored one by one, and say why. A verdict counts only from the run's recorded review \
             thread; one from the working chat is refused by name."
        }
        super::mcp_servers::REQUEST_MCP_CHANGE => {
            "Ask to change the person's MCP servers: `add` (a `preset` by id, remote https `url`, \
             or `command` here), `remove`, `enable`, `disable` (by id or agentName). Keyed servers \
             take `vault_secret_ref` (an existing Vault secret's id, never its value; the host \
             resolves it). Nothing changes until the person allows it in Crosspond's window; a \
             sign-in opens in their browser. `wait_secs` waits for the answer; otherwise returns \
             the request `id`."
        }
        super::privileged_command::RUN_PRIVILEGED_COMMAND => {
            "Ask the person, in a masked card in this chat, to run one command with administrator privileges (`command`, optional `cwd`, `reason`, `timeout_secs`). The host runs it once with sudo and clears sudo's timestamp; the password is never stored, logged, or visible to you, and only the person can answer. With `wait_secs`, waits for the exit status and output; otherwise returns the request `id`."
        }
        super::vault_secret::REQUEST_VAULT_SECRET => {
            "Ask the person, in a masked Vault card in this chat, for a secret (`service`, \
             optional `label`, `kind`, `reason`). The host writes the value straight into this \
             device's Local Vault; it never enters the chat, the model's context or any log. \
             Returns the request `id` immediately, or with `wait_secs` waits for the answer and \
             returns `vaultSecretRef` — the id of the created Vault secret, never its value."
        }
        _ => return None,
    })
}

/// A property's short description, for the tools whose full one is over budget.
///
/// Only the fields a caller cannot read off the name need one: the rest keep
/// their name, type, enum and default, and the tool's description or its error
/// replies say the rest. Looked up per tool first (the same property name can
/// mean different things), then by name alone — a batched tool embeds another
/// tool's schema under `requests`, and those fields are that tool's.
fn compact_property(tool: &str, property: &str) -> Option<&'static str> {
    match (tool, property) {
        // A palette names twenty keys and repeats itself under `light` and
        // `dark`, so the words for it live in the tool's description — which
        // names each of these — rather than twice in the schema.
        (super::themes::CREATE_THEME | super::themes::UPDATE_THEME, "light" | "dark" | "name") => {
            None
        }
        (super::themes::CREATE_THEME, "vscode") => None,
        (super::themes::UPDATE_THEME, "id") => None,
        // The tools the lower budget newly compacts keep the words their own
        // fields need: these names mean different things elsewhere (`text` is
        // a colour in a theme palette), so they are not generic.
        (super::MESSAGE_BOT, "bot" | "botId") => Some("Its id, prefix, or name."),
        (super::MESSAGE_BOT, "text") => Some("What to say."),
        (super::MESSAGE_BOT, "reply") => Some("This answers its message."),
        (super::MESSAGE_BOT, "expects_reply") => Some("This asks for an answer."),
        (super::MESSAGE_BOT, "expectation_id") => Some("The wait this reply closes."),
        (super::WORKFLOW_STATE, "note" | "task") => Some("For start."),
        // Issue #419: the route a run walks, and the named outcome a verdict
        // may use — each named in short because the full text is over the
        // budget the compacted declaration fits.
        (super::WORKFLOW_STATE, "path") => Some("For start: the route it walks."),
        (super::WORKFLOW_VERDICT, "outcome") => Some("A name the stage declares."),
        (super::bots_admin::CREATE_BOT, "purpose") => Some("What the bot looks after."),
        (super::bots_admin::CREATE_BOT, "projects") => Some("The projects it works in."),
        (super::bots_admin::CREATE_BOT, "deviceId") => Some("Omit: MCP creation is local-only."),
        (super::bots_admin::CONFIGURE_BOT_CAPABILITIES, "bot") => Some("Its id, prefix, or name."),
        (super::bots_admin::CONFIGURE_BOT_CAPABILITIES, "toolProfile" | "toolCategories") => None,
        // Fields carried by thread/task creation whose long prose is in the
        // tool's description and its error replies, not needed on every call.
        (super::CREATE_THREAD, "worktree") => Some("An existing worktree to continue in."),
        (super::START_TASK, "worktree") => Some("An existing worktree to continue in."),
        (super::START_TASK, "path") => Some("The named route to walk."),
        (super::START_COLLABORATION, "bot" | "botId" | "name") => {
            Some("Its id, prefix, or name.")
        }
        (super::SHOW_VISUAL, "script") => Some("The Luau script."),
        (super::SHOW_VISUAL, "assets") => Some("Files it uses: name -> path."),
        // `run_command`'s own command, not an MCP server's (the generic
        // `command` below is `request_mcp_change`'s).
        (super::commands::RUN_COMMAND, "command") => Some("The shell command."),
        (super::commands::RUN_COMMAND, "background") => Some("Keep it running; returns an id."),
        (super::commands::RUN_COMMAND, "cwd") => None,
        (super::commands::RUN_COMMAND, "timeout_secs") => Some("Kill after this many seconds."),
        (super::commands::COMMAND_OUTPUT, "wait_secs") => {
            Some("Seconds to wait for it to end (0-600).")
        }
        // Every field is named in the tool's own description: a line of schema
        // prose costs ~24 bytes in the JSON around it, and this declaration has
        // none to spare.
        ("create_chat" | "create_chats", _) => None,
        // Automation's own fields: a run has none of this conversation, so
        // its prompt is a goal for a future self. Kept to that tool, so a
        // later tool with a `kind` or a `thread` of its own does not inherit
        // its wording.
        // Named in the description instead: a schema line's ~24 bytes of JSON
        // around it cost more than the words are worth at this budget.
        (super::AUTOMATION, _) => None,
        (super::COMMITMENT, "checkAt") => Some("When to check next (RFC 3339)."),
        (super::COMMITMENT, "commitment") => Some("Its id, prefix, or exact title."),
        (super::COMMITMENT, "description") => Some("The detail."),
        (super::COMMITMENT, "note") => Some("Why, in one line."),
        (super::COMMITMENT, "refs") => Some("Typed links the engine reads."),
        (super::COMMITMENT, "resolution") => Some("`done`, `cancelled`, `superseded`."),
        (super::COMMITMENT, "sourceChatId") => Some("Where it was raised."),
        (super::COMMITMENT, "sourceThreadId") => Some("The thread it was raised in."),
        (super::COMMITMENT, "status") => Some("`inProgress` or `waitingUser`."),
        (super::COMMITMENT, "title") => Some("What is owed, in one line."),
        // Every field's meaning is in the description and the enum is the
        // actions themselves: no schema prose to spend the budget on.
        (super::desktop::DESKTOP, _) => None,
        // The browser's fields likewise: its description names them (a `ref`,
        // a `key`, a `direction`, what `wait` waits for), so a schema line
        // would spend the budget twice.
        (super::browser::BROWSER, _) => None,
        (super::WORKFLOW_FANOUT, "readOnly") => Some("Default true: cannot edit what it checks."),
        (super::WORKFLOW_FANOUT, _) => None,
        (super::WORKFLOW_WAIT, _) => None,
        (super::WORKFLOW_MERGE, _) => None,
        (super::mcp_servers::REQUEST_MCP_CHANGE, "auth") => {
            Some("`oauth` (default), `none`, or `bearer`/`headers`.")
        }
        (super::mcp_servers::REQUEST_MCP_CHANGE, "vault_secret_ref") => {
            Some("An existing Vault secret's id.")
        }
        (super::mcp_servers::REQUEST_MCP_CHANGE, "wait_secs") => {
            Some("Seconds to wait (default 0).")
        }
        (super::mcp_servers::REQUEST_MCP_CHANGE, "preset") => Some("A preset's id."),
        (super::mcp_servers::REQUEST_MCP_CHANGE, "server") => Some("Its id or agentName."),
        (super::mcp_servers::REQUEST_MCP_CHANGE, "account") => {
            Some("An account name (Work, Personal).")
        }
        (super::mcp_servers::REQUEST_MCP_CHANGE, "url") => Some("An https URL."),
        (super::mcp_servers::REQUEST_MCP_CHANGE, "command") => Some("A stdio server command."),
        (super::mcp_servers::REQUEST_MCP_CHANGE, "args") => Some("Its arguments."),
        (super::vault_secret::REQUEST_VAULT_SECRET, "service" | "label" | "kind" | "reason" | "wait_secs") => None,
        (super::privileged_command::RUN_PRIVILEGED_COMMAND, "command" | "cwd" | "reason" | "timeout_secs" | "wait_secs") => None,
        _ => match property {
            "action" => Some("What to do."),
            "name" => Some("What it is called."),
            "title" => Some("A title."),
            "label" => Some("A unique label."),
            "brief" => Some("The whole task."),
            "criteria" => Some("The person's acceptance criteria."),
            "issue" => Some("A GitHub issue: URL or owner/repo#N."),
            "workflow" => Some("`development`, or omit for a plain task."),
            "project" => Some("A linked project."),
            "device" => Some("Run it on that device."),
            "model" => Some("A model id this device's harness declares."),
            "subbot" => Some("A subbot of yours (`worker` is the default)."),
            "harness" => Some("A harness id."),
            "parent" => Some("Parent chat."),
            "reasoning" => Some("low, medium, high, or max."),
            "sandbox" | "access" => Some("No wider than this chat's."),
            "plan" => Some("Plan before changing."),
            "cloud" => Some("A Cloud machine."),
            "timeout_secs" => Some("Seconds to wait: a poll, not a session (90 by default)."),
            "requests" => Some("One per chat."),
            "id" => Some("Its id, from the listing tool."),
            "readOnly" => Some("Default true."),
            // Named in the tool description instead: one sentence covers it.
            "cwd" => None,
            "light" | "dark" => None,
            "vscode" => None,
            "reason" => Some("Why, in your words."),
            _ => None,
        },
    }
}

/// Replace every property's description with its short one, or take it away:
/// the structure (types, enums, defaults, `required`) is left exactly as it is.
fn compact_schema(schema: &mut Value, tool: &str) {
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        for (property, definition) in properties.iter_mut() {
            if let Some(object) = definition.as_object_mut() {
                match compact_property(tool, property) {
                    Some(text) => {
                        object.insert("description".to_owned(), Value::String(text.to_owned()));
                    }
                    None => {
                        object.remove("description");
                    }
                }
            }
            compact_schema(definition, tool);
        }
    }
    if let Some(items) = schema.get_mut("items") {
        compact_schema(items, tool);
    }
    if let Some(additional) = schema.get_mut("additionalProperties")
        && additional.is_object()
    {
        compact_schema(additional, tool);
    }
}

/// The schema keywords whose value is a map of *names* to schemas: the keys
/// there are property names (`description`, `title`, a tool's own field), not
/// keywords, so stripping a description must not delete one of them.
const SCHEMA_MAP_KEYWORDS: [&str; 5] = [
    "properties",
    "patternProperties",
    "$defs",
    "definitions",
    "dependentSchemas",
];

/// Every `description` in the schema, gone. The last resort when a compacted
/// declaration is still over budget: the fields, their types, choices and
/// `required` membership are what a call needs, and the tool's own replies
/// explain the rest.
///
/// Only the `description` *keyword* goes. A property may be called
/// `description` (`commitment` has one), and that entry is part of the call
/// contract, not prose: the keys of a schema map are names.
fn strip_descriptions(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            map.remove("description");
            for (keyword, value) in map.iter_mut() {
                if SCHEMA_MAP_KEYWORDS.contains(&keyword.as_str())
                    && let Value::Object(named) = value
                {
                    for definition in named.values_mut() {
                        strip_descriptions(definition);
                    }
                    continue;
                }
                strip_descriptions(value);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_descriptions(item);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use crate::zeron::Origin;

    /// The bot's own conversation — where `automation`, `create_thread` and the
    /// other tools Antigravity dropped are offered.
    fn bot_origin(harness: Option<HarnessId>) -> Origin {
        Origin {
            chat_id: Some("chat-ada".into()),
            device_id: Some("dev-local".into()),
            bot_id: Some("ada".into()),
            bot_workspace: true,
            harness,
            ..Default::default()
        }
    }

    /// Every shape a run can be handed, so a tool added later is measured too.
    fn origins() -> Vec<(&'static str, Origin)> {
        let bot = bot_origin(Some(HarnessId::Antigravity));
        // The settings bot's own conversation is where `create_bot` and the
        // other settings-only tools are offered, and the live run in issue
        // #174 lost `create_bot` from exactly there: a bot with a settings
        // origin is the shape the size guard has to measure (issue #174).
        let settings = Origin {
            bot_id: Some(zeron_proto::SETTINGS_BOT_ID.into()),
            ..bot.clone()
        };
        vec![
            ("plain chat", Origin { chat_id: Some("chat-plain".into()), device_id: Some("dev-local".into()), ..bot.clone() }),
            ("bot conversation", bot.clone()),
            ("settings bot conversation", settings.clone()),
            (
                "settings bot as a delegating parent",
                Origin {
                    delegation: Delegation::Parent,
                    ..settings.clone()
                },
            ),
            ("bot thread", Origin { bot_id: None, ..bot.clone() }),
            ("review", Origin { workflow_review: Some("run-1".into()), ..bot.clone() }),
            ("child", Origin { workflow_child: Some("child-1".into()), ..bot.clone() }),
            (
                "delegating parent",
                Origin { delegation: Delegation::Parent, ..bot.clone() },
            ),
            ("delegated child", Origin { delegation: Delegation::Child, ..bot }),
        ]
    }

    fn sizes(origin: &Origin) -> Vec<(usize, &'static str)> {
        offered(origin)
            .iter()
            .map(|tool| (declaration_bytes(tool), tool.name))
            .collect()
    }

    /// The fields whose description the full declaration gave and the compact
    /// one did not, by path (`requests[].prompt`).
    fn described_properties(
        before: &Value,
        after: &Value,
        named_text: &str,
        path: &str,
        out: &mut Vec<String>,
    ) {
        let described = |value: &Value| {
            value
                .get("description")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty())
        };
        if let Some(properties) = before.get("properties").and_then(Value::as_object) {
            let nothing = serde_json::Map::new();
            let after_properties = after
                .get("properties")
                .and_then(Value::as_object)
                .unwrap_or(&nothing);
            for (name, definition) in properties {
                let here = after_properties.get(name);
                // The words may move into the tool's own description instead:
                // a field it names by hand does not need its own sentence.
                let named = named_text.contains(&format!("`{name}`"));
                if described(definition) && !named && !here.is_some_and(described) {
                    out.push(format!("{path}{name}"));
                }
                if let Some(here) = here {
                    described_properties(
                        definition,
                        here,
                        named_text,
                        &format!("{path}{name}."),
                        out,
                    );
                }
            }
        }
        if let (Some(before), Some(after)) = (before.get("items"), after.get("items")) {
            described_properties(before, after, named_text, &format!("{path}[]."), out);
        }
    }

    /// Every property name a schema mentions, at any depth (a batched tool
    /// embeds another tool's schema under `requests`).
    fn property_names(schema: &Value) -> Vec<String> {
        fn walk(schema: &Value, names: &mut Vec<String>) {
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                for (name, definition) in properties {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                    walk(definition, names);
                }
            }
            if let Some(items) = schema.get("items") {
                walk(items, names);
            }
        }
        let mut names = Vec::new();
        walk(schema, &mut names);
        names
    }

    /// Every property name any shape of this tool offers. A compact text that
    /// names one of these must ship a schema that has it: `wait` belongs to the
    /// default `create_chat`, not to a delegating parent's, which has `mode`
    /// and `wake` instead.
    fn catalog_property_names(tools: &[ToolDef], tool: &str) -> Vec<String> {
        let mut names = Vec::new();
        for offered in tools.iter().filter(|offered| offered.name == tool) {
            for name in property_names(&offered.input_schema) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// The identifiers a text puts in backticks, in order of appearance (an
    /// enum value, a tool name or a Luau call reads the same way as a field).
    fn backticked_identifiers(text: &str) -> Vec<&str> {
        let mut identifiers = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('`') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('`') else { break };
            let identifier = &after[..close];
            if !identifier.is_empty() && !identifiers.contains(&identifier) {
                identifiers.push(identifier);
            }
            rest = &after[close + 1..];
        }
        identifiers
    }

    /// The fields a text names that the catalog knows as a property of this
    /// tool in *some* shape, but that this shape's own schema does not offer.
    ///
    /// This is the invariant the compaction has to hold: a compact text may
    /// only name what the schema shipped with it has. Comparing a declaration
    /// to its own full form cannot see the mistake (compaction neither adds nor
    /// removes properties), so the check is against the catalog's other shapes.
    fn borrowed_property_names(text: &str, own: &[String], elsewhere: &[String]) -> Vec<String> {
        backticked_identifiers(text)
            .into_iter()
            .filter(|name| elsewhere.iter().any(|known| known == name))
            .filter(|name| !own.iter().any(|here| here == name))
            .map(str::to_owned)
            .collect()
    }

    /// A delegating parent's `create_chat` is offered `mode` and `wake` where
    /// the default one has `wait`, so its compact text has to name them: the
    /// words `wait` had are not dropped, they are the other two fields'.
    #[test]
    fn a_parents_compact_create_chat_says_mode_and_wake() {
        let parent = bot_origin(Some(HarnessId::Antigravity));
        let parent = Origin { delegation: Delegation::Parent, ..parent };
        let offered = offered(&parent);
        let create = offered.iter().find(|tool| tool.name == "create_chat").unwrap();
        for field in ["`mode`", "`wake`"] {
            assert!(
                create.description.contains(field),
                "the compact create_chat of a delegating parent does not mention {field}"
            );
        }
        assert!(!create.description.contains("`wait`"));
        assert!(create.input_schema["properties"]["mode"].is_object());
        assert!(create.input_schema["properties"]["wait"].is_null());
    }

    /// The shapes above include the settings bot's own conversation, which is
    /// where issue #174 lost `create_bot`: the guard only says something about
    /// that tool if the shape offering it is measured, and `offered` hands the
    /// settings tools to no other bot. The test finds those tools by
    /// difference — offered to a settings shape, offered to no other — so a
    /// tool added to the settings bot later is measured without this list
    /// being touched, and it fails if a settings shape stops offering one it
    /// should.
    #[test]
    fn the_settings_bots_own_tools_are_measured() {
        use std::collections::BTreeSet;

        let shapes = origins();
        let names = |origin: &Origin| -> BTreeSet<&'static str> {
            offered(origin).into_iter().map(|tool| tool.name).collect()
        };
        let is_settings =
            |origin: &Origin| origin.bot_id.as_deref() == Some(zeron_proto::SETTINGS_BOT_ID);
        let settings = shapes
            .iter()
            .filter(|(_, origin)| is_settings(origin))
            .collect::<Vec<_>>();
        assert!(
            !settings.is_empty(),
            "no shape in `origins` is the settings bot's own conversation"
        );
        let everywhere_else = shapes
            .iter()
            .filter(|(_, origin)| !is_settings(origin))
            .flat_map(|(_, origin)| names(origin))
            .collect::<BTreeSet<_>>();
        let only_the_settings_bot = names(&settings[0].1)
            .difference(&everywhere_else)
            .copied()
            .collect::<BTreeSet<_>>();
        for name in [
            bots_admin::CREATE_BOT,
            bots_admin::READ_BOT_MODEL_DEFAULT,
            bots_admin::CONFIGURE_BOT_MODEL,
            bots_admin::CONFIGURE_BOT_CAPABILITIES,
            bots_admin::RENAME_BOT,
            bots_admin::DELETE_BOT,
            bots_admin::CREATE_SUBBOT,
            bots_admin::CONFIGURE_SUBBOT,
            bots_admin::SET_ROLE_BINDING,
            bots_admin::LIST_ROLE_BINDINGS,
            bots_admin::GET_SUBBOT,
            bots_admin::LINK_BOT_PROJECT,
            bots_admin::UNLINK_BOT_PROJECT,
            bots_admin::LIST_BOT_MODELS,
            bots_admin::READ_BOT_SETTINGS,
        ] {
            assert!(
                only_the_settings_bot.contains(name),
                "{name} is not offered only to the settings bot: {only_the_settings_bot:?}"
            );
        }
        for (shape, origin) in settings {
            for (bytes, name) in sizes(origin) {
                if only_the_settings_bot.contains(name) {
                    assert!(
                        bytes <= COMPACT_DECLARATION_BUDGET,
                        "{name} is {bytes} bytes in a {shape}"
                    );
                }
            }
        }
    }

    /// The guard for issue #107: no declaration offered to Antigravity may
    /// reach the size at which it was seen dropping tools. A new tool, or a
    /// longer description on an old one, fails here rather than silently
    /// vanishing from a live bot's function table.
    #[test]
    fn every_declaration_antigravity_is_offered_fits_the_budget() {
        for (shape, origin) in origins() {
            for (bytes, name) in sizes(&origin) {
                assert!(
                    bytes <= COMPACT_DECLARATION_BUDGET,
                    "`{name}` is {bytes} bytes in a {shape}: over the {COMPACT_DECLARATION_BUDGET}-byte \
                     budget Antigravity drops declarations at (issue #107). Give it a compact \
                     description or shorter property descriptions in `compact_description` / \
                     `compact_property`."
                );
            }
        }
    }

    /// Compaction may take words away and nothing else: the same tools are
    /// offered, and every schema is the same apart from its descriptions —
    /// same properties, types, enums, defaults and `required`.
    #[test]
    fn compaction_takes_words_and_nothing_else() {
        for (shape, compacted) in origins() {
            let mut full = compacted.clone();
            full.harness = None;
            let full = offered(&full);
            let compacted = offered(&compacted);
            let names = |tools: &[ToolDef]| {
                let mut names: Vec<&str> = tools.iter().map(|tool| tool.name).collect();
                names.sort_unstable();
                names
            };
            assert_eq!(names(&full), names(&compacted), "{shape}: tool set changed");
            for (before, after) in full.iter().zip(compacted.iter()) {
                let mut before_schema = before.input_schema.clone();
                let mut after_schema = after.input_schema.clone();
                strip_descriptions(&mut before_schema);
                strip_descriptions(&mut after_schema);
                assert_eq!(
                    before_schema, after_schema,
                    "{}: compaction changed more than descriptions ({shape})",
                    before.name
                );
                assert!(!after.description.is_empty(), "{}: no description", after.name);
            }
        }
    }

    /// The tools Antigravity dropped in the live run are all offered inside the
    /// budget now — `automation` is the one the issue requires a live bot to
    /// call, and the rest are the same adaptation.
    #[test]
    fn the_dropped_tools_are_offered_compactly() {
        let mut origin = bot_origin(Some(HarnessId::Antigravity));
        // The theme authoring tools are opt-in now (issue #659); include them
        // so their compact declarations are still measured where they ship.
        origin.tool_profile = zeron_proto::BotToolProfile::full();
        let offered = offered(&origin);
        for name in [
            AUTOMATION,
            COMMITMENT,
            CREATE_THREAD,
            "create_chat",
            "create_chats",
            SHOW_VISUAL,
            crate::tools::themes::CREATE_THEME,
            crate::tools::themes::UPDATE_THEME,
            WORKFLOW_FANOUT,
            START_TASK,
            crate::tools::mcp_servers::REQUEST_MCP_CHANGE,
        ] {
            let tool = offered
                .iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("{name} is not offered"));
            assert!(
                declaration_bytes(tool) <= COMPACT_DECLARATION_BUDGET,
                "{name} is {} bytes",
                declaration_bytes(tool)
            );
        }
        // The declaration a bot is handed still says how to create one.
        let automation = offered.iter().find(|tool| tool.name == AUTOMATION).unwrap();
        for word in ["`once`", "`recurring`", "`event`", "prompt", "thread"] {
            assert!(
                automation.description.contains(word),
                "the compact automation description does not mention {word}"
            );
        }
        assert_eq!(automation.input_schema["required"], json!(["action"]));
    }

    /// Every eager named harness is handed the compact form of an oversized
    /// declaration, not only Antigravity (issue #509): all of them pay for the
    /// words on every request. A server launched with no harness name still
    /// gets the full reference.
    #[test]
    fn every_named_harness_gets_the_compact_declarations() {
        let full = offered(&bot_origin(None));
        let visual = full.iter().find(|tool| tool.name == SHOW_VISUAL).unwrap();
        assert!(
            visual.description.len() > 4000,
            "the full show_visual reference is what an unnamed server reads"
        );
        for harness in [
            HarnessId::ClaudeCode,
            HarnessId::Codex,
            HarnessId::Opencode,
            HarnessId::Muse,
            HarnessId::Antigravity,
        ] {
            let offered = offered(&bot_origin(Some(harness)));
            assert_eq!(offered.len(), full.len(), "{harness:?}: tool set changed");
            for (before, after) in full.iter().zip(offered.iter()) {
                if declaration_bytes(before) <= COMPACT_DECLARATION_BUDGET {
                    continue;
                }
                assert!(
                    declaration_bytes(after) <= COMPACT_DECLARATION_BUDGET,
                    "{harness:?}: {} is {} bytes, still over the budget",
                    after.name,
                    declaration_bytes(after)
                );
            }
            let after = offered.iter().find(|tool| tool.name == SHOW_VISUAL).unwrap();
            assert!(
                after.description.len() < visual.description.len(),
                "{harness:?}: show_visual kept its full text"
            );
        }
    }

    /// Issue #691: Pi's bridge registers only [`PI_DIRECT_TOOLS`] eagerly.
    /// Those oversized declarations are compact because Pi pays for them each
    /// request; every deferred declaration stays full so `tool_search` can
    /// return the original schema and the model calls it without a second
    /// describe step.
    #[test]
    fn pi_keeps_deferred_declarations_full_for_tool_search() {
        let full = offered(&bot_origin(None));
        let pi = offered(&bot_origin(Some(HarnessId::Pi)));
        assert_eq!(pi.len(), full.len(), "Pi: tool set changed");
        for (before, after) in full.iter().zip(pi.iter()) {
            assert_eq!(before.name, after.name, "Pi: catalog order changed");
            if PI_DIRECT_TOOLS.contains(&after.name) {
                if declaration_bytes(before) > COMPACT_DECLARATION_BUDGET {
                    assert!(
                        declaration_bytes(after) <= COMPACT_DECLARATION_BUDGET,
                        "{} is {} bytes on Pi, still over the direct budget",
                        after.name,
                        declaration_bytes(after)
                    );
                }
            } else {
                assert_eq!(after.description, before.description, "{} lost its full text on Pi", after.name);
                assert_eq!(after.input_schema, before.input_schema, "{} lost schema bytes on Pi", after.name);
            }
        }
        let visual = pi.iter().find(|tool| tool.name == SHOW_VISUAL).unwrap();
        assert!(
            !PI_DIRECT_TOOLS.contains(&SHOW_VISUAL),
            "show_visual is deferred on Pi"
        );
        assert!(visual.description.len() > 4000, "deferred show_visual stays full on Pi");
        let create_chat = pi.iter().find(|tool| tool.name == "create_chat").unwrap();
        assert!(
            PI_DIRECT_TOOLS.contains(&"create_chat"),
            "create_chat is a direct core tool"
        );
        assert!(
            declaration_bytes(create_chat) <= COMPACT_DECLARATION_BUDGET,
            "direct create_chat is compact on Pi: {} bytes",
            declaration_bytes(create_chat)
        );

        // Optional categories use the same split: a deferred authoring tool
        // keeps its full declaration for search.
        let mut full_origin = bot_origin(None);
        full_origin.tool_profile = zeron_proto::BotToolProfile::full();
        let mut pi_origin = bot_origin(Some(HarnessId::Pi));
        pi_origin.tool_profile = zeron_proto::BotToolProfile::full();
        let full = offered(&full_origin);
        let pi = offered(&pi_origin);
        for (before, after) in full.iter().zip(pi.iter()) {
            if !PI_DIRECT_TOOLS.contains(&after.name) {
                assert_eq!(after.description, before.description, "{} lost its full text on Pi", after.name);
                assert_eq!(after.input_schema, before.input_schema, "{} lost schema bytes on Pi", after.name);
            }
        }
    }

    /// Issue #823: the workflow's moving parts are core on Pi, not behind
    /// `tool_search`: an implementer that finishes a turn must be able to call
    /// `workflow_artifact` directly, and the reviewer `workflow_verdict`.
    #[test]
    fn workflow_tools_are_direct_on_pi() {
        for name in [
            "workflow_state",
            "advance",
            "workflow_criteria",
            "workflow_skill",
            "workflow_templates",
            "workflow_artifact",
            "workflow_merge",
            "workflow_review",
            "workflow_verdict",
            "workflow_fanout",
            "workflow_wait",
            "workflow_child_report",
        ] {
            assert!(
                PI_DIRECT_TOOLS.contains(&name),
                "{name} is a direct core tool on Pi"
            );
        }
    }

    /// The Pi bridge has its own copy of the direct-tool list because it runs
    /// as JavaScript inside Pi. Keep the two lists exact: a name in only one
    /// side would either pay for it twice or hide it from both the direct list
    /// and the compact/deferred split.
    #[test]
    fn pi_direct_tools_match_the_bridge_list() {
        let source = include_str!("../../../harness/src/pi/mcp.mjs");
        let start = source
            .find("export const CORE_TOOL_NAMES = Object.freeze([")
            .expect("mcp.mjs exports CORE_TOOL_NAMES");
        let rest = &source[start..];
        let open = rest.find('[').expect("list starts");
        let close = rest[open..].find("]);").expect("list ends");
        let list = &rest[open + 1..open + close];
        let bridge: Vec<&str> = list
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| entry.trim_matches('"'))
            .collect();
        assert_eq!(
            bridge,
            PI_DIRECT_TOOLS,
            "crates/harness/src/pi/mcp.mjs CORE_TOOL_NAMES and declarations::PI_DIRECT_TOOLS must match"
        );
    }

    /// Compaction by words alone is enough for every tool that needs it, in
    /// every shape a run can be handed: the fallback that drops property
    /// descriptions entirely is never reached with the catalog as it stands.
    #[test]
    fn words_alone_are_enough() {
        let mut over: Vec<String> = Vec::new();
        for (shape, origin) in origins() {
            let mut full = origin.clone();
            full.harness = None;
            for tool in offered(&full) {
                if declaration_bytes(&tool) <= COMPACT_DECLARATION_BUDGET {
                    continue;
                }
                let compacted = compact(&tool, origin.delegation);
                if declaration_bytes(&compacted) > COMPACT_DECLARATION_BUDGET {
                    over.push(format!(
                        "{shape}: {} is {} bytes",
                        tool.name,
                        declaration_bytes(&compacted)
                    ));
                }
            }
        }
        assert!(over.is_empty(), "these need more than words: {over:?}");
    }

    /// Compaction takes prose away from a property only when the full text had
    /// none: every field the caller was told about is still told about, in
    /// every shape — a delegating parent's `mode` and `wake` included.
    #[test]
    fn a_compact_declaration_keeps_every_field_the_full_one_described() {
        let mut lost: Vec<String> = Vec::new();
        for (shape, compacted) in origins() {
            let mut full = compacted.clone();
            full.harness = None;
            for (before, after) in offered(&full).iter().zip(offered(&compacted).iter()) {
                // Fitting the whole surface to the budget (issue #282, below)
                // may take every property description of the largest
                // declarations; where prose is left, compaction still has to
                // keep every field it described.
                if !has_property_prose(&after.input_schema) {
                    continue;
                }
                let mut described = Vec::new();
                described_properties(
                    &before.input_schema,
                    &after.input_schema,
                    &after.description,
                    "",
                    &mut described,
                );
                for field in described {
                    lost.push(format!("{} ({shape}): {field}", before.name));
                }
            }
        }
        assert!(
            lost.is_empty(),
            "compaction took the words for these fields: {lost:?}"
        );
    }

    /// Whether any property of this schema still carries prose.
    fn has_property_prose(schema: &Value) -> bool {
        let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
            return false;
        };
        properties.values().any(|property| match property {
            Value::Object(map) => map.contains_key("description") || has_property_prose(property),
            Value::Array(items) => items.iter().any(has_property_prose),
            _ => false,
        })
    }

    /// Fitting the surface takes words, never a tool: every declaration the
    /// harness would have been handed is still handed over, with every
    /// property, type, choice, default and `required` it had, and with the
    /// tool's own description — which says what the tool is for and what its
    /// fields are called — still in place.
    #[test]
    fn fitting_the_surface_takes_words_and_nothing_else() {
        for (shape, compacted) in origins() {
            let mut full = compacted.clone();
            full.harness = None;
            let full = offered(&full);
            let fitted = offered(&compacted);
            let names = |tools: &[ToolDef]| {
                let mut names: Vec<&str> = tools.iter().map(|tool| tool.name).collect();
                names.sort_unstable();
                names
            };
            assert_eq!(
                names(&full),
                names(&fitted),
                "{shape}: fitting the surface changed the tool set"
            );
            for (before, after) in full.iter().zip(fitted.iter()) {
                let mut before_schema = before.input_schema.clone();
                let mut after_schema = after.input_schema.clone();
                strip_descriptions(&mut before_schema);
                strip_descriptions(&mut after_schema);
                assert_eq!(
                    before_schema, after_schema,
                    "{}: fitting changed more than descriptions ({shape})",
                    before.name
                );
                assert!(
                    !after.description.is_empty(),
                    "{}: fitting left no description ({shape})",
                    before.name
                );
            }
        }
    }

    /// The guard for issue #282: the harness sheds whole declarations, largest
    /// first, until the *sum* fits its budget — 75 declarations of 60,900
    /// bytes were handed to it in the live run and the model's function table
    /// kept 71 of them, totalling 54,803. So the surface has to fit here first.
    ///
    /// A shape whose surface is over the budget with every description gone
    /// has given all the words it can: from there the harness decides, so the
    /// shape is named below instead of shrinking a bot's tools in silence.
    /// Trimming those declarations is the work the list records.
    #[test]
    fn the_surface_antigravity_is_offered_fits_the_surface_budget() {
        let mut over: Vec<&str> = Vec::new();
        for (shape, origin) in origins() {
            let tools = offered(&origin);
            let total = surface_bytes(&tools);
            if total <= DROPPED_SURFACE_BUDGET {
                continue;
            }
            let mut floor = tools.clone();
            for tool in floor.iter_mut() {
                strip_descriptions(&mut tool.input_schema);
            }

            assert_eq!(
                total,
                surface_bytes(&floor),
                "{shape}: {total} bytes, {DROPPED_SURFACE_BUDGET} allowed, but fitting stopped at \
                 {} with every description already gone",
                surface_bytes(&floor)
            );
            over.push(shape);
        }
        // (A delegated child's own surface reached 52,852 bytes with every
        // description gone and the budget moved to 53,200 for issue #390, so
        // it fits now. The two below still cannot be brought under it with
        // their declarations as they stand; trimming them is the work this
        // list records. Issue #475 removed `model_entries` and
        // `register_model`, which took the review, child and delegating-parent
        // shapes under the budget.)
        let known = ["settings bot conversation", "settings bot as a delegating parent"];
        assert_eq!(
            over, known,
            "these shapes cannot be brought under the {DROPPED_SURFACE_BUDGET}-byte surface budget \
             with words alone; trim their declarations rather than letting Antigravity shed them"
        );
    }

    /// Issue #659: the default profile drops the 21 optional plugin/template/
    /// theme authoring tools from every named harness's bot-conversation
    /// surface, while `full` still offers them. The test doubles as the
    /// reproducible before/after measurement when run with `--nocapture`.
    #[test]
    fn the_default_profile_drops_the_21_optional_authoring_tools() {
        for harness in [
            HarnessId::Pi,
            HarnessId::ClaudeCode,
            HarnessId::Codex,
            HarnessId::Opencode,
            HarnessId::Muse,
        ] {
            let before_origin = {
                let mut origin = bot_origin(Some(harness));
                origin.tool_profile = zeron_proto::BotToolProfile::full();
                origin
            };
            let before = offered(&before_origin);
            let after = offered(&bot_origin(Some(harness)));
            assert_eq!(
                before.len(),
                after.len() + 21,
                "{harness:?}: expected exactly the 21 optional tools removed"
            );
            let before_bytes = surface_bytes(&before);
            let after_bytes = surface_bytes(&after);
            assert!(after_bytes < before_bytes, "{harness:?}: surface did not shrink");
            eprintln!(
                "issue #659 {harness:?}: before {} tools / {:.1} KB (~{} tokens), after {} tools / {:.1} KB (~{} tokens)",
                before.len(),
                before_bytes as f64 / 1024.0,
                before_bytes / 4,
                after.len(),
                after_bytes as f64 / 1024.0,
                after_bytes / 4,
            );
        }
    }

    /// A compact description never names a property its own schema does not
    /// offer. `wait` is the case that matters: a delegating parent's
    /// `create_chat` has `mode` and `wake` instead, so the default text (which
    /// names `wait`) must not be the one that ships there.
    ///
    /// The names are read out of the text and matched against the properties
    /// the catalog knows for that tool in any shape — a text may borrow a
    /// field from a sibling shape only by shipping its schema too. That makes
    /// the guard able to fail on the mistake it describes; comparing a compact
    /// declaration to its own full form could not, since compaction keeps every
    /// property.
    #[test]
    fn a_compact_description_names_only_what_its_schema_offers() {
        let shapes = origins();
        let mut catalog: Vec<ToolDef> = Vec::new();
        for (_, origin) in &shapes {
            let mut full = origin.clone();
            full.harness = None;
            catalog.extend(offered(&full));
        }
        let mut borrowed: Vec<String> = Vec::new();
        for (shape, compacted) in &shapes {
            let mut full = compacted.clone();
            full.harness = None;
            for (before, after) in offered(&full).iter().zip(offered(compacted).iter()) {
                if declaration_bytes(before) <= COMPACT_DECLARATION_BUDGET {
                    continue;
                }
                let own = property_names(&after.input_schema);
                let known = catalog_property_names(&catalog, after.name);
                for name in borrowed_property_names(&after.description, &own, &known) {
                    borrowed.push(format!("{} ({shape}): {name}", after.name));
                }
            }
        }
        assert!(
            borrowed.is_empty(),
            "these compact descriptions name a property their own schema does not offer: \
             {borrowed:?}"
        );
    }

    /// The guard above is not vacuous: the default `create_chat` text names
    /// `wait`, and a delegating parent's schema does not offer it. Handing that
    /// text to that schema is exactly the mistake, and the guard says so.
    #[test]
    fn the_property_name_guard_notices_a_text_borrowed_from_another_shape() {
        let shapes = origins();
        let mut catalog: Vec<ToolDef> = Vec::new();
        for (_, origin) in &shapes {
            let mut full = origin.clone();
            full.harness = None;
            catalog.extend(offered(&full));
        }
        let mut parent = bot_origin(Some(HarnessId::Antigravity));
        parent.delegation = Delegation::Parent;
        let create = offered(&parent)
            .into_iter()
            .find(|tool| tool.name == "create_chat")
            .unwrap();
        let own = property_names(&create.input_schema);
        let known = catalog_property_names(&catalog, "create_chat");
        let default = compact_description("create_chat", Delegation::Child).unwrap();
        assert!(default.contains("`wait`"));
        assert!(
            borrowed_property_names(default, &own, &known) == ["wait".to_owned()],
            "the guard does not notice a parent's create_chat being told to `wait`"
        );
        // The text that actually ships there passes: it names `mode` and `wake`.
        assert!(borrowed_property_names(&create.description, &own, &known).is_empty());
    }

    /// Issue #470: the compact `message_bot` an Antigravity bot is handed must
    /// say what the full one does — a one-to-one delegation is a chat of the
    /// target bot, not a collaboration thread — and must not name `botId`, which
    /// the trimmed schema no longer offers.
    #[test]
    fn the_compact_mail_description_matches_the_change() {
        let text = compact_description(super::super::MESSAGE_BOT, Delegation::Off).unwrap();
        assert!(
            text.contains("one-to-one delegation defaults to this"),
            "the compact text keeps the chat-first default: {text}"
        );
        assert!(
            text.contains("with no `chat` a new user-facing chat"),
            "the compact text says the default opens a chat: {text}"
        );
        assert!(
            !text.contains("belongs in a collaboration thread"),
            "the old default is gone: {text}"
        );
        assert!(!text.contains("botId"), "it does not name a property the schema dropped: {text}");
        // And it names what the trimmed schema does offer.
        let props = property_names(&offered(&bot_origin(Some(HarnessId::Antigravity)))
            .into_iter()
            .find(|tool| tool.name == super::super::MESSAGE_BOT)
            .unwrap()
            .input_schema);
        assert!(props.contains(&"chat".to_owned()), "chat is offered: {props:?}");
    }

    /// Stripping descriptions is a last resort that removes prose only: a
    /// property literally named `description` is part of the call contract
    /// (`commitment` has one) and survives, with its own metadata stripped.
    #[test]
    fn stripping_descriptions_keeps_a_property_named_description() {
        let mut schema = json!({
            "type": "object",
            "description": "The tool.",
            "properties": {
                "description": {"type": "string", "description": "The detail."},
                "title": {"type": "string", "description": "One line."},
                "nested": {
                    "type": "object",
                    "description": "A group.",
                    "properties": {
                        "description": {"type": "string", "description": "Nested detail."}
                    }
                },
                "requests": {
                    "type": "array",
                    "description": "One per chat.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "description": {"type": "string", "description": "Item detail."}
                        }
                    }
                }
            }
        });
        strip_descriptions(&mut schema);
        assert_eq!(
            schema,
            json!({
                "type": "object",
                "properties": {
                    "description": {"type": "string"},
                    "title": {"type": "string"},
                    "nested": {
                        "type": "object",
                        "properties": {"description": {"type": "string"}}
                    },
                    "requests": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {"description": {"type": "string"}}
                        }
                    }
                }
            })
        );
        // The one the issue names, in the shape a run is really handed.
        let commitment = offered(&bot_origin(Some(HarnessId::Antigravity)))
            .into_iter()
            .find(|tool| tool.name == COMMITMENT)
            .unwrap();
        let mut stripped = commitment.input_schema.clone();
        strip_descriptions(&mut stripped);
        let field = stripped["properties"]["description"]
            .as_object()
            .expect("the call contract lost its `description` property");
        assert!(!field.contains_key("description"), "its metadata was not stripped");
    }

    /// A tool that already fits is handed exactly as it is: compaction is a fix
    /// for the oversized declarations, not a rewrite of the catalog.
    #[test]
    fn tools_that_fit_are_untouched() {
        let full = offered(&bot_origin(None));
        // `adapt` alone, not `offered`: fitting the *sum* of the surface to the
        // harness's budget is a second pass (issue #282) that may still take a
        // fitting tool's property descriptions, which this test is not about.
        for harness in [
            HarnessId::Antigravity,
            HarnessId::ClaudeCode,
            HarnessId::Pi,
        ] {
            let mut compact = full.clone();
            adapt(&mut compact, Some(harness), Delegation::Off);
            for (before, after) in full.iter().zip(compact.iter()) {
                if declaration_bytes(before) <= COMPACT_DECLARATION_BUDGET {
                    assert_eq!(before.description, after.description, "{}", before.name);
                    assert_eq!(before.input_schema, after.input_schema, "{}", before.name);
                }
            }
        }
    }
}

