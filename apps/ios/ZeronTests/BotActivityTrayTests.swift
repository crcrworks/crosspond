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

    private func task(_ id: String, threads: [TaskThread]) -> TaskSummary {
        TaskSummary(
            taskId: id, botId: "b", parentChatId: "c", parentTurnId: nil, title: id,
            status: "inProgress", open: true, workflow: nil, stage: nil, threads: threads,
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
        XCTAssertEqual(model.openThreads.map(\.threadId), ["t1"])
    }

    @MainActor
    func testStripEmptyOnlyWithoutTasksThreadsOrCompanions() {
        var state = CompanionStrip.State()
        XCTAssertTrue(state.isEmpty)
        state.tasks = 1
        XCTAssertFalse(state.isEmpty)
        state = CompanionStrip.State()
        state.threads = 1
        XCTAssertFalse(state.isEmpty)
        state = CompanionStrip.State()
        state.sideChats = 1
        XCTAssertFalse(state.isEmpty)
        state = CompanionStrip.State()
        state.hostOffline = true
        XCTAssertFalse(state.isEmpty)
    }
}
