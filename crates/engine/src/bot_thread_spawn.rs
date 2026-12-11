//! The admission a bot's child thread passes, in one place: `SpawnBotThread`
//! (`rpc/bot_threads.rs`) makes a thread, and every path that does counts
//! against the same bounds (issue #406, #453) — a bot's open threads, and a
//! task's. (An automation no longer spawns a thread: since issue #425's Phase
//! 3 it runs as a turn of its own in the bot's workroom or the chat that made
//! it.)
//!
//! The caller has already decided *as whom*: an agent is pinned to the bot
//! whose conversation is calling (the RPC's gate), so nothing here takes a
//! caller's word for the bot.

use zeron_proto::ResolvedThreadLimits;

/// Refuse a thread the limits do not admit, by name and with the number that is
/// actually enforced (issue #406): what the bot already has open (issue #453 —
/// the per-turn cap is gone, because it refused ordinary work and left the bot
/// no way to hear why).
pub(crate) fn admit_thread(
    threads: &crate::bot_threads::BotThreads,
    bot: &zeron_proto::Bot,
    limits: &ResolvedThreadLimits,
) -> Result<(), crate::EngineError> {
    let open = threads.open_of_bot(&bot.id);
    if open as u32 >= limits.open_per_bot {
        return Err(crate::EngineError::Other(format!(
            "{} already has {open} threads running (the limit is {}): wait for one to come back before starting another",
            bot.name.trim(),
            limits.open_per_bot
        )));
    }
    Ok(())
}
