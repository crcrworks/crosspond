import Foundation

/// What one bot's home row says about it.
///
/// The Bots section is where a bot lives on the phone (ADR 0033): its
/// conversation is not listed again among the chats, and neither are the
/// threads it started. The row is the one place that answers "who is working,
/// who needs me", from what the registry already carries (the bot's own row
/// and its chats) and, when the host answers, its thread ledger.
struct BotRowVM: Hashable {
    /// What the row's trailing edge says, most urgent first: a question for
    /// the person, a failure, work under way, nothing (idle), a host that
    /// cannot be reached. An offline host's row keeps the last thing known
    /// but reads `offline` — nothing on it can be acted on from here.
    enum State: Hashable {
        case needsInput
        case failed
        case working
        case idle
        case offline
    }

    /// The one count at its far edge (the mock's badge): failure beats a
    /// question, a question beats unseen, unseen beats work under way. Where
    /// several apply, only the first is shown; where none do, no badge.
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
    /// It steps aside (its row is drawn quieter).
    let archived: Bool
    /// Its conversation's last move, seconds since the epoch (0 without one).
    let lastActivity: TimeInterval
    /// Threads it started that run now (its ledger's, its child chats').
    let runningThreads: Int
    let state: State
    let badge: Badge?
    /// Stable tone for its monogram (the registry carries no colour).
    let colorIndex: Int

    /// Something it started waits on the person.
    var needsYou: Bool { state == .needsInput || state == .failed }

    var stateLabel: String {
        switch state {
        case .needsInput: "Input"
        case .failed: "Failed"
        case .working: "Working"
        case .idle: "Idle"
        case .offline: "Offline"
        }
    }

    /// Its second line: where it runs, and what it has under way.
    var subline: String {
        var s = deviceName.map { "\(harness) @ \($0)" } ?? harness
        if runningThreads > 0 { s += " · \(runningThreads) thread\(runningThreads == 1 ? "" : "s")" }
        return s
    }

    /// The monogram on its tile (`HE`, `AT`): the first letters of its name's
    /// first two words, or its first two letters.
    var initials: String {
        let words = name.split(whereSeparator: { $0 == " " || $0 == "-" || $0 == "_" })
        if words.count > 1 {
            return String(words.prefix(2).compactMap(\.first)).uppercased()
        }
        return String((words.first ?? Substring(name)).prefix(2)).uppercased()
    }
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
    /// One row per bot, in registry order (creation order, as the desktop
    /// sidebar lists them).
    static func rows(_ inputs: [BotRowInput]) -> [BotRowVM] {
        inputs.map(row)
    }

    static func row(_ input: BotRowInput) -> BotRowVM {
        let threads = input.threads
        let conversation = input.conversation
        let asking = (conversation?.needsInput == true ? 1 : 0) + threads.filter(\.activity.needsInput).count
        let failed = (conversation?.failed == true ? 1 : 0) + threads.filter(\.activity.failed).count
        let running = threads.filter(\.activity.working).count
        let unseen = (conversation?.unseen == true ? 1 : 0) + threads.filter(\.activity.unseen).count
        let workingNow = running > 0 || conversation?.working == true

        let state: BotRowVM.State
        let badge: BotRowVM.Badge?
        if !input.deviceOnline {
            // A host that cannot be reached: its last state is history, and
            // nothing on the row can be acted on from here.
            state = .offline
            badge = nil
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
            if failed > 0 {
                badge = .failed(failed)
            } else if asking > 0 {
                badge = .needsInput(asking)
            } else if unseen > 0 {
                badge = .unread(unseen)
            } else if running > 0 {
                badge = .running(running)
            } else {
                badge = nil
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
            archived: input.archived,
            lastActivity: conversation?.lastActivity ?? 0,
            runningThreads: running,
            state: state,
            badge: badge,
            colorIndex: colorIndex(for: input.botId)
        )
    }

    /// Whether a chat belongs in the ordinary Chats lists. A bot's
    /// conversation is its bot's row, and a thread it started is that row's
    /// count — neither is a chat of the person's own.
    static func listsAmongChats(isBotConversation: Bool, isBotChildThread: Bool) -> Bool {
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

    /// The monogram tone: the desktop's project palette, picked by a hash of
    /// the bot's id so a bot keeps its colour across launches and devices.
    static func colorIndex(for id: String) -> Int {
        var hash: UInt32 = 2_166_136_261
        for byte in id.utf8 {
            hash ^= UInt32(byte)
            hash = hash &* 16_777_619
        }
        return Int(hash % 8)
    }
}
