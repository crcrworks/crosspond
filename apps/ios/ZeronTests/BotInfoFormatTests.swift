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
}
