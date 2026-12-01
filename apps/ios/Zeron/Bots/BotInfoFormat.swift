import UIKit

/// The words and glyphs the bot information sheet shows for host ledger rows
/// (`BotThreadSummary`, `TaskSummary`, `AutomationSummary`,
/// `ReplyExpectationSummary`). Kept away from the views so the same reading is
/// used by every row, and so it can be checked without a host.
///
/// Wire statuses come from the engine and are never shown raw: each is one of
/// a fixed set (`crates/proto`), and an unknown one still reads sensibly.
enum BotInfoFormat {
    /// A thread that has finished: it belongs to the archive, not to Running.
    static let settledStatuses: Set<String> = ["completed", "failed", "cancelled"]

    static func settled(_ status: String) -> Bool {
        settledStatuses.contains(status)
    }

    // MARK: Threads (bot child threads)

    static func threadGlyph(_ status: String) -> StatusGlyph.Kind {
        switch status {
        case "running": return .spinner
        case "awaitingInput": return .dot(StatusTone.input)
        case "failed": return .dot(Palette.danger)
        case "completed": return .dot(StatusTone.done)
        default: return .dot(StatusTone.idle)
        }
    }

    static func threadWord(_ status: String) -> String {
        switch status {
        case "running": return "Working"
        case "awaitingInput": return "Needs input"
        case "failed": return "Failed"
        case "completed": return "Done"
        case "cancelled": return "Cancelled"
        case "queued": return "Queued"
        default: return status
        }
    }

    /// "4m ago · zeron" while it runs, "settled 12m ago · zeron" once it has.
    static func threadSubtitle(_ thread: BotThreadSummary, deviceName: String, now: Date = Date()) -> String {
        var parts: [String] = []
        if settled(thread.status), let at = thread.settledAtMs {
            parts.append("settled \(ago(at, now: now))")
        } else {
            parts.append(ago(thread.createdAtMs, now: now))
        }
        if let workspace = thread.workspace?.name, !workspace.isEmpty {
            parts.append(workspace)
        } else if !deviceName.isEmpty {
            parts.append(deviceName)
        }
        return parts.joined(separator: " · ")
    }

    // MARK: Tasks

    static func taskGlyph(_ task: TaskSummary) -> StatusGlyph.Kind {
        switch task.status {
        case "inProgress": return .spinner
        case "waitingUser": return .dot(Palette.warning)
        case "done": return .dot(StatusTone.done)
        case "cancelled": return .dot(StatusTone.idle)
        default: return .dot(StatusTone.input)
        }
    }

    static func taskWord(_ status: String) -> String {
        switch status {
        case "open": return "Open"
        case "inProgress": return "In progress"
        case "waitingUser": return "Waiting on you"
        case "done": return "Done"
        case "cancelled": return "Cancelled"
        default: return status
        }
    }

    /// "development · review · 12m ago", or just the age when it walks no
    /// workflow.
    static func taskSubtitle(_ task: TaskSummary, now: Date = Date()) -> String {
        var parts: [String] = []
        if let workflow = task.workflow, !workflow.isEmpty {
            if let stage = task.stage, !stage.isEmpty {
                parts.append("\(workflow) · \(stage)")
            } else {
                parts.append(workflow)
            }
        }
        parts.append(ago(task.updatedAtMs, now: now))
        return parts.joined(separator: " · ")
    }

    // MARK: Automations

    static func automationGlyph(_ automation: AutomationSummary) -> StatusGlyph.Kind {
        if automation.paused { return .dot(StatusTone.idle) }
        switch automation.status {
        case "blocked": return .dot(Palette.danger)
        case "held": return .dot(Palette.warning)
        case "paused": return .dot(StatusTone.idle)
        default: return .dot(StatusTone.working)
        }
    }

    /// The person's pause wins over whatever the host last wrote, so the row
    /// and its switch never disagree.
    static func automationWord(_ automation: AutomationSummary) -> String {
        if automation.paused { return "Paused" }
        switch automation.status {
        case "active": return "Active"
        case "paused": return "Paused"
        case "held": return "On hold"
        case "blocked": return "Blocked"
        default: return automation.status.map { $0.isEmpty ? "Active" : $0 } ?? "Active"
        }
    }

    /// The trigger in the host's own words ("every day 7:00"), then what
    /// happens next (or, paused, that nothing will).
    static func automationSubtitle(_ automation: AutomationSummary, now: Date = Date()) -> String {
        var parts: [String] = []
        if let trigger = automation.triggerText, !trigger.isEmpty {
            parts.append(trigger)
        }
        if automation.paused {
            parts.append("won't fire")
        } else if let next = automation.nextDueAtMs, next > nowMs(now) {
            parts.append("next \(until(next, now: now))")
        } else if let last = automation.lastFiredAtMs {
            parts.append("last fired \(ago(last, now: now))")
        } else if automation.status == "blocked" {
            parts.append("waiting for this host to settle")
        }
        return parts.joined(separator: " · ")
    }

    // MARK: Waiting

    /// One open wait, in the sheet's terms: reply expectations the bot holds
    /// (it waits on another bot), expectations another bot holds on it, tasks
    /// waiting on the person, and threads asking the person something.
    struct Wait: Hashable {
        enum Kind: Hashable {
            /// The bot asked another bot and is waiting for the answer.
            case asked(botId: String)
            /// Another bot asked this one.
            case askedBy(botId: String)
            /// A task whose status is `waitingUser`.
            case task(taskId: String)
            /// A thread in `awaitingInput`.
            case thread(chatId: String)
        }

        let id: String
        let kind: Kind
        let title: String
        let detail: String
        let since: Date
        let overdue: Bool
    }

    /// An open reply expectation in the sheet's terms. `mine` is whether this
    /// bot is the sender (waiting on another bot) rather than the recipient
    /// (another bot is waiting on it).
    static func replyWait(
        _ expectation: ReplyExpectationSummary,
        botId: String,
        handle: (String) -> String,
        now: Date = Date()
    ) -> Wait {
        let mine = expectation.senderBotId == botId
        let otherId = mine ? expectation.recipientBotId : expectation.senderBotId
        let other = "@\(handle(otherId))"
        let title = expectation.subject.isEmpty ? expectation.body : expectation.subject
        var detail = mine ? "Waiting on \(other)" : "\(other) is waiting on this bot"
        detail += " · \(ago(expectation.createdAtMs, now: now))"
        if expectation.checkAtMs <= nowMs(now) {
            detail += " · check due"
        }
        return Wait(
            id: expectation.expectationId,
            kind: mine ? .asked(botId: otherId) : .askedBy(botId: otherId),
            title: title.isEmpty ? "Question to \(other)" : title,
            detail: detail,
            since: Date(timeIntervalSince1970: Double(expectation.createdAtMs) / 1000),
            overdue: expectation.checkAtMs <= nowMs(now)
        )
    }

    static func taskWait(_ task: TaskSummary) -> Wait {
        Wait(
            id: "task:\(task.taskId)",
            kind: .task(taskId: task.taskId),
            title: task.title,
            detail: "Task · waiting on you · \(ago(task.updatedAtMs))",
            since: Date(timeIntervalSince1970: Double(task.updatedAtMs) / 1000),
            overdue: false
        )
    }

    static func threadWait(_ thread: BotThreadSummary, deviceName: String = "") -> Wait {
        var detail = ["Thread · asking you", ago(thread.createdAtMs)]
        if let workspace = thread.workspace?.name, !workspace.isEmpty {
            detail.append(workspace)
        } else if !deviceName.isEmpty {
            detail.append(deviceName)
        }
        return Wait(
            id: "thread:\(thread.threadId)",
            kind: .thread(chatId: thread.childChatId),
            title: thread.title,
            detail: detail.joined(separator: " · "),
            since: Date(timeIntervalSince1970: Double(thread.createdAtMs) / 1000),
            overdue: false
        )
    }

    // MARK: Time

    static func nowMs(_ now: Date) -> Int64 {
        Int64((now.timeIntervalSince1970 * 1000).rounded())
    }

    /// "now", "5m ago", "3h ago", "2d ago".
    static func ago(_ atMs: Int64, now: Date = Date()) -> String {
        let seconds = max(0, Int((nowMs(now) - atMs) / 1000))
        if seconds < 60 { return "now" }
        if seconds < 3600 { return "\(seconds / 60)m ago" }
        if seconds < 86_400 { return "\(seconds / 3600)h ago" }
        return "\(seconds / 86_400)d ago"
    }

    /// "in 5m", "in 3h", "in 2d".
    static func until(_ atMs: Int64, now: Date = Date()) -> String {
        let seconds = max(0, Int((atMs - nowMs(now)) / 1000))
        if seconds < 60 { return "in <1m" }
        if seconds < 3600 { return "in \(seconds / 60)m" }
        if seconds < 86_400 { return "in \(seconds / 3600)h" }
        return "in \(seconds / 86_400)d"
    }
}
