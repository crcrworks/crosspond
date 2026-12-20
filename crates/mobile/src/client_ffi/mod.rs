//! UniFFI facade over `zeron-client`: the account-scoped [`CoreClient`], the
//! per-chat [`SessionHandle`], the foreign [`ClientListener`], and the static
//! helpers the platform needs before a client exists (sign-in, catalogs,
//! formatting).
//!
//! Threading: every method is safe from any thread and never blocks on the
//! network; `async` methods run on the client's own tokio runtime and can be
//! awaited from Swift concurrency / Kotlin coroutines directly.
//!
//! Rust consumers inside this crate (the layout engine) reach the transcript
//! through [`CoreClient::session_handle`] → [`zeron_client::SessionHandle`]
//! (`snapshot()` / `subscribe()`), never over FFI.

mod cloud;
pub(crate) mod companions;
mod providers;
pub use providers::UsageWindowInfo;
mod session;
mod voice;
pub use voice::*;
mod types;

use std::sync::Arc;

use zeron_client as zc;

pub use cloud::*;
pub use session::*;
pub use types::*;

/// Receives coalesced change events (at most one burst per display frame).
/// Called on a client thread: hop to the main thread and pull there.
#[uniffi::export(with_foreign)]
pub trait ClientListener: Send + Sync {
    fn on_event(&self, event: ClientEvent);
}

struct ListenerBridge(Arc<dyn ClientListener>);

impl zc::ClientListener for ListenerBridge {
    fn on_event(&self, event: zc::ClientEvent) {
        self.0.on_event(event.into());
    }
}

/// Upload progress: fraction of the file's bytes the host has committed.
#[uniffi::export(with_foreign)]
pub trait UploadProgress: Send + Sync {
    fn on_progress(&self, fraction: f64);
}

async fn on_runtime<T, F>(fut: F) -> CoreResult<T>
where
    F: std::future::Future<Output = Result<T, zc::ClientError>> + Send + 'static,
    T: Send + 'static,
{
    zc::runtime::run(fut).await.map_err(Into::into)
}

/// One signed-in account (or Demo mode). Create one per sign-in; call
/// `shutdown()` on sign-out.
#[derive(uniffi::Object)]
pub struct CoreClient {
    pub(crate) client: zc::Client,
}

#[allow(dead_code)] // consumed in Rust by the layout engine
impl CoreClient {
    /// The Rust client (crate-internal consumers).
    pub fn client(&self) -> &zc::Client {
        &self.client
    }

    /// The Rust session handle for `chat_id` — opening it if needed — for the
    /// layout engine: `handle.snapshot()` (an `Arc<SessionSnapshot>`) and
    /// `handle.subscribe()` (a `watch::Receiver`). `None` for an unknown chat.
    pub fn session_handle(&self, chat_id: &str) -> Option<zc::SessionHandle> {
        self.client.open_session(chat_id).ok()
    }
}

#[uniffi::export]
impl CoreClient {
    /// Build and start. Never blocks on the network: live mode hydrates from
    /// `data_dir` and connects in the background; Demo seeds its dataset.
    #[uniffi::constructor]
    pub fn new(
        config: CoreConfig,
        credentials: Credentials,
        listener: Arc<dyn ClientListener>,
    ) -> CoreResult<Arc<Self>> {
        let client = zc::Client::new(
            config.into(),
            credentials.into(),
            Arc::new(ListenerBridge(listener)),
        )?;
        Ok(Arc::new(Self { client }))
    }

    pub fn is_demo(&self) -> bool {
        self.client.is_demo()
    }

    /// This client is connected to a paired host rather than the edge
    /// (ADR 0038): the Devices list says so, and no account is behind it.
    pub fn is_direct(&self) -> bool {
        self.client.config().is_direct()
    }

    pub fn device_id(&self) -> String {
        self.client.device_id().to_owned()
    }

    pub fn user_id(&self) -> String {
        self.client.user_id().to_owned()
    }

    pub fn org_id(&self) -> String {
        self.client.org_id().to_owned()
    }

    /// Stop all background work (sign-out). Snapshots stay readable.
    pub fn shutdown(&self) {
        self.client.shutdown();
    }

    // ── workspace reads ────────────────────────────────────────────────────

    /// Current workspace revision (cheap; compare before pulling).
    pub fn workspace_revision(&self) -> u64 {
        self.client.workspace().revision
    }

    /// The whole derived workspace.
    pub fn workspace(&self) -> WorkspaceSnapshot {
        (&*self.client.workspace()).into()
    }

    /// Threads page: pinned, sections, recent.
    pub fn front_page(&self) -> FrontPage {
        (&self.client.workspace().front).into()
    }

    pub fn projects(&self) -> Vec<ProjectView> {
        self.client
            .workspace()
            .projects
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn project(&self, space_id: String) -> Option<ProjectView> {
        self.client.workspace().project(&space_id).map(Into::into)
    }

    /// Active sessions without a project.
    pub fn projectless_sessions(&self) -> Vec<SessionRow> {
        rows(&self.client.workspace().projectless)
    }

    pub fn pull_requests(&self) -> PullRequestGroups {
        (&self.client.workspace().pull_requests).into()
    }

    pub fn archived_sessions(&self) -> Vec<SessionRow> {
        rows(&self.client.workspace().archived)
    }

    pub fn devices(&self) -> Vec<DeviceView> {
        self.client
            .workspace()
            .devices
            .iter()
            .map(Into::into)
            .collect()
    }

    /// Devices that can run sessions (new-session / new-project pickers).
    pub fn execution_devices(&self) -> Vec<DeviceView> {
        self.client
            .workspace()
            .execution_devices()
            .iter()
            .map(Into::into)
            .collect()
    }

    /// Any chat row (archived and child chats included).
    pub fn session_row(&self, chat_id: String) -> Option<SessionRow> {
        self.client
            .workspace()
            .session(&chat_id)
            .map(|r| (&**r).into())
    }

    /// Side chats / subagent chats of `parent_id`, recency order.
    pub fn child_sessions(&self, parent_id: String) -> Vec<SessionRow> {
        rows(self.client.workspace().children(&parent_id))
    }

    pub fn session_config(&self, chat_id: String) -> Option<ChatConfig> {
        self.client
            .session_config(&chat_id)
            .as_ref()
            .map(Into::into)
    }

    pub fn search(&self, query: String, limit: u32) -> Vec<SearchHit> {
        self.client
            .search(&query, limit as usize)
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn connectivity(&self) -> Connectivity {
        self.client.connectivity().into()
    }

    // ── bots (registry rows) ───────────────────────────────────────────────

    /// The account's persistent bots, in the desktop sidebar's shared order
    /// (archived included: their conversation keeps working). Handle `bot_id`
    /// and `is_bot_conversation` on rows to group the sidebar.
    pub fn bots(&self) -> Vec<BotSummary> {
        self.client
            .workspace()
            .bots
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn bot(&self, bot_id: String) -> Option<BotSummary> {
        self.client.workspace().bot(&bot_id).map(Into::into)
    }

    /// Where a bot's device-local ledgers live: the device to ask, and the
    /// conversation to scope by. `None` for an unknown bot id.
    pub fn bot_ledger_scope(&self, bot_id: String) -> Option<BotLedgerScope> {
        self.client.workspace().bot(&bot_id).map(Into::into)
    }

    /// A bot's conversations, the main one first, then the others in the order
    /// they were made: what the Bot Dashboard lists (issue #425, #496). Read
    /// from the synced chat rows — no host call, no title parsing — so the
    /// list is there even when the bot's device is asleep. Archived
    /// conversations stay in it, flagged.
    pub fn bot_conversations(&self, bot_id: String) -> Vec<BotConversationSummary> {
        let ws = self.client.workspace();
        let main = ws.bot(&bot_id).and_then(|b| b.conversation_chat_id.clone());
        ws.bot_conversations(&bot_id)
            .iter()
            .map(|row| BotConversationSummary::of(row, main.as_deref()))
            .collect()
    }

    /// Make one more conversation of the bot (`NewBotChat`, issue #180) and
    /// return it. The chat runs the bot's identity on the device that hosts
    /// it, with its own transcript and turn order; the bot's main conversation
    /// is untouched. Its row reaches this device with the next registry frame,
    /// so `bot_conversations` may lag the answer by one sync.
    pub async fn new_bot_conversation(
        &self,
        device_id: String,
        bot_id: String,
        title: Option<String>,
    ) -> CoreResult<BotConversation> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .new_bot_conversation(&device_id, &bot_id, title.as_deref())
                .await
                .map(Into::into)
        })
        .await
    }

    // ── bot ledgers (device-local host state) ──────────────────────────────
    //
    // These rows are not synced: they live on the engine that runs the bot, so
    // each call names the `device_id` to ask (a bot's own `device_id`). Pull
    // them when a bot conversation opens, on `on_foreground`, after a mutation
    // below, and when `workspace_revision` changes — there is no stream.
    //
    // Failures keep the three cases apart: `HostUnavailable` (the device is
    // asleep or unreachable — show the cached rows and retry on the next
    // foreground), `Unsupported` (that engine predates the call) and
    // `InvalidArgument` (the host read the call and refused it).

    /// Make (or find) the bot's one persistent conversation on its device.
    pub async fn open_bot_conversation(
        &self,
        device_id: String,
        bot_id: String,
    ) -> CoreResult<BotConversation> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .open_bot_conversation(&device_id, &bot_id)
                .await
                .map(Into::into)
        })
        .await
    }

    /// The threads a bot started, newest first. Scope by `bot_id`, or by the
    /// `chat_id` whose threads they are.
    pub async fn list_bot_threads(
        &self,
        device_id: String,
        bot_id: Option<String>,
        chat_id: Option<String>,
    ) -> CoreResult<Vec<BotThreadSummary>> {
        let client = self.client.clone();
        on_runtime(async move {
            let rows = client
                .list_bot_threads(&device_id, bot_id.as_deref(), chat_id.as_deref())
                .await?;
            Ok(rows.iter().map(Into::into).collect())
        })
        .await
    }

    /// A bot's units of work, newest first. `open = Some(true)` keeps only what
    /// is still owed.
    pub async fn list_tasks(
        &self,
        device_id: String,
        bot_id: Option<String>,
        chat_id: Option<String>,
        open: Option<bool>,
    ) -> CoreResult<Vec<TaskSummary>> {
        let client = self.client.clone();
        on_runtime(async move {
            let rows = client
                .list_tasks(&device_id, bot_id.as_deref(), chat_id.as_deref(), open)
                .await?;
            Ok(rows.iter().map(Into::into).collect())
        })
        .await
    }

    /// A bot's standing wirings.
    pub async fn list_automations(
        &self,
        device_id: String,
        bot_id: Option<String>,
        chat_id: Option<String>,
    ) -> CoreResult<Vec<AutomationSummary>> {
        let client = self.client.clone();
        on_runtime(async move {
            let rows = client
                .list_automations(&device_id, bot_id.as_deref(), chat_id.as_deref())
                .await?;
            Ok(rows.iter().map(Into::into).collect())
        })
        .await
    }

    /// Pause (or resume) an automation; the row as it now is comes back.
    pub async fn set_automation_paused(
        &self,
        device_id: String,
        automation_id: String,
        paused: bool,
    ) -> CoreResult<AutomationSummary> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .set_automation_paused(&device_id, &automation_id, paused)
                .await
                .map(|row| (&row).into())
        })
        .await
    }

    /// Delete an automation (its runs stay in the ledger). Returns its id.
    pub async fn delete_automation(
        &self,
        device_id: String,
        automation_id: String,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move {
            client.delete_automation(&device_id, &automation_id).await
        })
        .await
    }

    /// What an automation actually did, newest first (`limit` = how many).
    pub async fn list_automation_runs(
        &self,
        device_id: String,
        automation_id: String,
        limit: Option<u32>,
    ) -> CoreResult<Vec<AutomationRunSummary>> {
        let client = self.client.clone();
        on_runtime(async move {
            let rows = client
                .list_automation_runs(&device_id, &automation_id, limit)
                .await?;
            Ok(rows.iter().map(Into::into).collect())
        })
        .await
    }

    /// The durable waits a conversation holds (questions it asked other bots).
    pub async fn list_reply_expectations(
        &self,
        device_id: String,
        chat_id: Option<String>,
        include_closed: Option<bool>,
        limit: Option<u32>,
    ) -> CoreResult<Vec<ReplyExpectationSummary>> {
        let client = self.client.clone();
        on_runtime(async move {
            let rows = client
                .list_reply_expectations(
                    &device_id,
                    chat_id.as_deref(),
                    include_closed,
                    limit,
                )
                .await?;
            Ok(rows.iter().map(Into::into).collect())
        })
        .await
    }

    /// Every workflow run, newest first (`active = Some(true)` keeps the ones
    /// still walking).
    pub async fn list_workflow_runs(
        &self,
        device_id: String,
        chat_id: Option<String>,
        active: Option<bool>,
    ) -> CoreResult<Vec<WorkflowRunSummary>> {
        let client = self.client.clone();
        on_runtime(async move {
            let rows = client
                .list_workflow_runs(&device_id, chat_id.as_deref(), active)
                .await?;
            Ok(rows.iter().map(Into::into).collect())
        })
        .await
    }

    /// Hand a message's `@handle`s to bots: one `[mention …]` turn per bot the
    /// host resolves. Handles that reach nobody come back in `unresolved` (with
    /// the host's own words) and create nothing.
    pub async fn mention_bots(
        &self,
        device_id: String,
        chat_id: String,
        text: String,
        title: Option<String>,
    ) -> CoreResult<MentionBotsResult> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .mention_bots(&device_id, &chat_id, &text, title.as_deref())
                .await
                .map(Into::into)
        })
        .await
    }

    // ── room participation / bot profile (issue #917, Unit 8) ───────────────

    /// Invite `bot_id` into the room `chat_id` (the mobile participant sheet).
    pub async fn invite_participant(&self, chat_id: String, bot_id: String) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.invite_participant(&chat_id, &bot_id).await }).await
    }

    /// A bot leaves the room `chat_id`.
    pub async fn leave_room(&self, chat_id: String, bot_id: String) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.leave_room(&chat_id, &bot_id).await }).await
    }

    /// The person removes a bot from the room `chat_id`.
    pub async fn kick_participant(&self, chat_id: String, bot_id: String) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.kick_participant(&chat_id, &bot_id).await }).await
    }

    /// Write (or clear) a bot's short profile description.
    pub async fn set_bot_description(
        &self,
        bot_id: String,
        description: Option<String>,
    ) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .set_bot_description(&bot_id, description.as_deref())
                .await
        })
        .await
    }

    /// Start a room on `device_id` (optionally inviting a bot at once): the
    /// "Start a room" CTA on a mobile bot profile. Returns the new chat id.
    pub async fn create_room(
        &self,
        device_id: String,
        title: Option<String>,
        invite_bot_id: Option<String>,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .create_room(&device_id, title.as_deref(), invite_bot_id.as_deref())
                .await
        })
        .await
    }

    // ── workspace writes ───────────────────────────────────────────────────

    /// Mint a chat row (born on chat2). Returns the new chat id.
    pub fn create_session(&self, new_session: NewSession) -> CoreResult<String> {
        Ok(self.client.create_session(new_session.try_into()?)?)
    }

    pub fn archive_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.archive_session(&chat_id)?)
    }

    pub fn unarchive_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.unarchive_session(&chat_id)?)
    }

    /// Put a chat to sleep until `until_ms` (the Activity view's Asleep),
    /// or wake it now (`None`). Synced: every device shows it asleep.
    pub fn sleep_session(&self, chat_id: String, until_ms: Option<i64>) -> CoreResult<()> {
        Ok(self.client.sleep_session(&chat_id, until_ms)?)
    }

    /// Stop waiting on the background processes a chat's agent said it
    /// waits on (asked of its host). `false` when it no longer was.
    pub async fn stop_waiting(&self, chat_id: String) -> CoreResult<bool> {
        let client = self.client.clone();
        on_runtime(async move { client.stop_waiting(&chat_id).await }).await
    }

    pub fn rename_session(&self, chat_id: String, title: String) -> CoreResult<()> {
        Ok(self.client.rename_session(&chat_id, &title)?)
    }

    pub fn mark_seen(&self, chat_id: String) {
        self.client.mark_seen(&chat_id);
    }

    pub fn set_session_config(&self, chat_id: String, config: ChatConfig) -> CoreResult<()> {
        let mut config: zc::ChatConfig = config.try_into()?;
        // The phone does not pick a mode yet: keep the chat's own.
        if let Some(current) = self.client.session_config(&chat_id) {
            config.access = current.access;
            config.plan = current.plan;
        }
        Ok(self.client.set_session_config(&chat_id, &config)?)
    }

    pub fn delete_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.delete_session(&chat_id)?)
    }

    pub fn pin_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.pin_session(&chat_id)?)
    }

    /// Pin between neighbours (`None` at either end).
    pub fn pin_session_at(
        &self,
        chat_id: String,
        after: Option<String>,
        before: Option<String>,
    ) -> CoreResult<()> {
        Ok(self.client.pin_session_at(&chat_id, after, before)?)
    }

    pub fn unpin_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.unpin_session(&chat_id)?)
    }

    /// Reorder a pin between neighbours (`None` at either end).
    pub fn move_pin(
        &self,
        chat_id: String,
        after: Option<String>,
        before: Option<String>,
    ) -> CoreResult<()> {
        Ok(self.client.move_pin(&chat_id, after, before)?)
    }

    /// Returns the new section id.
    pub fn create_section(&self, name: String) -> CoreResult<String> {
        Ok(self.client.create_section(&name)?)
    }

    pub fn rename_section(&self, section_id: String, name: String) -> CoreResult<()> {
        Ok(self.client.rename_section(&section_id, &name)?)
    }

    pub fn delete_section(&self, section_id: String) -> CoreResult<()> {
        Ok(self.client.delete_section(&section_id)?)
    }

    pub fn set_section_collapsed(&self, section_id: String, collapsed: bool) -> CoreResult<()> {
        Ok(self.client.set_section_collapsed(&section_id, collapsed)?)
    }

    /// Move a session into a section (`None` = back to recent).
    pub fn assign_section(&self, chat_id: String, section_id: Option<String>) -> CoreResult<()> {
        Ok(self.client.assign_section(&chat_id, section_id)?)
    }

    /// Move a session into a section between its members (`None` at either
    /// end), as a drop into the section does.
    pub fn place_session(
        &self,
        chat_id: String,
        section_id: Option<String>,
        after: Option<String>,
        before: Option<String>,
    ) -> CoreResult<()> {
        Ok(self
            .client
            .place_session(&chat_id, section_id, after, before)?)
    }

    /// Create (or find) the project for `path` on `device_id`. Returns its id.
    pub async fn create_project(
        &self,
        device_id: String,
        path: String,
        git_detected: bool,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move { client.create_project(&device_id, &path, git_detected).await })
            .await
    }

    pub fn rename_project(&self, space_id: String, name: Option<String>) -> CoreResult<()> {
        Ok(self.client.rename_project(&space_id, name.as_deref())?)
    }

    pub fn delete_project(&self, space_id: String) -> CoreResult<()> {
        Ok(self.client.delete_project(&space_id)?)
    }

    /// Mid-session ref switch (worktree retarget or `git checkout`).
    pub async fn switch_session_ref(&self, chat_id: String, reference: RepoRef) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.switch_session_ref(&chat_id, reference.into()).await }).await
    }

    // ── sessions ───────────────────────────────────────────────────────────

    /// Open (or return the open) session — instant from the local snapshot.
    pub fn open_session(&self, chat_id: String) -> CoreResult<Arc<SessionHandle>> {
        Ok(SessionHandle::new(self.client.open_session(&chat_id)?))
    }

    /// An already-open session.
    pub fn session(&self, chat_id: String) -> Option<Arc<SessionHandle>> {
        self.client.session(&chat_id).map(SessionHandle::new)
    }

    /// The view closed; the session stays warm until evicted.
    pub fn close_session(&self, chat_id: String) {
        self.client.close_session(&chat_id);
    }

    /// Warm the most relevant sessions (capped).
    pub fn preload_sessions(&self) {
        self.client.preload_sessions();
    }

    // ── host RPC ───────────────────────────────────────────────────────────

    /// Harness catalog of an execution device (static fallback when it's
    /// unreachable).
    pub async fn list_harnesses(&self, device_id: String) -> Vec<HarnessInfo> {
        let client = self.client.clone();
        on_runtime(async move { Ok(client.list_harnesses(&device_id).await) })
            .await
            .unwrap_or_else(|_| zc::catalog::fallback_harnesses())
            .into_iter()
            .map(Into::into)
            .collect()
    }

    /// Model catalog for `harness` on `device_id` (normalized; static fallback).
    pub async fn list_models(&self, device_id: String, harness: String) -> Vec<ModelInfo> {
        let client = self.client.clone();
        let fallback = harness.clone();
        on_runtime(async move { Ok(client.list_models(&device_id, &harness).await) })
            .await
            .unwrap_or_else(|_| zc::catalog::fallback_models(&fallback))
            .into_iter()
            .map(Into::into)
            .collect()
    }

    /// Cloud's model catalog for `harness`: the edge's list, else the last
    /// one read, else the static list.
    pub async fn cloud_models(&self, harness: String) -> Vec<ModelInfo> {
        let client = self.client.clone();
        let fallback = harness.clone();
        on_runtime(async move { Ok(client.cloud_models(&harness).await) })
            .await
            .unwrap_or_else(|_| zc::catalog::fallback_models(&fallback))
            .into_iter()
            .map(Into::into)
            .collect()
    }

    /// Ask for session notifications on this device (APNs token as hex,
    /// "production" | "sandbox", and which kinds).
    pub async fn register_push_target(
        &self,
        token: String,
        environment: String,
        prefs: PushPrefs,
    ) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .register_push_target(
                    &token,
                    &environment,
                    zc::PushPrefs { done: prefs.done, input: prefs.input, failed: prefs.failed },
                )
                .await
        })
        .await
    }

    /// Stop session notifications to this device.
    pub async fn unregister_push_target(&self) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.unregister_push_target().await }).await
    }

    pub async fn list_refs(
        &self,
        device_id: String,
        repo_path: String,
    ) -> CoreResult<Vec<RepoRef>> {
        let client = self.client.clone();
        let refs =
            on_runtime(async move { client.list_refs(&device_id, &repo_path).await }).await?;
        Ok(refs.into_iter().map(Into::into).collect())
    }

    /// Files matching `query` in the chat's (or project's) workspace, for
    /// composer `@` mentions.
    pub async fn search_files(
        &self,
        device_id: String,
        chat_id: Option<String>,
        space_id: Option<String>,
        query: String,
    ) -> CoreResult<Vec<FileMatch>> {
        let client = self.client.clone();
        let files = on_runtime(async move { client.search_files(&device_id, chat_id, space_id, &query).await }).await?;
        Ok(files
            .into_iter()
            .map(|f| FileMatch {
                path: f.path,
                is_dir: f.is_dir,
            })
            .collect())
    }

    /// Browse folders on a device (`None` = its home folder).
    pub async fn list_folders(
        &self,
        device_id: String,
        path: Option<String>,
    ) -> CoreResult<FolderListing> {
        let client = self.client.clone();
        Ok(
            on_runtime(async move { client.list_folders(&device_id, path).await })
                .await?
                .into(),
        )
    }

    /// `git checkout <ref>` in `repo_path` on the device.
    pub async fn switch_ref(
        &self,
        device_id: String,
        repo_path: String,
        ref_name: String,
    ) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.switch_ref(&device_id, &repo_path, &ref_name).await }).await
    }

    /// Create a worktree off `base`; returns its path.
    pub async fn create_worktree(
        &self,
        device_id: String,
        space_id: String,
        repo_path: String,
        base: String,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .create_worktree(&device_id, &space_id, &repo_path, &base)
                .await
        })
        .await
    }

    /// Chunked upload of one file; returns its durable path on the host.
    pub async fn upload_attachment(
        &self,
        device_id: String,
        name: String,
        data: Vec<u8>,
        progress: Option<Arc<dyn UploadProgress>>,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        let progress: Option<zc::rpc::ProgressFn> = progress
            .map(|p| Arc::new(move |fraction: f64| p.on_progress(fraction)) as zc::rpc::ProgressFn);
        on_runtime(async move {
            client
                .upload_attachment(&device_id, &name, data, progress)
                .await
        })
        .await
    }

    /// Attachment bytes (LRU-cached): host paths and own `pending://` refs.
    pub async fn read_attachment(&self, device_id: String, path: String) -> CoreResult<Vec<u8>> {
        let client = self.client.clone();
        let bytes =
            on_runtime(async move { client.read_attachment(&device_id, &path).await }).await?;
        Ok(bytes.as_ref().clone())
    }

    // ── lifecycle ──────────────────────────────────────────────────────────

    /// OS network path: `false` only for a definitive "unsatisfied".
    pub fn set_network_online(&self, online: bool) {
        self.client.set_network_online(online);
    }

    /// The OS network path changed (another interface or route): direct
    /// connections re-pair now; terminals ride the relay meanwhile.
    pub fn network_path_changed(&self) {
        self.client.network_path_changed();
    }

    /// Start pairing with the computer hosting `chat_id` (a terminal is
    /// about to open there), so it starts on the direct link.
    pub fn warm_direct(&self, chat_id: String) {
        self.client.warm_direct(&chat_id);
    }

    /// App returned to the foreground: resume, redial/probe rooms.
    pub fn on_foreground(&self) {
        self.client.on_foreground();
    }

    /// App is backgrounding: persist now; pause time-driven work.
    pub fn on_background(&self) {
        self.client.on_background();
    }

    /// Still backgrounded after any delivery's had its time, where the OS doesn't
    /// suspend the process: every socket closes until `on_foreground`.
    pub fn on_background_idle(&self) {
        self.client.on_background_idle();
    }
}

// ── static helpers ─────────────────────────────────────────────────────────

/// Production edge base URL.
#[uniffi::export]
pub fn auth_production_edge_url() -> String {
    zc::auth::PRODUCTION_EDGE_URL.to_owned()
}

/// The pairing string a host prints (`crosspond-sync://host:port?token=…&pin=…`)
/// taken apart, or an `InvalidArgument` naming what is wrong with it.
#[uniffi::export]
pub fn parse_pairing(pairing: String) -> CoreResult<PairedHost> {
    zc::PairedHost::parse(&pairing)
        .map(Into::into)
        .map_err(Into::into)
}

/// Dial the host `host` names and prove the pairing before a device keeps it:
/// the certificate matches the pin, and the host takes this token. `Auth`
/// when either half of the pairing is wrong, `Network` when nothing answers.
#[uniffi::export]
pub async fn probe_paired_host(host: PairedHost) -> CoreResult<()> {
    zc::PairedHost::from(host).probe().await.map_err(Into::into)
}

/// A host on the tailnet that answered as Crosspond, unpaired (issue #436).
/// `fingerprint` is the pin its `/healthz` published: with it a device can ask
/// to pair over a pinned connection instead of copying a string. `None` from
/// an older host, which still pairs by string.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DiscoveredHost {
    /// The host's machine name (what its own screen and its device row say).
    pub name: String,
    /// The address to dial: MagicDNS when the tailnet has it, else its IP.
    pub host: String,
    pub port: u16,
    /// `macOS` / `linux` / `windows` / …, when the daemon said.
    pub platform: Option<String>,
    /// `https://host:port`.
    pub url: String,
    pub fingerprint: Option<String>,
}

impl From<zc::DiscoveredHost> for DiscoveredHost {
    fn from(h: zc::DiscoveredHost) -> Self {
        Self {
            name: h.name,
            host: h.host,
            port: h.port,
            platform: h.platform,
            url: h.url,
            fingerprint: h.fingerprint,
        }
    }
}

/// Sweep this device's tailnet for hosts that are not paired yet (issue #436
/// §2). Listing only: pairing is still one decision at the host. Neither phone
/// ships a Tailscale CLI, so this is empty on a real device — an empty sweep
/// is the answer, not an error, and an address typed or pasted is the way in
/// there. (A desktop build that does read the daemon uses one code path.)
#[uniffi::export]
pub async fn discover_hosts_core() -> CoreResult<Vec<DiscoveredHost>> {
    let hosts = zc::runtime::run(async { Ok(zeron_client::discovery::discover_hosts().await) })
        .await
        .map_err(|error| CoreError::Internal { message: error.to_string() })?;
    Ok(hosts.into_iter().map(Into::into).collect())
}

/// What the Crosspond host at `host:port` says it is, read unauthenticated
/// from its `/healthz` (issue #436 §2): the machine name it shows on its own
/// screen, the port it serves, and the pin its pairing strings carry. `None`
/// when nothing Crosspond answers there (or an older host with no identity).
///
/// The read trusts any certificate — there is no pin to check yet, that is
/// what it is for — so what it returns is a *claim* until a pairing ask or a
/// pasted string is checked against the pin it names.
#[uniffi::export]
pub async fn identify_direct_host(host: String, port: u16) -> CoreResult<Option<DiscoveredHost>> {
    let identity = zeron_client::discovery::identify_host(&host, port)
        .await
        .map_err(CoreError::from)?;
    Ok(identity.map(|identity| DiscoveredHost {
        name: identity.name,
        host: host.clone(),
        port: if identity.port == 0 { port } else { identity.port },
        platform: None,
        url: format!("https://{host}:{port}"),
        fingerprint: Some(identity.fingerprint.to_ascii_lowercase())
            .filter(|pin| pin.len() == 64),
    }))
}

/// What a host answered to a pairing ask (issue #436 §3).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PairOutcome {
    /// A person at the host approved this device; `pairing` is what to keep
    /// (the host's address, its pin, and the bearer it minted).
    Approved { device_id: String, pairing: PairedHost },
    /// A person at the host refused, or the host is not taking askers.
    Refused,
    /// Nobody answered in time. Nothing was minted; ask again.
    TimedOut,
}

/// Ask the host at `host:port` to pair this device, polling until a person at
/// the host answers (issue #436 §3, ADR 0077). `fingerprint` is the host's
/// pin — from a discovery row, or a pairing string. `name` is what the person
/// at the host sees in Settings → Devices (`Wing's iPhone`).
#[uniffi::export]
pub async fn request_pairing(
    host: String,
    port: u16,
    fingerprint: String,
    name: String,
    platform: Option<String>,
    host_name: Option<String>,
) -> CoreResult<PairOutcome> {
    let asked = zc::request_pairing(&host, port, &fingerprint, &name, platform.as_deref())
        .await
        .map_err(CoreError::from)?;
    Ok(match &asked {
        zc::PairAsk::Approved { device_id, .. } => {
            let pairing = asked.paired(&host, port, &fingerprint, host_name.as_deref());
            match pairing {
                Some(pairing) => PairOutcome::Approved {
                    device_id: device_id.clone(),
                    pairing: pairing.into(),
                },
                None => PairOutcome::TimedOut,
            }
        }
        zc::PairAsk::Refused => PairOutcome::Refused,
        zc::PairAsk::TimedOut => PairOutcome::TimedOut,
    })
}

/// A JWT's `exp` claim (epoch seconds).
#[uniffi::export]
pub fn jwt_expiry(jwt: String) -> Option<i64> {
    zc::auth::jwt_expiry(&jwt)
}

/// Static harness catalog (the device-unreachable fallback).
#[uniffi::export]
pub fn fallback_harnesses() -> Vec<HarnessInfo> {
    zc::catalog::fallback_harnesses()
        .into_iter()
        .map(Into::into)
        .collect()
}

/// Curated models for a harness (first = default).
#[uniffi::export]
pub fn fallback_models(harness: String) -> Vec<ModelInfo> {
    zc::catalog::fallback_models(&harness)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn harness_label(harness: String) -> String {
    zc::catalog::harness_label(&harness)
}

#[uniffi::export]
pub fn model_label(harness: String, model: String) -> String {
    zc::catalog::model_label(&harness, &model)
}

#[uniffi::export]
pub fn reasoning_label(level: String) -> String {
    zc::catalog::reasoning_label(&level)
}

/// `now` / `34m` / `4h` / `2d`.
#[uniffi::export]
pub fn relative_time_label(at_ms: i64, now_ms: i64) -> String {
    zc::relative_time_label(at_ms, now_ms)
}

/// Stable palette slot for a project path (`"home"` without a project).
#[uniffi::export]
pub fn project_color_index(space_path: String) -> u32 {
    zc::project_color_index(&space_path)
}

/// Size of the project palette `project_color_index` indexes.
#[uniffi::export]
pub fn project_color_count() -> u32 {
    zc::workspace::PROJECT_COLOR_COUNT
}

/// Split a user prompt into visible text + attachment refs.
#[uniffi::export]
pub fn parse_user_message(content: String) -> ParsedUserMessage {
    zc::attachments::parse_user_message(&content).into()
}

/// Largest attachment the composer may pick (bytes).
#[uniffi::export]
pub fn max_attachment_bytes() -> u64 {
    zc::attachments::MAX_ATTACHMENT_BYTES as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The phone's executor is the platform's, not ours: UniFFI polls the
    /// exported future on a Swift concurrency task / Kotlin coroutine, on a
    /// thread that never entered a Tokio runtime. This test is that thread —
    /// the host serves on its own runtime in its own thread, and the probe is
    /// polled here with no reactor of any kind. Issue #215 was exactly this
    /// situation on a device ("there is no reactor running, must be called
    /// from the context of a Tokio 1.x runtime"), so it is covered here.
    #[test]
    fn a_pairing_probe_polled_outside_any_runtime_reaches_the_host() {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let host = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let dir = tempfile::tempdir().unwrap();
                let identity =
                    zeron_sync::direct::DirectIdentity::load_or_create(dir.path()).unwrap();
                let bind = "127.0.0.1:0".parse().unwrap();
                let server = zeron_sync::direct::DirectServer::start(bind, identity)
                    .await
                    .unwrap();
                ready_tx
                    .send(server.pairing("127.0.0.1").to_string())
                    .unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while done_rx.try_recv().is_err() && std::time::Instant::now() < deadline {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                server.shutdown().await;
            });
        });
        let pairing = ready_rx.recv().unwrap();
        let paired = parse_pairing(pairing).unwrap();
        futures::executor::block_on(probe_paired_host(paired)).unwrap();
        done_tx.send(()).unwrap();
        host.join().unwrap();
    }
}
