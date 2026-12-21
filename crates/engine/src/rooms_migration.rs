//! One-way migration of pre-room data into the chat-centric room model
//! (issue #917, docs/design/chat-centric-rooms.md §5.3, §5.4 Unit 6).
//!
//! Every pass here is idempotent: it only writes rows that still carry a
//! legacy shape, so booting twice leaves the second boot's state unchanged.
//! Existing chat ids, transcripts, archive state, task/workflow ledgers and
//! bot-home files are preserved — the migration moves links and membership,
//! never the work itself.

use std::collections::HashMap;

use zeron_proto::Chat;

use crate::automations::AutomationStore;
use crate::collaborations::LegacyCollaborations;
use crate::tasks::TaskStore;
use crate::workflows::WorkflowStore;
use crate::workspace_host::WorkspaceHost;
use crate::EngineError;

/// What one migration pass changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Migrated {
    pub collaborations: usize,
    pub chats: usize,
    pub tasks: usize,
    pub workflows: usize,
    pub automations: usize,
}

impl Migrated {
    pub fn total(self) -> usize {
        self.collaborations + self.chats + self.tasks + self.workflows + self.automations
    }
}

/// The top-level room a chat belongs under: itself when top-level, else the
/// nearest existing non-child ancestor. A missing parent or a cycle stops at
/// the last existing chat.
fn room_resolver(chats: Vec<Chat>) -> impl Fn(&str) -> Option<String> {
    let by_id: HashMap<String, Chat> = chats.into_iter().map(|chat| (chat.id.clone(), chat)).collect();
    move |chat_id: &str| -> Option<String> {
        let mut current = by_id.get(chat_id)?;
        let mut hops = 0;
        while let Some(parent) = current.parent_chat_id.as_deref() {
            hops += 1;
            if hops > 64 {
                break;
            }
            match by_id.get(parent) {
                Some(next) => {
                    current = next;
                    if current.child_kind == Some(zeron_proto::ChildKind::Collaboration) {
                        break;
                    }
                }
                None => break,
            }
        }
        Some(current.id.clone())
    }
}

/// Run every Unit 6 migration pass over the device's stores. Called at boot
/// before any bot turn is delivered or any room wake is routed.
pub fn migrate(
    workspace: &WorkspaceHost,
    store_root: &std::path::Path,
    tasks: &TaskStore,
    workflows: &WorkflowStore,
    automations: &AutomationStore,
) -> Result<Migrated, EngineError> {
    let collaborations = LegacyCollaborations::load(store_root);
    let mut out = Migrated::default();
    // Collaborations first: their ledger carries the member statuses and the
    // closed flag that become participants/archive state. Any collaboration
    // child without a ledger row is handled by the chat pass below.
    out.collaborations = collaborations.migrate_to_rooms(workspace)?;
    out.chats = workspace.migrate_chats_to_rooms()?;
    let resolve = room_resolver(workspace.read_chats()?);
    out.tasks = tasks.migrate_parent_chats(&resolve);
    out.workflows = workflows.migrate_chat_refs(&resolve);
    out.automations = automations.migrate_anchors(&resolve);
    Ok(out)
}
