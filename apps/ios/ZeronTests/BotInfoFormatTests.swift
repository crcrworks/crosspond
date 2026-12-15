import XCTest
@testable import Zeron

/// The bot info sheet's reading of ledger rows (issue #140): the words each
/// wire status becomes, and how a moment reads. No host, no view.
final class BotInfoFormatTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_800_000_000)

    func testAgoReadsMinutesHoursAndDays() {
        let at = BotInfoFormat.nowMs(now)
        XCTAssertEqual(BotInfoFormat.ago(at - 20_000, now: now), "now")
        XCTAssertEqual(BotInfoFormat.ago(at - 5 * 60_000, now: now), "5m ago")
        XCTAssertEqual(BotInfoFormat.ago(at - 3 * 3_600_000, now: now), "3h ago")
        XCTAssertEqual(BotInfoFormat.ago(at - 2 * 86_400_000, now: now), "2d ago")
        // A clock that ran backwards still reads as now, not as a negative age.
        XCTAssertEqual(BotInfoFormat.ago(at + 60_000, now: now), "now")
    }

    func testUntilReadsMinutesHoursAndDays() {
        let at = BotInfoFormat.nowMs(now)
        XCTAssertEqual(BotInfoFormat.until(at + 30_000, now: now), "in <1m")
        XCTAssertEqual(BotInfoFormat.until(at + 5 * 60_000, now: now), "in 5m")
        XCTAssertEqual(BotInfoFormat.until(at + 3 * 3_600_000, now: now), "in 3h")
        XCTAssertEqual(BotInfoFormat.until(at + 2 * 86_400_000, now: now), "in 2d")
    }

    func testSettledCoversExactlyTheFinishedThreadStatuses() {
        for status in ["completed", "failed", "cancelled"] {
            XCTAssertTrue(BotInfoFormat.settled(status), status)
        }
        for status in ["queued", "running", "awaitingInput", "weird"] {
            XCTAssertFalse(BotInfoFormat.settled(status), status)
        }
    }

    func testThreadWordsSpeakTheSurfaceNotTheWire() {
        XCTAssertEqual(BotInfoFormat.threadWord("running"), "Working")
        XCTAssertEqual(BotInfoFormat.threadWord("awaitingInput"), "Needs input")
        XCTAssertEqual(BotInfoFormat.threadWord("completed"), "Done")
        XCTAssertEqual(BotInfoFormat.threadWord("failed"), "Failed")
        XCTAssertEqual(BotInfoFormat.threadWord("queued"), "Queued")
        XCTAssertEqual(BotInfoFormat.threadWord("cancelled"), "Cancelled")
        // An unknown status still reads as itself rather than vanishing.
        XCTAssertEqual(BotInfoFormat.threadWord("stalled"), "stalled")
    }

    func testTaskWordsNameThePersonWhenTheTaskWaitsOnThem() {
        XCTAssertEqual(BotInfoFormat.taskWord("open"), "Open")
        XCTAssertEqual(BotInfoFormat.taskWord("inProgress"), "In progress")
        XCTAssertEqual(BotInfoFormat.taskWord("waitingUser"), "Waiting on you")
        XCTAssertEqual(BotInfoFormat.taskWord("done"), "Done")
        XCTAssertEqual(BotInfoFormat.taskWord("cancelled"), "Cancelled")
    }

    func testThePersonsPauseWinsOverTheHostsStatus() {
        var automation = automation(status: "active", paused: true)
        XCTAssertEqual(BotInfoFormat.automationWord(automation), "Paused")
        automation.paused = false
        XCTAssertEqual(BotInfoFormat.automationWord(automation), "Active")
        automation.status = "held"
        XCTAssertEqual(BotInfoFormat.automationWord(automation), "On hold")
        automation.status = "blocked"
        XCTAssertEqual(BotInfoFormat.automationWord(automation), "Blocked")
    }

    func testAutomationSubtitleReadsTheTriggerThenWhatHappensNext() {
        let at = BotInfoFormat.nowMs(now)
        let running = automation(status: "active", paused: false, triggerText: "every day 7:00", nextDueAtMs: at + 3 * 3_600_000)
        XCTAssertEqual(BotInfoFormat.automationSubtitle(running, now: now), "every day 7:00 · next in 3h")
        let paused = automation(status: "active", paused: true, triggerText: "every day 7:00", nextDueAtMs: at + 3 * 3_600_000)
        XCTAssertEqual(BotInfoFormat.automationSubtitle(paused, now: now), "every day 7:00 · won't fire")
    }

    private func automation(status: String?, paused: Bool, triggerText: String? = nil, nextDueAtMs: Int64? = nil) -> AutomationSummary {
        AutomationSummary(
            automationId: "a1",
            botId: "b1",
            name: "Morning digest",
            prompt: "Summarise the night",
            triggerText: triggerText,
            status: status,
            deviceId: "d1",
            paused: paused,
            nextDueAtMs: nextDueAtMs,
            lastFiredAtMs: nil,
            lastSuccessAtMs: nil,
            createdAtMs: 0,
            updatedAtMs: 0
        )
    }

    // MARK: Thread scope (issue #651)

    /// A chat's threads are the ones it started and the ones whose chip is
    /// anchored to it; a thread from another conversation is left out.
    func testThreadsAreScopedToTheirParentOrChipChat() {
        let parent = BotThreadSummary(
            threadId: "t-parent", botId: "b", parentChatId: "chat-a", parentTurnId: "u1",
            childChatId: "child-a", deviceId: "d", title: "Parent", brief: "", harness: nil,
            model: nil, workspace: nil, status: "running", createdAtMs: 1, settledAtMs: nil,
            resultTurnId: nil, chipChatId: nil, chipTurnId: nil, subbotId: nil, reasoning: nil,
            messageId: "", updatedAtMs: nil)
        let chipTurn = BotThreadSummary(
            threadId: "t-chip", botId: "b", parentChatId: "chat-work", parentTurnId: "u9",
            childChatId: "child-b", deviceId: "d", title: "Review", brief: "", harness: nil,
            model: nil, workspace: nil, status: "awaitingInput", createdAtMs: 2, settledAtMs: nil,
            resultTurnId: nil, chipChatId: "chat-a", chipTurnId: "u1", subbotId: nil, reasoning: nil,
            messageId: "", updatedAtMs: nil)
        let other = BotThreadSummary(
            threadId: "t-other", botId: "b", parentChatId: "chat-b", parentTurnId: "u2",
            childChatId: "child-c", deviceId: "d", title: "Other", brief: "", harness: nil,
            model: nil, workspace: nil, status: "completed", createdAtMs: 3, settledAtMs: nil,
            resultTurnId: nil, chipChatId: nil, chipTurnId: nil, subbotId: nil, reasoning: nil,
            messageId: "", updatedAtMs: nil)
        let scoped = BotThreadFilter.threads([parent, chipTurn, other], for: "chat-a")
        XCTAssertEqual(scoped.map(\.threadId), ["t-parent", "t-chip"])
    }
}
