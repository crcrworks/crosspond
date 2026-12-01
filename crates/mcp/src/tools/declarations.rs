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
//! Nothing in that split says whether the harness counts bytes, characters,
//! tokens or schema complexity, so the budget below is conservative on
//! purpose: it sits below the largest declaration that was *kept* (2340
//! bytes), rather than at the observed boundary.
//!
//! A compacted declaration says the same thing in fewer words: the tool's
//! description keeps the behaviour a caller must know, and each property keeps
//! its name, type, enum, default and `required` membership — only the prose
//! moves out (into the shorter descriptions, the tool's own error replies,
//! and the tools that list what it acts on). Nothing about the call itself
//! changes: the handlers and their validation are untouched.
//!
//! Only harnesses seen dropping declarations get the compact form. Every
//! other runtime is handed the full text, which is worth its words.

use serde_json::Value;

use zeron_proto::HarnessId;

use super::ToolDef;
use crate::zeron::Delegation;

/// The most bytes one declaration may take on a harness that drops oversized
/// ones: the name, the description, and the serialized input schema, the same
/// measure the evidence above uses.
///
/// Antigravity kept 2340 bytes and dropped 2783, so 2048 leaves ~13% of margin
/// under the largest declaration it was seen to keep. It is not a guess at the
/// harness's real limit (which may not even be bytes): it is the budget we can
/// defend, and the tests in this module hold every declaration Antigravity is
/// offered to it.
pub(super) const DROPPED_DECLARATION_BUDGET: usize = 2048;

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

/// Hand each tool to a harness that drops oversized declarations in a form it
/// will keep: over budget only, and never the tools that already fit.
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
    if !drops_oversized_declarations(harness) {
        return;
    }
    for tool in tools.iter_mut() {
        if declaration_bytes(tool) <= DROPPED_DECLARATION_BUDGET {
            continue;
        }
        let mut compacted = compact(tool, delegation);
        if declaration_bytes(&compacted) > DROPPED_DECLARATION_BUDGET {
            // Nothing left to say briefly: the fields keep their names, types
            // and choices, and the tool's own replies say what it needs.
            strip_descriptions(&mut compacted.input_schema);
        }
        *tool = compacted;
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
     task and it runs in the background, so the result wakes you (`mode`, `wake`). For several at \
     once use `create_chats`.";

/// A delegating parent's `create_chats`: one `wake` per request, so the text
/// has to say what `all` means.
const CREATE_CHATS_PARENT: &str = "Several children at once: each request takes `create_chat`'s \
     arguments and its own `prompt`, and `wake: \"all\"` on each wakes you once, when every one has \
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
            "A standing wiring: when a moment comes (`once`), a schedule comes round \
             (`recurring`), or something outside happens (`event`), wake yourself with a \
             `prompt`. A run has none of this conversation, so write the prompt as a goal and \
             link state. It works in a thread of its own and comes back here as a \
             `[result for …]` turn. `pause`, `resume` and `delete` act on one by name or id; \
             `automations` lists what you hold; `automation_runs` shows what one did."
        }
        super::COMMITMENT => {
            "A durable obligation you still owe, kept in the engine's ledger rather than in prose. \
             `create` with `title`, optional `description`, `checkAt` (when the watchdog looks \
             next; an hour from now if omitted) and typed `refs`; `update` moves `checkAt` or says \
             `waitingUser`; `close` needs a resolution — `done`, `cancelled`, or `superseded` when \
             another object carries it. When a check comes due, the engine wakes you with an \
             `[owed]` turn. When the future work has a shape, use that object instead — an \
             `automation` for a future run, `create_thread` for work to do now, a task, a decision \
             — and write a commitment only for an obligation nothing else carries."
        }
        super::MESSAGE_BOT => {
            "Write one loose note to another bot (`bot` / `botId` / `name`), in `text`. It lands \
             in that bot's own conversation and returns at once: the answer comes later as a \
             `[reply from …]` turn. Pass `reply` when answering one, `expects_reply` to ask for \
             a durable answer, and `expectation_id` to close the exact wait named in a \
             `[reply requested: …]` block. For work that takes more than one exchange, use \
             `start_collaboration` instead."
        }
        super::CREATE_THREAD => {
            "Start a thread of your own for work rather than conversation: the default place for \
             work — code or file changes, investigation and diagnosis even when brief, running \
             commands and tests, creating an artifact, research beyond a quick lookup, anything \
             long-running. Keep quick answers, decisions, coordination and auditing here. One \
             thread per independent task, never one per step. Put the whole task in `brief` (what \
             to achieve and how you will know it is done; link state instead of copying it). \
             Acknowledge it in one line, start it, then end your turn: it runs in the background \
             and its result comes back as a `[result for …]` turn. Name a `project` when the work \
             belongs to a repository, and a `model` purpose label to run it on a different model."
        }
        super::START_TASK => {
            "Start one unit of work: a task — the container the person sees, which holds the thread \
             that does the work. Use it when the work is one thing they asked for and will want to \
             see settled. Name it in `title`, put the whole task in `brief` (link state instead of \
             copying it), and name a `project` when it belongs to a repository. With \
             `workflow: \"development\"` the engine freezes your `criteria` and walks implement → \
             review → fix loop (three rounds at most) → merge-proposal → done; omit it for a plain \
             one-off. The thread runs in the background and its result comes back as a \
             `[result for …]` turn: end your turn rather than polling, and close the task with \
             `update_task`."
        }
        "create_chat" => {
            "Create a child chat to delegate work to. Give the whole task in `prompt`; it returns \
             as soon as the chat starts unless you ask it to `wait` for the first reply. `kind` \
             subagent (the default), side, or chat; delegation is one level deep. For several at \
             once use `create_chats`."
        }
        "create_chats" => {
            "Create several chats at once: each request takes `create_chat`'s arguments and its own \
             `prompt`, and they all start together. Results keep request order and carry per-request \
             errors; successful requests are not rolled back."
        }
        super::SHOW_VISUAL => {
            "Show an interactive visual (chart, table, dashboard, diagram, simulation, 3D view) \
             inline in this chat, above your final text reply; call it before writing that reply. \
             The reader sees it, so the reply adds only what the visual does not say. For an image \
             file, use `show_image`.\n\n\
             `script` is Luau (Lua 5.1 plus `+=`, `continue`, `if` expressions) in a sandbox with no \
             I/O: build state with `ui.state { … }` and data at the top level, then \
             `return function() return ui.column { … } end`. Crosspond calls the view again after \
             every handler, so a handler only assigns to state. Elements: `ui.column`, `ui.row`, \
             `ui.grid`, `ui.text`, `ui.span`, `ui.stat`, `ui.table`, `ui.chart`, `ui.rule`, \
             `ui.space`, `ui.link`, `ui.tabs`, `ui.toggle`, `ui.slider`, `ui.button`, `ui.canvas`, \
             `ui.scene`, `ui.shader`. Nodes are props tables: children are the array part, strings \
             are text, unknown props are errors. A canvas draws with `g:line`, `g:polyline`, \
             `g:polygon`, `g:rect`, `g:circle`, `g:arc`, `g:text`; a scene draws with `s:box`, \
             `s:sphere`, `s:cylinder`, `s:surface`, `s:mesh`, `s:line`, `s:path`, `s:point`, \
             `s:label`, `s:grid`, `s:axes`, `s:model`; a shader is a Shadertoy-style \
             `mainImage` with `iResolution`, `iTime`, `iMouse`, `iChannelN` and `inputs`. Colors \
             are theme tokens (`text`, `muted`, `faint`, `accent`, `on-accent`, `success`, \
             `warning`, `danger`, `border`, `chart1`–`chart6`), never hex (scene materials \
             excepted). Layout nodes carry no fill, border, shadow or padding: a visual is part of \
             the reply, not a card. Hover must not change its height. Crosspond runs the \
             script first and returns the first error with its line: fix it and call again."
        }
        super::themes::CREATE_THEME => {
            "Make a theme of yours on this device: `name` and a `light` and/or `dark` palette, or \
             `vscode` (a VS Code colour theme's JSON). A palette's colours are \"#rrggbb\": \
             `background`, `raised`, `text`, `muted`, `faint`, `accent`, `danger`, `warning`, \
             `success`, and `syntax` — 12 colours in this order: comment, keyword, string, number, \
             type, function, property, variable, punctuation, tag, attribute, invalid. Optional: \
             `shell`, `card`, `terminal`, `ansi` (16). Returns its id and `adjusted` (colours the \
             window shifted to stay readable)."
        }
        super::themes::UPDATE_THEME => {
            "Change one of your themes (`list_themes`: editable): rename it, give a scheme a new \
             `light`/`dark` palette, or take a scheme away with null. Its ids stay, so while it is \
             worn the window restyles at once. Palette keys are `create_theme`'s. Built-in and \
             template themes are read-only: copy one with `create_theme`."
        }
        super::WORKFLOW_FANOUT => {
            "Fan this stage out into independent children, then join them. \
             `action: start` with two or more `children` (a `label` and a `brief` each) builds one \
             chat per child — read-only unless it says `readOnly: false` — and sends it that \
             brief; a child's `cwd` is the worktree it runs in. `join` is `all` (default), `any`, \
             or `quorum` with a number. `action: join` waits a bounded time and refuses while a \
             child runs or the rule is unmet. `action: record` writes down a `child` that \
             cannot report for itself (`outcome` `failed` or `cancelled`; only the child says it \
             succeeded). `action: abandon` gives up on the rest, with a `reason`. One fan-out per \
             stage visit: asking again returns them."
        }
        super::mcp_servers::REQUEST_MCP_CHANGE => {
            "Ask to change the person's MCP servers: `add` one (a `preset` by id, a remote server \
             by https `url`, or a `command` run on this device), `remove`, `enable` or `disable` \
             one (by id or agentName, from `list_mcp_servers`). Nothing changes until the person \
             allows it in Crosspond's window, which shows them what you asked and why: you cannot \
             allow it for them, and a server that signs in opens its sign-in in their browser once \
             allowed. A server that takes an API key cannot be asked for (it would carry the key): \
             ask the person to add it in Settings → MCP. With `wait_secs` it waits for their \
             answer; otherwise it returns the request's id at once."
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
        (super::SHOW_VISUAL, "script") => Some("The Luau script (see the description)."),
        (super::SHOW_VISUAL, "assets") => Some("Files the script uses: name -> path."),
        ("create_chat", "kind") | ("create_chats", "kind") => {
            Some("subagent (default), side, chat.")
        }
        ("create_chat" | "create_chats", "wait") => Some("Wait for the first reply."),
        (super::COMMITMENT, "checkAt") => Some("When to check next (RFC 3339; an hour by default)."),
        (super::COMMITMENT, "commitment") => Some("Its id, id prefix, or exact title."),
        (super::COMMITMENT, "description") => Some("The detail your future self needs."),
        (super::COMMITMENT, "note") => Some("For close: why, in one line."),
        (super::COMMITMENT, "refs") => Some("Typed links the engine reads."),
        (super::COMMITMENT, "resolution") => Some("For close: `done`, `cancelled`, `superseded`."),
        (super::COMMITMENT, "sourceChatId") => Some("Where it was raised, if not here."),
        (super::COMMITMENT, "sourceThreadId") => Some("The thread it was raised in."),
        (super::COMMITMENT, "status") => Some("For update: `inProgress` or `waitingUser`."),
        (super::COMMITMENT, "title") => Some("For create: what is owed, in one line."),
        ("create_chat" | "create_chats", "mode") => Some("async (default) or wait (blocks)."),
        ("create_chat" | "create_chats", "wake") => Some("each (default) or all."),
        ("create_chat" | "create_chats", "prompt") => Some("The whole task for the child."),
        ("create_chat" | "create_chats", "project") => Some("A linked project to work in."),
        ("create_chat" | "create_chats", "device") => Some("Run it on that device."),
        ("create_chat" | "create_chats", "cloud") => Some("A Cloud machine of its own."),
        ("create_chat" | "create_chats", "branch") => Some("A branch label."),
        ("create_chat" | "create_chats", "cwd") => Some("A directory there."),
        ("create_chat" | "create_chats", "title") => Some("A title to record."),
        ("create_chat" | "create_chats", "harness") => Some("A harness id."),
        ("create_chat" | "create_chats", "model") => Some("A purpose label or id."),
        ("create_chat" | "create_chats", "reasoning") => Some("Low, medium, high, max."),
        ("create_chat" | "create_chats", "sandbox" | "access") => {
            Some("No wider than this chat's.")
        }
        ("create_chat" | "create_chats", "plan") => Some("Plan before changing."),
        ("create_chat" | "create_chats", "parent") => Some("Parent chat."),
        // Its full declaration carries no description either.
        ("create_chat" | "create_chats", "timeout_secs") => None,
        // Automation's own fields: a run has none of this conversation, so
        // its prompt is a goal for a future self. Kept to that tool, so a
        // later tool with a `kind` or a `thread` of its own does not inherit
        // its wording.
        (super::AUTOMATION, "automation") => Some("Its id, id prefix, or exact name."),
        (super::AUTOMATION, "kind") => Some("`once`, `recurring` or `event`."),
        (super::AUTOMATION, "at") => {
            Some("For once: RFC 3339 or `tomorrow at 8:00`, read in `timezone`.")
        }
        (super::AUTOMATION, "timezone") => Some("An IANA zone (`Asia/Tokyo`)."),
        (super::AUTOMATION, "cron") => {
            Some("For recurring: five fields, minute first (`0 7 * * *`).")
        }
        (super::AUTOMATION, "source") => {
            Some("For event: the intake to listen on (`mail`, `ci`).")
        }
        (super::AUTOMATION, "filters") => {
            Some("For event: `{ field, is }` or `{ field, contains }`, all match.")
        }
        (super::AUTOMATION, "whenMissed") => {
            Some("`catchUp` fires once and says what it covers; `skip` lets it go.")
        }
        (super::AUTOMATION, "thread") => Some("`child` (default, its own thread) or `main` (here)."),
        (super::AUTOMATION, "keepRunning") => Some("Fire even while the person is away."),
        (super::AUTOMATION, "prompt") => {
            Some("The goal for your future self — what to do and how you will know it is done.")
        }
        _ => match property {
            "action" => Some("What to do (see the description)."),
            "name" => Some("What it is called."),
            "title" => Some("A title to show."),
            "label" => Some("For start: the child's label."),
            "brief" => Some("The whole task: what to achieve and how you will know it is done."),
            "criteria" => Some("The person's acceptance criteria, frozen with the run."),
            "workflow" => Some("`development` to walk a workflow; omit for a plain task."),
            "project" => Some("A linked project (id or name): the work happens in its checkout."),
            "device" => Some("Run it on that device."),
            "model" => Some("A registered purpose label or id."),
            "harness" => Some("A harness id (`list_harnesses`)."),
            "parent" => Some("Parent chat (id, prefix, or title)."),
            "reasoning" => Some("Low, medium, high, or max."),
            "sandbox" | "access" => Some("No wider than this chat's."),
            "plan" => Some("Plan before changing anything."),
            "cloud" => Some("A Cloud machine of its own."),
            "timeout_secs" => Some("How long to wait, in seconds."),
            "requests" => Some("One request per chat, each with this tool's single-chat arguments."),
            "id" => Some("Its id, from the listing tool."),
            "light" | "dark" => Some("That scheme's palette (see the description)."),
            "vscode" => Some("Instead of palettes: a VS Code colour theme's JSON."),
            "children" => Some(
                "For start: two or more children, each with a unique `label` and a self-contained `brief`.",
            ),
            "readOnly" => Some("Default true: a read-only child cannot edit what it checks."),
            // Named in the tool description instead: one sentence covers it.
            "cwd" => None,
            "join" => Some("For start: `all` (default), `any`, or `quorum` with `quorum`."),
            "quorum" => Some("For start with `join: quorum`: how many children must succeed."),
            "child" => Some("For record: the child's label, its id or its chat."),
            "outcome" => Some("For record: `failed` or `cancelled` (only the child says it succeeded)."),
            "reason" => Some("Why, in your words."),
            "preset" => Some("For add: a preset's id (`list_mcp_servers`)."),
            "url" => Some("For add: a remote MCP server's https URL."),
            "auth" => Some("For add with url: how it signs in (`oauth`, the default, or `none`)."),
            "command" => Some("For add: a command that runs a stdio MCP server on this device."),
            "args" => Some("For add with command: its arguments."),
            "account" => Some("For add: an account name (Work, Personal)."),
            "server" => Some("For remove/enable/disable: its id or agentName."),
            "wait_secs" => Some("Wait up to this long for the person's answer (default 0)."),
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
        vec![
            ("plain chat", Origin { chat_id: Some("chat-plain".into()), device_id: Some("dev-local".into()), ..bot.clone() }),
            ("bot conversation", bot.clone()),
            ("bot thread", Origin { bot_id: None, ..bot.clone() }),
            ("judge", Origin { workflow_judge: Some("run-1".into()), ..bot.clone() }),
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

    /// The guard for issue #107: no declaration offered to Antigravity may
    /// reach the size at which it was seen dropping tools. A new tool, or a
    /// longer description on an old one, fails here rather than silently
    /// vanishing from a live bot's function table.
    #[test]
    fn every_declaration_antigravity_is_offered_fits_the_budget() {
        for (shape, origin) in origins() {
            for (bytes, name) in sizes(&origin) {
                assert!(
                    bytes <= DROPPED_DECLARATION_BUDGET,
                    "`{name}` is {bytes} bytes in a {shape}: over the {DROPPED_DECLARATION_BUDGET}-byte \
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
        let origin = bot_origin(Some(HarnessId::Antigravity));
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
                declaration_bytes(tool) <= DROPPED_DECLARATION_BUDGET,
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

    /// A harness that was not seen dropping declarations is handed the full
    /// text: the compact form is an adaptation, not a new default.
    #[test]
    fn other_harnesses_keep_the_full_declarations() {
        let mut claude = bot_origin(Some(HarnessId::ClaudeCode));
        claude.harness = Some(HarnessId::ClaudeCode);
        let full = offered(&bot_origin(None));
        let claude = offered(&claude);
        assert_eq!(
            full.iter().map(|tool| declaration_bytes(tool)).collect::<Vec<_>>(),
            claude.iter().map(|tool| declaration_bytes(tool)).collect::<Vec<_>>()
        );
        let visual = full.iter().find(|tool| tool.name == SHOW_VISUAL).unwrap();
        assert!(
            visual.description.len() > 4000,
            "the full show_visual reference is what every other harness reads"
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
                if declaration_bytes(&tool) <= DROPPED_DECLARATION_BUDGET {
                    continue;
                }
                let compacted = compact(&tool, origin.delegation);
                if declaration_bytes(&compacted) > DROPPED_DECLARATION_BUDGET {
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
                if declaration_bytes(before) <= DROPPED_DECLARATION_BUDGET {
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
        let compact = offered(&bot_origin(Some(HarnessId::Antigravity)));
        for (before, after) in full.iter().zip(compact.iter()) {
            if declaration_bytes(before) <= DROPPED_DECLARATION_BUDGET {
                assert_eq!(before.description, after.description, "{}", before.name);
                assert_eq!(before.input_schema, after.input_schema, "{}", before.name);
            }
        }
    }
}
