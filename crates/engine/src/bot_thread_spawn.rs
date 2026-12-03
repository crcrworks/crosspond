//! Starting a bot's child thread, in one place: the IPC method
//! (`SpawnBotThread`, `rpc/bot_threads.rs`) and the automation tick both go
//! through here, so a thread an automation starts is the same thread a bot
//! starts itself — same row, same worktree rule, same result turn (ADR 0006).
//!
//! The caller has already decided *as whom*: an agent is pinned to the bot
//! whose conversation is calling (the RPC's gate), and an automation to the bot
//! whose row it is, so nothing here takes a caller's word for the bot.

use zeron_proto::bot_thread::{BotThread, BotThreadStatus, derived_title};
use zeron_proto::ChildKind;

use crate::doc_host::DocHost;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

/// Write the thread row and make its child chat. The first message is the
/// thread supervisor's, so a crash between the two sends the brief once on the
/// next boot.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_thread(
    workspace: &WorkspaceHost,
    doc_host: &DocHost,
    sessions: &SessionsEngine,
    bot_id: &str,
    parent_chat_id: &str,
    brief: &str,
    title: Option<&str>,
    // What the thread runs (issue #33): one of the bot's registered model
    // entries, when the caller picked one, else `None` for the bot's own
    // binding — inheritance is the birth-time default.
    binding: Option<&zeron_proto::BotBinding>,
) -> Result<BotThread, crate::EngineError> {
    let bot = workspace
        .bot(bot_id)?
        .ok_or_else(|| crate::EngineError::Other(format!("no such bot: {bot_id}")))?;
    let parent = workspace
        .chat(parent_chat_id)?
        .ok_or_else(|| crate::EngineError::Other(format!("no such chat: {parent_chat_id}")))?;
    if parent.bot_id.as_deref() != Some(bot.id.as_str()) {
        return Err(crate::EngineError::Other(format!(
            "chat {parent_chat_id} is not {}'s conversation",
            bot.id
        )));
    }
    let Some(threads) = doc_host.bot_threads() else {
        return Err(crate::EngineError::Other(
            "the bot thread store is not wired here".into(),
        ));
    };
    let title = title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(|title| title.chars().take(120).collect::<String>())
        .unwrap_or_else(|| derived_title(brief));
    let child_chat_id = crate::new_id();
    // What the parent works in, inherited (ADR 0012): a child of a conversation
    // that lives in a project *is* a chat of that project, so its row records
    // where it ran.
    let inherited = match parent.space_id.as_deref() {
        Some(space_id) => workspace.space(space_id)?,
        None => None,
    };
    let child_workspace = inherited.as_ref().map(|space| {
        zeron_proto::bot_thread::BotThreadWorkspace {
            space_id: space.id.clone(),
            name: space.display_name().to_string(),
            path: parent.cwd.clone(),
        }
    });
    // The child is the bot's: its binding — the bot's own, or the registered
    // entry the caller named — is the child's config (native parity: a model
    // the backend does not offer is refused before this, not guessed at), its
    // folder is the conversation's, and its parent is the conversation so the
    // tree reads where it came from.
    let binding = binding.unwrap_or(&bot.backend);
    let config = crate::bots::conversation_config(binding);
    workspace.create_chat_hosted(
        &child_chat_id,
        parent.space_id.as_deref(),
        Some(&parent.device_id),
        Some(&parent.device_id),
        Some(config),
        parent.cwd.clone(),
        Some(parent_chat_id.to_string()),
        Some(ChildKind::Subagent),
    )?;
    workspace.set_chat_bot(&child_chat_id, &bot.id)?;
    workspace.rename_chat(&child_chat_id, &title)?;
    let now = chrono::Utc::now();
    let parent_turn_id = crate::delegation::current_turn(doc_host, parent_chat_id);
    let thread = threads.insert(BotThread {
        thread_id: crate::new_id(),
        bot_id: bot.id.clone(),
        parent_chat_id: parent_chat_id.to_string(),
        parent_turn_id,
        child_chat_id,
        device_id: parent.device_id.clone(),
        title,
        brief: brief.to_string(),
        harness: binding.harness,
        model: binding.model.clone(),
        label: None,
        model_entry_id: None,
        model_requested: None,
        reasoning: binding.reasoning,
        workspace: child_workspace,
        subbot_id: None,
        status: BotThreadStatus::Queued,
        // The message the supervisor sends under: its id is the transcript's
        // record that the brief went out, so a restart sends it once.
        message_id: crate::new_id(),
        sent_at: None,
        created_at: now,
        updated_at: now,
        settled_at: None,
        result_turn_id: None,
    });
    let _ = sessions;
    Ok(thread)
}
