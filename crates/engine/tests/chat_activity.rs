//! A chat that has transcript entries is never "empty" (issues #863, #879):
//! the registry row's `lastMessageAt` is backfilled from an existing document
//! on boot, and a canonical user-message write stamps it even when dispatch
//! returns early.

use std::sync::Arc;

use zeron_doc::{MessagePart, MessageRole, MessageStatus, SessionMessageEntry};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_proto::{HarnessId, RunRequest, SandboxLevel};

fn assemble(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble(dir, Arc::new(HarnessRegistry::new()), HarnessId::Mock, None)
        .expect("engine core assembles")
}

fn entry(
    id: &str,
    role: MessageRole,
    text: &str,
    created_at: i64,
    device_id: &str,
) -> SessionMessageEntry {
    SessionMessageEntry {
        answers: None,
        speaker_bot_id: None,
        reply_to: None,
        id: id.to_string(),
        role,
        parts: vec![MessagePart::Text {
            id: "t0".into(),
            text: text.to_string(),
        }],
        created_at,
        device_id: device_id.to_string(),
        status: Some(MessageStatus::Complete),
        continuation_of: None,
        duration_ms: None,
    }
}

fn request(prompt: &str) -> RunRequest {
    RunRequest {
        reply_to: None,
        mcp: None,
        prompt: prompt.to_string(),
        harness: None,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: "~".into(),
        sandbox: SandboxLevel::WorkspaceWrite,
        auto_approve: true,
        access: Default::default(),
        plan: false,
        code_mode: false,
        zeron_mcp_only: false,
        attachments: Vec::new(),
        worktree: None,
        resume: None,
        env: Default::default(),
        extra_mcp: Vec::new(),
    }
}

/// An existing chat row whose document holds real user/assistant entries but
/// whose registry `lastMessageAt` is missing (Crosspond Dev 157, issue #879)
/// must be backfilled on boot so `lastMessageAt.is_null()` no longer reads it
/// as an empty chat.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_with_document_entries_backfills_a_missing_last_message_at_on_boot() {
    let dir = tempfile::tempdir().unwrap();
    let chat = "chat-backfill-activity";
    {
        let core = assemble(dir.path());
        core.workspace
            .create_chat(chat, None, Some(&core.device_id), None, None)
            .unwrap();
        let fresh = core.workspace.chat(chat).unwrap().unwrap();
        assert!(fresh.last_message_at.is_none(), "precondition: no lastMessageAt");

        let handle = core.doc_host.open(chat).unwrap();
        let device = core.device_id.clone();
        handle
            .doc()
            .push_message(&entry("u1", MessageRole::User, "hello", 1_000, &device))
            .unwrap();
        handle
            .doc()
            .push_message(&entry(
                "a1",
                MessageRole::Assistant,
                "the latest reply",
                2_000,
                &device,
            ))
            .unwrap();
        // The row is still missing its stamp, as the broken row was.
        assert!(
            core.workspace
                .chat(chat)
                .unwrap()
                .unwrap()
                .last_message_at
                .is_none()
        );
        core.shutdown().await;
    }

    let core = assemble(dir.path());
    let row = core.workspace.chat(chat).unwrap().unwrap();
    assert_eq!(
        row.last_message_at.map(|at| at.timestamp_millis()),
        Some(2_000),
        "boot must backfill lastMessageAt from the document's latest entry"
    );
    core.shutdown().await;
}

/// Writing the canonical user message into the chat document stamps the
/// registry row right there. A dispatch that then returns early (here the
/// message was cancelled by a later Stop) cannot leave the row unstamped.
#[tokio::test(flavor = "multi_thread")]
async fn a_canonical_user_message_write_stamps_the_row_even_when_dispatch_returns_early() {
    let dir = tempfile::tempdir().unwrap();
    let core = assemble(dir.path());
    let chat = "chat-canonical-user-stamp";
    core.workspace
        .create_chat(chat, None, Some(&core.device_id), None, None)
        .unwrap();

    let message_id = "message-cancelled-by-stop";
    core.sessions
        .cancel_sent_messages(chat, vec![message_id.to_string()]);
    let handle = core.doc_host.open(chat).unwrap();
    handle
        .write_user_message(message_id, "a canonical user message", 3_000)
        .unwrap();
    let dispatched = core
        .sessions
        .dispatch(
            chat,
            HarnessId::Mock,
            request("a canonical user message"),
            Some(message_id.to_string()),
        )
        .await
        .unwrap();
    assert_eq!(dispatched, "", "dispatch returned early without starting a run");

    let row = core.workspace.chat(chat).unwrap().unwrap();
    assert_eq!(
        row.last_message_at.map(|at| at.timestamp_millis()),
        Some(3_000),
        "the canonical user write must stamp lastMessageAt even on an early return"
    );
    assert_eq!(row.last_message_preview.as_deref(), Some("a canonical user message"));
    core.shutdown().await;
}
