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
pub(super) fn adapt(tools: &mut [ToolDef], harness: Option<HarnessId>) {
    if !drops_oversized_declarations(harness) {
        return;
    }
    for tool in tools.iter_mut() {
        if declaration_bytes(tool) <= DROPPED_DECLARATION_BUDGET {
            continue;
        }
        let mut compacted = compact(tool);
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
fn compact(tool: &ToolDef) -> ToolDef {
    let mut compacted = ToolDef {
        name: tool.name,
        description: compact_description(tool.name).unwrap_or(tool.description),
        input_schema: tool.input_schema.clone(),
    };
    compact_schema(&mut compacted.input_schema, tool.name);
    compacted
}

/// The compact description of a tool whose full one is over budget. `None`
/// leaves the description as it is (the schema alone is what made it large).
fn compact_description(name: &str) -> Option<&'static str> {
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
            "Create a child chat to delegate work to: `kind` subagent (the default), side (a side \
             conversation for the person) or chat (standalone, no parent). Any connected provider \
             works (`list_harnesses`); delegation is one level deep. Name a `project` and/or \
             `device` to put it elsewhere, `cloud` to run it on a Cloud machine. Give the work in \
             `prompt`; it returns as soon as the chat starts unless you ask it to `wait` for the \
             first reply. For several at once use `create_chats`."
        }
        "create_chats" => {
            "Create several chats at once: each request takes `create_chat`'s arguments and its own \
             `prompt`, and they all start together. Prefer it for parallel delegation, including \
             harnesses that run tool calls one at a time. Results keep request order and carry \
             per-request errors; successful requests are not rolled back."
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
            "Fan this stage out into independent children that run in chats of their own, then join \
             them. `action: start` with two or more `children` (a `label` and a self-contained \
             `brief` each) builds one chat per child — read-only unless the child says \
             `readOnly: false` — and sends it that brief; `join` is `all` (default), `any`, or \
             `quorum` with a number. `action: join` waits a bounded time and refuses while a child \
             still runs or the rule is unsatisfied. `action: record` writes down a `child` that \
             cannot report for itself (`outcome` `failed` or `cancelled`; only the child says it \
             succeeded). `action: abandon` gives up on the rest, with a `reason`. One fan-out per \
             stage visit: asking again returns the same children."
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
        (super::SHOW_VISUAL, "script") => Some("The Luau visual script (see the description)."),
        (super::SHOW_VISUAL, "assets") => {
            Some("Files the script uses: name -> path on this machine.")
        }
        ("create_chat", "kind") | ("create_chats", "kind") => {
            Some("subagent (default), side, or chat.")
        }
        ("create_chat", "wait") => Some("With prompt: wait for the first reply."),
        _ => match property {
            "action" => Some("What to do (see the description)."),
            "automation" => Some("Its id, id prefix, or exact name."),
            "name" => Some("What it is called."),
            "prompt" => {
                Some("The goal for your future self — what to do and how you will know it is done.")
            }
            "kind" => Some("`once`, `recurring` or `event`."),
            "at" => Some("For once: RFC 3339 or `tomorrow at 8:00`, read in `timezone`."),
            "timezone" => Some("An IANA zone (`Asia/Tokyo`)."),
            "cron" => Some("For recurring: five fields, minute first (`0 7 * * *`)."),
            "source" => Some("For event: the intake to listen on (`mail`, `ci`)."),
            "filters" => Some("For event: `{ field, is }` or `{ field, contains }`, all match."),
            "whenMissed" => Some("`catchUp` fires once and says what it covers; `skip` lets it go."),
            "thread" => Some("`child` (default, its own thread) or `main` (here)."),
            "keepRunning" => Some("Fire even while the person is away."),
            "brief" => Some("The whole task: what to achieve and how you will know it is done."),
            "criteria" => Some("The person's acceptance criteria, frozen with the run."),
            "workflow" => Some("`development` to walk a workflow; omit for a plain task."),
            "project" => Some("A linked project (id or name): the work happens in its checkout."),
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

/// Every `description` in the schema, gone. The last resort when a compacted
/// declaration is still over budget: the fields, their types, choices and
/// `required` membership are what a call needs, and the tool's own replies
/// explain the rest.
fn strip_descriptions(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            map.remove("description");
            for value in map.values_mut() {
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

    /// Compaction by words alone is enough for every tool that needs it: the
    /// fallback that drops property descriptions entirely is never reached
    /// with the catalog as it stands. The catalog, not a surface, so a tool
    /// that only some origin is offered is covered too.
    #[test]
    fn words_alone_are_enough() {
        let full = catalog();
        let mut over: Vec<String> = Vec::new();
        for tool in full.iter() {
            if declaration_bytes(tool) <= DROPPED_DECLARATION_BUDGET {
                continue;
            }
            let compacted = compact(tool);
            if declaration_bytes(&compacted) > DROPPED_DECLARATION_BUDGET {
                over.push(format!("{}: {} bytes", tool.name, declaration_bytes(&compacted)));
            }
        }
        assert!(over.is_empty(), "these need more than words: {over:?}");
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
