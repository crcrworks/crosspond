import UIKit

/// How a bot-ledger row reads: the states the desktop tints, in one place for
/// the bar's chips and the task sheet.
enum BotActivityStatus: Equatable {
    /// Owed, not started (`open` task, `queued` thread).
    case owed
    case working
    case waiting
    case done
    case failed
    case cancelled

    /// A task's wire status: `open`, `inProgress`, `waitingUser`, `done`,
    /// `cancelled`.
    init(task status: String) {
        switch status {
        case "inProgress": self = .working
        case "waitingUser": self = .waiting
        case "done": self = .done
        case "cancelled": self = .cancelled
        default: self = .owed
        }
    }

    /// A child thread's wire status: `queued`, `running`, `awaitingInput`,
    /// `completed`, `failed`, `cancelled`.
    init(thread status: String) {
        switch status {
        case "running": self = .working
        case "awaitingInput": self = .waiting
        case "completed": self = .done
        case "failed": self = .failed
        case "cancelled": self = .cancelled
        default: self = .owed
        }
    }

    /// The word the sheet spells out (chips only show a glyph and an age).
    var word: String {
        switch self {
        case .owed: "Open"
        case .working: "Working"
        case .waiting: "Waiting for you"
        case .done: "Done"
        case .failed: "Failed"
        case .cancelled: "Cancelled"
        }
    }

    var tone: UIColor {
        switch self {
        case .owed, .cancelled: Palette.tertiary
        case .working: Palette.accent
        case .waiting: Palette.warning
        case .done: Palette.success
        case .failed: Palette.danger
        }
    }

    /// The glyph the sidebar and sessions list use for the same state.
    var glyph: StatusGlyph.Kind {
        switch self {
        case .working: .spinner
        // A dot reads as "still nothing"; the mock draws a question mark, which
        // is the one state that is waiting on the reader.
        case .waiting: .symbol("questionmark", Palette.warning)
        case .done: .check(Palette.success)
        case .failed: .dot(Palette.danger)
        case .owed, .cancelled: .dot(Palette.tertiary)
        }
    }
}

/// Ages as the phone shows them: a duration in its shortest useful unit, so a
/// 29pt chip can carry one.
enum BotActivityTime {
    /// "now" / "12m" / "4h" / "2d" / "3w".
    static func short(_ interval: TimeInterval) -> String {
        let seconds = max(0, interval)
        if seconds < 60 { return "now" }
        let minutes = Int(seconds / 60)
        if minutes < 60 { return "\(minutes)m" }
        let hours = minutes / 60
        if hours < 24 { return "\(hours)h" }
        let days = hours / 24
        if days < 7 { return "\(days)d" }
        return "\(days / 7)w"
    }

    /// How long ago `ms` was ("now", "12m").
    static func since(_ ms: Int64, now: Date = Date()) -> String {
        short(now.timeIntervalSince1970 - TimeInterval(ms) / 1000)
    }

    /// "just now" / "12m ago".
    static func ago(_ ms: Int64, now: Date = Date()) -> String {
        let text = since(ms, now: now)
        return text == "now" ? "just now" : "\(text) ago"
    }
}

/// Which of a bot's threads belong to one of its chats (issue #651): the
/// threads it started from that chat, and the ones whose chip is anchored to
/// that chat (`chipChatId`, a run's reviewer that lives under the chat doing
/// the work but reports in the conversation turn that started the task).
enum BotThreadFilter {
    static func threads(_ threads: [BotThreadSummary], for chatId: String) -> [BotThreadSummary] {
        threads.filter { $0.parentChatId == chatId || $0.chipChatId == chatId }
    }

    /// Child chats still-owed tasks hold: their threads stand under their task,
    /// never as loose rows of the Threads tray or Running list (desktop
    /// `lanes.luau` and `bot_info.luau`).
    static func heldChatIds(tasks: [TaskSummary]) -> Set<String> {
        Set(tasks.filter { $0.open }.flatMap { $0.threads.map(\.chatId) })
    }

    static func loose(_ threads: [BotThreadSummary], tasks: [TaskSummary]) -> [BotThreadSummary] {
        let held = heldChatIds(tasks: tasks)
        guard !held.isEmpty else { return threads }
        return threads.filter { !held.contains($0.childChatId) }
    }
}

/// A bot conversation's device-local context: the tasks it holds, the child
/// threads it started, and the workflow runs those tasks walk. These are host
/// ledger rows read over `ListTasks` / `ListBotThreads` / `ListWorkflowRuns`
/// per `device_id` — never synced, so they are read afresh when the
/// conversation opens, when the workspace moves and on foreground.
@MainActor
final class BotActivityStore {
    struct Snapshot {
        var tasks: [TaskSummary] = []
        var threads: [BotThreadSummary] = []
        var runs: [String: WorkflowRunSummary] = [:]
        var loaded = false
    }

    let bot: BotSummary
    /// The bot's own conversation: the runs a task's workflow belongs to.
    let chatId: String
    /// Called on the main queue after a read lands.
    var onChange: (() -> Void)?

    private(set) var snapshot = Snapshot()
    private weak var app: AppModel?
    private var generation = 0
    private var lastRead = Date.distantPast
    private var reading = false
    /// A forced read asked for while one was in flight (a foreground return
    /// that must not be lost to the read it landed in the middle of).
    private var pending = false

    init(app: AppModel, bot: BotSummary, chatId: String) {
        self.app = app
        self.bot = bot
        self.chatId = chatId
    }

    /// What the strip lists: threads still someone's to watch. A completed or
    /// cancelled thread leaves at once (the desktop's `is_open`); a failed one
    /// stays until the host has handed its result back to the bot
    /// (`result_turn_id` set), the same "still owes" reading as `BotThread`.
    var openThreads: [BotThreadSummary] {
        let open = snapshot.threads.filter { thread in
            switch BotActivityStatus(thread: thread.status) {
            case .done, .cancelled: false
            case .failed: thread.resultTurnId == nil
            case .owed, .working, .waiting: true
            }
        }
        return BotThreadFilter.loose(open, tasks: snapshot.tasks)
    }

    /// The tasks the conversation owes, newest first, as the host read them.
    var openTasks: [TaskSummary] { snapshot.tasks }

    /// Whether the bot's own device is reachable: the phone can still show
    /// what it last read, but nothing it reads now is fresh.
    var deviceOnline: Bool {
        guard let app else { return false }
        if app.connectivity?.state == .offline { return false }
        if let host = app.hostOptions.first(where: { $0.id == bot.deviceId }) { return host.online }
        return app.row(chatId)?.deviceOnline ?? true
    }

    func run(for task: TaskSummary) -> WorkflowRunSummary? {
        snapshot.runs[task.taskId]
    }

    /// The task's threads, in the order the task attached them.
    func threads(for task: TaskSummary) -> [BotThreadSummary] {
        let byId = Dictionary(snapshot.threads.map { ($0.threadId, $0) }, uniquingKeysWith: { first, _ in first })
        return task.threads.compactMap { byId[$0.threadId] }
    }

    /// Read the ledgers. A streaming turn fires session changes for every
    /// frame, so ordinary reads are spaced out; `force` is for arriving and
    /// for returning to the foreground.
    func refresh(force: Bool = false) {
        guard !reading else {
            if force { pending = true }
            return
        }
        let now = Date()
        guard force || now.timeIntervalSince(lastRead) >= 2 else { return }
        lastRead = now
        guard let client = app?.client else { return }
        generation += 1
        let generation = generation
        let device = bot.deviceId
        let botId = bot.botId
        let chatId = chatId
        reading = true
        Task { @MainActor [weak self] in
            // An old engine has no ledger to answer with, and a host that is
            // away answers with nothing: either way the last rows stand.
            let tasks = try? await client.listTasks(deviceId: device, botId: botId, chatId: chatId, open: true)
            let threads = try? await client.listBotThreads(deviceId: device, botId: botId, chatId: chatId)
            let runs = try? await client.listWorkflowRuns(deviceId: device, chatId: chatId, active: true)
            guard let self else { return }
            self.reading = false
            guard self.generation == generation else { return }
            if let tasks { self.snapshot.tasks = tasks }
            if let threads { self.snapshot.threads = BotThreadFilter.threads(threads, for: chatId) }
            if let runs {
                self.snapshot.runs = Dictionary(runs.map { ($0.taskId, $0) }, uniquingKeysWith: { first, _ in first })
            }
            self.snapshot.loaded = true
            self.onChange?()
            if self.pending {
                self.pending = false
                self.refresh(force: true)
            }
        }
    }
}
