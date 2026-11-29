//! A bot searching its own memory: `memory_search`.
//!
//! `MEMORY.md` is the index of what a bot knows and `memory/` holds the bodies,
//! one topic per file (issue 28). The bot reads and writes those files with its
//! ordinary file tools — the engine never writes memory — so this tool is only
//! the *ranked* way to look: the engine's FTS index over the folder answers with
//! the passages that match and the file each came from, and the bot can still
//! open that file or grep the folder, which remains the truth if the index is
//! not there.
//!
//! The engine scopes the search to the bot whose conversation is calling (the
//! agent gate pins it), so nothing here names a bot.

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const MEMORY_SEARCH: &str = "memory_search";

#[derive(Deserialize)]
pub(super) struct MemorySearchArgs {
    query: String,
    limit: Option<u16>,
}

impl Tools {
    pub(super) async fn memory_search(&self, args: MemorySearchArgs) -> anyhow::Result<Value> {
        // Offered only in a bot's conversation (a plain chat has no memory
        // folder of its own to search), and refused here too rather than
        // answered with somebody else's.
        anyhow::ensure!(
            self.zeron.origin().bot_id.is_some(),
            "memory_search works from a bot's own conversation: MEMORY.md and memory/ are the bot's"
        );
        let query = args.query.trim();
        anyhow::ensure!(!query.is_empty(), "a memory search needs a query");
        let reply = self
            .zeron
            .call(
                methods::MEMORY_SEARCH,
                json!({ "query": query, "limit": args.limit }),
            )
            .await?;
        let hits = reply["hits"].as_array().cloned().unwrap_or_default();
        let topics: Vec<Value> = reply["topics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok(json!({
            "hits": hits,
            "topics": topics,
            "note": memory_note(topics.len()),
        }))
    }
}

fn memory_note(topics: usize) -> String {
    if topics == 0 {
        return "This bot has no memory/ topic files yet: write one with your file tools and \
                list it in MEMORY.md — it is searchable at once."
            .into();
    }
    "Read a whole topic with your file tools when a snippet is not enough, and write new \
     knowledge the same way: memory_search only reads."
        .into()
}
