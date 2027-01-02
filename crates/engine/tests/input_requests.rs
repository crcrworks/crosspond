//! Durable input/approval requests end to end (issue #745): structured
//! kind/metadata, a ledger that outlives runs and restarts, person-only
//! resolution, multi-card listing across descendants, and "Always allow"
//! grants that a person issues, reuses and revokes.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};
use tempfile::TempDir;

use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, InputAction, InputActor, InputRequestMetadata,
    InputRequestRecord, InputRequestStatus, InputTarget, Model, ReasoningLevel, RunRequest,
    SandboxLevel, SessionStatus, SteeringMode, UserInputKind, UserInputQuestion,
};
use zeron_rpc::methods;

const APPROVAL_CHAT: &str = "approval-chat";

fn done() -> AgentEvent {
    AgentEvent::Done {
        status: DoneStatus::Completed,
        result: None,
        error: None,
        session_id: Some("hs-input".into()),
    }
}

fn run_request(prompt: &str) -> RunRequest {
    RunRequest {
        reply_to: None,
        mcp: None,
        prompt: prompt.into(),
        harness: None,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: "/tmp".into(),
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

/// A harness that raises one structured approval and echoes the answer it got.
struct ApprovalHarness;

#[async_trait]
impl Harness for ApprovalHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Approval"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        _request: RunRequest,
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tokio::spawn(async move {
            let question = UserInputQuestion {
                id: "q-approve".into(),
                header: "Approve command".into(),
                question: "Run `cargo test`?".into(),
                options: vec!["Yes".into(), "No".into()],
                multi_select: false,
                prefill: None,
                multiline: false,
                note: None,
                kind: UserInputKind::Approval,
                metadata: Some(InputRequestMetadata {
                    target: Some(InputTarget::new("command", "cargo test")),
                    reason: Some("runs the test suite".into()),
                    requires_human: true,
                    title: Some("Run this command?".into()),
                    command: Some("cargo test".into()),
                    actions: vec![
                        InputAction::new("allow_once", "Yes", "approve"),
                        InputAction::new("deny", "No", "deny"),
                    ],
                    ..Default::default()
                }),
            };
            let answers = (controls.request_input)(vec![question])
                .await
                .unwrap_or_default();
            let picked = answers
                .first()
                .and_then(|a| a.labels.first())
                .cloned()
                .unwrap_or_else(|| "none".into());
            let _ = tx
                .send(Ok(AgentEvent::TextDelta {
                    text: format!("answered {picked}"),
                }))
                .await;
            let _ = tx.send(Ok(done())).await;
        });
        Ok(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        })
        .boxed())
    }
}

fn assemble(dir: &std::path::Path) -> EngineCore {
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(ApprovalHarness));
    EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
        .expect("engine core assembles")
}

struct Rig {
    core: EngineCore,
    dir: TempDir,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let core = assemble(dir.path());
        Self { core, dir }
    }

    fn at(path: &std::path::Path) -> Self {
        let core = assemble(path);
        Self {
            core,
            // (The caller owns the temp dir; this guard is a fresh one for a
            // path that is not deleted.)
            dir: tempfile::tempdir().unwrap(),
        }
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|err| err.to_string())
    }

    async fn agent_rpc(&self, chat: &str, method: &str, params: Value) -> Result<Value, String> {
        let client = zeron_rpc::memory_client(zeron_rpc::agent_service(
            self.core.rpc_service(),
            chat.to_owned(),
        ));
        client.call(method, params).await.map_err(|err| err.to_string())
    }

    fn chat(&self, id: &str, parent: Option<&str>) {
        self.core
            .workspace
            .create_chat_with_parent(
                id,
                None,
                Some(&self.core.device_id),
                None,
                Some("/tmp".into()),
                parent.map(str::to_owned),
            )
            .expect("create chat");
    }

    fn pending_approval(&self, id: &str, chat: &str, target: &str) -> InputRequestRecord {
        let question = UserInputQuestion {
            id: format!("q-{id}"),
            header: "Approve command".into(),
            question: format!("Run `{target}`?"),
            options: vec!["Yes".into(), "No".into()],
            multi_select: false,
            prefill: None,
            multiline: false,
            note: None,
            kind: UserInputKind::Approval,
            metadata: Some(InputRequestMetadata {
                source_chat_id: Some(chat.into()),
                target: Some(InputTarget::new("command", target)),
                reason: Some("runs a command".into()),
                requires_human: true,
                title: Some("Run this command?".into()),
                command: Some(target.into()),
                actions: vec![
                    InputAction::new("allow_once", "Yes", "approve"),
                    InputAction::new("deny", "No", "deny"),
                ],
                ..Default::default()
            }),
        };
        let now = chrono::Utc::now().timestamp_millis();
        let record = zeron_engine::input_ledger::record_from_questions(
            id.to_string(),
            chat.to_string(),
            None,
            None,
            None,
            vec![question],
            now,
        );
        let ledger = self.core.doc_host.input_ledger().expect("ledger wired");
        let (saved, _) = ledger.register(record, now).expect("register");
        self.core
            .doc_host
            .emit_input_request(chat, &saved)
            .expect("emit card");
        saved
    }

    fn ledger_record(&self, id: &str) -> InputRequestRecord {
        let ledger = self.core.doc_host.input_ledger().expect("ledger wired");
        ledger
            .get(id, chrono::Utc::now().timestamp_millis())
            .expect("read ledger")
            .expect("request row")
    }

    async fn wait_until(&self, what: &str, mut ok: impl FnMut(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while !ok(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_command_status(&self, chat: &str, command_id: &str) -> (String, Option<String>) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let commands = self
                .core
                .doc_host
                .open(chat)
                .unwrap()
                .doc()
                .read_commands()
                .unwrap();
            if let Some(entry) = commands.into_iter().find(|c| c.id == command_id)
                && !matches!(entry.status, zeron_doc::SessionCommandStatus::Pending)
            {
                let status = serde_json::to_value(entry.status)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                return (status, entry.resolution);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for command {command_id}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_is_structured_person_only_and_records_its_answerer() {
    let rig = Rig::new();
    rig.chat(APPROVAL_CHAT, None);
    rig.core
        .doc_host
        .queue_command(
            APPROVAL_CHAT,
            zeron_doc::SessionCommandPayload::Run {
                request: run_request("run the tests"),
                message_id: "m-1".into(),
            },
        )
        .unwrap();

    rig.wait_until("the approval to be listed", |rig| {
        rig.core
            .doc_host
            .list_input_requests(Some(APPROVAL_CHAT), true, false)
            .unwrap()
            .len()
            == 1
    })
    .await;
    let listed = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": APPROVAL_CHAT }))
        .await
        .expect("list");
    assert_eq!(listed["approvals"], 1, "{listed}");
    assert_eq!(listed["questions"], 0, "{listed}");
    let row = &listed["requests"][0];
    assert_eq!(row["kind"], "approval", "{row}");
    assert_eq!(row["requiresHuman"], true, "{row}");
    assert_eq!(row["metadata"]["target"]["id"], "cargo test", "{row}");
    assert_eq!(row["metadata"]["reason"], "runs the test suite", "{row}");
    let request_id = row["id"].as_str().expect("id").to_string();

    // A bot/MCP caller cannot resolve a person-only approval, even answering
    // from its own chat: the ledger rejects the command and the run stays up.
    let queued = rig
        .agent_rpc(
            APPROVAL_CHAT,
            methods::QUEUE_COMMAND,
            json!({
                "chatId": APPROVAL_CHAT,
                "command": {
                    "kind": "respondInput",
                    "requestId": request_id,
                    "answers": [{ "questionId": "q-approve", "labels": ["Yes"] }]
                }
            }),
        )
        .await
        .expect("queue agent answer");
    let agent_command = queued["commandId"].as_str().expect("command id");
    let (status, resolution) = rig
        .wait_command_status(APPROVAL_CHAT, agent_command)
        .await;
    assert_eq!(status, "rejected", "{resolution:?}");
    assert!(
        resolution
            .as_deref()
            .is_some_and(|r| r.contains("requires a person")),
        "{resolution:?}"
    );
    assert_eq!(
        rig.core.sessions.session_status(APPROVAL_CHAT).map(|s| s.status),
        Some(SessionStatus::AwaitingInput),
        "the run still waits for the person"
    );
    assert_eq!(rig.ledger_record(&request_id).status, InputRequestStatus::Pending);

    // A person's device resolves it: recorded with who answered and when.
    let before = chrono::Utc::now().timestamp_millis();
    let answered = rig
        .rpc(
            methods::RESPOND_INPUT,
            json!({
                "chatId": APPROVAL_CHAT,
                "requestId": request_id,
                "answers": [{ "questionId": "q-approve", "labels": ["Yes"] }],
            }),
        )
        .await
        .expect("person answer");
    let person_command = answered["commandId"].as_str().expect("command id");
    let (status, _) = rig.wait_command_status(APPROVAL_CHAT, person_command).await;
    assert_eq!(status, "applied");
    rig.wait_until("the run to finish", |rig| {
        rig.core.sessions.session_status(APPROVAL_CHAT).map(|s| s.status) == Some(SessionStatus::Idle)
    })
    .await;
    let record = rig.ledger_record(&request_id);
    assert_eq!(record.status, InputRequestStatus::Approved);
    let who = record.answered_by.expect("answerer recorded");
    assert_eq!(who.kind, "human");
    assert_eq!(who.client.as_deref(), Some("app"));
    assert!(record.answered_at.is_some_and(|at| at >= before));
    assert!(record.answers.is_some());

    // A second answer to the resolved request is refused by the ledger.
    let again = rig
        .rpc(
            methods::RESPOND_INPUT,
            json!({
                "chatId": APPROVAL_CHAT,
                "requestId": request_id,
                "answers": [{ "questionId": "q-approve", "labels": ["No"] }],
            }),
        )
        .await
        .expect("second answer queues");
    let (status, resolution) = rig
        .wait_command_status(APPROVAL_CHAT, again["commandId"].as_str().unwrap())
        .await;
    assert_eq!(status, "rejected", "{resolution:?}");
    assert_eq!(rig.ledger_record(&request_id).status, InputRequestStatus::Approved);

    // Transcript display and ledger agree.
    let handle = rig.core.doc_host.open(APPROVAL_CHAT).unwrap();
    assert!(handle
        .doc()
        .read_entries()
        .unwrap()
        .iter()
        .flat_map(|e| e.parts.clone())
        .any(|part| matches!(
            part,
            zeron_doc::MessagePart::Input {
                request_id: rid,
                resolved: true,
                answers: Some(_),
                ..
            } if rid == request_id
        )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ledger_survives_restart_lists_descendants_and_parent_answers_grandchild() {
    let dir = tempfile::tempdir().unwrap();
    let previous;
    {
        let rig = Rig::at(dir.path());
        rig.chat("parent", None);
        rig.chat("child", Some("parent"));
        rig.chat("grandchild", Some("child"));
        rig.chat("other", None);

        rig.pending_approval("req-grandchild", "grandchild", "cargo test");
        {
        let now = chrono::Utc::now().timestamp_millis();
        let question = UserInputQuestion {
            id: "q-branch".into(),
            header: "Branch".into(),
            question: "Which branch?".into(),
            options: vec!["main".into(), "next".into()],
            multi_select: false,
            prefill: None,
            multiline: false,
            note: None,
            kind: UserInputKind::Question,
            metadata: None,
        };
        let record = zeron_engine::input_ledger::record_from_questions(
            "req-child".into(),
            "child".into(),
            None,
            Some("parent".into()),
            None,
            vec![question],
            now,
        );
        let ledger = rig.core.doc_host.input_ledger().unwrap();
        let (saved, _) = ledger.register(record, now).unwrap();
        rig.core.doc_host.emit_input_request("child", &saved).unwrap();
        }
        rig.pending_approval("req-other", "other", "rm -rf /");
        rig.core.shutdown().await;
        previous = rig;
    }
    drop(previous);
    let rig = Rig::at(dir.path());

    // Parent sees its whole subtree (grandchild included), never an unrelated chat.
    let listed = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": "parent" }))
        .await
        .expect("list parent subtree");
    assert_eq!(listed["pending"], 2, "{listed}");
    assert_eq!(listed["approvals"], 1, "{listed}");
    assert_eq!(listed["questions"], 1, "{listed}");
    let ids: Vec<&str> = listed["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    assert!(ids.contains(&"req-grandchild") && ids.contains(&"req-child"), "{ids:?}");
    assert!(!ids.contains(&"req-other"), "{ids:?}");

    // An agent in the parent's chat sees the same subtree but cannot answer a
    // person-only card; the person can answer from the parent conversation.
    let scoped = rig
        .agent_rpc(
            "parent",
            methods::LIST_INPUT_REQUESTS,
            json!({ "chatId": "other" }),
        )
        .await
        .expect("agent list");
    assert_eq!(scoped["pending"], 2, "{scoped}");
    let denied = rig
        .agent_rpc(
            "parent",
            methods::QUEUE_COMMAND,
            json!({
                "chatId": "parent",
                "command": {
                    "kind": "respondInput",
                    "requestId": "req-grandchild",
                    "answers": [{ "questionId": "q-req-grandchild", "labels": ["Yes"] }],
                }
            }),
        )
        .await
        .expect("agent answer queued");
    let (status, resolution) = rig
        .wait_command_status("parent", denied["commandId"].as_str().unwrap())
        .await;
    assert_eq!(status, "rejected", "{resolution:?}");
    assert!(
        resolution.as_deref().is_some_and(|r| r.contains("requires a person")),
        "{resolution:?}"
    );

    let answered = rig
        .rpc(
            methods::RESPOND_INPUT,
            json!({
                "chatId": "parent",
                "requestId": "req-grandchild",
                "answers": [{ "questionId": "q-req-grandchild", "labels": ["Yes"] }],
            }),
        )
        .await
        .expect("parent answers grandchild");
    let (status, _) = rig
        .wait_command_status("parent", answered["commandId"].as_str().unwrap())
        .await;
    assert_eq!(status, "applied");
    assert_eq!(rig.ledger_record("req-grandchild").status, InputRequestStatus::Approved);
    // The transcript card in the source (grandchild) chat is resolved too.
    let part = rig
        .core
        .doc_host
        .open("grandchild")
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .into_iter()
        .flat_map(|e| e.parts.clone())
        .find(|p| matches!(p, zeron_doc::MessagePart::Input { request_id, .. } if request_id == "req-grandchild"))
        .expect("grandchild card");
    assert!(matches!(
        part,
        zeron_doc::MessagePart::Input { resolved: true, .. }
    ));
    // The child question still lists and is answered separately.
    let remaining = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": "parent" }))
        .await
        .expect("list again");
    assert_eq!(remaining["pending"], 1, "{remaining}");
    let answered = rig
        .rpc(
            methods::RESPOND_INPUT,
            json!({
                "chatId": "parent",
                "requestId": "req-child",
                "answers": [{ "questionId": "q-branch", "labels": ["main"] }],
            }),
        )
        .await
        .expect("parent answers child question");
    let (status, _) = rig
        .wait_command_status("parent", answered["commandId"].as_str().unwrap())
        .await;
    assert_eq!(status, "applied");
    assert_eq!(rig.ledger_record("req-child").status, InputRequestStatus::Answered);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_allow_is_human_issued_reused_revoked_and_agent_refused() {
    let rig = Rig::new();
    rig.chat(APPROVAL_CHAT, None);
    rig.pending_approval("req-grant", APPROVAL_CHAT, "cargo test");

    // An agent cannot issue a grant, even as part of answering.
    let agent_try = rig
        .agent_rpc(
            APPROVAL_CHAT,
            methods::QUEUE_COMMAND,
            json!({
                "chatId": APPROVAL_CHAT,
                "command": {
                    "kind": "respondInput",
                    "requestId": "req-grant",
                    "answers": [{ "questionId": "q-req-grant", "labels": ["Yes"] }],
                    "grant": { "scope": "always" }
                }
            }),
        )
        .await
        .expect("agent queues");
    let (status, resolution) = rig
        .wait_command_status(APPROVAL_CHAT, agent_try["commandId"].as_str().unwrap())
        .await;
    assert_eq!(status, "rejected", "{resolution:?}");
    assert!(
        resolution.as_deref().is_some_and(|r| r.contains("only a person")),
        "{resolution:?}"
    );
    assert_eq!(rig.ledger_record("req-grant").status, InputRequestStatus::Pending);

    // A person answers with "Always allow", bounded to an explicit expiry.
    let expiry = chrono::Utc::now().timestamp_millis() + 60_000;
    let answered = rig
        .rpc(
            methods::RESPOND_INPUT,
            json!({
                "chatId": APPROVAL_CHAT,
                "requestId": "req-grant",
                "answers": [{ "questionId": "q-req-grant", "labels": ["Yes"] }],
                "grant": { "scope": "always", "expiresAt": expiry }
            }),
        )
        .await
        .expect("person grants");
    let (status, _) = rig
        .wait_command_status(APPROVAL_CHAT, answered["commandId"].as_str().unwrap())
        .await;
    assert_eq!(status, "applied");
    let record = rig.ledger_record("req-grant");
    let grant_id = record.grant_id.expect("grant id");
    let listed = rig
        .rpc(methods::LIST_INPUT_GRANTS, json!({ "active": true }))
        .await
        .expect("list grants");
    assert_eq!(listed["grants"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["grants"][0]["createdBy"]["kind"], "human", "{listed}");
    assert_eq!(listed["grants"][0]["expiresAt"], expiry, "{listed}");

    // A matching later request is auto-approved from the human grant.
    let now = chrono::Utc::now().timestamp_millis();
    let question = UserInputQuestion {
        id: "q-next".into(),
        header: "Approve command".into(),
        question: "Run `cargo test`?".into(),
        options: vec!["Yes".into(), "No".into()],
        kind: UserInputKind::Approval,
        metadata: Some(InputRequestMetadata {
            requires_human: true,
            target: Some(InputTarget::new("command", "cargo test")),
            ..Default::default()
        }),
        ..Default::default()
    };
    let record = zeron_engine::input_ledger::record_from_questions(
        "req-auto".into(),
        APPROVAL_CHAT.into(),
        None,
        None,
        None,
        vec![question],
        now,
    );
    let ledger = rig.core.doc_host.input_ledger().unwrap();
    let (auto, answers) = ledger.register(record, now).unwrap();
    assert_eq!(auto.status, InputRequestStatus::Approved);
    assert_eq!(auto.grant_id.as_deref(), Some(grant_id.as_str()));
    assert!(answers.is_some());

    // Revoking ends the reuse: the next matching request stays pending.
    let revoked = rig
        .rpc(methods::REVOKE_INPUT_GRANT, json!({ "id": grant_id }))
        .await
        .expect("revoke");
    assert!(revoked["grant"]["revokedAt"].as_i64().is_some(), "{revoked}");
    let question = UserInputQuestion {
        id: "q-third".into(),
        header: "Approve command".into(),
        question: "Run `cargo test`?".into(),
        options: vec!["Yes".into(), "No".into()],
        kind: UserInputKind::Approval,
        metadata: Some(InputRequestMetadata {
            requires_human: true,
            target: Some(InputTarget::new("command", "cargo test")),
            ..Default::default()
        }),
        ..Default::default()
    };
    let record = zeron_engine::input_ledger::record_from_questions(
        "req-after".into(),
        APPROVAL_CHAT.into(),
        None,
        None,
        None,
        vec![question],
        now,
    );
    let (after, answers) = ledger.register(record, now).unwrap();
    assert_eq!(after.status, InputRequestStatus::Pending);
    assert!(answers.is_none());
    let _ = InputActor::human(None, "test");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_chat_cancels_its_pending_requests_instead_of_leaking_them() {
    let rig = Rig::new();
    rig.chat("doomed", None);
    rig.pending_approval("req-doomed", "doomed", "cargo test");
    assert_eq!(rig.ledger_record("req-doomed").status, InputRequestStatus::Pending);
    rig.core
        .workspace
        .set_chat_archived("doomed", true)
        .expect("archive chat");
    let listed = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": "doomed" }))
        .await
        .expect("list after archive");
    assert_eq!(listed["pending"], 0, "{listed}");
    assert_eq!(rig.ledger_record("req-doomed").status, InputRequestStatus::Cancelled);
    let all = rig
        .rpc(
            methods::LIST_INPUT_REQUESTS,
            json!({ "chatId": "doomed", "includeResolved": true }),
        )
        .await
        .expect("list resolved");
    assert_eq!(all["requests"][0]["status"], "cancelled", "{all}");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_live_request_releases_the_waiting_run() {
    let rig = Rig::new();
    rig.chat(APPROVAL_CHAT, None);
    rig.core
        .doc_host
        .queue_command(
            APPROVAL_CHAT,
            zeron_doc::SessionCommandPayload::Run {
                request: run_request("run the tests"),
                message_id: "m-cancel".into(),
            },
        )
        .unwrap();
    rig.wait_until("the approval to wait", |rig| {
        rig.core.sessions.session_status(APPROVAL_CHAT).map(|s| s.status)
            == Some(SessionStatus::AwaitingInput)
    })
    .await;
    let listed = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": APPROVAL_CHAT }))
        .await
        .expect("list");
    let request_id = listed["requests"][0]["id"].as_str().unwrap().to_string();
    rig.rpc(methods::CANCEL_INPUT_REQUEST, json!({ "requestId": request_id }))
        .await
        .expect("cancel");
    rig.wait_until("the run to be released from AwaitingInput", |rig| {
        rig.core.sessions.session_status(APPROVAL_CHAT).map(|s| s.status) != Some(SessionStatus::AwaitingInput)
    })
    .await;
    assert_eq!(rig.ledger_record(&request_id).status, InputRequestStatus::Cancelled);
    let part = rig
        .core
        .doc_host
        .open(APPROVAL_CHAT)
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .into_iter()
        .flat_map(|e| e.parts.clone())
        .find(|p| matches!(p, zeron_doc::MessagePart::Input { request_id: rid, .. } if rid == &request_id))
        .expect("transcript card");
    assert!(matches!(part, zeron_doc::MessagePart::Input { resolved: true, .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expiry_resolves_the_transcript_card_too() {
    let rig = Rig::new();
    rig.chat("expiring", None);
    let old = chrono::Utc::now().timestamp_millis() - 10_000;
    let question = UserInputQuestion {
        id: "q-exp".into(),
        header: "Approve command".into(),
        question: "Run `true`?".into(),
        options: vec!["Yes".into(), "No".into()],
        kind: UserInputKind::Approval,
        metadata: Some(InputRequestMetadata {
            requires_human: true,
            target: Some(InputTarget::new("command", "true")),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut record = zeron_engine::input_ledger::record_from_questions(
        "req-expiring".into(),
        "expiring".into(),
        None,
        None,
        None,
        vec![question],
        old,
    );
    record.expires_at = Some(old + 1);
    record.metadata.expires_at = Some(old + 1);
    let ledger = rig.core.doc_host.input_ledger().unwrap();
    let (saved, _) = ledger.register(record, old).unwrap();
    rig.core.doc_host.emit_input_request("expiring", &saved).unwrap();
    let listed = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": "expiring" }))
        .await
        .expect("list after expiry");
    assert_eq!(listed["pending"], 0, "{listed}");
    assert_eq!(rig.ledger_record("req-expiring").status, InputRequestStatus::Expired);
    let part = rig
        .core
        .doc_host
        .open("expiring")
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .into_iter()
        .flat_map(|e| e.parts.clone())
        .find(|p| matches!(p, zeron_doc::MessagePart::Input { request_id, .. } if request_id == "req-expiring"))
        .expect("transcript card");
    assert!(matches!(part, zeron_doc::MessagePart::Input { resolved: true, .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denial_never_creates_an_always_allow_grant() {
    let rig = Rig::new();
    rig.chat(APPROVAL_CHAT, None);
    rig.pending_approval("req-deny-grant", APPROVAL_CHAT, "cargo test --workspace");
    let answered = rig
        .rpc(
            methods::RESPOND_INPUT,
            json!({
                "chatId": APPROVAL_CHAT,
                "requestId": "req-deny-grant",
                "answers": [{ "questionId": "q-req-deny-grant", "labels": ["No"] }],
                "grant": { "scope": "always" }
            }),
        )
        .await
        .expect("deny with grant request");
    let (status, _) = rig
        .wait_command_status(APPROVAL_CHAT, answered["commandId"].as_str().unwrap())
        .await;
    assert_eq!(status, "applied");
    let denied = rig.ledger_record("req-deny-grant");
    assert_eq!(denied.status, InputRequestStatus::Denied);
    assert!(denied.grant_id.is_none(), "denial created grant: {:?}", denied.grant_id);
    let grants = rig
        .rpc(methods::LIST_INPUT_GRANTS, json!({ "active": true }))
        .await
        .expect("list grants");
    assert_eq!(grants["grants"].as_array().unwrap().len(), 0, "{grants}");
    // The next matching request is not auto-approved.
    let next = rig.pending_approval("req-next-after-deny", APPROVAL_CHAT, "cargo test --workspace");
    assert_eq!(next.status, InputRequestStatus::Pending);
    assert!(next.grant_id.is_none());
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expiry_seen_by_get_first_still_syncs_on_list_and_expire_is_read_only_when_clean() {
    let rig = Rig::new();
    rig.chat("expiring-get", None);
    let old = chrono::Utc::now().timestamp_millis() - 10_000;
    let question = UserInputQuestion {
        id: "q-exp-get".into(),
        header: "Approve command".into(),
        question: "Run `true`?".into(),
        options: vec!["Yes".into(), "No".into()],
        kind: UserInputKind::Approval,
        metadata: Some(InputRequestMetadata {
            requires_human: true,
            target: Some(InputTarget::new("command", "true")),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut record = zeron_engine::input_ledger::record_from_questions(
        "req-exp-get".into(),
        "expiring-get".into(),
        None,
        None,
        None,
        vec![question],
        old,
    );
    record.expires_at = Some(old + 1);
    record.metadata.expires_at = Some(old + 1);
    let ledger = rig.core.doc_host.input_ledger().unwrap();
    let (saved, _) = ledger.register(record, old).unwrap();
    rig.core.doc_host.emit_input_request("expiring-get", &saved).unwrap();
    // First touch is get (the RespondInput path), not list.
    let expired = ledger.get("req-exp-get", old + 5).unwrap().unwrap();
    assert_eq!(expired.status, InputRequestStatus::Expired);
    let listed = rig
        .rpc(methods::LIST_INPUT_REQUESTS, json!({ "chatId": "expiring-get" }))
        .await
        .expect("list after get expiry");
    assert_eq!(listed["pending"], 0, "{listed}");
    let part = rig
        .core
        .doc_host
        .open("expiring-get")
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .into_iter()
        .flat_map(|e| e.parts.clone())
        .find(|p| matches!(p, zeron_doc::MessagePart::Input { request_id, .. } if request_id == "req-exp-get"))
        .expect("transcript card");
    assert!(matches!(part, zeron_doc::MessagePart::Input { resolved: true, .. }));

    // A clean expire writes nothing: the ledger file's mtime stays put.
    let path = ledger.path().to_path_buf();
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(ledger.expire(old + 10_000).unwrap().is_empty());
    let after = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(after, before, "expire rewrote a clean ledger");
}

fn dir_contains_bytes(dir: &std::path::Path, needle: &[u8]) -> Option<std::path::PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                for entry in entries.flatten() {
                    stack.push(entry.path());
                }
            }
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path)
            && bytes.windows(needle.len()).any(|window| window == needle)
        {
            return Some(path);
        }
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vault_secret_card_ref_only_no_leak_and_app_only_resolution() {
    let rig = Rig::new();
    rig.chat("vault-chat", None);

    // A bot asks in its own chat; the request carries only the card's shape.
    let asked = rig
        .agent_rpc(
            "vault-chat",
            methods::REQUEST_VAULT_SECRET,
            json!({
                "service": "openrouter",
                "label": "API key",
                "kind": "api_key",
                "reason": "The assistant needs it to call the model."
            }),
        )
        .await
        .expect("agent asks for a Vault secret");
    let request_id = asked["request"]["id"].as_str().expect("request id").to_owned();
    assert_eq!(asked["request"]["kind"], "vault_secret");
    assert_eq!(asked["request"]["requiresHuman"], true);
    assert_eq!(asked["request"]["metadata"]["requiresHuman"], true);
    assert_eq!(asked["request"]["metadata"]["vaultService"], "openrouter");
    assert_eq!(asked["request"]["metadata"]["vaultKind"], "api_key");
    assert_eq!(asked["request"]["metadata"]["vaultLabel"], "API key");

    // A second ask for the same service/label waits on the same card.
    let asked_again = rig
        .agent_rpc(
            "vault-chat",
            methods::REQUEST_VAULT_SECRET,
            json!({ "service": "openrouter", "label": "API key" }),
        )
        .await
        .expect("repeat ask");
    assert_eq!(asked_again["request"]["id"], request_id);

    // Another chat's bot cannot see it.
    rig.chat("other-chat", None);
    let foreign = rig
        .agent_rpc(
            "other-chat",
            methods::GET_VAULT_SECRET_REQUEST,
            json!({ "requestId": request_id }),
        )
        .await
        .expect_err("another chat's agent must not read the card");
    assert!(
        foreign.contains("only a Vault secret request of its own chat"),
        "unexpected refusal: {foreign}"
    );

    // The common RespondInput path never resolves a Vault card (even the
    // person's own app cannot answer it that way), and a bot cannot answer it.
    let common = rig
        .core
        .sessions
        .respond_input_as(
            "vault-chat",
            &request_id,
            vec![zeron_proto::UserInputAnswer {
                question_id: "q-vault-secret".into(),
                labels: vec!["not-a-ref".into()],
            }],
            InputActor::human(Some(rig.core.device_id.clone()), "test"),
            None,
        )
        .expect("respond_input_as");
    assert!(
        matches!(common, zeron_engine::sessions::RespondInputOutcome::Rejected(_)),
        "RespondInput must reject VaultSecret: {common:?}"
    );

    // Only the app on this device can respond, and a bot's attempt is refused
    // by the agent gate before any handler sees it.
    let secret = "sk-or-v1-fixture-SECRET-1234567890-abcdef";
    let bot_answer = rig
        .agent_rpc(
            "vault-chat",
            methods::RESPOND_VAULT_SECRET,
            json!({ "requestId": request_id, "secret": secret }),
        )
        .await
        .expect_err("agent must not answer a Vault card");
    assert!(
        bot_answer.contains("isn't open to agents") || bot_answer.contains("only the person"),
        "unexpected agent refusal: {bot_answer}"
    );
    assert!(rig.core.local_vault.record(&format!("chat-input-{request_id}")).unwrap().is_none());

    // The pending view a bot polls while waiting still carries no value.
    let pending = rig
        .agent_rpc(
            "vault-chat",
            methods::GET_VAULT_SECRET_REQUEST,
            json!({ "requestId": request_id }),
        )
        .await
        .expect("poll pending");
    assert_eq!(pending["status"], "pending");
    assert!(pending["vaultSecretRef"].is_null(), "{pending}");

    // The person's app submits the masked value: the host writes the Local
    // Vault and returns only the created reference.
    let answered = rig
        .rpc(
            methods::RESPOND_VAULT_SECRET,
            json!({ "requestId": request_id, "secret": secret }),
        )
        .await
        .expect("app answers the Vault card");
    let reference = answered["vaultSecretRef"]
        .as_str()
        .expect("vault secret ref")
        .to_owned();
    assert_eq!(reference, format!("chat-input-{request_id}"));
    assert_eq!(answered["request"]["status"], "answered");
    assert_eq!(answered["request"]["vaultSecretRef"], reference);

    // The secret is stored locally in the Vault (encrypted at rest) and can
    // be opened by the host, while nothing on disk carries the raw value.
    let record = rig
        .core
        .local_vault
        .record(&reference)
        .expect("read vault record")
        .expect("vault record exists");
    assert_eq!(record.id, reference);
    let revealed = rig
        .core
        .local_vault
        .reveal_material(&reference)
        .expect("host reveals stored secret");
    assert_eq!(
        revealed.expose_for_grant().as_str(),
        Some(secret),
        "the stored value is the secret the person typed"
    );
    drop(revealed);
    assert!(
        dir_contains_bytes(rig.dir.path(), secret.as_bytes()).is_none(),
        "raw secret leaked to disk: {:?}",
        dir_contains_bytes(rig.dir.path(), secret.as_bytes())
    );

    // The ledger answer is the reference only — never the secret.
    let ledger = rig.core.doc_host.input_ledger().unwrap();
    let row = ledger.get(&request_id, chrono::Utc::now().timestamp_millis()).unwrap().unwrap();
    assert_eq!(row.status, InputRequestStatus::Answered);
    assert_eq!(
        row.answers,
        Some(vec![zeron_proto::UserInputAnswer {
            question_id: "q-vault-secret".into(),
            labels: vec![reference.clone()],
        }])
    );
    assert!(!format!("{row:?}").contains(secret));

    // The bot polling now receives the reference and status only.
    let polled = rig
        .agent_rpc(
            "vault-chat",
            methods::GET_VAULT_SECRET_REQUEST,
            json!({ "requestId": request_id }),
        )
        .await
        .expect("poll answered");
    assert_eq!(polled["status"], "answered");
    assert_eq!(polled["vaultSecretRef"], reference);
    assert!(!polled.to_string().contains(secret), "poll leaked the secret");
    assert!(!answered.to_string().contains(secret), "answer leaked the secret");
    assert!(!asked.to_string().contains(secret), "ask leaked the secret");

    // The transcript card shows the resolved card without the value.
    let entries = rig
        .core
        .doc_host
        .open("vault-chat")
        .unwrap()
        .doc()
        .read_entries()
        .unwrap();
    let part = entries
        .into_iter()
        .flat_map(|e| e.parts.clone())
        .find(|p| matches!(p, zeron_doc::MessagePart::Input { request_id: id, .. } if id == &request_id))
        .expect("transcript card");
    let zeron_doc::MessagePart::Input { resolved, answers, .. } = part else {
        unreachable!()
    };
    assert!(resolved);
    assert_eq!(
        answers,
        Some(vec![zeron_proto::UserInputAnswer {
            question_id: "q-vault-secret".into(),
            labels: vec![reference],
        }])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vault_secret_card_cancelled_writes_no_secret_and_keeps_ledger_clean() {
    let rig = Rig::new();
    rig.chat("vault-cancel-chat", None);
    let asked = rig
        .agent_rpc(
            "vault-cancel-chat",
            methods::REQUEST_VAULT_SECRET,
            json!({ "service": "github", "label": "Token", "kind": "api_key" }),
        )
        .await
        .expect("ask");
    let request_id = asked["request"]["id"].as_str().unwrap().to_owned();

    let cancelled = rig
        .rpc(methods::CANCEL_INPUT_REQUEST, json!({ "requestId": request_id }))
        .await
        .expect("cancel card");
    assert_eq!(cancelled["request"]["status"], "cancelled");
    assert_eq!(cancelled["request"]["answers"], json!([]));
    assert!(
        rig.core
            .local_vault
            .record(&format!("chat-input-{request_id}"))
            .unwrap()
            .is_none(),
        "a cancelled card must not write the Local Vault"
    );
    let polled = rig
        .agent_rpc(
            "vault-cancel-chat",
            methods::GET_VAULT_SECRET_REQUEST,
            json!({ "requestId": request_id }),
        )
        .await
        .expect("poll cancelled");
    assert_eq!(polled["status"], "cancelled");
    assert!(polled["vaultSecretRef"].is_null(), "{polled}");
    let ledger = rig.core.doc_host.input_ledger().unwrap();
    let path = ledger.path().to_path_buf();
    let bytes = std::fs::read(&path).unwrap_or_default();
    if let Ok(text) = String::from_utf8(bytes) {
        assert!(!text.contains("chat-input-"), "cancelled ledger should carry no ref: {text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn privileged_command_card_is_human_only_never_stores_or_leaks_the_password() {
    let rig = Rig::new();
    rig.chat("sudo-chat", None);

    // A bot asks in its own chat; the card carries the command, where, and why.
    let asked = rig
        .agent_rpc(
            "sudo-chat",
            methods::REQUEST_PRIVILEGED_COMMAND,
            json!({
                "command": "systemctl restart nginx",
                "cwd": "/tmp",
                "reason": "Restart nginx so the new site config takes effect.",
                "timeout_ms": 30000
            }),
        )
        .await
        .expect("agent asks to run a privileged command");
    let request_id = asked["request"]["id"].as_str().expect("request id").to_owned();
    assert_eq!(asked["request"]["kind"], "privileged_command");
    assert_eq!(asked["request"]["requiresHuman"], true);
    assert_eq!(asked["request"]["command"], "systemctl restart nginx");
    assert_eq!(asked["request"]["cwd"], "/tmp");
    assert_eq!(asked["request"]["status"], "pending");
    assert!(asked["request"]["result"].is_null(), "{asked}");

    // A second ask for the same command and folder waits on the same card.
    let asked_again = rig
        .agent_rpc(
            "sudo-chat",
            methods::REQUEST_PRIVILEGED_COMMAND,
            json!({ "command": "systemctl restart nginx", "cwd": "/tmp" }),
        )
        .await
        .expect("repeat ask");
    assert_eq!(asked_again["request"]["id"], request_id);

    // Another chat's bot cannot see it.
    rig.chat("other-sudo-chat", None);
    let foreign = rig
        .agent_rpc(
            "other-sudo-chat",
            methods::GET_PRIVILEGED_COMMAND_REQUEST,
            json!({ "requestId": request_id }),
        )
        .await
        .expect_err("another chat's agent must not read the card");
    assert!(
        foreign.contains("only a privileged command request of its own chat"),
        "unexpected refusal: {foreign}"
    );

    // The common RespondInput path never resolves a privileged command card.
    let common = rig
        .core
        .sessions
        .respond_input_as(
            "sudo-chat",
            &request_id,
            vec![zeron_proto::UserInputAnswer {
                question_id: "q-privileged-command".into(),
                labels: vec!["approved".into()],
            }],
            InputActor::human(Some(rig.core.device_id.clone()), "test"),
            None,
        )
        .expect("respond_input_as");
    assert!(
        matches!(common, zeron_engine::sessions::RespondInputOutcome::Rejected(_)),
        "RespondInput must reject PrivilegedCommand: {common:?}"
    );

    // Only the app on this device can respond, and a bot's attempt is refused
    // by the agent gate before any handler sees it.
    let secret = "sudo-fixture-SECRET-1234567890-abcdef";
    let bot_answer = rig
        .agent_rpc(
            "sudo-chat",
            methods::RESPOND_PRIVILEGED_COMMAND,
            json!({ "requestId": request_id, "secret": secret }),
        )
        .await
        .expect_err("agent must not answer a privileged command card");
    assert!(
        bot_answer.contains("isn't open to agents") || bot_answer.contains("Only the person"),
        "unexpected agent refusal: {bot_answer}"
    );

    // The person's app reaches the device-local handler, which refuses an
    // empty or oversized password without starting sudo.
    let empty = rig
        .rpc(
            methods::RESPOND_PRIVILEGED_COMMAND,
            json!({ "requestId": request_id, "secret": "" }),
        )
        .await
        .expect_err("empty password");
    assert_eq!(empty, "the password is empty");
    let too_long = rig
        .rpc(
            methods::RESPOND_PRIVILEGED_COMMAND,
            json!({ "requestId": request_id, "secret": "x".repeat(16 * 1024 + 1) }),
        )
        .await
        .expect_err("oversized password");
    assert_eq!(too_long, "the password is too long");

    // The pending view a bot polls while waiting carries no value.
    let pending = rig
        .agent_rpc(
            "sudo-chat",
            methods::GET_PRIVILEGED_COMMAND_REQUEST,
            json!({ "requestId": request_id }),
        )
        .await
        .expect("poll pending");
    assert_eq!(pending["status"], "pending");
    assert!(pending["result"].is_null(), "{pending}");

    // Nothing on disk holds the password: this flow never stores it.
    assert!(
        dir_contains_bytes(rig.dir.path(), secret.as_bytes()).is_none(),
        "privileged command password leaked to disk"
    );

    // Cancelling the card leaves nothing in the ledger carrying a secret.
    let cancelled = rig
        .rpc(methods::CANCEL_INPUT_REQUEST, json!({ "requestId": request_id }))
        .await
        .expect("cancel card");
    assert_eq!(cancelled["request"]["status"], "cancelled");
    let polled = rig
        .agent_rpc(
            "sudo-chat",
            methods::GET_PRIVILEGED_COMMAND_REQUEST,
            json!({ "requestId": request_id }),
        )
        .await
        .expect("poll cancelled");
    assert_eq!(polled["status"], "cancelled");
    assert!(polled["result"].is_null(), "{polled}");
    assert!(dir_contains_bytes(rig.dir.path(), secret.as_bytes()).is_none());
}
