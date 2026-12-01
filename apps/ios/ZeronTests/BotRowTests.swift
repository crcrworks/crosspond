import XCTest
@testable import Zeron

/// The home page's Bots section (ADR 0032): what a row says, which chats stay
/// out of the Chats lists beneath it, and the priority rules the mock fixes —
/// from pure inputs, no host.
final class BotRowTests: XCTestCase {
    private func input(
        _ id: String = "bot_1",
        name: String = "Hermes",
        handle: String = "hermes",
        device: String? = "MacBook Pro",
        online: Bool = true,
        archived: Bool = false,
        conversation: BotActivity? = nil,
        threads: [BotThreadSignal] = []
    ) -> BotRowInput {
        BotRowInput(
            botId: id,
            name: name,
            handle: handle,
            harness: "claude-code",
            deviceId: "dev_1",
            deviceName: device,
            deviceOnline: online,
            archived: archived,
            conversationChatId: "chat_bot",
            conversation: conversation,
            threads: threads
        )
    }

    private func thread(_ status: String, unseen: Bool = false, chat: String? = "chat_t") -> BotThreadSignal {
        var activity = BotRows.activity(status: status)
        activity.unseen = unseen
        return BotThreadSignal(chatId: chat, activity: activity)
    }

    // MARK: State

    func testWorkingWhenAThreadRuns() {
        let row = BotRows.row(input(threads: [thread("running")]))
        XCTAssertEqual(row.state, .working)
        XCTAssertEqual(row.badge, .running(1))
        XCTAssertEqual(row.runningThreads, 1)
        XCTAssertEqual(row.stateLabel, "Working")
        XCTAssertFalse(row.needsYou)
    }

    /// A question for the person outranks a failure in the *state* column (the
    /// row is what they are being asked), while the badge puts the failure
    /// first: a failed thread must not hide behind a question.
    func testNeedsInputOutranksFailedInState() {
        let row = BotRows.row(input(threads: [thread("awaitingInput"), thread("failed")]))
        XCTAssertEqual(row.state, .needsInput)
        XCTAssertEqual(row.badge, .failed(1))
        XCTAssertTrue(row.needsYou)
    }

    /// Leaving a status out of the ledger (`completed`) is idle, with no badge.
    func testSettledIsIdle() {
        let row = BotRows.row(input(conversation: BotActivity(unseen: true)))
        XCTAssertEqual(row.state, .idle)
        XCTAssertEqual(row.badge, .unread(1))
        XCTAssertEqual(row.runningThreads, 0)
    }

    /// Unseen settles below a question, and a running count below unseen.
    func testBadgePriority() {
        XCTAssertEqual(BotRows.row(input(threads: [thread("failed", unseen: true)])).badge, .failed(1))
        XCTAssertEqual(BotRows.row(input(threads: [thread("awaitingInput", unseen: true)])).badge, .needsInput(1))
        XCTAssertEqual(BotRows.row(input(threads: [thread("completed", unseen: true), thread("running")])).badge, .unread(1))
        XCTAssertEqual(BotRows.row(input(threads: [thread("running"), thread("running")])).badge, .running(2))
        XCTAssertNil(BotRows.row(input()).badge)
    }

    /// An offline host keeps its last words but claims nothing: no badge, and
    /// the row says it cannot be reached.
    func testOfflineHost() {
        let row = BotRows.row(input(online: false, threads: [thread("awaitingInput")]))
        XCTAssertEqual(row.state, .offline)
        XCTAssertNil(row.badge)
        XCTAssertFalse(row.needsYou)
    }

    /// The ledger's wire status and the synced chat agree on the run; the
    /// chat's own `unseen` rides on top, and the chat's engine reading wins
    /// where the ledger has nothing to say.
    func testLedgerStatusAndSyncedChatAgree() {
        let synced = BotRows.activity(indicator: .completed, unseen: true, lastActivity: 42)
        let activity = BotRows.activity(status: "completed", synced: synced)
        XCTAssertEqual(activity, synced)
        XCTAssertFalse(activity.working)

        let running = BotRows.activity(status: "running", synced: BotRows.activity(indicator: .idle, unseen: false, lastActivity: 0))
        XCTAssertTrue(running.working)

        // An older host's ledger knows less than the chat: the chat is used.
        let awaiting = BotRows.activity(status: "completed", synced: BotRows.activity(indicator: .awaitingInput, unseen: false, lastActivity: 1))
        XCTAssertTrue(awaiting.needsInput)
    }

    // MARK: Chats

    func testBotChatsStayOutOfChatLists() {
        XCTAssertFalse(BotRows.listsAmongChats(isBotConversation: true, isBotChildThread: false))
        XCTAssertFalse(BotRows.listsAmongChats(isBotConversation: false, isBotChildThread: true))
        XCTAssertTrue(BotRows.listsAmongChats(isBotConversation: false, isBotChildThread: false))
    }

    // MARK: Words

    func testSublineNamesItsDeviceAndThreads() {
        XCTAssertEqual(BotRows.row(input()).subline, "claude-code @ MacBook Pro")
        XCTAssertEqual(BotRows.row(input(device: nil)).subline, "claude-code")
        XCTAssertEqual(BotRows.row(input(threads: [thread("running")])).subline, "claude-code @ MacBook Pro · 1 thread")
        XCTAssertEqual(BotRows.row(input(threads: [thread("running"), thread("running")])).subline, "claude-code @ MacBook Pro · 2 threads")
    }

    func testInitials() {
        XCTAssertEqual(BotRows.row(input(name: "Hermes")).initials, "HE")
        XCTAssertEqual(BotRows.row(input(name: "Anna Turing")).initials, "AT")
        XCTAssertEqual(BotRows.row(input(name: "bot-7")).initials, "B7")
        XCTAssertEqual(BotRows.row(input(name: "x")).initials, "X")
    }

    /// A bot keeps one tone for its monogram across launches.
    func testColorIsStableAndInRange() {
        let a = BotRows.colorIndex(for: "bot_abc")
        XCTAssertEqual(a, BotRows.colorIndex(for: "bot_abc"))
        XCTAssertTrue((0..<Palette.projectDots.count).contains(a))
    }
}
