import Foundation

/// What one bot's home row says about it.
///
/// The Bots section is where a bot lives on the phone (ADR 0033): its
/// conversation is not listed again among the chats, and neither are the
/// threads it started. The row itself is the bot's identity and where it runs;
/// what it is doing is its chat rows' news, and the section's own summary
/// reads the bot's state from the same facts (issues #575, #591).
struct BotRowVM: Hashable {
    /// What the bot overall is doing, most urgent first: a question for the
    /// person, a failure, work under way, nothing (idle), a host that cannot
    /// be reached. A bot's row no longer draws it (issue #591); the section's
    /// summary does.
    enum State: Hashable {
        case needsInput
        case failed
        case working
        case idle
        case offline
    }

    let id: String
    let name: String
    /// The `@handle` a mention resolves through.
    let handle: String
    /// Wire harness id its turns run on (`claude-code`).
    let harness: String
    let deviceId: String
    let deviceName: String?
    let deviceOnline: Bool
    /// Its one persistent conversation; nil until it has been made.
    let conversationChatId: String?
    /// Its conversation's last move, seconds since the epoch (0 without one).
    let lastActivity: TimeInterval
    let state: State
    /// Its user-facing chats — the main conversation first, then the
    /// additional ones newest first: the rows the home tree hangs under the
    /// bot's row (ADR 0045, issue #227, and the desktop sidebar's chat rows).
    /// A thread it started is never one of them (ADR 0043).
    let children: [BotChildRowVM]

    /// Something it started waits on the person.
    var needsYou: Bool { state == .needsInput || state == .failed }

    var stateLabel: String { state.label }

    /// Its second line: where it runs. What it has under way is its chats'
    /// to say, not its identity row's (issue #591).
    var subline: String {
        deviceName.map { "\(harness) @ \($0)" } ?? harness
    }
}

extension BotRowVM.State {
    /// Its word at the row's trailing edge (the same words the chats use).
    var label: String {
        switch self {
        case .needsInput: "Input"
        case .failed: "Failed"
        case .working: "Working"
        case .idle: "Idle"
        case .offline: "Offline"
        }
    }
}

/// One of a bot's user-facing chats — its main conversation or an additional
/// one — drawn as an indented row under the bot's own (issue #227, ADR 0045).
///
/// It carries the same row state an ordinary chat does — its title, what it is
/// doing, whether it is unseen, how many threads it runs — but it is the bot's
/// chat, not one of the person's own: it never appears in the Chats lists.
struct BotChildRowVM: Hashable {
    /// The one count at a chat row's far edge (the mock's badge): failure
    /// beats a question, a question beats unseen, unseen beats work under way.
    /// Where several apply, only the first is shown; where none do, no badge.
    /// Only a chat row draws one (issue #585); a bot's own row ends at its
    /// state word.
    enum Badge: Hashable {
        case failed(Int)
        case needsInput(Int)
        case unread(Int)
        case running(Int)

        var count: Int {
            switch self {
            case let .failed(n), let .needsInput(n), let .unread(n), let .running(n): n
            }
        }
    }

    let id: String
    let title: String
    /// `harness @ device` and the threads it runs, or — on a host that cannot
    /// be reached — when it was last known.
    let subline: String
    let state: BotRowVM.State
    /// What its trailing edge counts: a failure, a question, or unseen work.
    /// Nothing on an offline host's row (that would claim live state).
    let badge: Badge?
    let unseen: Bool
    /// Its own last-move label (`12m`), the idle row's corner.
    let timeLabel: String
    let lastActivity: TimeInterval

    var stateLabel: String { state.label }

    /// How many children are drawn before the rest fold under "N more".
    static let shownWhenCollapsed = 3
}

/// One synced chat as the bot tree classifies it, from the fields
/// `SessionRow` already carries (ADR 0037).
struct BotChatRow: Hashable {
    let id: String
    let botId: String?
    let title: String
    let harness: String?
    let deviceName: String?
    /// The device that runs it: a bot id may repeat across devices (the
    /// built-in Settings bot), so `+` only reuses an empty chat on the bot's
    /// own device (issue #618).
    let deviceId: String
    /// When it was made, seconds since the epoch: the newest empty chat is
    /// the one `+` opens (ADR 0044, issue #212).
    let createdAt: TimeInterval
    /// Its bot's main conversation (the bot's row itself, ADR 0045).
    let isBotConversation: Bool
    /// A chat the person talks to the bot in (the main one, or another).
    let isBotUserChat: Bool
    /// A thread the bot started: never a row (ADR 0043).
    let isBotChildThread: Bool
    /// The chat it reports to (a thread's is the bot's conversation).
    let parentChatId: String?
    /// Put away by the person: no longer drawn in the tree (the desktop reads
    /// only non-archived chats), but still theirs to find in Archived.
    let archived: Bool
    /// Nothing has been said in it yet (no `lastMessageAt`): hidden from the
    /// tree until its first message, and opened by `+` instead of making
    /// another (ADR 0044, issues #212, #672).
    let empty: Bool
    let activity: BotActivity
    let timeLabel: String
}

/// What one of a bot's chats is doing, as the home row counts it.
struct BotActivity: Hashable {
    var needsInput = false
    var failed = false
    var working = false
    /// Settled and not looked at since (its chat's own `unseen`).
    var unseen = false
    var lastActivity: TimeInterval = 0
}

/// A thread the bot started, as its row's ledger or its child chat says it
/// stands.
struct BotThreadSignal: Hashable {
    /// The child chat, when one is known (the ledger names it).
    var chatId: String?
    var activity: BotActivity
}

/// What the workspace and the host's ledger say about one bot, ready to be
/// read as a row.
struct BotRowInput: Hashable {
    var botId: String
    var name: String
    var handle: String
    var harness: String
    var deviceId: String
    var deviceName: String?
    var deviceOnline: Bool
    var archived = false
    var conversationChatId: String?
    /// Its conversation's state; nil before it has one, or before its row
    /// reached this device.
    var conversation: BotActivity?
    var threads: [BotThreadSignal] = []
}

/// The home page's Bots section, derived from what the phone already has.
///
/// Pure and synchronous: the same inputs give the same rows, so the list
/// diffing can treat a row as unchanged (and a test can read the priority
/// rules without a host).
enum BotRows {
    /// One row per live bot, in registry order (creation order, as the desktop
    /// sidebar lists them), each carrying the additional chats `chats`
    /// classifies as its own (issue #227).
    ///
    /// An archived bot gets no row (issue #698): like the desktop sidebar —
    /// which splits archived bots into Settings → Archived
    /// (`apps/zgx/src/sessions.rs` `bots_values()`) — the home Bots list is
    /// the live list only. Its conversation stays reachable as a chat, and
    /// the dashboard still resolves it by id; it just isn't listed.
    static func rows(_ inputs: [BotRowInput], chats: [BotChatRow] = []) -> [BotRowVM] {
        inputs.filter { !$0.archived }.map { row($0, chats: chats) }
    }

    static func row(_ input: BotRowInput, chats: [BotChatRow] = []) -> BotRowVM {
        let threads = input.threads
        let conversation = input.conversation
        let children = children(of: input, chats: chats)
        // What the section's summary needs: whether anything the bot owns is
        // asking or has failed, and whether anything runs now. The counts
        // themselves belong to the chats under it (issue #585), which work out
        // their own.
        let asking = (conversation?.needsInput == true ? 1 : 0)
            + threads.filter(\.activity.needsInput).count
            + children.filter { $0.state == .needsInput }.count
        let failed = (conversation?.failed == true ? 1 : 0)
            + threads.filter(\.activity.failed).count
            + children.filter { $0.state == .failed }.count
        let running = threads.filter(\.activity.working).count
            + children.filter { $0.state == .working }.count
        let workingNow = running > 0 || conversation?.working == true

        let state: BotRowVM.State
        if !input.deviceOnline {
            // A host that cannot be reached: its last state is history, and
            // nothing on the row can be acted on from here.
            state = .offline
        } else {
            if asking > 0 {
                state = .needsInput
            } else if failed > 0 {
                state = .failed
            } else if workingNow {
                state = .working
            } else {
                state = .idle
            }
        }

        return BotRowVM(
            id: input.botId,
            name: input.name,
            handle: input.handle,
            harness: input.harness,
            deviceId: input.deviceId,
            deviceName: input.deviceName,
            deviceOnline: input.deviceOnline,
            conversationChatId: input.conversationChatId,
            lastActivity: conversation?.lastActivity ?? 0,
            state: state,
            children: children
        )
    }

    /// The bot's user-facing chats — its main conversation first, then the
    /// additional ones newest first: the rows the home tree draws under its
    /// row (issue #227, ADR 0045; issue #651 puts the main conversation here
    /// too, as the desktop sidebar does).
    ///
    /// A thread the bot started is never a row at all (ADR 0043). The order
    /// after the main conversation is the chats' own: last activity, newest
    /// first, then id — the same rule the Chats list uses, so no second
    /// grouping rule exists. An archived chat is not one of these: like the
    /// desktop tree, the branch reads only chats still in play (it stays
    /// reachable from Archived). An empty chat is not a row until its first
    /// message (issue #672), though `+` still finds it to reopen.
    static func children(of input: BotRowInput, chats: [BotChatRow]) -> [BotChildRowVM] {
        let candidates = chats.filter { chat in
            chat.botId == input.botId
                && chat.isBotUserChat
                && !chat.archived
                && !chat.empty
        }
        let isMain: (BotChatRow) -> Bool = { chat in
            chat.isBotConversation || chat.id == input.conversationChatId
        }
        return candidates
            .sorted { a, b in
                let am = isMain(a)
                let bm = isMain(b)
                if am != bm { return am }
                return a.activity.lastActivity == b.activity.lastActivity
                    ? a.id < b.id
                    : a.activity.lastActivity > b.activity.lastActivity
            }
            .map { child($0, online: input.deviceOnline, chats: chats) }
    }

    /// The newest empty user-facing chat of a bot on its own device, if one
    /// exists: the chat `+` opens rather than making another (ADR 0044, issue
    /// #212). Archived chats are included, as desktop `chats_of` includes
    /// them: archiving an empty chat does not retire it from reuse.
    static func newestEmptyChat(botId: String, deviceId: String, chats: [BotChatRow]) -> BotChatRow? {
        chats
            .filter {
                $0.botId == botId
                    && $0.isBotUserChat
                    && $0.deviceId == deviceId
                    && $0.empty
            }
            .sorted { a, b in
                a.createdAt == b.createdAt ? a.id < b.id : a.createdAt > b.createdAt
            }
            .first
    }

    static func child(_ chat: BotChatRow, online: Bool, chats: [BotChatRow]) -> BotChildRowVM {
        // What it runs now, as the synced rows know it: the chats reporting
        // to it that are at work (a delegated subagent, a thread it started).
        // The bot's own threads report to its main conversation, so they stay
        // on the bot's row.
        let running = chats.filter { $0.parentChatId == chat.id && $0.activity.working }.count
        var subline = chat.harness.map { harness in
            chat.deviceName.map { "\(harness) @ \($0)" } ?? harness
        } ?? chat.deviceName ?? ""
        if online, running > 0 {
            subline += " · \(running) thread\(running == 1 ? "" : "s")"
        }
        let state: BotRowVM.State
        let badge: BotChildRowVM.Badge?
        if !online {
            // Nothing on an offline host's row can be acted on from here: no
            // count, and its second line says when it was last known.
            state = .offline
            badge = nil
            subline = chat.timeLabel
        } else {
            if chat.activity.needsInput {
                state = .needsInput
            } else if chat.activity.failed {
                state = .failed
            } else if chat.activity.working {
                state = .working
            } else {
                state = .idle
            }
            if chat.activity.failed {
                badge = .failed(1)
            } else if chat.activity.needsInput {
                badge = .needsInput(1)
            } else if chat.activity.unseen {
                badge = .unread(1)
            } else {
                badge = nil
            }
        }
        return BotChildRowVM(
            id: chat.id,
            title: chat.title,
            subline: subline,
            state: state,
            badge: badge,
            unseen: chat.activity.unseen,
            timeLabel: chat.timeLabel,
            lastActivity: chat.activity.lastActivity
        )
    }

    /// Whether a chat belongs in the ordinary Chats lists. A bot's
    /// conversation is its bot's row, an additional chat of its hangs under
    /// that row (issue #227), and a thread it started is that row's count —
    /// none of them is a chat of the person's own.
    static func listsAmongChats(isBotConversation: Bool, isBotUserChat: Bool, isBotChildThread: Bool) -> Bool {
        !isBotConversation && !isBotUserChat && !isBotChildThread
    }

    /// Whether a chat belongs in the Archived shelf. An additional chat of a
    /// bot keeps that shelf: once archived it leaves the tree (issue #227),
    /// and this is where the person still finds it. The bot's main
    /// conversation stays its bot's row, and a thread it started is never a
    /// row at all (ADR 0043).
    static func listsAmongArchived(isBotConversation: Bool, isBotUserChat: Bool, isBotChildThread: Bool) -> Bool {
        !isBotConversation && !isBotChildThread
    }

    /// Its conversation's state, from the synced chat row's host-reported
    /// indicator (`waiting` still reads as work under way: the row's person
    /// signal there is its `waiting_on`).
    static func activity(indicator: ChatIndicator, unseen: Bool, lastActivity: TimeInterval) -> BotActivity {
        switch indicator {
        case .awaitingInput:
            return BotActivity(needsInput: true, unseen: unseen, lastActivity: lastActivity)
        case .errored:
            return BotActivity(failed: true, unseen: unseen, lastActivity: lastActivity)
        case .working, .waiting:
            return BotActivity(working: true, unseen: unseen, lastActivity: lastActivity)
        case .completed, .idle:
            return BotActivity(unseen: unseen, lastActivity: lastActivity)
        }
    }

    /// A thread's state, from its host ledger row's wire status
    /// (`queued`/`running`/`awaitingInput`/`completed`/`failed`/`cancelled`).
    static func activity(status: String) -> BotActivity {
        switch status {
        case "awaitingInput": return BotActivity(needsInput: true)
        case "failed": return BotActivity(failed: true)
        case "running", "queued": return BotActivity(working: true)
        default: return BotActivity()
        }
    }

    /// A chat's own `unseen` rides on the thread the ledger also names, so a
    /// settled thread the person has not read still counts as unseen.
    static func activity(status: String, synced: BotActivity?) -> BotActivity {
        var a = activity(status: status)
        if let synced {
            a.unseen = synced.unseen
            a.lastActivity = synced.lastActivity
            // The chat's indicator is the engine's own reading of the same
            // run: it wins where the ledger has nothing to say (an old host
            // whose ledger predates a status).
            if a.needsInput || a.failed || a.working { return a }
            return synced
        }
        return a
    }
}
