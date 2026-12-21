//! The demo workspace: devices, projects, chats (pinned, sectioned,
//! projectless, child, archived), live statuses, and PRs in every state.

use chrono::Utc;
use zeron_doc::RegistryDoc;
use zeron_proto::{
    Bot, BotBinding, BotChatKind, ChangeRequestState, ChangeRequestSummary, Chat, ChatConfig,
    CheckoutChangeRequestStatus, ChildKind, ConversationSourceContext, Device, HarnessId,
    ParticipantStatus, ReasoningLevel, RoomParticipant, SandboxLevel, Session, SessionStatus,
    SessionWaiting, SidebarPinChange, SidebarSectionChange, Space, WaitingKind, WaitingOn,
};

use crate::client::ms;
use crate::config::DemoFixture;
use crate::rpc::capability;

pub(crate) const MAC: &str = "dev-mac";
pub(crate) const VPS: &str = "dev-vps";
pub(crate) const STUDIO: &str = "dev-studio";

pub(crate) struct DemoChat {
    pub id: &'static str,
    pub space: Option<&'static str>,
    pub device: &'static str,
    pub title: &'static str,
    pub preview: &'static str,
    pub harness: HarnessId,
    pub model: &'static str,
    pub reasoning: ReasoningLevel,
    pub branch: Option<&'static str>,
    pub pr: Option<(u64, ChangeRequestState, &'static str)>,
    pub status: Option<SessionStatus>,
    pub last_ago_ms: i64,
    pub created_ago_ms: i64,
    pub seen: bool,
    pub archived: bool,
    pub parent: Option<&'static str>,
    /// Its agent's turn ended into a wait on a background process (the
    /// command): it reads as Waiting.
    pub waiting_on: Option<&'static str>,
    /// Put to sleep (the Activity view): until this far from now (ms; past,
    /// it has woken), put to sleep this long ago.
    pub sleep: Option<(i64, i64)>,
    /// A child its parent's agent delegated to ([`ChildKind::Subagent`]).
    pub delegated: bool,
    /// The bot that owns it, and which of its chats it is: `None` kind for
    /// the bot's one main conversation, `Chat` for an additional chat the
    /// person talks to it in, `Thread` for work it started (ADR 0045).
    pub bot: Option<(&'static str, Option<BotChatKind>)>,
}

/// What a parent waits on: its delegated children still at work (working,
/// or asking the person).
fn waiting_on_children(parent: &str, all: &[DemoChat], now: i64) -> Option<SessionWaiting> {
    let open: Vec<&DemoChat> = all
        .iter()
        .filter(|c| c.delegated && c.parent == Some(parent))
        .filter(|c| {
            matches!(
                c.status,
                Some(SessionStatus::Working | SessionStatus::AwaitingInput)
            )
        })
        .collect();
    let since = open.iter().map(|c| now - c.created_ago_ms).min()?;
    Some(SessionWaiting {
        since: ms(since),
        on: open
            .iter()
            .map(|c| WaitingOn {
                id: format!("task-{}", c.id),
                kind: WaitingKind::SubagentChat,
                label: c.title.into(),
                child_chat_id: Some(c.id.into()),
                device_id: Some(c.device.into()),
                harness: Some(c.harness),
                started_at: Some(ms(now - c.created_ago_ms)),
            })
            .collect(),
    })
}

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

pub(crate) fn chats() -> Vec<DemoChat> {
    use ChangeRequestState::*;
    use HarnessId::*;
    use ReasoningLevel::*;
    let chat = |id, space, device, title, preview| DemoChat {
        id,
        space,
        device,
        title,
        preview,
        harness: ClaudeCode,
        model: "claude-fable-5",
        reasoning: XHigh,
        branch: None,
        pr: None,
        status: None,
        last_ago_ms: HOUR,
        created_ago_ms: DAY,
        seen: true,
        archived: false,
        parent: None,
        waiting_on: None,
        sleep: None,
        delegated: false,
        bot: None,
    };
    vec![
        DemoChat {
            branch: Some("veil-fade"),
            pr: Some((90, Open, "Stream pull request status on every client")),
            status: Some(SessionStatus::Working),
            last_ago_ms: 40_000,
            created_ago_ms: HOUR,
            ..chat(
                "chat-veil",
                Some("space-zeron"),
                MAC,
                "Streaming veil on transcript rows",
                "Opening the PR now. Running the checks first:",
            )
        },
        DemoChat {
            branch: Some("catalog-sync"),
            pr: Some((84, Merged, "Synchronize model catalogs")),
            status: Some(SessionStatus::AwaitingInput),
            last_ago_ms: 2 * MIN,
            created_ago_ms: 2 * HOUR,
            seen: false,
            model: "claude-opus-5",
            ..chat(
                "chat-picker",
                Some("space-zeron"),
                MAC,
                "Model picker catalog sync",
                "Before I wire the RPC, two decisions:",
            )
        },
        DemoChat {
            harness: Codex,
            model: "gpt-5.6-terra",
            reasoning: High,
            branch: Some("fix/tool-colors"),
            pr: Some((77, Closed, "Refine tool group colors")),
            last_ago_ms: 15 * MIN,
            seen: false,
            ..chat(
                "chat-tabs",
                Some("space-zeron"),
                MAC,
                "Tool group header colors",
                "Done — failed children stay quiet.",
            )
        },
        DemoChat {
            status: Some(SessionStatus::Errored),
            last_ago_ms: 33 * MIN,
            seen: false,
            ..chat(
                "chat-errored",
                Some("space-edge"),
                VPS,
                "Durable Object hibernation flush",
                "Harness exited with status 1: rate limited",
            )
        },
        DemoChat {
            last_ago_ms: DAY,
            created_ago_ms: 2 * DAY,
            ..chat(
                "chat-deploy",
                Some("space-edge"),
                VPS,
                "Wrangler deploy hygiene",
                "Hibernation-safe flush timer",
            )
        },
        DemoChat {
            branch: Some("scroll-pinning"),
            pr: Some((
                102,
                Open,
                "Clamp transcript offset on every geometry change",
            )),
            last_ago_ms: 80 * MIN,
            seen: false,
            sleep: Some((-30 * MIN, DAY)),
            harness: Codex,
            model: "gpt-6-astra",
            reasoning: Ultra,
            ..chat(
                "chat-ios-scroll",
                Some("space-mobile"),
                MAC,
                "Transcript scroll pinning",
                "Clamp the invariant on every geometry change",
            )
        },
        DemoChat {
            last_ago_ms: 5 * HOUR,
            status: Some(SessionStatus::Idle),
            waiting_on: Some("xcodebuild test -scheme Crosspond"),
            ..chat(
                "chat-ios-keyboard",
                Some("space-mobile"),
                MAC,
                "Keyboard avoidance for composer",
                "Tracking keyboardLayoutGuide fixes it",
            )
        },
        DemoChat {
            last_ago_ms: 2 * HOUR,
            model: "claude-sonnet-5",
            reasoning: Medium,
            ..chat(
                "chat-home",
                None,
                MAC,
                "Clean up ~/Downloads",
                "Found 412 items older than 90 days.",
            )
        },
        DemoChat {
            last_ago_ms: 2 * MIN,
            ..chat(
                "chat-visuals",
                None,
                MAC,
                "Agent visuals",
                "A dashboard, a canvas, a scene and a shader.",
            )
        },
        DemoChat {
            last_ago_ms: 10 * MIN,
            ..chat(
                "chat-cjk",
                Some("space-zeron-vps"),
                VPS,
                "多言語テキストのレイアウト 🌏",
                "日本語の長い段落です。",
            )
        },
        DemoChat {
            last_ago_ms: 5 * DAY,
            created_ago_ms: 6 * DAY,
            sleep: Some((3 * HOUR, 2 * HOUR)),
            // Started without picking a model: it runs the default.
            model: "",
            ..chat(
                "chat-blog",
                Some("space-blog"),
                STUDIO,
                "Draft the launch post",
                "## Outline",
            )
        },
        // Background delegation: a parent that handed work to four
        // subagents and waits on the three still open: one on another device
        // asking to run a command, one asking a question.
        DemoChat {
            last_ago_ms: 3 * MIN,
            created_ago_ms: 20 * MIN,
            status: Some(SessionStatus::Idle),
            ..chat(
                "chat-release",
                Some("space-zeron"),
                MAC,
                "Release check",
                "Four subagents are on it; I'll summarise when they report back.",
            )
        },
        DemoChat {
            parent: Some("chat-release"),
            delegated: true,
            harness: Codex,
            model: "gpt-5.6-terra",
            reasoning: High,
            status: Some(SessionStatus::AwaitingInput),
            last_ago_ms: MIN,
            created_ago_ms: 4 * MIN,
            ..chat(
                "chat-release-audit",
                Some("space-zeron-vps"),
                VPS,
                "Audit the parser",
                "Codex wants to run a fuzz target.",
            )
        },
        DemoChat {
            parent: Some("chat-release"),
            delegated: true,
            model: "claude-haiku-5-5",
            reasoning: Medium,
            status: Some(SessionStatus::Working),
            last_ago_ms: 20_000,
            created_ago_ms: 4 * MIN - 1_000,
            ..chat(
                "chat-release-notes",
                Some("space-zeron"),
                MAC,
                "Draft the release notes",
                "Reading the commits since 0.3.19.",
            )
        },
        DemoChat {
            parent: Some("chat-release"),
            delegated: true,
            model: "claude-haiku-5-5",
            reasoning: Medium,
            status: Some(SessionStatus::AwaitingInput),
            last_ago_ms: 40_000,
            created_ago_ms: 4 * MIN - 1_500,
            ..chat(
                "chat-release-branch",
                Some("space-zeron"),
                MAC,
                "Cut the release branch",
                "Which branch should 0.3.21 be cut from?",
            )
        },
        DemoChat {
            parent: Some("chat-release"),
            delegated: true,
            model: "claude-haiku-5-5",
            reasoning: Medium,
            last_ago_ms: 2 * MIN,
            created_ago_ms: 4 * MIN - 2_000,
            ..chat(
                "chat-release-bench",
                Some("space-zeron"),
                MAC,
                "Time the benchmark",
                "bench.py: 0.90s for 60 runs.",
            )
        },
        DemoChat {
            parent: Some("chat-veil"),
            last_ago_ms: 30 * MIN,
            ..chat(
                "chat-side",
                Some("space-zeron"),
                MAC,
                "Side chat: veil timing",
                "α = 0.2 over inter-append gaps",
            )
        },
        DemoChat {
            parent: Some("chat-veil"),
            harness: Codex,
            model: "gpt-5.6-terra",
            reasoning: High,
            last_ago_ms: 6 * MIN,
            ..chat(
                "chat-side-easing",
                Some("space-zeron"),
                MAC,
                "Spring vs. power curve for the veil",
                "Keep the curve; use the spring only for the follow scroll.",
            )
        },
        DemoChat {
            archived: true,
            last_ago_ms: 3 * DAY,
            created_ago_ms: 4 * DAY,
            ..chat(
                "chat-oklch",
                Some("space-zeron"),
                MAC,
                "OKLCH conversion drift",
                "Gamma encode matches now.",
            )
        },
        DemoChat {
            archived: true,
            harness: Codex,
            model: "gpt-5.5",
            reasoning: High,
            last_ago_ms: 6 * DAY,
            created_ago_ms: 7 * DAY,
            ..chat(
                "chat-presence",
                Some("space-edge"),
                VPS,
                "Presence beat coalescing",
                "Batched to one beat per 25s.",
            )
        },
        // ── The bots' own chats (issue #227) ─────────────────────────────
        // A bot's main conversation is the bot's row; the chats after each
        // one hang under it. None of these is in the person's Chats lists.
        DemoChat {
            bot: Some(("bot-hermes", None)),
            last_ago_ms: 12 * MIN,
            created_ago_ms: 12 * DAY,
            ..chat("chat-hermes", None, MAC, "Hermes", "Both builds are green.")
        },
        DemoChat {
            bot: Some(("bot-atlas", None)),
            status: Some(SessionStatus::Working),
            last_ago_ms: 3 * MIN,
            created_ago_ms: 9 * DAY,
            ..chat(
                "chat-atlas",
                None,
                MAC,
                "Atlas",
                "Reading the diff for #221.",
            )
        },
        DemoChat {
            bot: Some(("bot-atlas", Some(BotChatKind::Chat))),
            status: Some(SessionStatus::AwaitingInput),
            last_ago_ms: 90_000,
            created_ago_ms: 2 * DAY,
            seen: false,
            ..chat(
                "chat-atlas-sweep",
                None,
                MAC,
                "Regression sweep for the home tree",
                "Two rows still differ: do I fix both?",
            )
        },
        DemoChat {
            // A subagent the chat above delegated to: its running thread.
            bot: Some(("bot-atlas", Some(BotChatKind::Thread))),
            parent: Some("chat-atlas-sweep"),
            delegated: true,
            status: Some(SessionStatus::Working),
            last_ago_ms: 60_000,
            created_ago_ms: 40 * MIN,
            ..chat(
                "chat-atlas-sweep-diff",
                None,
                MAC,
                "Diff the two rows",
                "Comparing the row models…",
            )
        },
        DemoChat {
            bot: Some(("bot-veil", None)),
            last_ago_ms: 26 * MIN,
            created_ago_ms: 8 * DAY,
            ..chat(
                "chat-veil-bot",
                None,
                MAC,
                "Veil",
                "The veil is holding at 60fps.",
            )
        },
        DemoChat {
            bot: Some(("bot-veil", Some(BotChatKind::Chat))),
            status: Some(SessionStatus::Working),
            last_ago_ms: 20_000,
            created_ago_ms: 3 * DAY,
            ..chat(
                "chat-veil-pinning",
                None,
                MAC,
                "Transcript pinning on the home tree",
                "Clamping the offset after the second layout pass.",
            )
        },
        DemoChat {
            bot: Some(("bot-veil", Some(BotChatKind::Chat))),
            last_ago_ms: 2 * HOUR,
            created_ago_ms: 3 * DAY,
            ..chat(
                "chat-veil-pr",
                None,
                MAC,
                "PR description for #221",
                "Tightened the summary and added the test note.",
            )
        },
        DemoChat {
            bot: Some(("bot-veil", Some(BotChatKind::Chat))),
            status: Some(SessionStatus::Errored),
            last_ago_ms: 4 * HOUR,
            created_ago_ms: 4 * DAY,
            seen: false,
            ..chat(
                "chat-veil-mock",
                None,
                MAC,
                "Review the mobile mock",
                "The mock's host went away mid-review.",
            )
        },
        DemoChat {
            // Folded behind "＋ 1 more" until it is opened.
            bot: Some(("bot-veil", Some(BotChatKind::Chat))),
            last_ago_ms: DAY,
            created_ago_ms: 5 * DAY,
            ..chat(
                "chat-veil-post",
                None,
                MAC,
                "Notes for the release post",
                "Three bullets, one screenshot.",
            )
        },
        DemoChat {
            bot: Some(("bot-kepler", None)),
            last_ago_ms: 3 * DAY,
            created_ago_ms: 20 * DAY,
            ..chat(
                "chat-kepler",
                None,
                STUDIO,
                "Kepler",
                "Parked until the studio is back.",
            )
        },
        DemoChat {
            bot: Some(("bot-kepler", Some(BotChatKind::Chat))),
            last_ago_ms: 4 * DAY,
            created_ago_ms: 18 * DAY,
            ..chat(
                "chat-kepler-settings",
                None,
                STUDIO,
                "Rename the settings bot",
                "Picked a name; waiting on the studio.",
            )
        },
        DemoChat {
            bot: Some(("bot-kepler", Some(BotChatKind::Chat))),
            last_ago_ms: 5 * DAY,
            created_ago_ms: 17 * DAY,
            seen: false,
            ..chat(
                "chat-kepler-memory",
                None,
                STUDIO,
                "Memory pruning pass",
                "Cut three stale entries.",
            )
        },
    ]
}

/// The account's bots (issue #227): one with no additional chat, one with a
/// chat that asks, one whose branch folds, and one on an offline host. Their
/// main conversations are the chats above carrying their id.
pub(crate) fn bots() -> Vec<Bot> {
    use HarnessId::*;
    use ReasoningLevel::*;
    let bot = |id: &str,
               name: &str,
               device: &str,
               conversation: &str,
               harness: HarnessId,
               model: &str,
               ago: i64| Bot {
        id: id.into(),
        name: name.into(),
        description: None,
        device_id: device.into(),
        home: Some(format!("/Users/dev/bots/{id}")),
        backend: BotBinding {
            harness,
            model: Some(model.into()),
            reasoning: Some(XHigh),
        },
        conversation_chat_id: Some(conversation.into()),
        projects: Vec::new(),
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        thread_limits: Default::default(),
        threads: Default::default(),
        decision_model: None,
        title_model: None,
        send_mode: None,
        tool_profile: Default::default(),
        created_at: Utc::now() - chrono::Duration::days(ago),
        updated_at: None,
        archived_at: None,
    };
    let mut bots = vec![
        bot(
            "bot-hermes",
            "Hermes",
            MAC,
            "chat-hermes",
            ClaudeCode,
            "claude-fable-5",
            40,
        ),
        bot(
            "bot-atlas",
            "Atlas",
            MAC,
            "chat-atlas",
            ClaudeCode,
            "claude-opus-5",
            30,
        ),
        bot(
            "bot-veil",
            "Veil",
            MAC,
            "chat-veil-bot",
            ClaudeCode,
            "claude-fable-5",
            20,
        ),
        bot(
            "bot-kepler",
            "Kepler",
            STUDIO,
            "chat-kepler",
            Codex,
            "gpt-5.6-terra",
            12,
        ),
    ];
    // Short profile descriptions for the directory, room invitations and bot
    // profiles (issue #917, Unit 8).
    for bot in &mut bots {
        bot.description = Some(
            match bot.id.as_str() {
                "bot-hermes" => "Keeps releases, docs and the build green.",
                "bot-atlas" => "Reads diffs and hunts regressions across the home tree.",
                "bot-veil" => "Owns the transcript renderer and its performance.",
                "bot-kepler" => "Handles studio-only work while that machine is asleep.",
                _ => "",
            }
            .to_owned(),
        );
    }
    bots
}

pub(crate) fn spaces(now: i64) -> Vec<Space> {
    let space =
        |id: &str, device: &str, path: &str, name: Option<&str>, git: bool, ago: i64| Space {
            id: id.into(),
            device_id: device.into(),
            path: path.into(),
            name: name.map(str::to_owned),
            git_detected: git,
            git_checked_at: git.then(|| ms(now)),
            checkout_id: git.then(|| format!("co-{id}")),
            repository_id: None,
            github_repo: None,
            icon: None,
            created_by_chat_id: None,
            created_at: ms(now - ago),
        };
    let zeron = |mut space: Space| {
        space.repository_id = Some("github.com/zeronsh/zeron".into());
        // Cloud reaches it in the demo (its fixture repositories).
        space.github_repo = Some("acme/web".into());
        space
    };
    vec![
        space(
            "space-blog",
            STUDIO,
            "/Users/dev/Projects/blog",
            None,
            false,
            20 * DAY,
        ),
        zeron(space(
            "space-zeron",
            MAC,
            "/Users/dev/zeron",
            None,
            true,
            9 * DAY,
        )),
        // A second clone of the same repository on the VPS.
        zeron(space(
            "space-zeron-vps",
            VPS,
            "/srv/src/zeron",
            None,
            true,
            6 * DAY,
        )),
        space("space-edge", VPS, "/srv/deploys/edge", None, true, 4 * DAY),
        space(
            "space-mobile",
            MAC,
            "/Users/dev/zeron-ios",
            Some("Crosspond iOS"),
            true,
            2 * DAY,
        ),
    ]
}

pub(crate) fn devices(self_id: &str, self_name: &str, now: i64) -> Vec<Device> {
    let device =
        |id: &str, name: &str, platform: &str, version: &str, caps: bool, seen: i64| Device {
            id: id.into(),
            name: name.into(),
            platform: platform.into(),
            last_seen_at: Some(ms(seen)),
            created_at: Some(ms(now - 30 * DAY)),
            version: Some(version.into()),
            cursor_sdk_version: None,
            capabilities: if caps {
                capability::ALL_QUEUE
                    .iter()
                    .chain([&capability::PROVIDER_SWITCH_V1])
                    .map(|c| (*c).to_owned())
                    .collect()
            } else {
                Vec::new()
            },
        };
    vec![
        device(
            MAC,
            "MacBook Pro",
            "macos",
            env!("CARGO_PKG_VERSION"),
            true,
            now,
        ),
        device(
            VPS,
            "hetzner-01",
            "linux",
            env!("CARGO_PKG_VERSION"),
            true,
            now,
        ),
        device(
            STUDIO,
            "Mac Studio",
            "macos",
            "0.2.80",
            false,
            now - 3 * DAY,
        ),
        device(
            self_id,
            self_name,
            "ios",
            env!("CARGO_PKG_VERSION"),
            false,
            now,
        ),
    ]
}

/// Devices whose presence the demo keeps fresh.
pub(crate) const ONLINE: &[&str] = &[MAC, VPS];

pub(crate) struct Seeded {
    pub change_requests: Vec<CheckoutChangeRequestStatus>,
}

/// Write the whole dataset into the replica (as local writes, which the
/// local-only demo replica folds straight into its rows).
pub(crate) fn seed(
    doc: &mut RegistryDoc,
    fixture: DemoFixture,
    self_id: &str,
    self_name: &str,
) -> Result<Seeded, zeron_doc::DocError> {
    let now = crate::now_ms();
    let all_devices = devices(self_id, self_name, now);
    let mut change_requests = Vec::new();
    match fixture {
        DemoFixture::IosOnly => {
            if let Some(phone) = all_devices.iter().find(|d| d.id == self_id) {
                doc.upsert_device(phone)?;
            }
            doc.reconcile_sidebar_pins(true)?;
            return Ok(Seeded { change_requests });
        }
        DemoFixture::NoProjects => {
            for device in &all_devices {
                doc.upsert_device(device)?;
            }
            doc.reconcile_sidebar_pins(true)?;
            return Ok(Seeded { change_requests });
        }
        DemoFixture::Standard => {}
    }
    for device in &all_devices {
        doc.upsert_device(device)?;
    }
    // The bots before their chats: a chat's `bot_id` reads back through the
    // bot row, and its main conversation is the one the bot names.
    for bot in bots() {
        doc.upsert_bot(&bot)?;
    }
    let spaces = spaces(now);
    for space in &spaces {
        doc.upsert_space(space)?;
    }
    let all = chats();
    for demo in chats() {
        let space = demo.space.and_then(|id| spaces.iter().find(|s| s.id == id));
        let last = now - demo.last_ago_ms;
        let source_context = match (demo.branch, space) {
            (Some(branch), Some(space)) => Some(ConversationSourceContext {
                checkout_id: format!("co-{}", demo.id),
                repo_root: space.path.clone(),
                cwd: space.path.clone(),
                branch: branch.into(),
                head_sha: None,
                observed_at: ms(last),
            }),
            _ => None,
        };
        let chat = Chat {
            bot_chat_kind: demo.bot.and_then(|(_, kind)| kind),
            subbot_id: None,
            id: demo.id.into(),
            device_id: demo.device.into(),
            title: Some(demo.title.into()),
            summary: None,
            archived: demo.archived,
            cwd: Some(space.map_or_else(|| "~".to_owned(), |s| s.path.clone())),
            branch: demo
                .branch
                .map(str::to_owned)
                .or_else(|| space.filter(|s| s.git_detected).map(|_| "main".to_owned())),
            checkout_id: source_context.as_ref().map(|s| s.checkout_id.clone()),
            source_context: source_context.clone(),
            config: Some(ChatConfig {
                harness: demo.harness,
                model: (!demo.model.is_empty()).then(|| demo.model.into()),
                reasoning: Some(demo.reasoning),
                model_options: Default::default(),
                sandbox: SandboxLevel::WorkspaceWrite,
                access: Default::default(),
                plan: false,
            }),
            last_message_preview: Some(demo.preview.into()),
            last_message_at: Some(ms(last)),
            created_at: ms(now - demo.created_ago_ms.max(demo.last_ago_ms + MIN)),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: demo.space.map(str::to_owned),
            last_seen_at: Some(ms(if demo.seen { last } else { last - MIN })),
            room_gen: Some(2),
            unread_count: 0,
            unread_from: None,
            parent_chat_id: demo.parent.map(str::to_owned),
            child_kind: demo.delegated.then_some(ChildKind::Subagent),
            sleep: None,
            bot_id: demo.bot.map(|(id, _)| id.into()),
            title_auto: None,
            bot_chat_number: None,
            created_by_chat_id: None,
            participants: if demo.id == "chat-atlas-sweep" {
                let at = Utc::now();
                // One explicit room in the demo: the legacy bot chat is now a
                // room with Atlas as member and Veil invited (issue #917).
                vec![
                    RoomParticipant {
                        bot_id: "bot-atlas".into(),
                        name: "Atlas".into(),
                        status: ParticipantStatus::Member,
                        invited_by: Some("person".into()),
                        invited_at: at - chrono::Duration::days(2),
                        joined_at: Some(at - chrono::Duration::days(2)),
                        left_at: None,
                        left_reason: None,
                    },
                    RoomParticipant::invited(
                        "bot-veil",
                        "Veil",
                        Some("bot-atlas".into()),
                        at - chrono::Duration::minutes(15),
                    ),
                ]
            } else if demo.id == "chat-oklch" {
                let at = Utc::now();
                // An archived room still shows its participant avatar (unit 8
                // screenshots of the Archived shelf).
                vec![RoomParticipant {
                    bot_id: "bot-veil".into(),
                    name: "Veil".into(),
                    status: ParticipantStatus::Member,
                    invited_by: Some("person".into()),
                    invited_at: at - chrono::Duration::days(4),
                    joined_at: Some(at - chrono::Duration::days(4)),
                    left_at: None,
                    left_reason: None,
                }]
            } else {
                Vec::new()
            },
        };
        doc.upsert_chat(&chat)?;
        if let Some(status) = demo.status {
            doc.upsert_session(&Session {
                last_completed_turn: None,
                last_turn_outcome: None,
                terminal_activity: None,
                running_subagents: 0,
                background_tasks: Vec::new(),
                chat_id: demo.id.into(),
                device_id: demo.device.into(),
                actor_bot_id: None,
                status,
                started_at: Some(ms(now - 95_000)),
                updated_at: Utc::now(),
                waiting: demo
                    .waiting_on
                    .map(|command| SessionWaiting {
                        since: ms(last),
                        on: vec![WaitingOn::runtime(
                            format!("bg-{}", demo.id),
                            WaitingKind::Process,
                            command,
                        )],
                    })
                    .or_else(|| waiting_on_children(demo.id, &all, now)),
                blocked_on_wait: false,
            })?;
        }
        if let Some((until_in, slept_ago)) = demo.sleep {
            doc.set_chat_sleep(demo.id, Some(ms(now + until_in)), ms(now - slept_ago))?;
        }
        if let (Some((number, state, title)), Some(source)) = (demo.pr, &source_context) {
            change_requests.push(CheckoutChangeRequestStatus {
                checkout_id: source.checkout_id.clone(),
                device_id: demo.device.into(),
                cwd: source.repo_root.clone(),
                branch: source.branch.clone(),
                change_request: Some(ChangeRequestSummary {
                    provider: "github".into(),
                    number,
                    title: title.into(),
                    url: format!("https://github.com/zeron-sh/zeron/pull/{number}"),
                    state,
                    base_ref: "main".into(),
                    head_ref: source.branch.clone(),
                    head_ref_oid: String::new(),
                    signals: None,
                }),
                updated_at: Utc::now(),
            });
        }
    }
    doc.reconcile_sidebar_pins(true)?;
    let mut after: Option<String> = None;
    for id in ["chat-veil", "chat-picker"] {
        doc.change_sidebar_pin(&SidebarPinChange::Pin {
            session_id: id.into(),
            after: after.clone(),
            before: None,
        })?;
        after = Some(id.into());
    }
    for (section, name, members) in [
        ("section-p0", "P0", &["chat-tabs", "chat-errored"][..]),
        (
            "section-mobile",
            "Mobile",
            &["chat-ios-scroll", "chat-ios-keyboard"][..],
        ),
    ] {
        doc.change_sidebar_pin(&SidebarPinChange::Section {
            change: SidebarSectionChange::Create {
                id: section.into(),
                name: name.into(),
            },
        })?;
        for member in members {
            doc.change_sidebar_pin(&SidebarPinChange::Section {
                change: SidebarSectionChange::Assign {
                    session_id: (*member).into(),
                    section_id: Some(section.into()),
                    after: None,
                    before: None,
                },
            })?;
        }
    }
    Ok(Seeded { change_requests })
}
