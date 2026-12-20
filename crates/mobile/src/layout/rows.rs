//! Transcript entries → rows. One row per top-level markdown block, user
//! message, tool group, chip or image (desktop's `rows_for_entry` model), with
//! stable keys (`{msg}#{part}.{block}`, `{msg}#g{n}`) so rows survive reparses
//! and optimistic sends swap to host echoes without flicker.
//!
//! Everything here is width-independent: [`RowCore`]s hold prepared text and
//! are rebuilt only when their source changes. Heights at a width are the
//! frame's job.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use zeron_doc::parts::MessagePart;
use zeron_doc::parts::MessageStatus;
use zeron_client::workspace::WorkspaceSnapshot;
use zeron_doc::schema::{MessageRole, SessionMessageEntry};
use zeron_markdown::parser::{IncrementalParser, TopBlock};
use zeron_text::WhiteSpace;

use super::display::{BoxCorners, ColorRole, Decoration, DisplayBuilder, FadeEdge, TextRun, WidgetKind};
use super::file_icons::file_icon_asset;
use super::markdown::{Ctx, PBlock, PText, Px, place, place_text, prepare_block, prepare_plain};
use super::style::{Family, TYPE, Weight};
use super::tools::{ThoughtState, ToolGroup, place_tools};

/// Row kinds the painter may style differently (e.g. context menus).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RowKind {
    Markdown,
    User,
    Tools,
    Chip,
    Notice,
    Image,
    Working,
    Visual,
    /// A quoted reference to the entry this one answers (`replyTo`).
    Reply,
    /// A bot's answer to a mention, as an attributed card.
    BotReply,
    /// A speaker card's header (the bot's wash avatar and name), at the top of
    /// a bot turn's card.
    Speaker,
    /// An automation's card, said in the conversation it was made from.
    Automation,
    /// A bot conversation's machinery, folded to one openable line.
    Backstage,
    /// A thread the bot started from the turn above, at its message's foot.
    ThreadChip,
}

/// A user message awaiting its host echo (client-minted id = the echo's id).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingUser {
    pub id: String,
    pub text: String,
}

/// A thread a bot started (`ListBotThreads`), as the transcript draws its chip
/// and matches it to the turn that handed the work out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadChip {
    pub thread_id: String,
    pub parent_chat_id: String,
    pub parent_turn_id: String,
    pub chip_chat_id: Option<String>,
    pub chip_turn_id: Option<String>,
    pub child_chat_id: String,
    pub title: String,
    pub brief: String,
    /// Wire status (`queued`, `running`, `awaitingInput`, `completed`,
    /// `failed`, `cancelled`).
    pub status: String,
}

/// What the row builder reads from a session snapshot.
#[derive(Debug, Clone, Default)]
pub struct TranscriptInput {
    pub entries: Vec<Arc<SessionMessageEntry>>,
    pub pending: Vec<PendingUser>,
    /// A turn is running (drives the tail working indicator).
    pub working: bool,
    pub working_since_ms: Option<i64>,
    pub streaming: bool,
    /// The chats this workspace lists, for an agent message's sender: its
    /// live title and provider, and whether it opens.
    pub workspace: Option<Arc<zeron_client::workspace::WorkspaceSnapshot>>,
    /// The bot whose own conversation this is (the chat row's bot id): `Some`
    /// only there, where machinery folds backstage and turns group by speaker.
    pub bot_id: Option<String>,
    /// A top-level room (issue #917): its wake/turn labels fold backstage
    /// too, and each assistant turn is stamped with its `speaker_bot_id`.
    pub room: bool,
    /// The chat whose transcript this is, for a thread chip's `chipChatId`
    /// anchor.
    pub chat_id: Option<String>,
    /// The threads whose chips may stand in this chat, as the host's ledger
    /// has them now. Rows are rebuilt when their status or title moves.
    pub threads: Vec<ThreadChip>,
}

/// The link an agent message's sender caption opens: that chat.
pub const OPEN_CHAT_SCHEME: &str = "zeron-chat";

/// The link a reply reference opens: the entry it answers (issue #136). The
/// host jumps to it when the target is in the loaded transcript.
pub const REPLY_SCHEME: &str = "zeron-entry";

/// The link an automation card's action opens: pause (`/pause`) or resume
/// (`/resume`) that automation over the host's typed ledger RPC.
pub const AUTOMATION_SCHEME: &str = "zeron-automation";

/// The bot whose own conversation the transcript is: its id (which seeds its
/// wash avatar) and its name as the workspace lists them.
#[derive(Clone)]
struct BotConv {
    id: String,
    name: String,
}

pub(crate) fn row_key(id: &str) -> u64 {
    // FNV-1a: stable across launches so platform caches may persist keys.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

static VERSION: AtomicU64 = AtomicU64::new(1);
pub(crate) fn next_version() -> u64 {
    VERSION.fetch_add(1, Ordering::Relaxed)
}

pub(crate) struct UserBubble {
    /// `Message from [mark] Chat` over the bubble, for a message another
    /// chat sent through Crosspond's `send_message`.
    pub sender: Option<PText>,
    pub text: PText,
    pub images: Vec<String>,
    /// Non-image attachments (desktop-sent ZIPs, docs): icon asset + name.
    pub files: Vec<(String, PText)>,
    pub pending: bool,
    pub expanded: bool,
    pub more: PText,
}

pub(crate) struct Chip {
    pub icon: &'static str,
    pub color: ColorRole,
    pub text: PText,
}

/// An error, as a card: a red wash with lighter red text, and, when signing
/// in fixes it (signed out, a usage limit), a button that starts that.
pub(crate) struct Notice {
    pub text: PText,
    pub action: Option<(&'static str, &'static str)>,
    /// `Show details` / `Show less`: a long failure (a harness's stderr) folds
    /// to a few lines and this line opens the rest.
    pub more: PText,
    pub expanded: bool,
}

/// The entry this one answers, as a compact quoted reference: who was
/// answered, one line of what they said, and the link that jumps back to it
/// (the target entry's id, which the frame resolves when it is loaded).
pub(crate) struct ReplyRef {
    pub head: PText,
    pub excerpt: PText,
}

/// A bot's answer to a mention, in the conversation that named it: the part's
/// attribution (which bot, under which handle) over its words.
pub(crate) struct BotReplyCard {
    /// Seed for the bot's wash avatar: its id, else its name.
    pub avatar: String,
    /// Name and handle, one line, name first (`Hermes  @hermes`).
    pub who: PText,
    /// `BOT REPLY`.
    pub label: PText,
    pub body: PText,
    /// `Open Hermes ›`, when the workspace lists the bot's conversation.
    pub open: Option<PText>,
    /// `Answering @hermes`.
    pub footer: PText,
}

/// A speaker card's header: the bot's wash avatar and its name.
pub(crate) struct SpeakerHead {
    /// Seed for the bot's wash avatar: its id, else its name.
    pub avatar: String,
    /// The bot's name alone, as desktop's speaker card names it.
    pub who: PText,
}

/// An automation, as a compact card: what fires when, how it stands, whose it
/// is, and, while it can still be acted on, one action (`Pause` / `Resume`)
/// that the host performs over the typed ledger RPC.
pub(crate) struct AutomationCard {
    pub name: PText,
    /// `every day at 07:00 (Asia/Tokyo)`.
    pub trigger: PText,
    /// `automation`, `ran`, `paused` or `deleted`, as it reads.
    pub state: PText,
    pub state_color: ColorRole,
    /// The bot that holds it, and the automation's own id (`the card's
    /// pause and delete act on the row itself`).
    pub bot: PText,
    /// `Some((act, label))` where `act` is `pause` or `resume`.
    pub action: Option<(&'static str, PText)>,
}

/// Routine machinery in a bot's conversation (a wake, mail, a labelled turn),
/// folded to one line with a count: opened, it shows the underlying rows.
/// A finished thread's result is the exception: it never unfolds, its one
/// line says `Open thread` and opens that thread's child chat.
pub(crate) struct Backstage {
    pub summary: PText,
    pub expanded: bool,
    pub items: Vec<BackstageItem>,
    /// A finished thread's result: one line with no fold; `open_thread` (when
    /// the body names its chat) is the action that opens the thread.
    pub thread_result: bool,
    pub open_thread: Option<BackstageOpen>,
}

pub(crate) struct BackstageOpen {
    pub action: PText,
    pub url: String,
}

pub(crate) struct BackstageItem {
    pub icon: &'static str,
    pub color: ColorRole,
    pub text: PText,
}

/// One thread chip at the foot of the bot's reply that handed the work out.
pub(crate) struct ThreadChipRow {
    pub text: PText,
    pub icon: Option<ThreadChipIcon>,
    /// The child chat's `zeron-chat://` link.
    pub open: String,
}

pub(crate) enum ThreadChipIcon {
    Spinner,
    Symbol(&'static str, ColorRole),
}

// Cores are built once and shared behind Arc; boxing variants only adds a hop.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Content {
    Block(PBlock),
    User(UserBubble),
    Tools(ToolGroup),
    Chip(Chip),
    Notice(Notice),
    /// One muted line on the agent's side: `Message to [mark] Chat` for a
    /// message this chat's agent sent. Faded while sending.
    Caption { text: PText, pending: bool },
    Image { reference: String },
    Working { since_ms: Option<i64>, streaming: bool },
    /// An agent visual: its height comes from its worker.
    Visual(Arc<crate::visual::VisualSlot>),
    Reply(ReplyRef),
    BotReply(BotReplyCard),
    /// The header row of a bot turn's speaker card.
    Speaker(SpeakerHead),
    Automation(AutomationCard),
    Backstage(Backstage),
    ThreadChip(ThreadChipRow),
}

/// A width-independent row: identity, top gap class and prepared content.
pub(crate) struct RowCore {
    pub key: u64,
    pub version: u64,
    pub kind: RowKind,
    pub entry_id: Arc<str>,
    pub content: Content,
    pub copy_text: String,
}

/// Where a row sits in a speaker card: its rounded ends and continuous edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CardSlice {
    Only,
    First,
    Middle,
    Last,
}

impl CardSlice {
    pub(crate) fn bits(self) -> u64 {
        match self {
            CardSlice::Only => 1,
            CardSlice::First => 2,
            CardSlice::Middle => 3,
            CardSlice::Last => 4,
        }
    }

    pub(crate) fn corners(self) -> BoxCorners {
        match self {
            CardSlice::Only => BoxCorners::All,
            CardSlice::First => BoxCorners::Top,
            CardSlice::Middle => BoxCorners::None,
            CardSlice::Last => BoxCorners::Bottom,
        }
    }
}

/// A row in transcript order: shared core + its context-dependent top gap.
#[derive(Clone)]
pub(crate) struct Placed {
    pub core: Arc<RowCore>,
    pub gap: Gap,
    pub card: Option<CardSlice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Gap {
    First,
    Turn,
    Reply,
    Block,
    Heading,
}

pub(crate) mod geom {
    pub const MARGIN_X: f32 = 18.0;
    /// The message column's width cap on wide screens (iPad, landscape).
    pub const READING_WIDTH: f32 = 768.0;
    pub const GAP_FIRST: f32 = 14.0;
    pub const GAP_TURN: f32 = 30.0;
    pub const GAP_REPLY: f32 = 18.0;
    pub const GAP_BLOCK: f32 = 12.0;
    pub const GAP_HEADING: f32 = 22.0;
    pub const BUBBLE_PAD_X: f32 = 15.0;
    pub const BUBBLE_PAD_Y: f32 = 10.0;
    pub const BUBBLE_RADIUS: f32 = 20.0;
    /// Width of a trailing overflow fade.
    pub const FADE: f32 = 28.0;
    pub const BUBBLE_FOLD_LINES: usize = 8;
    pub const BUBBLE_FOLD_SHOW: usize = 6;
    pub const THUMB: f32 = 76.0;
    pub const FILE_PILL: f32 = 32.0;
    /// Between a caption over a user bubble (an agent sender) and the bubble.
    pub const CAPTION_GAP: f32 = 6.0;
    pub const CHIP_LINE: f32 = 32.0;
    /// Error cards: inner padding, and their action button.
    pub const NOTICE_PAD: f32 = 12.0;
    pub const NOTICE_BUTTON: f32 = 32.0;
    pub const NOTICE_BUTTON_W: f32 = 80.0;
    /// A failure card past this many lines folds to `NOTICE_FOLD_SHOW` plus
    /// its "Show details" line: full stderr must not dominate the transcript.
    pub const NOTICE_FOLD_LINES: usize = 6;
    pub const NOTICE_FOLD_SHOW: usize = 4;
    pub const IMAGE: f32 = 260.0;
    pub const WORKING: f32 = 36.0;
    pub const VISUAL_LOADING: f32 = 18.0;
    // Cards (a reply reference, a bot's answer, an automation): inner
    // padding, the accent bar down the left edge, and the avatar tile.
    pub const CARD_PAD_X: f32 = 12.0;
    pub const CARD_PAD_Y: f32 = 10.0;
    pub const CARD_RADIUS: f32 = 16.0;
    pub const CARD_BAR: f32 = 2.0;
    pub const CARD_AVATAR: f32 = 22.0;
    pub const CARD_ICON: f32 = 16.0;
    /// Quoted reply reference: its own tighter padding and accent bar.
    pub const REPLY_PAD_X: f32 = 10.0;
    pub const REPLY_PAD_Y: f32 = 8.0;
    pub const REPLY_RADIUS: f32 = 14.0;
    /// Backstage: the chevron, the items' rail and their icons.
    pub const BACKSTAGE_CHEVRON: f32 = 10.0;
    pub const BACKSTAGE_RAIL: f32 = 5.0;
    pub const BACKSTAGE_ICON: f32 = 12.0;
    /// Speaker card (desktop `ds/speaker_card`): its padding, corner, header
    /// avatar and the air between its header and body.
    pub const SPEAKER_PAD_X: f32 = 16.0;
    pub const SPEAKER_PAD_Y: f32 = 12.0;
    pub const SPEAKER_RADIUS: f32 = 16.0;
    pub const SPEAKER_AVATAR: f32 = 20.0;
}

impl Gap {
    pub fn px(self, px: Px) -> f32 {
        use geom::*;
        px.v(match self {
            Gap::First => GAP_FIRST,
            Gap::Turn => GAP_TURN,
            Gap::Reply => GAP_REPLY,
            Gap::Block => GAP_BLOCK,
            Gap::Heading => GAP_HEADING,
        })
    }
}

struct PartState {
    parser: IncrementalParser,
    /// Last source fed to the parser (ptr-cheap equality short-circuit).
    source_len: usize,
    source_hash: u64,
    streaming: bool,
    blocks: Vec<(Arc<TopBlock>, Arc<RowCore>)>,
}

struct EntryState {
    entry: Arc<SessionMessageEntry>,
    sig: u64,
    rows: Vec<Placed>,
}

/// Builds rows incrementally across snapshots.
#[derive(Default)]
pub(crate) struct RowBuilder {
    parts: HashMap<String, PartState>,
    /// Reasoning parts' parse + prepared detail, keyed `{entry}#{part}`.
    pub(crate) thoughts: HashMap<String, ThoughtState>,
    entries: HashMap<String, EntryState>,
    pending: HashMap<String, (String, Arc<RowCore>)>,
    working: Option<Arc<RowCore>>,
    pub expanded: HashSet<u64>,
    pub collapsed: HashSet<u64>,
    /// Per-tool inline detail overrides (row detail key → open).
    pub detail_open: HashMap<u64, bool>,
    /// Visual rows' links to their workers, by visual id (kept across
    /// rebuilds: the worker holds the same slot).
    pub visual_slots: HashMap<String, Arc<crate::visual::VisualSlot>>,
}

pub(crate) fn quick_hash(s: &str) -> u64 {
    // Change detector for a part's text: the whole text, so a same-length
    // rewrite is caught too. Only parts of messages that changed get here,
    // and re-parsing them is already linear in their length.
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

impl RowBuilder {
    /// Rows for `input`, reusing every row whose source is unchanged.
    pub fn build(&mut self, ctx: &mut Ctx, input: &TranscriptInput) -> Vec<Placed> {
        let mut out: Vec<Placed> = Vec::with_capacity(self.entries.len() * 2 + 4);
        let loaded: HashSet<&str> = input.entries.iter().map(|e| e.id.as_str()).collect();
        // A bot's own conversation: its turns group by speaker and its
        // machinery folds backstage. Read from the workspace, which names the
        // bot the chat row carries.
        let own_bot = input.bot_id.as_deref().and_then(|id| {
            let row = input.workspace.as_deref()?.bot(id)?;
            Some(BotConv { id: row.id.clone(), name: row.name.clone() })
        });
        let mut live_entries: HashSet<&str> = HashSet::with_capacity(input.entries.len());
        let mut live_parts: HashSet<String> = HashSet::new();
        let mut prev_role: Option<MessageRole> = None;
        let mut seen_turns: HashSet<String> = HashSet::new();
        // The last card span in `out`, if the latest entry drew a speaker card:
        // a running turn's working line joins that card (desktop issue #55).
        let mut last_card: Option<(usize, usize)> = None;
        for entry in &input.entries {
            // A collaboration thread runs several bots in one chat, so an entry
            // the engine stamped with its speaker groups under that member, not
            // the chat's host (issue #159). A chat with no such stamp (a bot's
            // own conversation, a person's) keeps the chat's bot.
            let bot = entry
                .speaker_bot_id
                .as_deref()
                .and_then(|id| {
                    let row = input.workspace.as_deref()?.bot(id)?;
                    Some(BotConv { id: row.id.clone(), name: row.name.clone() })
                })
                .or_else(|| own_bot.clone());
            live_entries.insert(entry.id.as_str());
            let first = out.is_empty();
            // A thread chip rides the first reply of the turn that handed the
            // work out (its assistant entry's `answers`), never the prompt it
            // answered. A turn's later replies do not repeat it.
            let chips: Vec<&ThreadChip> = if entry.role == MessageRole::Assistant {
                entry
                    .answers
                    .as_deref()
                    .filter(|turn| !turn.is_empty())
                    .map(|turn| {
                        if seen_turns.insert(turn.to_owned()) {
                            thread_chips_for(turn, input.chat_id.as_deref(), &input.threads)
                        } else {
                            Vec::new()
                        }
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let sig = self.entry_sig(entry, first, prev_role, input.workspace.as_deref(), bot.as_ref(), &loaded, &chips, input.room);
            let reuse = self
                .entries
                .get(&entry.id)
                .filter(|s| Arc::ptr_eq(&s.entry, entry) && s.sig == sig)
                .map(|s| s.rows.clone());
            let rows = match reuse {
                Some(rows) => {
                    for part in &entry.parts {
                        if matches!(part, MessagePart::Text { .. } | MessagePart::Reasoning { .. }) {
                            live_parts.insert(format!("{}#{}", entry.id, part.id()));
                        }
                    }
                    rows
                }
                None => {
                    let rows = self.entry_rows(ctx, entry, first, prev_role, bot.as_ref(), input.workspace.as_deref(), &loaded, &mut live_parts, &chips, input.room);
                    self.entries.insert(
                        entry.id.clone(),
                        EntryState {
                            entry: entry.clone(),
                            sig,
                            rows: rows.clone(),
                        },
                    );
                    rows
                }
            };
            if !rows.is_empty() {
                prev_role = Some(entry.role);
            }
            let before = out.len();
            let card_span = rows
                .iter()
                .position(|r| r.card.is_some())
                .map(|start| (before + start, before + rows.iter().rposition(|r| r.card.is_some()).unwrap_or(start) + 1));
            out.extend(rows);
            last_card = card_span;
        }
        self.entries.retain(|id, _| live_entries.contains(id.as_str()));
        self.parts.retain(|id, _| live_parts.contains(id));
        self.thoughts.retain(|id, _| live_parts.contains(id));

        // Optimistic sends not yet echoed by the host.
        let mut live_pending = HashSet::new();
        for p in &input.pending {
            if live_entries.contains(p.id.as_str()) {
                continue;
            }
            live_pending.insert(p.id.clone());
            let gap = if out.is_empty() { Gap::First } else { Gap::Turn };
            let cached = self
                .pending
                .get(&p.id)
                .filter(|(text, _)| *text == p.text)
                .map(|(_, row)| row.clone());
            let core = cached.unwrap_or_else(|| {
                let row = Arc::new(self.user_row(ctx, &p.id, &p.text, true, None));
                self.pending.insert(p.id.clone(), (p.text.clone(), row.clone()));
                row
            });
            out.push(Placed { core, gap, card: None });
        }
        self.pending.retain(|id, _| live_pending.contains(id));

        let working_in_card = last_card.filter(|&(_, end)| end == out.len());
        let mut working_in_card = working_in_card;
        if input.working {
            let stale = self
                .working
                .as_ref()
                .is_none_or(|w| !matches!(&w.content, Content::Working { since_ms, streaming } if *since_ms == input.working_since_ms && *streaming == input.streaming));
            if stale {
                self.working = Some(Arc::new(RowCore {
                    key: row_key("#working"),
                    version: next_version(),
                    kind: RowKind::Working,
                    entry_id: Arc::from(""),
                    content: Content::Working {
                        since_ms: input.working_since_ms,
                        streaming: input.streaming,
                    },
                    copy_text: String::new(),
                }));
            }
            let core = self.working.clone().expect("set above");
            if let Some((start, end)) = working_in_card.take() {
                // The turn's card continues through its one active state: its
                // old last slice becomes a middle one and the indicator closes
                // the card.
                if let Some(last) = out[start..end].iter_mut().rev().find(|r| r.card.is_some()) {
                    last.card = match last.card {
                        Some(CardSlice::Only) => Some(CardSlice::First),
                        Some(CardSlice::Last) => Some(CardSlice::Middle),
                        other => other,
                    };
                }
                out.push(Placed { core, gap: Gap::Block, card: Some(CardSlice::Last) });
            } else {
                out.push(Placed { core, gap: Gap::Reply, card: None });
            }
        }
        out
    }

    /// Drop cached rows owning `key` so the next build re-prepares them
    /// (disclosure toggles). Only that entry pays.
    pub fn invalidate(&mut self, key: u64) {
        self.entries.retain(|_, s| !s.rows.iter().any(|p| p.core.key == key));
        self.pending.retain(|_, (_, row)| row.key != key);
    }

    /// Context outside the entry that changes its rows: gaps, whether the
    /// conversation is a bot's (its turns fold backstage and its speakers are
    /// named), whether a reply's target is loaded (which decides its link), and
    /// what the workspace says about the bots the entry names (a rename, the
    /// conversation a card opens).
    #[allow(clippy::too_many_arguments)]
    fn entry_sig(
        &self,
        entry: &SessionMessageEntry,
        first: bool,
        prev: Option<MessageRole>,
        workspace: Option<&WorkspaceSnapshot>,
        bot: Option<&BotConv>,
        loaded: &HashSet<&str>,
        chips: &[&ThreadChip],
        room: bool,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut base = std::collections::hash_map::DefaultHasher::new();
        ((first as u64) | ((prev.map_or(0, |r| r as u64 + 1)) << 1)).hash(&mut base);
        room.hash(&mut base);
        bot.map(|b| (b.id.as_str(), b.name.as_str())).hash(&mut base);
        entry.reply_to.as_ref().map(|r| (r.id.as_str(), loaded.contains(r.id.as_str()))).hash(&mut base);
        for chip in chips {
            (
                chip.thread_id.as_str(),
                chip.title.as_str(),
                chip.brief.as_str(),
                chip.status.as_str(),
                chip.child_chat_id.as_str(),
            )
                .hash(&mut base);
        }
        for part in &entry.parts {
            let bot_id = match part {
                MessagePart::BotReply { bot_id, .. } | MessagePart::Automation { bot_id, .. } => bot_id,
                _ => continue,
            };
            workspace
                .and_then(|w| w.bot(bot_id))
                .map(|b| (b.name.as_str(), b.handle.as_str(), b.conversation_chat_id.as_deref()))
                .hash(&mut base);
        }
        let gaps = base.finish();
        if entry.role != MessageRole::User {
            // Messages this agent sent: each recipient as the workspace lists it.
            let mut h = None::<std::collections::hash_map::DefaultHasher>;
            for part in &entry.parts {
                let MessagePart::Tool { call, chats, .. } = part else { continue };
                // And the chats it handed work to.
                if zeron_proto::delegation::delegating(call).is_some() {
                    let h = h.get_or_insert_with(|| {
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        gaps.hash(&mut h);
                        h
                    });
                    for chat in chats {
                        recipient_chat(chat, workspace).hash(h);
                        delegated_state(chat, workspace).hash(h);
                    }
                }
                for message in zeron_proto::agent_messages::outgoing_messages(call).into_iter().flatten() {
                    let h = h.get_or_insert_with(|| {
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        gaps.hash(&mut h);
                        h
                    });
                    recipient_chat(&message.chat, workspace).hash(h);
                }
            }
            return h.map_or(gaps, |h| h.finish());
        }
        let Some(MessagePart::Text { text, .. }) = entry.parts.iter().find(|p| matches!(p, MessagePart::Text { .. })) else {
            return gaps;
        };
        let Some((sender, _)) = zeron_proto::agent_messages::agent_message_sender(text) else {
            return gaps;
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        gaps.hash(&mut h);
        sender_chat(&sender, workspace).hash(&mut h);
        h.finish()
    }

    #[allow(clippy::too_many_arguments)]
    fn entry_rows(
        &mut self,
        ctx: &mut Ctx,
        entry: &SessionMessageEntry,
        first: bool,
        prev: Option<MessageRole>,
        bot: Option<&BotConv>,
        workspace: Option<&WorkspaceSnapshot>,
        loaded: &HashSet<&str>,
        live_parts: &mut HashSet<String>,
        chips: &[&ThreadChip],
        room: bool,
    ) -> Vec<Placed> {
        let mut rows: Vec<Placed> = Vec::new();
        let gap_for = |rows: &Vec<Placed>, heading: bool| {
            if rows.is_empty() {
                if first {
                    Gap::First
                } else if prev == Some(MessageRole::User) || prev.is_none() {
                    Gap::Reply
                } else {
                    Gap::Block
                }
            } else if heading {
                Gap::Heading
            } else {
                Gap::Block
            }
        };
        if entry.role == MessageRole::User {
            let text: String = entry
                .parts
                .iter()
                .filter_map(|p| match p {
                    MessagePart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            // What it answers rides directly above what it says (a person's
            // bubble: the reference is attached to the bubble, not inside it).
            if let Some(reply) = &entry.reply_to {
                let gap = gap_for(&rows, false);
                let missing = !loaded.contains(reply.id.as_str());
                rows.push(Placed { core: Arc::new(reply_row(ctx, &entry.id, reply, missing)), gap, card: None });
            }
            let gap = if rows.is_empty() {
                if first { Gap::First } else { Gap::Turn }
            } else {
                Gap::Block
            };
            // Crosspond waking it with what its subagents came to: nobody's
            // words, and nothing to show as speech (the agent goes on, as
            // after a native subagent's return). In a bot's conversation it is
            // coordination the reader can open (issue #136).
            if let Some((wake, body)) = zeron_proto::delegation::wake_notice(&text) {
                if bot.is_some() {
                    let items = wake_items(ctx, &wake, body);
                    let core = self.backstage_row(ctx, &entry.id, "wake", &wake_summary(&wake), wake_attention(&wake), items);
                    rows.push(Placed { core: Arc::new(core), gap, card: None });
                }
                return rows;
            }
            // A bot's conversation reads Crosspond's turn labels: mail from
            // another bot is coordination, every other label is machinery.
            // Both fold to one openable backstage line; the person's own words
            // carry no label and stay theirs.
            if bot.is_some() || room {
                if let Some((label, body)) = zeron_proto::bot_turn::TurnLabel::parse(&text) {
                    let core = match &label {
                        // A finished thread is opened, never unfolded: its result
                        // body is Crosspond's prompt to the bot (desktop issue
                        // #434). One line, a trailing Open thread action that
                        // opens the thread's child chat.
                        zeron_proto::bot_turn::TurnLabel::Result { about } => self.result_row(ctx, &entry.id, about, body),
                        _ => self.backstage_row(
                            ctx,
                            &entry.id,
                            "turn",
                            &turn_summary(&label),
                            turn_attention(&label, body),
                            turn_items(&label, body),
                        ),
                    };
                    rows.push(Placed { core: Arc::new(core), gap, card: None });
                    return rows;
                }
            }
            rows.push(Placed { core: Arc::new(self.user_row(ctx, &entry.id, &text, false, workspace)), gap, card: None });
            return rows;
        }
        // What it answers, over the turn it belongs to.
        if let Some(reply) = &entry.reply_to {
            let gap = gap_for(&rows, false);
            let missing = !loaded.contains(reply.id.as_str());
            rows.push(Placed { core: Arc::new(reply_row(ctx, &entry.id, reply, missing)), gap, card: None });
        }
        // A bot's own turn is a speaker card (desktop issue #55): its header
        // names who speaks and everything the turn says or does sits inside
        // the same card.
        let card_start = if let Some(bot) = bot {
            let gap = gap_for(&rows, false);
            let start = rows.len();
            rows.push(Placed { core: Arc::new(speaker_head_row(ctx, &entry.id, bot)), gap, card: None });
            Some(start)
        } else {
            None
        };
        let streaming = entry.status == Some(MessageStatus::Streaming);
        let mut tools: Vec<&MessagePart> = Vec::new();
        let mut group_ix = 0usize;
        let flush_tools = |this: &mut Self, ctx: &mut Ctx, rows: &mut Vec<Placed>, tools: &mut Vec<&MessagePart>, group_ix: &mut usize, tail: bool| {
            if tools.is_empty() {
                return;
            }
            let id = format!("{}#g{}", entry.id, group_ix);
            *group_ix += 1;
            let gap = gap_for(rows, false);
            let agents = tools.iter().any(|p| matches!(p, MessagePart::Tool { call, .. } if call.is_subagent_spawn()));
            let row = this.tool_row(ctx, &entry.id, &id, tools, streaming && tail, agents);
            rows.push(Placed { core: Arc::new(row), gap, card: None });
            tools.clear();
        };
        let nparts = entry.parts.len();
        for (pi, part) in entry.parts.iter().enumerate() {
            match part {
                // Consecutive tools and thoughts share a group; subagent
                // spawns never share one with ordinary tools (desktop genus).
                MessagePart::Tool { id, call, is_error, resolved, .. }
                    if let Some(sent) = zeron_proto::agent_messages::outgoing_messages(call) =>
                {
                    // A message to another chat reads as one line naming the
                    // recipient, not a tool: it leaves the group, one line
                    // per recipient.
                    flush_tools(self, ctx, &mut rows, &mut tools, &mut group_ix, false);
                    for (mi, message) in sent.iter().enumerate() {
                        let gap = gap_for(&rows, false);
                        let row = self.outgoing_row(ctx, &entry.id, &format!("{id}.m{mi}"), message, !*resolved, *is_error, workspace);
                        rows.push(Placed { core: Arc::new(row), gap, card: None });
                    }
                }
                MessagePart::Tool { id, call, is_error, resolved, chats, .. }
                    if let Some((kind, started)) = zeron_proto::delegation::delegating(call) =>
                {
                    // Work handed to other chats, the same: a line each.
                    flush_tools(self, ctx, &mut rows, &mut tools, &mut group_ix, false);
                    for (mi, one) in started.iter().enumerate() {
                        let gap = gap_for(&rows, false);
                        let chat = chats.get(mi).filter(|chat| !chat.is_empty());
                        let failed = *is_error || (!chats.is_empty() && chat.is_none());
                        let lead = delegated_lead(kind, failed);
                        let core = delegated_row_core(
                            ctx,
                            &entry.id,
                            &format!("{id}.d{mi}"),
                            lead,
                            chat.or(one.chat.as_ref()),
                            one,
                            !*resolved,
                            workspace,
                        );
                        rows.push(Placed { core: Arc::new(core), gap, card: None });
                    }
                }
                MessagePart::Tool { call, .. } => {
                    let spawn = call.is_subagent_spawn();
                    let genus_flip = tools.iter().any(|p| match p {
                        MessagePart::Tool { call, .. } => call.is_subagent_spawn() != spawn,
                        _ => spawn,
                    });
                    if genus_flip {
                        flush_tools(self, ctx, &mut rows, &mut tools, &mut group_ix, false);
                    }
                    tools.push(part);
                }
                MessagePart::Reasoning { text, .. } if !text.trim().is_empty() => {
                    if tools.iter().any(|p| matches!(p, MessagePart::Tool { call, .. } if call.is_subagent_spawn())) {
                        flush_tools(self, ctx, &mut rows, &mut tools, &mut group_ix, false);
                    }
                    live_parts.insert(format!("{}#{}", entry.id, part.id()));
                    tools.push(part);
                }
                MessagePart::Reasoning { .. } => {}
                _ => {
                    flush_tools(self, ctx, &mut rows, &mut tools, &mut group_ix, false);
                    match part {
                        MessagePart::Text { id, text } => {
                            let pkey = format!("{}#{}", entry.id, id);
                            live_parts.insert(pkey.clone());
                            let part_streaming = streaming && pi + 1 == nparts;
                            let blocks = self.text_blocks(ctx, &pkey, text, part_streaming);
                            for (bi, (_, core)) in blocks.iter().enumerate() {
                                let heading = matches!(core.content, Content::Block(PBlock::Heading(_)));
                                let gap = gap_for(&rows, heading && bi > 0);
                                rows.push(Placed { core: core.clone(), gap, card: None });
                            }
                        }
                        MessagePart::Image { id, path, .. } => {
                            let gap = gap_for(&rows, false);
                            let core = Arc::new(RowCore {
                                key: row_key(&format!("{}#{}", entry.id, id)),
                                version: next_version(),
                                kind: RowKind::Image,
                                entry_id: Arc::from(entry.id.as_str()),
                                content: Content::Image { reference: path.clone() },
                                copy_text: String::new(),
                            });
                            rows.push(Placed { core, gap, card: None });
                        }
                        MessagePart::Visual { id, path, title } => {
                            let gap = gap_for(&rows, false);
                            let slot = self
                                .visual_slots
                                .entry(id.clone())
                                .or_insert_with(|| crate::visual::VisualSlot::new(id, path, title))
                                .clone();
                            let core = Arc::new(RowCore {
                                key: row_key(&format!("{}#{}", entry.id, id)),
                                version: next_version(),
                                kind: RowKind::Visual,
                                entry_id: Arc::from(entry.id.as_str()),
                                content: Content::Visual(slot),
                                copy_text: title.clone(),
                            });
                            rows.push(Placed { core, gap, card: None });
                        }
                        MessagePart::Input { id, questions, resolved, answers, .. } => {
                            use zeron_proto::view::InputOutcome;
                            let (text, white_space) = match zeron_proto::view::input_outcome(questions, *resolved, answers.as_deref()) {
                                InputOutcome::Pending => (questions.first().map_or("Awaiting your answer…".to_owned(), |q| q.question.clone()), WhiteSpace::Normal),
                                // Resolved before answers were recorded.
                                InputOutcome::Unrecorded => ("Answered a question".to_owned(), WhiteSpace::Normal),
                                InputOutcome::Closed(line) => (line.to_string(), WhiteSpace::Normal),
                                // `Recherche → Deep dive`, one line per question: each
                                // line is already single-line, so the breaks are the joins.
                                InputOutcome::Answered(lines) => (lines.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"), WhiteSpace::PreLine),
                            };
                            let gap = gap_for(&rows, false);
                            rows.push(Placed { core: Arc::new(chip_row(ctx, &entry.id, id, "questionmark.bubble", ColorRole::Accent, &text, white_space)), gap, card: None });
                        }
                        MessagePart::Error { id, message } => {
                            let gap = gap_for(&rows, false);
                            let expanded = self.expanded.contains(&row_key(&format!("{}#{}", entry.id, id)));
                            rows.push(Placed { core: Arc::new(notice_row(ctx, &entry.id, id, message, expanded)), gap, card: None });
                        }
                        MessagePart::BotReply { id, bot_id, bot_name, handle, text, .. } => {
                            let gap = gap_for(&rows, false);
                            let core = bot_reply_row(ctx, &entry.id, id, bot_id, bot_name, handle, text, workspace);
                            rows.push(Placed { core: Arc::new(core), gap, card: None });
                        }
                        MessagePart::Automation { id, automation_id, bot_id, name, trigger, card } => {
                            let gap = gap_for(&rows, false);
                            let core = automation_row(ctx, &entry.id, id, automation_id, bot_id, name, trigger, card, workspace);
                            rows.push(Placed { core: Arc::new(core), gap, card: None });
                        }
                        MessagePart::Fork { id, source_title, .. } => {
                            let gap = gap_for(&rows, false);
                            let text = format!("Forked from {source_title}");
                            rows.push(Placed { core: Arc::new(chip_row(ctx, &entry.id, id, "arrow.triangle.branch", ColorRole::TextTertiary, &text, WhiteSpace::Normal)), gap, card: None });
                        }
                        MessagePart::Switch { id, from, to, from_harness, to_harness } => {
                            let gap = gap_for(&rows, false);
                            rows.push(Placed {
                                core: Arc::new(switch_row(ctx, &entry.id, id, (from, from_harness.as_deref()), (to, to_harness.as_deref()))),
                                gap,
                                card: None,
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
        flush_tools(self, ctx, &mut rows, &mut tools, &mut group_ix, true);
        for chip in chips {
            let gap = if rows.is_empty() { gap_for(&rows, false) } else { Gap::Block };
            rows.push(Placed { core: Arc::new(thread_chip_row(ctx, &entry.id, chip)), gap, card: None });
        }
        if let Some(start) = card_start {
            if rows.len() == start + 1 && entry.status != Some(MessageStatus::Streaming) {
                // An entry with nothing to say draws no empty card (a streaming
                // one keeps its header open for the first token and the working
                // state inside it).
                rows.remove(start);
            } else {
                let n = rows.len() - start;
                for (i, row) in rows[start..].iter_mut().enumerate() {
                    row.card = Some(if n == 1 {
                        CardSlice::Only
                    } else if i == 0 {
                        CardSlice::First
                    } else if i + 1 == n {
                        CardSlice::Last
                    } else {
                        CardSlice::Middle
                    });
                }
            }
        }
        rows
    }

    fn text_blocks(&mut self, ctx: &mut Ctx, pkey: &str, text: &str, streaming: bool) -> Vec<(Arc<TopBlock>, Arc<RowCore>)> {
        let hash = quick_hash(text);
        let state = self.parts.entry(pkey.to_owned()).or_insert_with(|| PartState {
            parser: IncrementalParser::new(),
            source_len: usize::MAX,
            source_hash: 0,
            streaming,
            blocks: Vec::new(),
        });
        if state.source_len == text.len() && state.source_hash == hash && state.streaming == streaming {
            return state.blocks.clone();
        }
        state.parser.set_text(text);
        state.source_len = text.len();
        state.source_hash = hash;
        state.streaming = streaming;
        let tree = if streaming { state.parser.display_tree() } else { state.parser.tree().clone() };
        let mut next = Vec::with_capacity(tree.blocks.len());
        for (bi, block) in tree.blocks.iter().enumerate() {
            let copy = text.get(block.range.clone()).unwrap_or("").trim_end();
            // Same rendering isn't enough: the source can still differ (a
            // closing `**` that renders identically) and Copy reads the source.
            let reuse = state
                .blocks
                .get(bi)
                .filter(|(b, core)| (Arc::ptr_eq(b, block) || b.block == block.block) && core.copy_text == copy)
                .map(|(_, core)| core.clone());
            let core = reuse.unwrap_or_else(|| {
                let id = format!("{pkey}.{bi}");
                // Each block is its own row: its formulas share one budget.
                ctx.math_area = 0.0;
                let content = prepare_block(ctx, &block.block, 0, false);
                Arc::new(RowCore {
                    key: row_key(&id),
                    version: next_version(),
                    kind: RowKind::Markdown,
                    entry_id: Arc::from(pkey.split('#').next().unwrap_or("")),
                    content: Content::Block(content),
                    copy_text: copy.to_owned(),
                })
            });
            next.push((block.clone(), core));
        }
        state.blocks = next.clone();
        next
    }

    /// A message this chat's agent sent another (`send_message`): one line
    /// naming the recipient. Faded while sending; a failed send says so.
    #[allow(clippy::too_many_arguments)]
    fn outgoing_row(
        &mut self,
        ctx: &mut Ctx,
        entry_id: &str,
        part_id: &str,
        message: &zeron_proto::agent_messages::OutgoingMessage,
        pending: bool,
        failed: bool,
        workspace: Option<&WorkspaceSnapshot>,
    ) -> RowCore {
        let (title, harness, id) = recipient_chat(&message.chat, workspace);
        let lead = if failed { "Couldn't message" } else { "Message to" };
        RowCore {
            key: row_key(&format!("{entry_id}#{part_id}")),
            version: next_version(),
            // Agent content, not a prompt: user rows anchor the turn scroll.
            kind: RowKind::Markdown,
            entry_id: Arc::from(entry_id),
            content: Content::Caption { text: chat_caption(ctx, lead, &title, harness.as_deref(), id.as_deref()), pending },
            copy_text: format!("{lead} {title}"),
        }
    }

    fn user_row(&mut self, ctx: &mut Ctx, id: &str, content: &str, pending: bool, workspace: Option<&WorkspaceSnapshot>) -> RowCore {
        let key = row_key(&format!("{id}#u"));
        // An agent's message: its sender rides over the bubble, and only the
        // body under the routing header goes in it.
        let (sender, content) = match zeron_proto::agent_messages::agent_message_sender(content) {
            Some((sender, body)) => (Some(sender_caption(ctx, &sender, workspace)), body),
            None => (None, content),
        };
        // Shared parser: strips the image trailer *and* hidden Appshot context.
        let parsed = zeron_client::attachments::parse_user_message(content);
        let (size, lh) = TYPE.body;
        let style = ctx.typo.style(Family::Sans, Weight::Regular, false, size);
        let lh = ctx.typo.px(lh);
        // Chips stand in for their attachments (as on the desktop): those
        // leave the strip, and an image chip opens its upload on tap.
        let mentions = zeron_proto::attachment_mentions::attachment_mentions(&parsed.text);
        let chipped = |path: &str| mentions.iter().any(|mention| mention.names_attachment(path));
        let previews: Vec<(u32, String)> = mentions
            .iter()
            .filter(|mention| {
                mention.is_image
                    || zeron_proto::attachment_mentions::is_image_path(&mention.label)
            })
            .filter_map(|mention| {
                let image = parsed.images.iter().find(|image| mention.names_attachment(&image.path))?;
                Some((mention.index, image.path.clone()))
            })
            .collect();
        let text = prepare_user_text(ctx, parsed.text.trim(), style, lh, &previews);
        // Copied text reads attachment chips as their plain label.
        let body = zeron_proto::attachment_mentions::attachment_mention_prompt(&parsed.text);
        let (msize, mlh) = TYPE.small;
        let mstyle = ctx.typo.style(Family::Sans, Weight::Medium, false, msize);
        // Only images go to image widgets; other files (desktop-sent ZIPs)
        // get a name pill, never an image load.
        let (images, others): (Vec<_>, Vec<_>) = parsed
            .images
            .into_iter()
            .filter(|i| !chipped(&i.path))
            .partition(|i| zeron_proto::attachment_mentions::is_image_path(&i.path));
        let images = images.into_iter().map(|i| i.path).collect();
        let files = others
            .iter()
            .map(|f| {
                let name = zeron_proto::attachment_mentions::attachment_display_name(&f.name);
                (file_icon_asset(name), prepare_plain(ctx, name, mstyle, ctx.typo.px(mlh), ColorRole::Text, WhiteSpace::Pre))
            })
            .collect();
        let expanded = self.expanded.contains(&key);
        let more = prepare_plain(
            ctx,
            if expanded { "Show less" } else { "Show more" },
            mstyle,
            ctx.typo.px(mlh),
            ColorRole::TextSecondary,
            WhiteSpace::Pre,
        );
        RowCore {
            key,
            version: next_version(),
            kind: RowKind::User,
            entry_id: Arc::from(id),
            content: Content::User(UserBubble {
                sender,
                text,
                images,
                files,
                pending,
                expanded,
                more,
            }),
            copy_text: body,
        }
    }

    /// One backstage row for a run of machinery in a bot's conversation: a
    /// single line naming what happened, opened by tap into the events under
    /// it. A row that needs the person (a question, a failure) starts open.
    fn backstage_row(
        &mut self,
        ctx: &mut Ctx,
        entry_id: &str,
        part_id: &str,
        summary: &str,
        attention: bool,
        items: Vec<(&'static str, ColorRole, String)>,
    ) -> RowCore {
        let key = row_key(&format!("{entry_id}#{part_id}"));
        let expanded = if self.expanded.contains(&key) {
            true
        } else if self.collapsed.contains(&key) {
            false
        } else {
            attention
        };
        let (size, lh) = TYPE.small;
        let style = ctx.typo.style(Family::Sans, Weight::Regular, false, size);
        let lh = ctx.typo.px(lh);
        let mut copy = summary.to_owned();
        let items: Vec<BackstageItem> = items
            .into_iter()
            .map(|(icon, color, text)| {
                copy.push('\n');
                copy.push_str(&text);
                let ink = if color == ColorRole::DangerSoft { ColorRole::DangerSoft } else { ColorRole::TextSecondary };
                BackstageItem { icon, color, text: prepare_plain(ctx, &text, style, lh, ink, WhiteSpace::Normal) }
            })
            .collect();
        RowCore {
            key,
            version: next_version(),
            kind: RowKind::Backstage,
            entry_id: Arc::from(entry_id),
            content: Content::Backstage(Backstage {
                summary: prepare_plain(ctx, summary, style, lh, if attention { ColorRole::DangerSoft } else { ColorRole::TextTertiary }, WhiteSpace::Normal),
                expanded,
                items,
                thread_result: false,
                open_thread: None,
            }),
            copy_text: copy,
        }
    }

    /// A thread's finished result in a bot's conversation: one line naming the
    /// thread, with an `Open thread` action that opens its child chat (as
    /// desktop's backstage row does). It has no disclosure and keeps no body:
    /// what Crosspond handed the bot is never unfolded (issue #434).
    fn result_row(&mut self, ctx: &mut Ctx, entry_id: &str, about: &str, body: &str) -> RowCore {
        let key = row_key(&format!("{entry_id}#turn"));
        let (size, lh) = TYPE.small;
        let lh = ctx.typo.px(lh);
        let style = ctx.typo.style(Family::Sans, Weight::Regular, false, size);
        let about = about.trim();
        let summary = if about.is_empty() { "A thread's result".to_owned() } else { format!("A thread's result: {about}") };
        let chat = zeron_proto::bot_thread::result_chat(body).map(str::to_owned);
        let open_thread = chat.map(|chat| {
            let action_style = ctx.typo.style(Family::Sans, Weight::Medium, false, size);
            BackstageOpen {
                action: prepare_plain(ctx, "Open thread", action_style, lh, ColorRole::Accent, WhiteSpace::Normal),
                url: format!("{OPEN_CHAT_SCHEME}://open?id={}", link_id(&chat)),
            }
        });
        let mut copy_text = summary.clone();
        if open_thread.is_some() {
            copy_text.push_str("\nOpen thread");
        }
        RowCore {
            key,
            version: next_version(),
            kind: RowKind::Backstage,
            entry_id: Arc::from(entry_id),
            content: Content::Backstage(Backstage {
                summary: prepare_plain(ctx, &summary, style, lh, ColorRole::TextTertiary, WhiteSpace::Normal),
                expanded: false,
                items: Vec::new(),
                thread_result: true,
                open_thread,
            }),
            copy_text,
        }
    }
}

/// One chip in a sent prompt: its source range, label and icon, and for an
/// image chip the link that opens its upload.
struct UserChip {
    range: std::ops::Range<usize>,
    label: String,
    icon: String,
    open: Option<String>,
}

/// The link an image chip opens: the host attachment ref, percent-encoded.
fn image_preview_link(reference: &str) -> String {
    let mut out = String::from("zeron-preview://image?ref=");
    for byte in reference.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The chips a sent prompt's canonical links read as, like the desktop's:
/// files and folders (`zeron-file:`), skills and commands (`zeron-invoke:`),
/// and attachments (`zeron-image:` / `zeron-attachment:`), in text order.
/// `previews` pairs image chip numbers with the uploads they open.
fn user_chips(body: &str, previews: &[(u32, String)]) -> Vec<UserChip> {
    let mut chips: Vec<UserChip> = zeron_proto::file_mentions::file_mention_links(body)
        .into_iter()
        .map(|link| UserChip {
            icon: if link.is_dir { "fileicon-folders-folder".to_owned() } else { file_icon_asset(&link.path) },
            range: link.range,
            label: link.basename,
            open: None,
        })
        .collect();
    chips.extend(zeron_proto::invocation::invocation_links(body).into_iter().map(|(range, invocation)| UserChip {
        range,
        label: invocation.name().to_owned(),
        icon: if invocation.prefix() == '/' { "command" } else { "wand.and.stars" }.to_owned(),
        open: None,
    }));
    chips.extend(zeron_proto::attachment_mentions::attachment_mentions(body).into_iter().map(|mention| {
        let is_image = mention.is_image
            || zeron_proto::attachment_mentions::is_image_path(&mention.label);
        UserChip {
            range: mention.range,
            icon: if is_image { "photo".to_owned() } else { file_icon_asset(&mention.label) },
            open: previews
                .iter()
                .find(|(index, _)| is_image && *index == mention.index)
                .map(|(_, reference)| image_preview_link(reference)),
            label: mention.label,
        }
    }));
    chips.sort_by_key(|chip| chip.range.start);
    // Links never nest; drop any overlap rather than paint two chips at once.
    let mut end = 0;
    chips.retain(|chip| {
        let keep = chip.range.start >= end;
        if keep {
            end = chip.range.end;
        }
        keep
    });
    chips
}

/// User prompt text with its canonical links shown as atomic chips: the
/// desktop's soft pill with an icon well, the label in the body font.
fn prepare_user_text(ctx: &mut Ctx, body: &str, style: super::style::Resolved, lh: f32, previews: &[(u32, String)]) -> PText {
    let chips = user_chips(body, previews);
    if chips.is_empty() {
        return prepare_plain(ctx, body, style, lh, ColorRole::Text, WhiteSpace::PreWrap);
    }
    // The pill sits two points inside the line box, centered like the
    // desktop's; its icon well is the pill's height less a point each side.
    let chip_h = lh - ctx.typo.px(4.0);
    let chip_pad = (1.0 + (chip_h - 2.0) + ctx.typo.px(5.0), ctx.typo.px(6.0));
    let mut text = String::with_capacity(body.len());
    let mut spans = Vec::new();
    let mut paints = Vec::new();
    let mut badges = Vec::new();
    let mut links = Vec::new();
    let mut at = 0;
    // Returns the index of the span pushed for a non-empty piece.
    let mut push = |text: &mut String, piece: &str, pad: (f32, f32), atomic: bool, link: Option<u16>| {
        if piece.is_empty() {
            return None;
        }
        let start = text.len();
        text.push_str(piece);
        spans.push(zeron_text::Span {
            range: start..text.len(),
            style: style.id,
            pad_start: pad.0,
            pad_end: pad.1,
            atomic,
            inline_box: None,
        });
        paints.push(super::markdown::SpanPaint {
            color: ColorRole::Text,
            decoration: super::display::Decoration::None,
            link,
            chip: false,
        });
        Some(spans.len() - 1)
    };
    for chip in chips {
        push(&mut text, &body[at..chip.range.start], (0.0, 0.0), false, None);
        let link = chip.open.map(|url| {
            links.push(url);
            (links.len() - 1) as u16
        });
        if let Some(span) = push(&mut text, &chip.label, chip_pad, true, link) {
            badges.push((span, chip.icon));
        }
        at = chip.range.end;
    }
    push(&mut text, &body[at..], (0.0, 0.0), false, None);
    let p = zeron_text::prepare(
        &ctx.typo.book,
        ctx.cache,
        &text,
        &spans,
        &zeron_text::PrepareOptions {
            white_space: WhiteSpace::PreWrap,
            overflow_wrap: zeron_text::OverflowWrap::Anywhere,
            ..Default::default()
        },
    );
    PText {
        p,
        lh,
        base: super::style::baseline(lh, style),
        paints,
        links,
        chip: ((lh - chip_h) / 2.0, chip_h),
        badges,
        marks: Vec::new(),
        math: Vec::new(),
    }
}

fn chip_row(ctx: &mut Ctx, entry_id: &str, part_id: &str, icon: &'static str, color: ColorRole, text: &str, white_space: WhiteSpace) -> RowCore {
    let (size, lh) = TYPE.small;
    let style = ctx.typo.style(Family::Sans, Weight::Medium, false, size);
    let lh = ctx.typo.px(lh);
    RowCore {
        key: row_key(&format!("{entry_id}#{part_id}")),
        version: next_version(),
        kind: RowKind::Chip,
        entry_id: Arc::from(entry_id),
        content: Content::Chip(Chip {
            icon,
            color,
            text: prepare_plain(ctx, text, style, lh, if color == ColorRole::Danger { ColorRole::Danger } else { ColorRole::TextSecondary }, white_space),
        }),
        copy_text: text.to_owned(),
    }
}

fn notice_row(ctx: &mut Ctx, entry_id: &str, part_id: &str, message: &str, expanded: bool) -> RowCore {
    let (size, lh) = TYPE.small;
    let style = ctx.typo.style(Family::Sans, Weight::Medium, false, size);
    let lh = ctx.typo.px(lh);
    let action = zeron_proto::run_errors::provider_problem(message).map(|problem| ("sign-in", problem.action_label()));
    let more = prepare_plain(
        ctx,
        if expanded { "Show less" } else { "Show details" },
        style,
        lh,
        ColorRole::DangerSoft,
        WhiteSpace::Pre,
    );
    RowCore {
        key: row_key(&format!("{entry_id}#{part_id}")),
        version: next_version(),
        kind: RowKind::Notice,
        entry_id: Arc::from(entry_id),
        content: Content::Notice(Notice {
            text: prepare_plain(ctx, message, style, lh, ColorRole::DangerSoft, WhiteSpace::Normal),
            action,
            more,
            expanded,
        }),
        copy_text: message.to_owned(),
    }
}

/// One line of styled pieces, all linked to `link` when given: a card's head,
/// its label or its footer.
fn line_text(ctx: &mut Ctx, pieces: &[(&str, Weight, f32, ColorRole)], lh_pt: f32, link: Option<&str>) -> PText {
    let mut text = String::new();
    let mut spans = Vec::with_capacity(pieces.len());
    let mut paints = Vec::with_capacity(pieces.len());
    let mut base = 0.0;
    for (i, (piece, weight, size, color)) in pieces.iter().enumerate() {
        let style = ctx.typo.style(Family::Sans, *weight, false, *size);
        if i == 0 {
            base = super::style::baseline(ctx.typo.px(lh_pt), style);
        }
        let start = text.len();
        text.push_str(piece);
        spans.push(zeron_text::Span {
            range: start..text.len(),
            style: style.id,
            pad_start: 0.0,
            pad_end: 0.0,
            atomic: false,
            inline_box: None,
        });
        paints.push(super::markdown::SpanPaint {
            color: *color,
            decoration: Decoration::None,
            link: link.map(|_| 0u16),
            chip: false,
        });
    }
    let lh = ctx.typo.px(lh_pt);
    let p = zeron_text::prepare(
        &ctx.typo.book,
        ctx.cache,
        &text,
        &spans,
        &zeron_text::PrepareOptions {
            white_space: WhiteSpace::PreWrap,
            overflow_wrap: zeron_text::OverflowWrap::Anywhere,
            ..Default::default()
        },
    );
    PText {
        p,
        lh,
        base,
        paints,
        links: link.map(|l| vec![l.to_owned()]).unwrap_or_default(),
        chip: (0.0, 0.0),
        badges: Vec::new(),
        marks: Vec::new(),
        math: Vec::new(),
    }
}

/// `id` percent-encoded for a link's query (ids are usually plain ASCII).
fn link_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The header of a bot turn's speaker card: its seeded wash avatar and its
/// name, as the desktop's `ds/speaker_card` header. The handle stays out of
/// the header (issues #348, #349); a bot with no name yet still reads as one.
fn speaker_head_row(ctx: &mut Ctx, entry_id: &str, bot: &BotConv) -> RowCore {
    let (size, lh) = TYPE.small;
    let name = match bot.name.trim() {
        "" => "A bot".to_owned(),
        name => name.to_owned(),
    };
    let avatar = if bot.id.trim().is_empty() { name.clone() } else { bot.id.clone() };
    RowCore {
        key: row_key(&format!("{entry_id}#speaker")),
        version: next_version(),
        kind: RowKind::Speaker,
        entry_id: Arc::from(entry_id),
        content: Content::Speaker(SpeakerHead {
            avatar,
            who: line_text(ctx, &[(&name, Weight::Semibold, size, ColorRole::Text)], lh.max(18.0), None),
        }),
        copy_text: name,
    }
}

/// The entry this one answers, as the reader sees it: who was answered, one
/// line of what they said (from the snapshot the reply carries, so a target
/// that is no longer loaded still reads), and, when it is loaded, the link
/// that jumps back to it.
fn reply_row(ctx: &mut Ctx, entry_id: &str, target: &zeron_proto::ReplyTarget, missing: bool) -> RowCore {
    let who = match target.role.as_str() {
        "assistant" => target.name.clone().unwrap_or_else(|| "the assistant".to_owned()),
        "system" => "a system notice".to_owned(),
        _ => target.name.clone().unwrap_or_else(|| "you".to_owned()),
    };
    let link = (!missing).then(|| format!("{REPLY_SCHEME}://jump?id={}", link_id(&target.id)));
    let excerpt = target.excerpt.trim();
    let excerpt = if excerpt.is_empty() { "\u{2026}" } else { excerpt };
    let excerpt: String = excerpt.chars().take(160).collect();
    let head = line_text(
        ctx,
        &[("Replying to ", Weight::Regular, 12.5, ColorRole::TextTertiary), (&who, Weight::Medium, 12.5, ColorRole::TextSecondary)],
        17.0,
        link.as_deref(),
    );
    let body = line_text(
        ctx,
        &[(excerpt.as_str(), Weight::Regular, 13.0, if missing { ColorRole::TextTertiary } else { ColorRole::Text })],
        18.0,
        link.as_deref(),
    );
    RowCore {
        key: row_key(&format!("{entry_id}#reply")),
        version: next_version(),
        kind: RowKind::Reply,
        entry_id: Arc::from(entry_id),
        content: Content::Reply(ReplyRef { head, excerpt: body }),
        copy_text: format!("Replying to {who}: {excerpt}"),
    }
}

/// A bot's answer to a mention, in the conversation that named it, as an
/// attributed card: which bot answered, under which handle, and its words.
#[allow(clippy::too_many_arguments)]
fn bot_reply_row(
    ctx: &mut Ctx,
    entry_id: &str,
    part_id: &str,
    bot_id: &str,
    bot_name: &str,
    handle: &str,
    text: &str,
    workspace: Option<&WorkspaceSnapshot>,
) -> RowCore {
    let row = workspace.and_then(|w| w.bot(bot_id));
    let name = match bot_name.trim() {
        "" => row.map(|r| r.name.clone()).unwrap_or_else(|| bot_id.to_owned()),
        n => n.to_owned(),
    };
    let handle = match handle.trim() {
        "" => row.map(|r| r.handle.clone()).unwrap_or_default(),
        h => h.to_owned(),
    };
    let handle = handle.trim_start_matches('@').to_owned();
    let avatar = if bot_id.trim().is_empty() { name.clone() } else { bot_id.to_owned() };
    let who_handle = if handle.is_empty() { String::new() } else { format!("  @{handle}") };
    let (bsize, blh) = TYPE.body;
    let (ssize, slh) = TYPE.small;
    let body_style = ctx.typo.style(Family::Sans, Weight::Regular, false, bsize);
    let body_lh = ctx.typo.px(blh);
    let body_text = if text.trim().is_empty() { "\u{2026}" } else { text.trim() };
    let body = prepare_plain(ctx, body_text, body_style, body_lh, ColorRole::Text, WhiteSpace::Normal);
    let footer = line_text(
        ctx,
        &[(if handle.is_empty() { "Answered here" } else { "Answering @" }, Weight::Regular, ssize, ColorRole::TextTertiary), (if handle.is_empty() { "" } else { handle.as_str() }, Weight::Regular, ssize, ColorRole::TextTertiary)],
        slh,
        None,
    );
    let conversation = row.and_then(|r| r.conversation_chat_id.clone());
    let open_link = conversation.map(|id| format!("zeron-chat://open?id={}", link_id(&id)));
    let open = open_link.as_ref().map(|_| {
        line_text(ctx, &[("Open ", Weight::Medium, ssize, ColorRole::Accent), (&name, Weight::Medium, ssize, ColorRole::Accent), (" \u{203a}", Weight::Medium, ssize, ColorRole::Accent)], slh, open_link.as_deref())
    });
    let mut copy = format!("{name}" );
    copy.push_str(&who_handle);
    copy.push_str(" (bot reply)\n");
    copy.push_str(body_text);
    RowCore {
        key: row_key(&format!("{entry_id}#{part_id}")),
        version: next_version(),
        kind: RowKind::BotReply,
        entry_id: Arc::from(entry_id),
        content: Content::BotReply(BotReplyCard {
            avatar,
            who: line_text(ctx, &[(&name, Weight::Semibold, ssize, ColorRole::Text), (&who_handle, Weight::Regular, 12.0, ColorRole::TextTertiary)], slh, None),
            label: line_text(ctx, &[("BOT REPLY", Weight::Bold, 10.5, ColorRole::Accent)], 13.0, None),
            body,
            open,
            footer,
        }),
        copy_text: copy,
    }
}

/// An automation, as a compact card in the conversation it was made from:
/// what fires when, how it stands, whose it is, and — while it can still be
/// acted on — one action the host performs over the typed ledger RPC.
#[allow(clippy::too_many_arguments)]
fn automation_row(
    ctx: &mut Ctx,
    entry_id: &str,
    part_id: &str,
    automation_id: &str,
    bot_id: &str,
    name: &str,
    trigger: &str,
    card: &str,
    workspace: Option<&WorkspaceSnapshot>,
) -> RowCore {
    let (state_label, state_color) = match card {
        "paused" => ("Paused", ColorRole::Warning),
        "deleted" => ("Deleted", ColorRole::TextTertiary),
        "ran" => ("Ran", ColorRole::TextTertiary),
        _ => ("Automation", ColorRole::Accent),
    };
    let action: Option<(&'static str, &'static str)> = match card {
        "automation" => Some(("pause", "Pause")),
        "paused" => Some(("resume", "Resume")),
        _ => None,
    };
    let action_link = action.map(|(act, _)| format!("{AUTOMATION_SCHEME}://{act}?id={}", link_id(automation_id)));
    let bot = workspace.and_then(|w| w.bot(bot_id)).map(|r| r.name.clone()).unwrap_or_else(|| bot_id.to_owned());
    let (ssize, slh) = TYPE.small;
    let name = if name.trim().is_empty() { "Automation" } else { name.trim() };
    let trigger = if trigger.trim().is_empty() { "On demand" } else { trigger.trim() };
    let trigger_style = ctx.typo.style(Family::Sans, Weight::Regular, false, ssize);
    let trigger_lh = ctx.typo.px(slh);
    let mut copy = format!("Automation: {name}\n{trigger}\n{state_label}\nby {bot}");
    if let Some((_, label)) = action {
        copy.push_str("\n");
        copy.push_str(label);
    }
    RowCore {
        key: row_key(&format!("{entry_id}#{part_id}")),
        version: next_version(),
        kind: RowKind::Automation,
        entry_id: Arc::from(entry_id),
        content: Content::Automation(AutomationCard {
            name: line_text(ctx, &[(name, Weight::Semibold, 14.5, ColorRole::Text)], 20.0, None),
            trigger: prepare_plain(ctx, trigger, trigger_style, trigger_lh, ColorRole::TextSecondary, WhiteSpace::Normal),
            state: line_text(ctx, &[(state_label, Weight::Medium, 11.5, state_color)], 15.0, None),
            state_color,
            bot: line_text(ctx, &[("by ", Weight::Regular, 12.0, ColorRole::TextTertiary), (&bot, Weight::Regular, 12.0, ColorRole::TextTertiary)], 16.0, None),
            action: action.map(|(act, label)| (act, line_text(ctx, &[(label, Weight::Medium, 12.5, ColorRole::Accent)], 17.0, action_link.as_deref()))),
        }),
        copy_text: copy,
    }
}

/// A wake, folded: what settled (or what is asked), and which children.
fn wake_summary(wake: &zeron_proto::delegation::WakeNotice) -> String {
    use zeron_proto::delegation::{DelegatedStatus, WakeKind};
    let n = wake.tasks.len();
    let mut line = match wake.kind {
        WakeKind::Question => {
            if n == 1 {
                "A child asks something".to_owned()
            } else {
                format!("{n} children ask something")
            }
        }
        WakeKind::Results => {
            if n == 1 {
                "A child finished".to_owned()
            } else {
                format!("{n} children finished")
            }
        }
    };
    if wake.tasks.iter().any(|t| matches!(t.status, DelegatedStatus::Failed)) {
        line.push_str(" \u{00b7} one failed");
    }
    if wake.open > 0 {
        line.push_str(&format!(" \u{00b7} {} still running", wake.open));
    }
    let titles: Vec<&str> = wake.tasks.iter().map(|t| t.title.trim()).filter(|t| !t.is_empty()).collect();
    if !titles.is_empty() {
        line.push_str(": ");
        line.push_str(&titles.join(", "));
    }
    line
}

/// A question waits on the person, and a failure needs them: neither hides.
fn wake_attention(wake: &zeron_proto::delegation::WakeNotice) -> bool {
    use zeron_proto::delegation::{DelegatedStatus, WakeKind};
    matches!(wake.kind, WakeKind::Question) || wake.tasks.iter().any(|t| matches!(t.status, DelegatedStatus::Failed))
}

fn wake_state(status: zeron_proto::delegation::DelegatedStatus) -> &'static str {
    use zeron_proto::delegation::DelegatedStatus;
    match status {
        DelegatedStatus::Queued => "queued",
        DelegatedStatus::Running => "running",
        DelegatedStatus::AwaitingInput => "waiting on you",
        DelegatedStatus::Completed => "done",
        DelegatedStatus::Failed => "failed",
        DelegatedStatus::Cancelled => "cancelled",
    }
}

/// A wake, opened: each child's title and state, then the words it came with.
fn wake_items(ctx: &mut Ctx, wake: &zeron_proto::delegation::WakeNotice, body: &str) -> Vec<(&'static str, ColorRole, String)> {
    let _ = ctx;
    use zeron_proto::delegation::DelegatedStatus;
    let mut items: Vec<(&'static str, ColorRole, String)> = wake
        .tasks
        .iter()
        .map(|task| match task.status {
            DelegatedStatus::Failed => ("xmark.circle.fill", ColorRole::DangerSoft, format!("{} \u{2014} {}", task.title.trim(), wake_state(task.status))),
            DelegatedStatus::AwaitingInput => ("questionmark.circle.fill", ColorRole::Warning, format!("{} \u{2014} {}", task.title.trim(), wake_state(task.status))),
            DelegatedStatus::Completed => ("checkmark.circle.fill", ColorRole::Success, format!("{} \u{2014} {}", task.title.trim(), wake_state(task.status))),
            _ => ("clock", ColorRole::TextTertiary, format!("{} \u{2014} {}", task.title.trim(), wake_state(task.status))),
        })
        .collect();
    for line in body_lines(body) {
        items.push(("text.alignleft", ColorRole::TextSecondary, line));
    }
    items
}

/// A labelled turn, folded to what started it.
fn turn_summary(label: &zeron_proto::bot_turn::TurnLabel) -> String {
    use zeron_proto::bot_turn::TurnLabel;
    match label {
        TurnLabel::Message { from } => format!("Mail from {from}"),
        TurnLabel::Reply { from } => format!("Reply from {from}"),
        TurnLabel::Result { about } => format!("A thread's result: {about}"),
        TurnLabel::Mention { chat: Some(chat) } => format!("Named in {chat}"),
        TurnLabel::Mention { chat: None } => "Named in a conversation".to_owned(),
        TurnLabel::Room { chat: Some(chat) } => format!("Room wake in {chat}"),
        TurnLabel::Room { chat: None } => "Room wake".to_owned(),
        TurnLabel::Owed => "Owed a turn".to_owned(),
        TurnLabel::Undelivered { to } => format!("Undelivered to {to}"),
        TurnLabel::Declined { from } => format!("{from} declined"),
        TurnLabel::Automation { name } => format!("Automation: {name}"),
        TurnLabel::Collaboration { from } => format!("{from}, in a collaboration"),
        TurnLabel::Invitation { from } => format!("{from} invited you into a collaboration"),
        TurnLabel::InviteDeclined { from } => format!("{from} declined the collaboration"),
        TurnLabel::OverBudget { thread } => format!("The collaboration \"{thread}\" paused after its bot turns"),
        TurnLabel::CollaborationClosed { thread } => format!("The collaboration \"{thread}\" closed"),
    }
}

/// An undelivered message needs the person; a failed provider call (a sign-in)
/// does too. Everything else can fold.
fn turn_attention(label: &zeron_proto::bot_turn::TurnLabel, body: &str) -> bool {
    use zeron_proto::bot_turn::TurnLabel;
    matches!(label, TurnLabel::Undelivered { .. } | TurnLabel::OverBudget { .. })
        || zeron_proto::run_errors::provider_problem(body).is_some()
}

/// The body lines of a labelled turn, as its opened items.
fn turn_items(label: &zeron_proto::bot_turn::TurnLabel, body: &str) -> Vec<(&'static str, ColorRole, String)> {
    use zeron_proto::bot_turn::TurnLabel;
    let (icon, color) = match label {
        TurnLabel::Message { .. } | TurnLabel::Reply { .. } => ("envelope", ColorRole::TextSecondary),
        TurnLabel::Result { .. } => ("arrow.turn.down.right", ColorRole::TextSecondary),
        TurnLabel::Mention { .. } => ("at", ColorRole::TextSecondary),
        TurnLabel::Room { .. } => ("bubble.left.and.bubble.right", ColorRole::TextSecondary),
        TurnLabel::Owed => ("clock", ColorRole::TextTertiary),
        TurnLabel::Undelivered { .. } => ("exclamationmark.triangle.fill", ColorRole::DangerSoft),
        TurnLabel::Declined { .. } => ("hand.raised", ColorRole::TextSecondary),
        TurnLabel::Automation { .. } => ("bolt", ColorRole::Accent),
        TurnLabel::Collaboration { .. } | TurnLabel::Invitation { .. } => ("person.2", ColorRole::Accent),
        TurnLabel::InviteDeclined { .. } | TurnLabel::OverBudget { .. } => ("person.2", ColorRole::Warning),
        TurnLabel::CollaborationClosed { .. } => ("checkmark.circle", ColorRole::Success),
    };
    body_lines(body).into_iter().map(|line| (icon, color, line)).collect()
}

/// A body's non-empty lines, capped: a folded row never grows without bound.
fn body_lines(body: &str) -> Vec<String> {
    body.lines().map(str::trim).filter(|l| !l.is_empty()).take(8).map(|l| l.chars().take(240).collect()).collect()
}

fn delegated_lead(kind: zeron_proto::delegation::DelegatingKind, failed: bool) -> &'static str {
    use zeron_proto::delegation::DelegatingKind;
    match (kind, failed) {
        (DelegatingKind::Subagents, false) => "Delegated to",
        (DelegatingKind::Subagents, true) => "Couldn't delegate to",
        (DelegatingKind::Chats, false) => "Started",
        (DelegatingKind::Chats, true) => "Couldn't start",
        (DelegatingKind::Message, false) => "Message to",
        (DelegatingKind::Message, true) => "Couldn't message",
    }
}

/// A chat work was handed to: its title as the workspace lists it (else as it
/// was called) and its provider's mark, which opens it.
#[allow(clippy::too_many_arguments)]
fn delegated_row_core(
    ctx: &mut Ctx,
    entry_id: &str,
    part: &str,
    lead: &str,
    chat: Option<&String>,
    one: &zeron_proto::delegation::Delegating,
    pending: bool,
    workspace: Option<&WorkspaceSnapshot>,
) -> RowCore {
    let listed = chat.map(|chat| recipient_chat(chat, workspace));
    let opens = listed.as_ref().and_then(|(_, _, id)| id.clone());
    let called = one.title.clone();
    let (title, harness) = match listed {
        Some((title, harness, Some(_))) => (title, harness),
        _ => (called.unwrap_or_else(|| "a subagent".into()), one.harness.clone()),
    };
    // How its chat stands, said where it's worth saying (the desktop's word
    // after a delegated row's name): it's at work, it needs the person, or
    // it failed. Done says nothing.
    let note = opens.as_deref().and_then(|id| delegated_state(id, workspace));
    let copy = match note {
        Some((word, _)) => format!("{lead} {title} · {word}"),
        None => format!("{lead} {title}"),
    };
    RowCore {
        key: row_key(&format!("{entry_id}#{part}")),
        version: next_version(),
        kind: RowKind::Markdown,
        entry_id: Arc::from(entry_id),
        content: Content::Caption {
            text: chat_caption_with(ctx, lead, &title, harness.as_deref(), opens.as_deref(), note),
            pending,
        },
        copy_text: copy,
    }
}

/// A chat work was handed to, as it stands now: a word and its ink, or
/// nothing once it's done (or isn't listed).
fn delegated_state(chat: &str, workspace: Option<&WorkspaceSnapshot>) -> Option<(&'static str, ColorRole)> {
    let row = workspace?.session(chat)?;
    match row.indicator {
        zeron_proto::ChatIndicator::Working | zeron_proto::ChatIndicator::Waiting => Some(("Working", ColorRole::TextTertiary)),
        zeron_proto::ChatIndicator::AwaitingInput => Some(("Needs you", ColorRole::Warning)),
        zeron_proto::ChatIndicator::Errored => Some(("Failed", ColorRole::Danger)),
        zeron_proto::ChatIndicator::Completed | zeron_proto::ChatIndicator::Idle => None,
    }
}

/// An agent message's sender as this workspace lists it: its live title
/// (the header's for an untitled or unlisted chat), its provider, and
/// whether it is listed (and so opens).
fn sender_chat(sender: &zeron_proto::agent_messages::AgentSender, workspace: Option<&WorkspaceSnapshot>) -> (String, Option<String>, bool) {
    let row = workspace.and_then(|ws| ws.session(&sender.chat_id));
    let title = row
        .filter(|row| row.has_title)
        .map(|row| row.title.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| sender.title.clone());
    (title, row.and_then(|row| row.harness.clone()).filter(|h| !h.is_empty()), row.is_some())
}

/// The chat a message this agent sent went to, as this workspace lists it:
/// its title (the call's own key when unlisted), its provider, and its id
/// when listed (and so it opens).
fn recipient_chat(key: &str, workspace: Option<&WorkspaceSnapshot>) -> (String, Option<String>, Option<String>) {
    let row = workspace.and_then(|ws| {
        let chats: Vec<(&str, Option<&str>)> = ws
            .sessions
            .values()
            .map(|row| (row.id.as_str(), row.has_title.then_some(row.title.as_str())))
            .collect();
        ws.session(zeron_proto::agent_messages::resolve_chat_key(key, &chats)?)
    });
    let Some(row) = row else {
        return (key.split_whitespace().collect::<Vec<_>>().join(" "), None, None);
    };
    let title = Some(row.title.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|title| row.has_title && !title.is_empty())
        .unwrap_or_else(|| row.id.chars().take(8).collect());
    (title, row.harness.clone().filter(|h| !h.is_empty()), Some(row.id.clone()))
}

/// `Message from [mark] Chat`, the desktop's caption over an agent-sent
/// bubble: the sending chat's provider mark (a chat glyph when unknown) and
/// title, which opens that chat when the workspace lists it.
fn sender_caption(ctx: &mut Ctx, sender: &zeron_proto::agent_messages::AgentSender, workspace: Option<&WorkspaceSnapshot>) -> PText {
    let (title, harness, known) = sender_chat(sender, workspace);
    chat_caption(ctx, "Message from", &title, harness.as_deref(), known.then_some(sender.chat_id.as_str()))
}

/// `{lead} [mark] Chat`: a muted one-line caption over a message between
/// chats, the chat's provider mark (a chat glyph when unknown) beside its
/// title, which opens chat `open`.
fn chat_caption(ctx: &mut Ctx, lead: &str, title: &str, harness: Option<&str>, open: Option<&str>) -> PText {
    chat_caption_with(ctx, lead, title, harness, open, None)
}

/// [`chat_caption`], then ` · {note}` in its own ink (how the chat stands).
fn chat_caption_with(
    ctx: &mut Ctx,
    lead: &str,
    title: &str,
    harness: Option<&str>,
    open: Option<&str>,
    note: Option<(&str, ColorRole)>,
) -> PText {
    let (size, lh) = TYPE.small;
    let regular = ctx.typo.style(Family::Sans, Weight::Regular, false, size);
    let medium = ctx.typo.style(Family::Sans, Weight::Medium, false, size);
    let lh = ctx.typo.px(lh);
    let mark = ctx.typo.px(14.0);
    // The mark rides a zero-width word joiner's padding, with a space on
    // either side, so it sits as far from the title as from the lead.
    let mut text = format!("{lead} \u{2060} {title}");
    let split = lead.len() + 1;
    let named = text.len();
    if let Some((word, _)) = note {
        text.push_str(" · ");
        text.push_str(word);
    }
    let mut spans = vec![
        zeron_text::Span { range: 0..split, style: regular.id, pad_start: 0.0, pad_end: 0.0, atomic: false, inline_box: None },
        zeron_text::Span { range: split..named, style: medium.id, pad_start: mark + 4.0, pad_end: 0.0, atomic: false, inline_box: None },
    ];
    if note.is_some() {
        spans.push(zeron_text::Span { range: named..text.len(), style: regular.id, pad_start: 0.0, pad_end: 0.0, atomic: false, inline_box: None });
    }
    let icon = harness.map_or_else(|| "bubble.left".to_owned(), |h| format!("brand:{h}"));
    // One link (one tap target, one accessibility element): the chat.
    let paint_in = |color, link| super::markdown::SpanPaint { color, decoration: super::display::Decoration::None, link, chip: false };
    let paint = |link| paint_in(ColorRole::TextSecondary, link);
    let mut paints = vec![paint(None), paint(open.map(|_| 0))];
    if let Some((_, ink)) = note {
        paints.push(paint_in(ink, None));
    }
    let p = zeron_text::prepare(
        &ctx.typo.book,
        ctx.cache,
        &text,
        &spans,
        &zeron_text::PrepareOptions { white_space: WhiteSpace::Pre, ..Default::default() },
    );
    PText {
        p,
        lh,
        base: super::style::baseline(lh, regular),
        paints,
        links: open.map(|id| format!("{OPEN_CHAT_SCHEME}://open?id={id}")).into_iter().collect(),
        chip: (0.0, 0.0),
        badges: Vec::new(),
        marks: vec![(1, icon)],
        math: Vec::new(),
    }
}

/// The provider-switch seam: "Switched from [logo] to [logo]", each
/// provider by its logo alone (its name stays in the copied text). A seam
/// written without harness ids names them instead.
fn switch_row(ctx: &mut Ctx, entry_id: &str, part_id: &str, from: (&str, Option<&str>), to: (&str, Option<&str>)) -> RowCore {
    let (size, lh) = TYPE.small;
    let style = ctx.typo.style(Family::Sans, Weight::Medium, false, size);
    let lh = ctx.typo.px(lh);
    let mark = ctx.typo.px(14.0);
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut marks = Vec::new();
    let mut push = |text: &mut String, piece: &str, harness: Option<&str>| {
        let start = text.len();
        // A logo stands in for the name: a zero-width word joiner carries the
        // padding the logo is drawn in.
        text.push_str(if harness.is_some() { "\u{2060}" } else { piece });
        let pad = if harness.is_some() { mark + 4.0 } else { 0.0 };
        spans.push(zeron_text::Span { range: start..text.len(), style: style.id, pad_start: pad, pad_end: 0.0, atomic: harness.is_some(), inline_box: None });
        if let Some(harness) = harness {
            marks.push((spans.len() - 1, format!("brand:{harness}")));
        }
    };
    push(&mut text, "Switched from ", None);
    push(&mut text, from.0, from.1.filter(|h| !h.is_empty()));
    push(&mut text, " to ", None);
    push(&mut text, to.0, to.1.filter(|h| !h.is_empty()));
    let paints = spans
        .iter()
        .map(|_| super::markdown::SpanPaint { color: ColorRole::TextSecondary, decoration: super::display::Decoration::None, link: None, chip: false })
        .collect();
    let p = zeron_text::prepare(
        &ctx.typo.book,
        ctx.cache,
        &text,
        &spans,
        &zeron_text::PrepareOptions { white_space: WhiteSpace::Normal, overflow_wrap: zeron_text::OverflowWrap::Anywhere, ..Default::default() },
    );
    let copy_text = format!("Switched from {} to {}", from.0, to.0);
    RowCore {
        key: row_key(&format!("{entry_id}#{part_id}")),
        version: next_version(),
        kind: RowKind::Chip,
        entry_id: Arc::from(entry_id),
        content: Content::Chip(Chip {
            icon: "arrow.left.arrow.right",
            color: ColorRole::TextTertiary,
            text: PText { p, lh, base: super::style::baseline(lh, style), paints, links: Vec::new(), chip: (0.0, 0.0), badges: Vec::new(), marks, math: Vec::new() },
        }),
        copy_text,
    }
}

/// The message column's width in a viewport `width` wide.
pub(crate) fn column_width(px: Px, width: f32) -> f32 {
    use geom::*;
    // Comfortable measure on iPad/landscape: cap the column, center it.
    (width - px.v(MARGIN_X) * 2.0).clamp(40.0, px.v(READING_WIDTH))
}

/// The threads whose chips belong at the foot of `turn` in `chat_id`: the
/// turn that spawned them, or — a run's reviewer, parented to the chat that
/// did the work — the `chipTurnId` anchor that names the conversation turn
/// which handed the stage out (issue #352).
fn thread_chips_for<'a>(turn: &str, chat_id: Option<&str>, threads: &'a [ThreadChip]) -> Vec<&'a ThreadChip> {
    threads
        .iter()
        .filter(|thread| {
            let here = thread.parent_turn_id == turn
                && chat_id.is_none_or(|chat| thread.parent_chat_id == chat);
            let anchored = thread.chip_turn_id.as_deref() == Some(turn)
                && thread
                    .chip_chat_id
                    .as_deref()
                    .is_none_or(|chip| chat_id.is_none_or(|chat| chip == chat));
            here || anchored
        })
        .collect()
}

/// A chip's name: its title, the brief's first line when the title is empty,
/// else a plain name (a chip never reads as nothing).
fn thread_chip_title(chip: &ThreadChip) -> String {
    let title = chip.title.trim();
    if !title.is_empty() {
        return title.to_owned();
    }
    let brief = chip
        .brief
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if brief.is_empty() { "A thread".to_owned() } else { brief.chars().take(72).collect() }
}

/// A thread's state as its chip draws it: the glyph, and the word for every
/// state but working (the ring is its word). An unknown status claims nothing.
fn thread_chip_state(status: &str) -> (Option<ThreadChipIcon>, Option<&'static str>) {
    match status {
        "running" => (Some(ThreadChipIcon::Spinner), None),
        "awaitingInput" => (
            Some(ThreadChipIcon::Symbol("questionmark.circle.fill", ColorRole::Warning)),
            Some("Awaiting Input"),
        ),
        "failed" => (
            Some(ThreadChipIcon::Symbol("xmark.circle.fill", ColorRole::Danger)),
            Some("Failed"),
        ),
        "completed" => (
            Some(ThreadChipIcon::Symbol("checkmark.circle.fill", ColorRole::Success)),
            Some("Done"),
        ),
        "cancelled" => (
            Some(ThreadChipIcon::Symbol("xmark.circle", ColorRole::TextTertiary)),
            Some("Stopped"),
        ),
        "queued" => (
            Some(ThreadChipIcon::Symbol("clock", ColorRole::TextTertiary)),
            Some("Queued"),
        ),
        _ => (None, None),
    }
}

/// The chip at the foot of the reply that handed out a thread: its state,
/// title and state word, opening the child chat. It stays after the thread
/// settles — the transcript's record of what was handed out.
fn thread_chip_row(ctx: &mut Ctx, entry_id: &str, chip: &ThreadChip) -> RowCore {
    let title = thread_chip_title(chip);
    let (icon, word) = thread_chip_state(&chip.status);
    let word_text = word.map(|word| format!("  {word}"));
    let mut pieces: Vec<(&str, Weight, f32, ColorRole)> = vec![(&title, Weight::Medium, 12.5, ColorRole::Text)];
    if let Some(word) = word_text.as_deref() {
        pieces.push((word, Weight::Regular, 11.5, ColorRole::TextTertiary));
    }
    let text = line_text(ctx, &pieces, 17.0, None);
    RowCore {
        key: row_key(&format!("{entry_id}#thread.{}", chip.thread_id)),
        version: next_version(),
        kind: RowKind::ThreadChip,
        entry_id: Arc::from(entry_id),
        content: Content::ThreadChip(ThreadChipRow {
            text,
            icon,
            open: format!("{OPEN_CHAT_SCHEME}://open?id={}", link_id(&chip.child_chat_id)),
        }),
        copy_text: title,
    }
}

/// Lays out (and optionally paints) one row at `width` (full viewport width).
/// `visual` is a visual row's measured height (its slot's, read with the
/// frame's version). `card` makes the row one slice of a bot turn's speaker
/// card: its background and edge continue across the turn's rows.
pub(crate) fn place_row(
    core: &RowCore,
    gap: Gap,
    card: Option<CardSlice>,
    px: Px,
    width: f32,
    visual: Option<f32>,
    mut out: Option<&mut DisplayBuilder>,
) -> f32 {
    use geom::*;
    let margin = px.v(MARGIN_X);
    let full_cw = column_width(px, width);
    let card_x = ((width - full_cw) / 2.0).max(margin).floor();
    let gap_top = gap.px(px);
    let card_first = matches!(card, Some(CardSlice::Only | CardSlice::First));
    let card_last = matches!(card, Some(CardSlice::Only | CardSlice::Last));
    let pad_y = px.v(SPEAKER_PAD_Y);
    let (x, cw, top) = if let Some(_) = card {
        let pad_x = px.v(SPEAKER_PAD_X);
        (
            card_x + pad_x,
            (full_cw - pad_x * 2.0).max(px.v(40.0)),
            gap_top + if card_first { pad_y } else { 0.0 },
        )
    } else {
        (card_x, full_cw, gap_top)
    };
    let boxes_before = out.as_ref().map(|o| o.boxes.len());
    let body = match &core.content {
        Content::Block(b) => place(b, px, x, top, cw, out.as_deref_mut()),
        Content::User(u) => place_user(u, px, x, top, cw, out.as_deref_mut()),
        Content::Tools(t) => place_tools(t, px, x, top, cw, out.as_deref_mut()),
        Content::Chip(c) => {
            let h = px.v(CHIP_LINE);
            if let Some(out) = out.as_deref_mut() {
                let s = px.v(16.0);
                out.widget(
                    WidgetKind::Icon { name: c.icon.into(), color: c.color },
                    (x, top + (c.text.lh - s) / 2.0 + px.v(4.0), s, s),
                    None,
                );
            }
            let th = place_text(&c.text, x + px.v(24.0), top + px.v(4.0), (cw - px.v(24.0)).max(1.0), out.as_deref_mut());
            h.max(th + px.v(8.0))
        }
        Content::Speaker(h0) => place_speaker_head(h0, px, x, top, cw, out.as_deref_mut()),
        Content::Caption { text, pending } => {
            // Left-aligned like the agent's text; a long title fades.
            if let Some(out) = out.as_deref_mut() {
                let w = text.p.max_content_width().ceil().min(cw);
                let first = out.runs.len();
                place_text_lines(text, x, top, w, 1, px, out);
                if *pending {
                    for r in &mut out.runs[first..] {
                        r.color = ColorRole::TextTertiary;
                    }
                }
            }
            text.lh
        }
        Content::Notice(n) => {
            // Card: padding, the warning glyph beside the text, and the
            // action button trailing it; text and button centered on each
            // other. A failure long enough to bury the transcript (a harness's
            // stderr) folds to a few lines, with "Show details" opening it.
            let pad = px.v(NOTICE_PAD);
            let icon = px.v(16.0);
            let gap = px.v(10.0);
            let text_x = x + pad + icon + gap;
            let button = n.action.map(|_| (px.v(NOTICE_BUTTON_W), px.v(NOTICE_BUTTON)));
            let trailing = button.map_or(0.0, |(w, _)| w + gap);
            let text_w = (cw - (text_x - x) - pad - trailing).max(px.v(40.0));
            let lines = n.text.p.line_count(text_w);
            let folds = lines > NOTICE_FOLD_LINES;
            let shown = if folds && !n.expanded { NOTICE_FOLD_SHOW } else { lines };
            let th = shown as f32 * n.text.lh;
            let more_h = if folds { n.more.lh + px.v(4.0) } else { 0.0 };
            let block = th + more_h;
            let body = button.map_or(block, |(_, bh)| block.max(bh));
            let h = body + pad * 2.0;
            let text_y = top + pad + (body - block) / 2.0;
            if let Some(out) = out.as_deref_mut() {
                out.fill(x, top, cw, h, px.v(14.0), ColorRole::DangerWash);
                out.widget(
                    WidgetKind::Icon { name: "exclamationmark.triangle.fill".into(), color: ColorRole::DangerSoft },
                    (x + pad, text_y + (n.text.lh - icon) / 2.0, icon, icon),
                    None,
                );
                // The tail is clipped and faded like any other folded text.
                place_text_lines(&n.text, text_x, text_y, text_w, shown, px, out);
                if folds {
                    let my = text_y + th + px.v(4.0);
                    let mw = n.more.p.max_content_width();
                    place_text(&n.more, text_x, my, mw + 1.0, Some(&mut *out));
                    out.widget(WidgetKind::Disclosure { expanded: n.expanded }, (text_x, my - px.v(8.0), text_w, n.more.lh + px.v(16.0)), None);
                }
            }
            if let (Some((action, label)), Some((bw, bh)), Some(out)) = (n.action, button, out.as_deref_mut()) {
                out.widget(
                    WidgetKind::Action { action: action.into(), label: label.into() },
                    (x + cw - pad - bw, top + pad + (body - bh) / 2.0, bw, bh),
                    None,
                );
            }
            h
        }
        Content::Reply(r) => place_reply(r, px, x, top, cw, out.as_deref_mut()),
        Content::BotReply(c) => place_bot_reply(c, px, x, top, cw, out.as_deref_mut()),
        Content::Automation(a) => place_automation(a, px, x, top, cw, out.as_deref_mut()),
        Content::Backstage(b) => place_backstage(b, px, x, top, cw, out.as_deref_mut()),
        Content::ThreadChip(c) => place_thread_chip(c, px, x, top, cw, out.as_deref_mut()),
        Content::Image { reference } => {
            let side = px.v(IMAGE).min(cw);
            if let Some(out) = out.as_deref_mut() {
                out.fill(x, top, side, side, px.v(14.0), ColorRole::ChipBackground);
                out.widget(WidgetKind::Image { reference: reference.clone() }, (x, top, side, side), None);
            }
            side
        }
        Content::Visual(slot) => {
            // Until its worker has measured it: the loading line.
            let h = visual.unwrap_or(px.v(VISUAL_LOADING));
            if let Some(out) = out.as_deref_mut() {
                out.widget(WidgetKind::Visual { id: slot.id.clone() }, (x, top, cw, h), None);
            }
            h
        }
        Content::Working { since_ms, streaming } => {
            let h = px.v(WORKING);
            if let Some(out) = out.as_deref_mut() {
                out.widget(
                    WidgetKind::Working {
                        since_ms: *since_ms,
                        streaming: *streaming,
                    },
                    (x, top, cw, h),
                    None,
                );
            }
            h
        }
    };
    let content_bottom = top + body;
    let total = content_bottom + if card_last { pad_y } else { 0.0 };
    if let (Some(slice), Some(out)) = (card, out) {
        let card_y = if card_first { gap_top } else { 0.0 };
        let card_h = total - card_y;
        out.insert_card_chrome(
            boxes_before.unwrap_or(0),
            card_x,
            card_y,
            full_cw,
            card_h,
            px.v(SPEAKER_RADIUS),
            slice.corners(),
            ColorRole::SpeakerCard,
            ColorRole::SpeakerCardBorder,
        );
    }
    total
}

/// A speaker card's header: the bot's seeded wash avatar and its name,
/// centered together.
fn place_speaker_head(h: &SpeakerHead, px: Px, x: f32, top: f32, cw: f32, mut out: Option<&mut DisplayBuilder>) -> f32 {
    use geom::*;
    let avatar = px.v(SPEAKER_AVATAR);
    let height = avatar.max(h.who.lh);
    if let Some(out) = out.as_deref_mut() {
        let ay = top + (height - avatar) / 2.0;
        out.widget(WidgetKind::Avatar { seed: h.avatar.clone() }, (x, ay, avatar, avatar), None);
        let text_x = x + avatar + px.v(8.0);
        let text_w = (cw - avatar - px.v(8.0)).max(px.v(20.0));
        place_text_lines(&h.who, text_x, top + (height - h.who.lh) / 2.0, text_w, 1, px, out);
    }
    height
}

/// Draw at most `max_lines` of `t`; returns the drawn height. Overflow
/// fades instead of cutting: a one-line slot keeps the line unwrapped and
/// fades it out at the slot's right edge; a multi-line slot fades its last
/// visible line downward.
/// A reply reference: a soft card with the accent bar, who was answered over
/// one line of what they said. Both lines open the target entry.
fn place_reply(r: &ReplyRef, px: Px, x: f32, top: f32, cw: f32, mut out: Option<&mut DisplayBuilder>) -> f32 {
    use geom::*;
    let pad_y = px.v(REPLY_PAD_Y);
    let pad_x = px.v(REPLY_PAD_X);
    let bar = px.v(CARD_BAR);
    let text_x = x + bar * 2.0 + pad_x;
    let text_w = (cw - bar * 2.0 - pad_x * 2.0).max(px.v(60.0));
    let gap = px.v(2.0);
    let h = pad_y * 2.0 + r.head.lh + gap + r.excerpt.lh;
    if let Some(out) = out.as_deref_mut() {
        out.fill(x, top, cw, h, px.v(REPLY_RADIUS), ColorRole::ChipBackground);
        out.hairline(x, top, cw, h, px.v(REPLY_RADIUS), ColorRole::Rule);
        out.fill(x + px.v(1.0), top + pad_y * 0.5, bar, h - pad_y, bar, ColorRole::Accent);
        place_text_lines(&r.head, text_x, top + pad_y, text_w, 1, px, out);
        place_text_lines(&r.excerpt, text_x, top + pad_y + r.head.lh + gap, text_w, 1, px, out);
    }
    h
}

/// A bot's answer, as a card: the avatar tile and who answered over the words,
/// with the accent bar and the footer that opens the bot's conversation.
fn place_bot_reply(c: &BotReplyCard, px: Px, x: f32, top: f32, cw: f32, mut out: Option<&mut DisplayBuilder>) -> f32 {
    use geom::*;
    let pad_x = px.v(CARD_PAD_X);
    let pad_y = px.v(CARD_PAD_Y);
    let bar = px.v(CARD_BAR);
    let avatar = px.v(CARD_AVATAR);
    let text_x = x + bar * 2.0 + pad_x;
    let text_w = (cw - bar * 2.0 - pad_x * 2.0).max(px.v(80.0));
    let head_h = avatar.max(c.who.lh).max(c.label.lh);
    let gap = px.v(8.0);
    let body_h = place_text(&c.body, text_x, top, text_w, None);
    let foot_h = c.footer.lh.max(c.open.as_ref().map_or(0.0, |o| o.lh));
    let h = pad_y * 2.0 + head_h + gap + body_h + gap + foot_h;
    if let Some(out) = out.as_deref_mut() {
        out.fill(x, top, cw, h, px.v(CARD_RADIUS), ColorRole::SpeakerCard);
        out.hairline(x, top, cw, h, px.v(CARD_RADIUS), ColorRole::SpeakerCardBorder);
        out.fill(x + px.v(1.0), top + pad_y * 0.5, bar, h - pad_y, bar, ColorRole::Accent);
        let ay = top + pad_y + (head_h - avatar) / 2.0;
        out.widget(WidgetKind::Avatar { seed: c.avatar.clone() }, (text_x, ay, avatar, avatar), None);
        let lw = c.label.p.max_content_width().ceil().min(text_w * 0.4);
        let who_x = text_x + avatar + px.v(8.0);
        let who_w = (text_x + text_w - px.v(8.0) - lw - who_x).max(px.v(30.0));
        place_text_lines(&c.who, who_x, ay + (head_h - c.who.lh) / 2.0, who_w, 1, px, out);
        place_text_lines(&c.label, text_x + text_w - lw, ay + (head_h - c.label.lh) / 2.0, lw, 1, px, out);
        let by = ay + head_h + gap;
        place_text(&c.body, text_x, by, text_w, Some(&mut *out));
        let fy = by + body_h + gap;
        let mut foot_w = text_w;
        if let Some(open) = &c.open {
            let ow = open.p.max_content_width().ceil().min(text_w * 0.6);
            place_text_lines(open, text_x + text_w - ow, fy + (foot_h - open.lh) / 2.0, ow, 1, px, out);
            foot_w = (text_w - ow - px.v(8.0)).max(px.v(30.0));
        }
        place_text_lines(&c.footer, text_x, fy + (foot_h - c.footer.lh) / 2.0, foot_w, 1, px, out);
    }
    h
}

/// An automation, as a compact card: its glyph and name, its state trailing,
/// what fires it, and whose it is with the one action it still allows.
fn place_automation(a: &AutomationCard, px: Px, x: f32, top: f32, cw: f32, mut out: Option<&mut DisplayBuilder>) -> f32 {
    use geom::*;
    let pad = px.v(CARD_PAD_X);
    let pad_y = px.v(CARD_PAD_Y);
    let bar = px.v(CARD_BAR);
    let icon = px.v(CARD_ICON);
    let text_x = x + bar * 2.0 + pad;
    let text_w = (cw - bar * 2.0 - pad * 2.0).max(px.v(80.0));
    let head_h = a.name.lh.max(a.state.lh).max(icon);
    let gap = px.v(4.0);
    let trig_w = text_w;
    let trig_h = place_text(&a.trigger, text_x, top, trig_w, None).min(a.trigger.lh * 2.0);
    let meta_h = a.bot.lh.max(a.action.as_ref().map_or(0.0, |(_, l)| l.lh));
    let h = pad_y * 2.0 + head_h + gap + trig_h + gap + meta_h;
    if let Some(out) = out.as_deref_mut() {
        out.fill(x, top, cw, h, px.v(CARD_RADIUS), ColorRole::AgentCard);
        out.hairline(x, top, cw, h, px.v(CARD_RADIUS), ColorRole::AgentCardBorder);
        let ink = if a.state_color == ColorRole::Warning { ColorRole::Warning } else { ColorRole::Accent };
        out.fill(x + px.v(1.0), top + pad_y * 0.5, bar, h - pad_y, bar, ink);
        let ay = top + pad_y;
        out.widget(WidgetKind::Icon { name: "bolt.badge.clock".into(), color: ink }, (text_x, ay + (head_h - icon) / 2.0, icon, icon), None);
        let sw = a.state.p.max_content_width().ceil().min(text_w * 0.4);
        let name_x = text_x + icon + px.v(8.0);
        let name_w = (text_x + text_w - px.v(8.0) - sw - name_x).max(px.v(40.0));
        place_text_lines(&a.name, name_x, ay + (head_h - a.name.lh) / 2.0, name_w, 1, px, out);
        place_text_lines(&a.state, text_x + text_w - sw, ay + (head_h - a.state.lh) / 2.0, sw, 1, px, out);
        let ty = ay + head_h + gap;
        place_text_lines(&a.trigger, text_x, ty, trig_w, 2, px, out);
        let my = ty + trig_h + gap;
        let mut bot_w = text_w;
        if let Some((_, label)) = &a.action {
            let lw = label.p.max_content_width().ceil().min(text_w * 0.5);
            place_text_lines(label, text_x + text_w - lw, my + (meta_h - label.lh) / 2.0, lw, 1, px, out);
            bot_w = (text_w - lw - px.v(8.0)).max(px.v(30.0));
        }
        place_text_lines(&a.bot, text_x, my + (meta_h - a.bot.lh) / 2.0, bot_w, 1, px, out);
    }
    h
}

/// Backstage machinery, folded to one line: the chevron and what happened.
/// Open, the events sit under a hairline rail, each with its glyph.
fn place_backstage(b: &Backstage, px: Px, x: f32, top: f32, cw: f32, mut out: Option<&mut DisplayBuilder>) -> f32 {
    use geom::*;
    if b.thread_result {
        // A finished thread: one line that never unfolds, its optional Open
        // thread action trailing and the whole line a tap target for that chat.
        let gap = px.v(10.0);
        let action_w = b
            .open_thread
            .as_ref()
            .map_or(0.0, |open| open.action.p.max_content_width().ceil().min((cw * 0.5).max(px.v(40.0))));
        let summary_w = if action_w > 0.0 { (cw - action_w - gap).max(px.v(40.0)) } else { cw };
        let summary_h = place_text(&b.summary, x, top, summary_w, None).min(b.summary.lh);
        if let Some(out) = out.as_deref_mut() {
            place_text_lines(&b.summary, x, top, summary_w, 1, px, out);
            if let Some(open) = &b.open_thread {
                let ax = x + (cw - action_w).max(0.0);
                place_text_lines(&open.action, ax, top, action_w.max(1.0), 1, px, out);
                out.links.push(super::display::LinkHit {
                    x,
                    y: top,
                    w: cw,
                    h: summary_h,
                    url: open.url.clone(),
                    scroller: None,
                });
            }
        }
        return summary_h;
    }
    let chevron = px.v(BACKSTAGE_CHEVRON);
    let gap = px.v(7.0);
    let text_x = x + chevron + gap;
    let text_w = (cw - chevron - gap).max(px.v(80.0));
    let summary_h = place_text(&b.summary, text_x, top, text_w, None).min(b.summary.lh * 2.0);
    if let Some(out) = out.as_deref_mut() {
        out.widget(WidgetKind::Chevron { expanded: b.expanded }, (x, top + (b.summary.lh.min(summary_h) - chevron) / 2.0, chevron, chevron), None);
        out.widget(WidgetKind::Disclosure { expanded: b.expanded }, (x, top, cw, summary_h), None);
        place_text(&b.summary, text_x, top, text_w, Some(&mut *out));
    }
    if !b.expanded || b.items.is_empty() {
        return summary_h;
    }
    let icon = px.v(BACKSTAGE_ICON);
    let rail_x = x + px.v(BACKSTAGE_RAIL);
    let ix = rail_x + px.v(3.0);
    let tx = ix + icon + px.v(6.0);
    let tw = (cw - (tx - x)).max(px.v(60.0));
    let first = summary_h + px.v(6.0);
    let mut y = first;
    for item in &b.items {
        let ih = place_text(&item.text, tx, y, tw, None);
        if let Some(out) = out.as_deref_mut() {
            out.widget(WidgetKind::Icon { name: item.icon.into(), color: item.color }, (ix, y + (item.text.lh - icon) / 2.0, icon, icon), None);
            place_text(&item.text, tx, y, tw, Some(&mut *out));
        }
        y += ih + px.v(4.0);
    }
    let bottom = (y - px.v(4.0)).max(first);
    if let Some(out) = out.as_deref_mut() {
        out.fill(rail_x, first - px.v(6.0) + px.v(8.0), px.v(1.0), (bottom - first).max(0.0), px.v(0.5), ColorRole::Rule);
    }
    bottom
}

/// A thread chip: one rounded pill, its state glyph, the title and its word.
/// The whole pill opens the thread's child chat.
fn place_thread_chip(c: &ThreadChipRow, px: Px, x: f32, top: f32, cw: f32, mut out: Option<&mut DisplayBuilder>) -> f32 {
    let h = px.v(24.0);
    let pad = px.v(8.0);
    let icon_side = px.v(13.0);
    let gap = px.v(6.0);
    let max_w = cw.min(px.v(300.0));
    let icon_space = if c.icon.is_some() { icon_side + gap } else { 0.0 };
    let max_text = (max_w - pad * 2.0 - icon_space).max(px.v(24.0));
    let text_w = c.text.p.max_content_width().ceil().min(max_text);
    let w = (pad * 2.0 + icon_space + text_w).min(cw);
    if let Some(out) = out.as_deref_mut() {
        out.fill(x, top, w, h, h / 2.0, ColorRole::ChipBackground);
        out.hairline(x, top, w, h, h / 2.0, ColorRole::Rule);
        let mut tx = x + pad;
        if let Some(icon) = &c.icon {
            let iy = top + (h - icon_side) / 2.0;
            match icon {
                ThreadChipIcon::Spinner => {
                    out.widget(WidgetKind::Spinner, (tx, iy, icon_side, icon_side), None);
                }
                ThreadChipIcon::Symbol(name, color) => {
                    out.widget(WidgetKind::Icon { name: (*name).into(), color: *color }, (tx, iy, icon_side, icon_side), None);
                }
            }
            tx += icon_side + gap;
        }
        let text_y = top + (h - c.text.lh) / 2.0;
        place_text_lines(&c.text, tx, text_y, text_w.max(1.0), 1, px, out);
        out.links.push(super::display::LinkHit {
            x,
            y: top,
            w,
            h,
            url: c.open.clone(),
            scroller: None,
        });
    }
    h
}

pub(crate) fn place_text_lines(t: &PText, x: f32, y: f32, width: f32, max_lines: usize, px: Px, out: &mut DisplayBuilder) -> f32 {
    let runs_before = out.runs.len();
    let links_before = out.links.len();
    if max_lines == 1 {
        // A one-line slot keeps only its first line and never folds downward:
        // a forced break or a taller line box must not turn it into a
        // bottom-faded first line. Overflow fades at the trailing edge instead.
        let full = t.p.max_content_width();
        place_text(t, x, y, full + 1.0, Some(out));
        let limit = x + width;
        let first_baseline = y + t.base;
        let mut i = runs_before;
        while i < out.runs.len() {
            let r = &out.runs[i];
            if r.x >= limit || r.baseline > first_baseline + 0.5 {
                out.runs.remove(i);
            } else {
                i += 1;
            }
        }
        // Only the links this clamp covers: a link placed before this call
        // (an action trailing the clamped text) is not this line's to drop.
        let tail = out.links.split_off(links_before);
        out.links.extend(tail.into_iter().filter(|l| l.x < limit && l.y < y + t.lh));
        if full > width {
            let fw = px.v(geom::FADE).min(width);
            out.fade(limit - fw, y, fw, t.lh, FadeEdge::Trailing);
        }
        return t.lh;
    }
    let h = place_text(t, x, y, width, Some(out));
    let limit = y + max_lines as f32 * t.lh;
    if h > max_lines as f32 * t.lh {
        out.runs.truncate(runs_before + out.runs[runs_before..].iter().take_while(|r: &&TextRun| r.baseline < limit).count());
        let tail = out.links.split_off(links_before);
        out.links.extend(tail.into_iter().filter(|l| l.y < limit));
        out.fade(x, limit - t.lh, width, t.lh, FadeEdge::Bottom);
        return max_lines as f32 * t.lh;
    }
    h
}

fn place_user(u: &UserBubble, px: Px, x: f32, y: f32, cw: f32, out: Option<&mut DisplayBuilder>) -> f32 {
    use geom::*;
    let pad_x = px.v(BUBBLE_PAD_X);
    let pad_y = px.v(BUBBLE_PAD_Y);
    let max_w = (cw * 0.86).max(cw - px.v(56.0)).min(cw);
    let text_w = (max_w - pad_x * 2.0).max(20.0);
    let stats = u.text.p.stats(text_w);
    let folds = stats.line_count > BUBBLE_FOLD_LINES;
    let shown = if folds && !u.expanded { BUBBLE_FOLD_SHOW } else { stats.line_count };
    let text_h = shown as f32 * u.text.lh;
    let more_h = if folds { u.more.lh + px.v(4.0) } else { 0.0 };
    let bubble_w = if folds { max_w } else { stats.max_line_width.ceil() + pad_x * 2.0 };
    let bubble_h = if stats.line_count == 0 { 0.0 } else { text_h + more_h + pad_y * 2.0 };
    let side = px.v(THUMB);
    let gap = px.v(6.0);
    let pill_h = px.v(FILE_PILL);
    // Thumbnails row, then one pill per file, stacked above the bubble.
    let files_y = if u.images.is_empty() { 0.0 } else { side + gap };
    let attach_h = (files_y + u.files.len() as f32 * (pill_h + gap) - gap).max(0.0);
    let thumbs_h = if attach_h > 0.0 { attach_h + if bubble_h > 0.0 { px.v(8.0) } else { 0.0 } } else { 0.0 };
    let caption_h = u.sender.as_ref().map_or(0.0, |c| c.lh + px.v(CAPTION_GAP));
    let h = caption_h + thumbs_h + bubble_h;
    let Some(out) = out else { return h };
    // The sender caption, right-aligned over everything and never wider than
    // the bubble under it; a long title fades.
    if let Some(caption) = &u.sender {
        let under = if bubble_h > 0.0 { bubble_w } else { max_w };
        let cw_caption = caption.p.max_content_width().ceil().min(under);
        place_text_lines(caption, x + cw - cw_caption, y, cw_caption, 1, px, out);
    }
    let y = y + caption_h;
    // Thumbnails right-aligned above the bubble.
    let mut tx = x + cw - side;
    for img in u.images.iter().rev() {
        out.fill(tx, y, side, side, px.v(12.0), ColorRole::ChipBackground);
        out.widget(WidgetKind::Image { reference: img.clone() }, (tx, y, side, side), None);
        tx -= side + gap;
    }
    // Files: right-aligned icon + name pills; long names fade at the edge.
    let is = px.v(16.0);
    let inset = px.v(10.0) + is + px.v(8.0);
    let chrome = inset + px.v(12.0);
    let name_w = (max_w - chrome).max(1.0);
    let mut fy = y + files_y;
    for (icon, name) in &u.files {
        let pw = chrome + name.p.max_content_width().ceil().min(name_w);
        let fx = x + cw - pw;
        out.fill(fx, fy, pw, pill_h, px.v(12.0), ColorRole::ChipBackground);
        out.widget(WidgetKind::Icon { name: icon.clone(), color: ColorRole::TextSoft }, (fx + px.v(10.0), fy + (pill_h - is) / 2.0, is, is), None);
        place_text_lines(name, fx + inset, fy + (pill_h - name.lh) / 2.0, name_w, 1, px, out);
        fy += pill_h + gap;
    }
    if bubble_h > 0.0 {
        let bx = x + cw - bubble_w;
        let by = y + thumbs_h;
        out.fill(bx, by, bubble_w, bubble_h, px.v(BUBBLE_RADIUS).min(bubble_h / 2.0), ColorRole::UserBubble);
        place_text_lines(&u.text, bx + pad_x, by + pad_y, text_w, shown, px, out);
        if folds {
            let my = by + pad_y + text_h + px.v(4.0);
            let mw = u.more.p.max_content_width();
            place_text(&u.more, bx + pad_x, my, mw + 1.0, Some(out));
            out.widget(WidgetKind::Disclosure { expanded: u.expanded }, (bx, my - px.v(8.0), bubble_w, u.more.lh + px.v(16.0)), None);
        }
        if u.pending {
            // Faded until the host echoes it; the painter animates alpha.
            for r in out.runs.iter_mut().rev().take_while(|r| r.baseline >= by) {
                r.color = ColorRole::TextSecondary;
            }
        }
    }
    h
}

/// Heap held by a row's prepared text (diagnostics; blocks recurse).
pub(crate) fn content_heap_bytes(content: &Content) -> usize {
    fn formula_bytes(f: &zatex::Formula) -> usize {
        f.items.capacity() * std::mem::size_of::<zatex::Item>()
    }
    // The side table itself, then each formula's items.
    fn math_bytes(t: &PText) -> usize {
        t.math.capacity() * std::mem::size_of::<(usize, zatex::Formula)>() + t.math.iter().map(|(_, f)| formula_bytes(f)).sum::<usize>()
    }
    fn block(b: &PBlock) -> usize {
        match b {
            PBlock::Text(t) | PBlock::Heading(t) => t.p.heap_bytes() + math_bytes(t),
            PBlock::Code(c) => c.body.p.heap_bytes() + c.source.len() + c.label.as_ref().map_or(0, |l| l.p.heap_bytes()),
            PBlock::Math(m) => formula_bytes(&m.formula),
            PBlock::Quote(children) => children.iter().map(block).sum(),
            PBlock::List { items, .. } => items
                .iter()
                .map(|i| i.children.iter().map(block).sum::<usize>() + i.marker.as_ref().map_or(0, |m| m.p.heap_bytes()))
                .sum(),
            PBlock::Table(t) => t.cells.iter().flatten().map(|c| c.p.heap_bytes() + math_bytes(c)).sum(),
            PBlock::Rule => 0,
        }
    }
    match content {
        Content::Block(b) => block(b),
        Content::User(u) => u.sender.as_ref().map_or(0, |c| c.p.heap_bytes()) + u.text.p.heap_bytes() + u.more.p.heap_bytes() + u.files.iter().map(|(_, n)| n.p.heap_bytes()).sum::<usize>(),
        Content::Tools(t) => super::tools::heap_bytes(t),
        Content::Chip(c) => c.text.p.heap_bytes(),
        Content::Caption { text, .. } => text.p.heap_bytes(),
        Content::Notice(n) => n.text.p.heap_bytes() + n.more.p.heap_bytes(),
        Content::Reply(r) => r.head.p.heap_bytes() + r.excerpt.p.heap_bytes(),
        Content::BotReply(c) => {
            c.avatar.len()
                + c.who.p.heap_bytes()
                + c.label.p.heap_bytes()
                + c.body.p.heap_bytes()
                + c.open.as_ref().map_or(0, |o| o.p.heap_bytes())
                + c.footer.p.heap_bytes()
        }
        Content::Speaker(h) => h.avatar.len() + h.who.p.heap_bytes(),
        Content::Automation(a) => {
            a.name.p.heap_bytes() + a.trigger.p.heap_bytes() + a.state.p.heap_bytes() + a.bot.p.heap_bytes() + a.action.as_ref().map_or(0, |(_, l)| l.p.heap_bytes())
        }
        Content::Backstage(b) => {
            b.summary.p.heap_bytes()
                + b.items.iter().map(|i| i.text.p.heap_bytes()).sum::<usize>()
                + b.open_thread.as_ref().map_or(0, |o| o.action.p.heap_bytes() + o.url.len())
        }
        Content::ThreadChip(c) => c.text.p.heap_bytes() + c.open.len(),
        Content::Image { reference } => reference.len(),
        Content::Working { .. } | Content::Visual(_) => 0,
    }
}
