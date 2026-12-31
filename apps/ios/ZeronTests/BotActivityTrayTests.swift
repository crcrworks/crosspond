import XCTest
@testable import Zeron

/// The composer's bot activity tray model (issue #674): scoped task threads
/// keep their attached order and the strip counts tasks/threads as activity.
final class BotActivityTrayTests: XCTestCase {
    private func thread(_ id: String, chat: String, status: String = "running") -> BotThreadSummary {
        BotThreadSummary(
            threadId: id, botId: "b", parentChatId: "c", parentTurnId: "u",
            childChatId: chat, deviceId: "d", title: id, brief: "", harness: nil,
            model: nil, workspace: nil, status: status, createdAtMs: 1, settledAtMs: nil,
            resultTurnId: nil, chipChatId: nil, chipTurnId: nil, subbotId: nil, reasoning: nil,
            messageId: "", updatedAtMs: nil
        )
    }

    private func task(_ id: String, threads: [TaskThread], status: String = "inProgress", open: Bool = true) -> TaskSummary {
        TaskSummary(
            taskId: id, botId: "b", parentChatId: "c", parentTurnId: nil, title: id,
            status: status, open: open, workflow: nil, stage: nil, threads: threads,
            createdAtMs: 1, updatedAtMs: 2, closedAtMs: nil
        )
    }

    func testTaskListsItsAttachedThreadsInOrderAndSkipsUnknownOnes() {
        let t1 = thread("t1", chat: "c1")
        let t2 = thread("t2", chat: "c2", status: "completed")
        let attached = task("k1", threads: [
            TaskThread(threadId: "t2", chatId: "c2", addedAtMs: 1),
            TaskThread(threadId: "missing", chatId: "c3", addedAtMs: 2),
            TaskThread(threadId: "t1", chatId: "c1", addedAtMs: 3),
        ])
        let model = BotActivityTrayModel(tasks: [attached], threads: [t1, t2], openThreads: [t1], online: true, loaded: true)
        XCTAssertEqual(model.threads(for: attached).map(\.threadId), ["t2", "t1"])
        XCTAssertTrue(model.openThreads.isEmpty, "a thread held by an open task is not loose")
    }

    /// Repro: the Threads tray lists no thread an open task already holds.
    func testOpenThreadsDropThreadsHeldByOpenTasks() {
        let held = thread("t1", chat: "c1")
        let loose = thread("t2", chat: "c2")
        let attached = task("k1", threads: [TaskThread(threadId: "t1", chatId: "c1", addedAtMs: 1)])
        let model = BotActivityTrayModel(
            tasks: [attached],
            threads: [held, loose],
            openThreads: [held, loose],
            online: true,
            loaded: true
        )
        XCTAssertEqual(model.openThreads.map(\.threadId), ["t2"])
    }

    /// A closed task draws no rows, so its threads stay loose.
    func testClosedTaskDoesNotHoldItsThreads() {
        let held = thread("t1", chat: "c1")
        let closed = task("k1", threads: [TaskThread(threadId: "t1", chatId: "c1", addedAtMs: 1)], status: "cancelled", open: false)
        let model = BotActivityTrayModel(
            tasks: [closed],
            threads: [held],
            openThreads: [held],
            online: true,
            loaded: true
        )
        XCTAssertEqual(model.openThreads.map(\.threadId), ["t1"])
    }

    @MainActor
    func testStripEmptyOnlyWithoutTasksOrThreads() {
        var state = CompanionStrip.State()
        XCTAssertTrue(state.isEmpty)
        state.tasks = 1
        XCTAssertFalse(state.isEmpty)
        state = CompanionStrip.State()
        state.threads = 1
        XCTAssertFalse(state.isEmpty)
    }

    @MainActor
    func testTasksChipSpinsWhileInProgressAndWaitingWins() {
        let strip = CompanionStrip()
        var state = CompanionStrip.State()
        state.tasks = 1
        state.inProgress = 1
        strip.apply(state)
        let tasks = chip("chip-tasks", in: strip)
        XCTAssertNotNil(tasks)
        XCTAssertTrue(hasSpinner(in: tasks), "an in-progress task spins the Tasks chip")
        state.waitingTasks = 1
        strip.apply(state)
        XCTAssertFalse(hasSpinner(in: tasks), "waiting on the person keeps the warning dot")
    }

    @MainActor
    private func chip(_ id: String, in view: UIView) -> UIView? {
        if view.accessibilityIdentifier == id { return view }
        for child in view.subviews {
            if let found = chip(id, in: child) { return found }
        }
        return nil
    }

    @MainActor
    private func hasSpinner(in view: UIView?) -> Bool {
        guard let view else { return false }
        if let glyph = view as? StatusGlyph, !glyph.isHidden, glyph.kind == .spinner { return true }
        return view.subviews.contains { hasSpinner(in: $0) }
    }
}
