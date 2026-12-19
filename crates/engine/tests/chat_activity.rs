//! A chat that has transcript entries is never "empty" (issues #863, #879):
//! the registry row's `lastMessageAt` is backfilled from an existing document
//! on boot, and a canonical user-message write stamps it even when dispatch
//! returns early.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;

use zeron_doc::{MessagePart, MessageRole, MessageStatus, SessionMessageEntry};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, HarnessId, Model, ReasoningLevel, RunRequest, SandboxLevel, SteeringMode,
};

/// A harness whose idle startup is unsupported (the trait default), so an idle
/// dispatch fails to start before any user entry is written.
struct IdleUnsupported;

#[async_trait]
impl Harness for IdleUnsupported {
    fn id(&self) -> HarnessId {
        HarnessId::Codex
    }
    fn display_name(&self) -> &str {
        "IdleUnsupported"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Medium]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        _request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        Ok(futures::stream::empty().boxed())
    }
}

fn assemble(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble(dir, Arc::new(HarnessRegistry::new()), HarnessId::Mock, None)
        .expect("engine core assembles")
}

fn assemble_with_codex(dir: &std::path::Path) -> EngineCore {
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(IdleUnsupported));
    EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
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
    assert!(
        !row.unseen(),
        "an early-returned send must not read as an unseen completed reply"
    );
    core.shutdown().await;
}

/// A canonical assistant document write (here the "Run failed to start" entry
/// that `finish_segment` closes) must also stamp the row. With an idle
/// dispatch there is no user entry to stamp it on the way in, so a failed
/// start must not leave the chat reading as empty.
#[tokio::test(flavor = "multi_thread")]
async fn a_canonical_assistant_write_stamps_the_row_without_a_user_entry() {
    let dir = tempfile::tempdir().unwrap();
    let core = assemble_with_codex(dir.path());
    let chat = "chat-canonical-assistant-stamp";
    core.workspace
        .create_chat(chat, None, Some(&core.device_id), None, None)
        .unwrap();

    let run_id = core
        .sessions
        .start_idle(chat, request(""))
        .await
        .expect("idle dispatch starts");
    assert!(!run_id.is_empty());

    let handle = core.doc_host.open(chat).unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let entries = handle.doc().read_entries().unwrap_or_default();
        if entries
            .iter()
            .any(|entry| entry.role == MessageRole::Assistant)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for the assistant start-failure entry"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let row = core.workspace.chat(chat).unwrap().unwrap();
    assert!(
        row.last_message_at.is_some(),
        "the canonical assistant write must stamp lastMessageAt without a user entry"
    );
    core.shutdown().await;
}
