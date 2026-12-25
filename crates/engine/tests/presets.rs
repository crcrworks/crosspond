//! Presets, end to end (issue #640, phase 2 of #634): a synced recipe entity
//! that declares a bot's backend, threads setting and workflow role bindings;
//! applying it overwrites only what it declares; a preview shows the difference
//! before anything is written; the Default preset ships with the engine, is
//! edited in place, and is what a new bot is born from unless another preset is
//! named.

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
async fn the_default_preset_is_seeded_editable_and_what_a_new_bot_is_born_from() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());

    let listed = rig.rpc(methods::LIST_PRESETS, json!({})).await.expect("listPresets");
    let presets = listed["presets"].as_array().expect("presets");
    let default = presets
        .iter()
        .find(|preset| preset["id"] == "default")
        .expect("the Default preset");
    assert_eq!(default["name"], "Default", "{default}");
    assert_eq!(default["bundled"], true, "{default}");
    // A fresh install's Default declares nothing: a new bot starts exactly as
    // it did before there was a preset (issue #1081).
    assert!(
        default.get("roles").is_none(),
        "the shipped Default declares roles: {default}"
    );
    assert!(default.get("backend").is_none(), "{default}");
    // The retired read-only recipe is not listed beside it.
    assert!(
        !presets.iter().any(|preset| preset["id"] == "development"),
        "{listed}"
    );

    // Issue #1081: the Default preset is editable in place — it is the recipe a
    // new bot follows, so changing it is the point.
    let edited = rig
        .rpc(
            methods::UPDATE_PRESET,
            json!({
                "presetId": "default",
                "description": "Ours: review with the critic.",
                "roles": [
                    { "role": "implementer", "subbotId": "implementer" },
                    { "role": "reviewer", "subbotId": "critic" }
                ],
            }),
        )
        .await
        .expect("the Default preset is editable");
    assert_eq!(edited["name"], "Default", "a name nobody gave stays");
    assert_eq!(edited["roles"][1]["subbotId"], "critic", "{edited}");
    let listed = rig.rpc(methods::LIST_PRESETS, json!({})).await.expect("listPresets");
    let default = listed["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|preset| preset["id"] == "default")
        .expect("the Default preset")
        .clone();
    assert_eq!(default["roles"][1]["subbotId"], "critic", "{listed}");

    // It cannot be deleted: every new bot starts from it.
    let refused = rig
        .rpc(methods::DELETE_PRESET, json!({ "presetId": "default" }))
        .await
        .expect_err("the Default preset cannot be deleted");
    assert!(refused.contains("cannot be deleted"), "{refused}");

    // A second recipe is still an editable copy of it.
    let copy = rig
        .rpc(
            methods::DUPLICATE_PRESET,
            json!({ "presetId": "default", "name": "Our Default" }),
        )
        .await
        .expect("duplicatePreset");
    assert_eq!(copy["bundled"], false, "{copy}");
    assert_eq!(copy["name"], "Our Default", "{copy}");
    assert_ne!(copy["id"], "default");
    let copy_id = copy["id"].as_str().expect("id").to_string();
    assert_eq!(
        copy["roles"][1]["subbotId"], "critic",
        "the copy carries the recipe as edited: {copy}"
    );

    // The copy is an ordinary recipe: editable, deletable.
    let updated = rig
        .rpc(
            methods::UPDATE_PRESET,
            json!({
                "presetId": copy_id,
                "backend": { "harness": "mock", "model": "mock-narrow" },
                "threads": { "model": { "harness": "mock", "model": "mock-narrow" } },
                "roles": [
                    { "role": "implementer", "subbotId": "implementer" },
                    { "role": "reviewer", "subbotId": "reviewer", "model": { "harness": "mock", "model": "mock-1" } }
                ],
            }),
        )
        .await
        .expect("updatePreset");
    assert_eq!(updated["backend"]["model"], "mock-narrow", "{updated}");
    assert_eq!(
        updated["threads"]["model"]["model"], "mock-narrow",
        "{updated}"
    );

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

/// Issue #1081: a bot created without naming a preset is born from the Default
/// preset — its role bindings come with it, and a later edit to Default shows in
/// the next bot, not in the one already made. A create naming another preset
/// uses that one and leaves Default out of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_bot_is_born_from_the_default_preset_unless_another_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.create_subbot("impl-1", "implementer").await;
    rig.create_subbot("rev-1", "reviewer").await;
    rig.create_subbot("audit-1", "auditor").await;

    // No preset named: Default applies. The shipped Default declares nothing,
    // so the bot is born exactly as it would have been — its own binding, and
    // no per-bot role rows an undeclared recipe would have written.
    let born = rig
        .rpc(
            methods::CREATE_BOT,
            json!({ "botId": "ada", "name": "Ada", "backend": { "harness": "mock", "model": "mock-1" } }),
        )
        .await
        .expect("createBot");
    assert_eq!(born["backend"]["model"], "mock-1", "Default declares no model");
    assert!(rig.roles("ada").is_empty(), "a fresh Default declares no roles");

    // The Default preset is the same recipe a person edits: give it a model and
    // its roles, and the next bot is born from the edited recipe.
    rig.rpc(
        methods::UPDATE_PRESET,
        json!({
            "presetId": "default",
            "backend": { "harness": "mock", "model": "mock-narrow" },
            "roles": [
                { "role": "implementer", "subbotId": "implementer" },
                { "role": "reviewer", "subbotId": "auditor" }
            ],
        }),
    )
    .await
    .expect("edit the Default preset");
    let bo = rig
        .rpc(
            methods::CREATE_BOT,
            json!({ "botId": "bo", "name": "Bo" }),
        )
        .await
        .expect("createBot");
    assert_eq!(
        bo["backend"]["model"], "mock-narrow",
        "the Default preset's declared model is the bot's: {bo}"
    );
    let bo_roles = rig.roles("bo");
    assert_eq!(
        bo_roles
            .iter()
            .find(|binding| binding.answers("implementer"))
            .map(|binding| binding.subbot_id.as_str()),
        Some("impl-1"),
        "the edited recipe's implementer: {bo_roles:?}"
    );
    assert_eq!(
        bo_roles
            .iter()
            .find(|binding| binding.answers("reviewer"))
            .map(|binding| binding.subbot_id.as_str()),
        Some("audit-1"),
        "the edited recipe reaches the next bot: {bo_roles:?}"
    );
    // Ada keeps what she was born with: a preset is not a live link.
    let ada = rig.roles("ada");
    assert!(
        ada.is_empty(),
        "an existing bot is never re-pointed by a preset edit: {ada:?}"
    );
    assert_eq!(
        rig.bot_row("ada").backend.model.as_deref(),
        Some("mock-1"),
        "an existing bot keeps its own binding"
    );

    // A create naming another preset uses that one, not Default's roles.
    let other = rig
        .rpc(
            methods::CREATE_PRESET,
            json!({
                "name": "Solo",
                "roles": [{ "role": "reviewer", "subbotId": "rev-1" }],
            }),
        )
        .await
        .expect("createPreset");
    let other_id = other["id"].as_str().unwrap().to_string();
    rig.rpc(
        methods::CREATE_BOT,
        json!({
            "botId": "cy",
            "name": "Cy",
            "backend": { "harness": "mock", "model": "mock-1" },
            "preset": other_id,
        }),
    )
    .await
    .expect("createBot with a named preset");
    let cy = rig.roles("cy");
    assert!(
        !cy.iter().any(|binding| binding.answers("implementer")),
        "Default's implementer role did not come along: {cy:?}"
    );
    assert_eq!(
        cy.iter()
            .find(|binding| binding.answers("reviewer"))
            .map(|binding| binding.subbot_id.as_str()),
        Some("rev-1"),
        "the named preset's own role: {cy:?}"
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
                    "model": { "harness": "mock", "model": "mock-1" }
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
    assert_eq!(ada.threads.model.as_ref().and_then(|m| m.model.as_deref()), Some("mock-1"));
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

/// A payload saved by an older peer with only `threads.readOnly` declares no
/// threads setting: bot-level read-only was removed, so the preset must not wipe
/// the bot's thread model when applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_preset_readonly_payload_declares_no_threads_setting() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.bot(
        "ada",
        "Ada",
        json!({ "harness": "mock", "model": "mock-1" }),
    )
    .await;
    rig.rpc(
        methods::SET_BOT_THREADS,
        json!({
            "botId": "ada",
            "model": { "harness": "mock", "model": "mock-narrow" },
        }),
    )
    .await
    .expect("setThreads");

    let preset = rig
        .rpc(
            methods::CREATE_PRESET,
            json!({
                "name": "Old read-only recipe",
                "threads": { "readOnly": true },
            }),
        )
        .await
        .expect("createPreset ignores the removed field");
    assert!(
        preset.get("threads").is_none() || preset["threads"].is_null(),
        "the removed field declares nothing: {preset}"
    );
    let preset_id = preset["id"].as_str().unwrap().to_string();

    let preview = rig
        .rpc(
            methods::PREVIEW_PRESET_APPLY,
            json!({ "presetId": preset_id, "botId": "ada" }),
        )
        .await
        .expect("preview");
    assert_eq!(preview["hasChanges"], false, "{preview}");
    rig.rpc(
        methods::APPLY_PRESET,
        json!({ "presetId": preset_id, "botId": "ada" }),
    )
    .await
    .expect("apply");
    let ada = rig.bot_row("ada");
    assert_eq!(
        ada.threads.model.as_ref().and_then(|m| m.model.as_deref()),
        Some("mock-narrow"),
        "the bot's thread model is untouched"
    );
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
                    "model": { "harness": "mock", "model": "mock-1" }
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
    assert_eq!(created["threads"]["model"]["model"], "mock-1", "{created}");
    assert!(created["threads"].get("readOnly").is_none(), "{created}");
    let bo = rig.bot_row("bo");
    assert_eq!(bo.backend.model.as_deref(), Some("mock-narrow"));
    assert_eq!(bo.threads.model.as_ref().and_then(|m| m.model.as_deref()), Some("mock-1"));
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

    // The Default preset can also be selected by name at birth; its role names
    // need not exist yet (the recipe can be wired before the subbots).
    let dev = rig
        .rpc(
            methods::CREATE_BOT,
            json!({
                "botId": "cy",
                "name": "Cy",
                "backend": { "harness": "mock", "model": "mock-1" },
                "preset": "default",
            }),
        )
        .await
        .expect("createBot with the Default preset");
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
