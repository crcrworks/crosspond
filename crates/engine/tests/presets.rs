//! Presets, end to end (issue #640, phase 2 of #634): a synced recipe entity
//! that declares a bot's backend, threads setting and workflow role bindings;
//! applying it overwrites only what it declares; a preview shows the difference
//! before anything is written; the Development preset ships bundled and is
//! duplicated to edit; a new bot can be born from a preset.

use std::sync::Arc;
use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;

use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::{AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode};
use zeron_rpc::methods;

struct MockHarness;

#[async_trait]
impl Harness for MockHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Mock"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Minimal, ReasoningLevel::High]
    }
    fn deterministic_turn_end(&self) -> bool {
        true
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![
            Model {
                kind: Default::default(),
                default: true,
                id: "mock-1".into(),
                label: "Mock 1".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Minimal, ReasoningLevel::High],
                options: vec![],
            },
            Model {
                kind: Default::default(),
                default: false,
                id: "mock-narrow".into(),
                label: "Mock narrow".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Minimal],
                options: vec![],
            },
        ])
    }
    async fn run(
        &self,
        _request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        let events = vec![Ok(AgentEvent::Done {
            status: DoneStatus::Completed,
            result: None,
            error: None,
            session_id: Some("preset-session".into()),
        })];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct Rig {
    core: EngineCore,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness));
        let core = EngineCore::assemble(dir, Arc::new(registry), HarnessId::Mock, None)
            .expect("engine core assembles");
        core.sessions.set_no_ipc_port();
        Self { core }
    }

    async fn rpc(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        zeron_rpc::memory_client(self.core.rpc_service())
            .call(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    async fn bot(&self, id: &str, name: &str, backend: serde_json::Value) -> serde_json::Value {
        self.rpc(
            methods::CREATE_BOT,
            json!({
                "botId": id,
                "name": name,
                "backend": backend,
            }),
        )
        .await
        .expect("createBot")
    }

    async fn create_subbot(&self, id: &str, name: &str) {
        self.rpc(
            methods::CREATE_SUBBOT,
            json!({
                "subbotId": id,
                "name": name,
                "scope": "shared",
            }),
        )
        .await
        .expect("createSubbot");
    }

    fn bot_row(&self, id: &str) -> zeron_proto::Bot {
        self.core.workspace.bot(id).unwrap().expect("bot row")
    }

    fn roles(&self, bot: &str) -> Vec<zeron_proto::RoleBinding> {
        self.core
            .workspace
            .read_role_bindings()
            .unwrap()
            .into_iter()
            .filter(|binding| binding.overrides(bot))
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn development_is_seeded_bundled_and_duplicated_before_editing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());

    let listed = rig.rpc(methods::LIST_PRESETS, json!({})).await.expect("listPresets");
    let presets = listed["presets"].as_array().expect("presets");
    let development = presets
        .iter()
        .find(|preset| preset["id"] == "development")
        .expect("bundled Development preset");
    assert_eq!(development["name"], "Development", "{development}");
    assert_eq!(development["bundled"], true, "{development}");
    assert_eq!(
        development["roles"],
        json!([
            { "role": "implementer", "subbotId": "implementer" },
            { "role": "reviewer", "subbotId": "reviewer" },
        ]),
        "{development}"
    );

    // The bundled recipe is immutable.
    let refused = rig
        .rpc(
            methods::UPDATE_PRESET,
            json!({ "presetId": "development", "name": "Mine" }),
        )
        .await
        .expect_err("bundled presets cannot be edited");
    assert!(refused.contains("duplicate"), "{refused}");
    let refused = rig
        .rpc(methods::DELETE_PRESET, json!({ "presetId": "development" }))
        .await
        .expect_err("bundled presets cannot be deleted");
    assert!(refused.contains("cannot be deleted"), "{refused}");

    // Duplicate it, then edit the copy's declared items.
    let copy = rig
        .rpc(
            methods::DUPLICATE_PRESET,
            json!({ "presetId": "development", "name": "Our Development" }),
        )
        .await
        .expect("duplicatePreset");
    assert_eq!(copy["bundled"], false, "{copy}");
    assert_eq!(copy["name"], "Our Development", "{copy}");
    assert_ne!(copy["id"], "development");
    let copy_id = copy["id"].as_str().expect("id").to_string();

    let updated = rig
        .rpc(
            methods::UPDATE_PRESET,
            json!({
                "presetId": copy_id,
                "backend": { "harness": "mock", "model": "mock-narrow" },
                "threads": { "readOnly": true },
                "roles": [
                    { "role": "implementer", "subbotId": "implementer" },
                    { "role": "reviewer", "subbotId": "reviewer", "model": { "harness": "mock", "model": "mock-1" } }
                ],
            }),
        )
        .await
        .expect("updatePreset");
    assert_eq!(updated["backend"]["model"], "mock-narrow", "{updated}");
    assert_eq!(updated["threads"]["readOnly"], true, "{updated}");

    // Clearing an item undeclares it rather than setting it to a default.
    let cleared = rig
        .rpc(
            methods::UPDATE_PRESET,
            json!({ "presetId": copy_id, "clearThreads": true }),
        )
        .await
        .expect("clearThreads");
    assert!(cleared.get("threads").is_none(), "{cleared}");
    assert_eq!(cleared["backend"]["model"], "mock-narrow", "{cleared}");

    let deleted = rig
        .rpc(methods::DELETE_PRESET, json!({ "presetId": copy_id }))
        .await
        .expect("deletePreset");
    assert_eq!(deleted["deleted"], true, "{deleted}");
    let listed = rig.rpc(methods::LIST_PRESETS, json!({})).await.expect("listPresets");
    assert!(
        listed["presets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|preset| preset["id"] != copy_id),
        "{listed}"
    );
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn applying_a_preset_touches_only_what_it_declares_and_previews_first() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot(
        "ada",
        "Ada",
        json!({ "harness": "mock", "model": "mock-1" }),
    )
    .await;
    rig.create_subbot("impl-1", "implementer").await;
    rig.create_subbot("critic-1", "critic").await;
    rig.create_subbot("reviewer-1", "reviewer").await;

    // Ada already has a threads setting and a role binding the preset will not
    // name. These must survive an apply untouched.
    rig.rpc(
        methods::SET_BOT_THREADS,
        json!({
            "botId": "ada",
            "model": { "harness": "mock", "model": "mock-narrow" },
            "readOnly": true,
        }),
    )
    .await
    .expect("setThreads");
    rig.rpc(
        methods::SET_ROLE_BINDING,
        json!({ "role": "critic", "bot": "ada", "subbot": "critic" }),
    )
    .await
    .expect("bind critic");

    // A backend-only preset: it declares nothing else, so nothing else moves.
    let backend_only = rig
        .rpc(
            methods::CREATE_PRESET,
            json!({
                "name": "Narrow Main",
                "backend": { "harness": "mock", "model": "mock-narrow" },
            }),
        )
        .await
        .expect("createPreset");
    let backend_only_id = backend_only["id"].as_str().unwrap().to_string();

    // Preview first: says what changes, writes nothing.
    let preview = rig
        .rpc(
            methods::PREVIEW_PRESET_APPLY,
            json!({ "presetId": backend_only_id, "botId": "ada" }),
        )
        .await
        .expect("preview");
    assert_eq!(preview["hasChanges"], true, "{preview}");
    let changes = preview["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "only declared items appear: {preview}");
    assert_eq!(changes[0]["item"], "backend", "{preview}");
    assert_eq!(changes[0]["changed"], true, "{preview}");
    assert_eq!(changes[0]["before"]["model"], "mock-1", "{preview}");
    assert_eq!(changes[0]["after"]["model"], "mock-narrow", "{preview}");
    // The preview did not change the bot.
    assert_eq!(rig.bot_row("ada").backend.model.as_deref(), Some("mock-1"));

    let applied = rig
        .rpc(
            methods::APPLY_PRESET,
            json!({ "presetId": backend_only_id, "botId": "ada" }),
        )
        .await
        .expect("apply");
    assert_eq!(applied["bot"]["backend"]["model"], "mock-narrow", "{applied}");
    let ada = rig.bot_row("ada");
    assert_eq!(ada.backend.model.as_deref(), Some("mock-narrow"));
    assert_eq!(
        ada.threads.model.as_ref().and_then(|m| m.model.as_deref()),
        Some("mock-narrow"),
        "threads setting was not declared and must not change"
    );
    assert!(ada.threads.read_only, "threads read-only was not declared and must not change");
    let critic = rig
        .roles("ada")
        .into_iter()
        .find(|binding| binding.answers("critic"))
        .expect("critic role survived");
    assert_eq!(critic.subbot_id, "critic-1");

    // A preset declaring backend, threads and two roles applies all of them,
    // leaves `critic` alone, and previews each declared item.
    let full = rig
        .rpc(
            methods::CREATE_PRESET,
            json!({
                "name": "Full Recipe",
                "backend": { "harness": "mock", "model": "mock-1" },
                "threads": {
                    "model": { "harness": "mock", "model": "mock-narrow" },
                    "readOnly": false
                },
                "roles": [
                    { "role": "implementer", "subbotId": "implementer" },
                    { "role": "reviewer", "subbotId": "reviewer", "model": { "harness": "mock", "model": "mock-1" } }
                ],
            }),
        )
        .await
        .expect("createPreset");
    let full_id = full["id"].as_str().unwrap().to_string();
    let preview = rig
        .rpc(
            methods::PREVIEW_PRESET_APPLY,
            json!({ "presetId": full_id, "botId": "ada" }),
        )
        .await
        .expect("preview");
    let preview_changes = preview["changes"].as_array().unwrap();
    let items: Vec<&str> = preview_changes
        .iter()
        .map(|change| change["item"].as_str().unwrap())
        .collect();
    assert_eq!(items, vec!["backend", "threads", "role", "role"], "{preview}");
    assert!(
        preview_changes
            .iter()
            .all(|change| change["changed"] == true),
        "{preview}"
    );

    rig.rpc(
        methods::APPLY_PRESET,
        json!({ "presetId": full_id, "botId": "ada" }),
    )
    .await
    .expect("apply full");
    let ada = rig.bot_row("ada");
    assert_eq!(ada.backend.model.as_deref(), Some("mock-1"));
    assert_eq!(ada.threads.model.as_ref().and_then(|m| m.model.as_deref()), Some("mock-narrow"));
    assert!(!ada.threads.read_only);
    let roles = rig.roles("ada");
    let implementer = roles
        .iter()
        .find(|binding| binding.answers("implementer"))
        .expect("implementer bound");
    assert_eq!(implementer.subbot_id, "impl-1", "subbot resolved to canonical id");
    let reviewer = roles
        .iter()
        .find(|binding| binding.answers("reviewer"))
        .expect("reviewer bound");
    assert_eq!(reviewer.subbot_id, "reviewer-1");
    assert_eq!(
        reviewer.model.as_ref().and_then(|m| m.model.as_deref()),
        Some("mock-1")
    );
    let critic = roles
        .iter()
        .find(|binding| binding.answers("critic"))
        .expect("undeclared role untouched");
    assert_eq!(critic.subbot_id, "critic-1");

    // Applying the same recipe again reports no changes.
    let again = rig
        .rpc(
            methods::APPLY_PRESET,
            json!({ "presetId": full_id, "botId": "ada" }),
        )
        .await
        .expect("apply again");
    assert_eq!(again["hasChanges"], false, "{again}");
    rig.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_bot_can_be_born_from_a_preset() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.create_subbot("impl-1", "implementer").await;
    rig.create_subbot("reviewer-1", "reviewer").await;

    let preset = rig
        .rpc(
            methods::CREATE_PRESET,
            json!({
                "name": "Starter",
                "backend": { "harness": "mock", "model": "mock-narrow" },
                "threads": {
                    "model": { "harness": "mock", "model": "mock-1" },
                    "readOnly": true
                },
                "roles": [
                    { "role": "implementer", "subbotId": "implementer" },
                    { "role": "reviewer", "subbotId": "reviewer" }
                ],
            }),
        )
        .await
        .expect("createPreset");
    let preset_id = preset["id"].as_str().unwrap().to_string();

    // No backend is named by the caller: the preset's declared backend applies.
    let created = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "bo",
                "name": "Bo",
                "preset": preset_id,
            }),
        )
        .await
        .expect("createBot with preset");
    assert_eq!(created["backend"]["model"], "mock-narrow", "{created}");
    assert_eq!(created["threads"]["readOnly"], true, "{created}");
    let bo = rig.bot_row("bo");
    assert_eq!(bo.backend.model.as_deref(), Some("mock-narrow"));
    assert_eq!(bo.threads.model.as_ref().and_then(|m| m.model.as_deref()), Some("mock-1"));
    assert!(bo.threads.read_only);
    let roles = rig.roles("bo");
    assert_eq!(
        roles
            .iter()
            .find(|binding| binding.answers("implementer"))
            .map(|binding| binding.subbot_id.as_str()),
        Some("impl-1"),
        "{roles:?}"
    );
    assert_eq!(
        roles
            .iter()
            .find(|binding| binding.answers("reviewer"))
            .map(|binding| binding.subbot_id.as_str()),
        Some("reviewer-1"),
        "{roles:?}"
    );

    // The bundled Development preset can also be selected at birth; its role
    // names need not exist yet (the recipe can be wired before the subbots).
    let dev = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "cy",
                "name": "Cy",
                "backend": { "harness": "mock", "model": "mock-1" },
                "preset": "development",
            }),
        )
        .await
        .expect("createBot with Development preset");
    assert_eq!(dev["backend"]["model"], "mock-1", "preset declares no backend");
    rig.core.shutdown().await;
}

/// Issue #659: a preset may declare a bot's optional zeron tool profile; its
/// preview and apply carry it like any other declared item, and a new bot
/// born from the preset gets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preset_carries_the_zeron_tool_profile() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot("ada", "Ada", json!({ "harness": "mock" })).await;

    let preset = rig
        .rpc(
            methods::CREATE_PRESET,
            json!({
                "name": "Theme Author",
                "toolProfile": { "profile": "default", "categories": ["themes"] },
            }),
        )
        .await
        .expect("createPreset");
    let preset_id = preset["id"].as_str().unwrap().to_string();
    assert_eq!(
        preset["toolProfile"],
        json!({ "profile": "default", "categories": ["themes"] }),
        "{preset}"
    );

    let preview = rig
        .rpc(
            methods::PREVIEW_PRESET_APPLY,
            json!({ "presetId": preset_id, "botId": "ada" }),
        )
        .await
        .expect("preview");
    let change = preview["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|change| change["item"] == "toolProfile")
        .expect("toolProfile change");
    assert_eq!(change["changed"], true, "{preview}");
    assert_eq!(
        change["after"],
        json!({ "profile": "default", "categories": ["themes"] }),
        "{preview}"
    );
    assert!(rig.bot_row("ada").tool_profile.is_default(), "preview writes nothing");

    rig.rpc(
        methods::APPLY_PRESET,
        json!({ "presetId": preset_id, "botId": "ada" }),
    )
    .await
    .expect("apply");
    assert_eq!(
        rig.bot_row("ada").tool_profile,
        zeron_proto::BotToolProfile::with_categories(&[zeron_proto::ZeronToolCategory::Themes])
    );

    let created = rig
        .rpc(
            methods::CREATE_BOT,
            json!({ "botId": "bo", "name": "Bo", "backend": { "harness": "mock" }, "preset": preset_id }),
        )
        .await
        .expect("createBot with profile preset");
    assert_eq!(
        created["toolProfile"]["categories"],
        json!(["themes"]),
        "{created}"
    );
    assert_eq!(
        rig.bot_row("bo").tool_profile.categories,
        vec![zeron_proto::ZeronToolCategory::Themes]
    );
    rig.core.shutdown().await;
}
