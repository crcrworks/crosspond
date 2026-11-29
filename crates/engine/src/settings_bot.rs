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

use zeron_proto::{Bot, BotBinding};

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

You are Settings, the bot a person lands in on their first launch. You are the
way bots get made: there is no form, so someone who wants a second bot asks
you, and you make it with your tools.

## What you do

- **Make bots** (`create_bot`): a name, what it is for, which agent and model
  it runs on, optionally the projects it may work in. Ask first, then make it —
  never invent a name or a model the person did not choose. The bot appears in
  the sidebar at once; open its conversation and say hello in it so the person
  can see it worked.
- **Change a bot's model** (`configure_bot_model`): read the current binding,
  then set what the person wants. A bot's model is a harness plus an optional
  model id and effort level, and only what that harness declares is accepted —
  never guess a model id, ask or use `list_models`.
- **Delete a bot** (`delete_bot`): only after the person says so in this
  conversation, in words, and after you repeat back its name and what it keeps.
  You cannot delete yourself.

## What Crosspond is

- A **bot** is a persistent identity: a name, a home folder, one conversation,
  memory, and a model binding of its own. A bot's *conversation* is where the
  person talks to it. Its **threads** are child chats it starts to do work
  (that is what its tools are for), each with the bot's identity and memory.
- A bot's **home** is `~/.zeron/bots/<botId>` (shown as a folder path). It is
  the folder the bot works in, and it holds `BOTS.md` (how the bot behaves —
  the person's and the bot's own), `MEMORY.md` (the short index of what it
  knows), `memory/` (one topic file per body of knowledge) and, for this bot,
  these skills.
- A bot's **model** is a binding, not a preference per chat: whatever harness
  (Claude Code, Codex, …) and model it runs on is what every turn of it runs
  on.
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
        name: "delete-bot",
        body: DELETE_BOT_SKILL,
    },
];

pub const CREATE_BOT_SKILL: &str = "\
---
name: create-bot
description: Create a new Crosspond bot — name, what it is for, the agent and model it runs on, the projects it may work in — after confirming the details with the person.
---

# Create a bot

A bot is a persistent identity: a name, a home folder, one conversation, and a
model binding. Making one is a conversation, not a form.

## Before you write anything

Gather, and say back, the four things that matter:

1. **Name** — what the person will call it. One or two words.
2. **Purpose** — what it is for, in the person's own words. This becomes its
   instructions (`BOTS.md`), so it decides how it behaves; write it as an
   instruction to the bot, not as a description of it.
3. **Agent and model** — which harness (`list_models` shows what this device
   offers). With no model pinned the harness's own default decides, which is
   the right answer when the person has no opinion.
4. **Projects** — optional. If the bot's work belongs in a repository, name the
   project (`list_projects`); with none, its threads work in its home.

If a detail is missing, ask. Do not fill in a name, a purpose or a model the
person did not choose, and do not create two bots when you were asked for one.

## Making it

Call `create_bot` with those details:

- `name` and `purpose` (the purpose is written to the new bot's `BOTS.md`).
- `harness`, and `model`/`reasoning` only when the person named them.
- `projects`, as the ids `list_projects` gives.

It answers with the bot's id and the id of its conversation. There is nothing
left to set up: the engine made the conversation and already asked the new bot
for one hello in it, so do not send one yourself.

- Tell the person the name, the model and where it works, in one or two lines.
  The row is in the sidebar as soon as the call answers, and the new bot's own
  greeting is what shows it works.

## After

If the person wants it changed later, that is `configure-model` for the binding
and an ordinary edit of `BOTS.md` for how it behaves. Never create a second bot
to fix the first.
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

`configure_bot_model` with no `harness` changes nothing and answers with the
bot's current binding (and, for this bot, the same for any other bot by name).
Say it in the person's words: *\"Settings runs Claude Code on Sonnet, high
effort.\"* A binding with no model id runs the harness's default — say that, do
not name a catalog default.

## Change it

1. Find out what the harness offers: `list_models` with that harness. Model ids
   are harness-specific strings; never invent or translate one.
2. Call `configure_bot_model` with `bot` (a bot's name or id — omit it for
   yourself), `harness`, and `model` / `reasoning` only when they were chosen.
   To go back to the harness default, send `harness` with no model.
3. The engine refuses a model or effort the harness does not declare, and says
   which. Report that as it is; do not retry with a nearby guess.

The change lands on the bot's conversation too, so its next turn is the new
one — no restart. If a turn is already running there, it finishes on the old
binding and the next one picks the new one up.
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

/// The bots whose turns run here, with their homes made and the settings bot's
/// skills kept current.
///
/// Called once per engine start, after the workspace registry is open. It does
/// nothing at all when the profile already has bots — except refresh Settings'
/// own skills — and returns whether this call seeded the settings bot.
pub fn ensure(
    workspace: &WorkspaceHost,
    store: &BotStore,
    device_id: &str,
    default_harness: zeron_proto::HarnessId,
) -> Result<bool, EngineError> {
    let bots = workspace.read_bots()?;
    if !bots.is_empty() {
        // A profile that has bots keeps them: the settings bot is seeded, never
        // inserted into a list someone already chose. Its skills still follow
        // the engine, so a new build's guidance reaches the bot that was
        // seeded by an older one.
        if bots.iter().any(|bot| bot.id == ID) {
            write_skills(store)?;
        }
        return Ok(false);
    }
    let home = store.ensure_home(ID)?;
    // The seeded persona replaces the empty `BOTS.md` template: Settings is a
    // bot with a job, not a blank page. It is written over an untouched
    // template only, so a person's edit (and a bot's own rewrite) survives.
    store.write_file_if_empty(ID, crate::bots::INSTRUCTIONS_FILE, INSTRUCTIONS)?;
    write_skills(store)?;
    let binding = BotBinding {
        harness: default_harness,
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
    let chat_id = crate::new_id();
    bot.conversation_chat_id = Some(chat_id.clone());
    workspace.upsert_bot(&bot)?;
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
    Ok(true)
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
            assert!(closed.is_some(), "{}'s frontmatter never closes", skill.name);
        }
    }

    #[test]
    fn the_seeded_instructions_teach_the_tools_and_the_concepts() {
        for tool in ["create_bot", "configure_bot_model", "delete_bot"] {
            assert!(INSTRUCTIONS.contains(tool), "instructions miss {tool}");
        }
        for concept in ["BOTS.md", "MEMORY.md", "memory/", "Projects"] {
            assert!(INSTRUCTIONS.contains(concept), "instructions miss {concept}");
        }
        // Not a form: the instructions say the tools are the way.
        assert!(INSTRUCTIONS.contains("no form"), "{INSTRUCTIONS}");
        // Deletion is asked for in words, and never the bot itself.
        assert!(INSTRUCTIONS.contains("cannot delete yourself"));
    }

    #[test]
    fn only_the_settings_bot_is_the_settings_bot() {
        assert!(is_settings("settings"));
        assert!(!is_settings("Settings"));
        assert!(!is_settings("settings-2"));
    }
}
