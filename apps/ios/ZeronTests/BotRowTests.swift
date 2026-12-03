import XCTest
@testable import Zeron

/// The home page's Bots section (ADR 0033): what a row says, which chats stay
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
        threads: [BotThreadSignal] = [],
        conversationChatId: String? = "chat_bot"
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
            conversationChatId: conversationChatId,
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

    /// A synced chat as the tree classifies it, from the fields `SessionRow`
    /// already carries.
    private func chat(
        _ id: String,
        bot: String? = "bot_1",
        title: String? = nil,
        userChat: Bool = false,
        main: Bool = false,
        thread: Bool = false,
        parent: String? = nil,
        archived: Bool = false,
        activity: BotActivity = BotActivity(),
        time: String = "1h"
    ) -> BotChatRow {
        BotChatRow(
            id: id,
            botId: bot,
            title: title ?? id,
            harness: "zeron",
            deviceName: "MacBook Pro",
            isBotConversation: main,
            isBotUserChat: userChat,
            isBotChildThread: thread,
            parentChatId: parent,
            archived: archived,
            activity: activity,
            timeLabel: time
        )
    }

    func testBotChatsStayOutOfChatLists() {
        // A bot's main conversation, an additional chat of its, and a thread
        // it started are all its own, not the person's (issue #227).
        XCTAssertFalse(BotRows.listsAmongChats(isBotConversation: true, isBotUserChat: true, isBotChildThread: false))
        XCTAssertFalse(BotRows.listsAmongChats(isBotConversation: false, isBotUserChat: true, isBotChildThread: false))
        XCTAssertFalse(BotRows.listsAmongChats(isBotConversation: false, isBotUserChat: false, isBotChildThread: true))
        XCTAssertTrue(BotRows.listsAmongChats(isBotConversation: false, isBotUserChat: false, isBotChildThread: false))
    }

    // MARK: Tree (issue #227)

    /// Only the additional user-facing chats hang under a bot: not its main
    /// conversation (its row), not a thread it started (never a row), not an
    /// ordinary chat and not another bot's.
    func testAdditionalChatsHangUnderTheirBot() {
        let chats = [
            chat("chat_main", userChat: true, main: true),
            chat("chat_second", userChat: true, activity: BotActivity(lastActivity: 10)),
            chat("chat_thread", thread: true, parent: "chat_main", activity: BotActivity(working: true, lastActivity: 20)),
            chat("chat_mine"),
            chat("chat_other_bot", bot: "bot_2", userChat: true),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.children.map(\.id), ["chat_second"])
    }

    /// The main conversation is the bot's row even if the id it is matched
    /// by is missing: its classification alone keeps it out of the branch.
    func testMainConversationIsNeverAChildRow() {
        let chats = [chat("chat_main", userChat: true, main: true)]
        let row = BotRows.row(input(conversationChatId: nil), chats: chats)
        XCTAssertTrue(row.children.isEmpty)
    }

    /// Newest first, then by id: the same rule the Chats list uses, so no
    /// second ordering rule exists.
    func testChildrenAreNewestFirstThenById() {
        let chats = [
            chat("chat_c", userChat: true, activity: BotActivity(lastActivity: 10)),
            chat("chat_b", userChat: true, activity: BotActivity(lastActivity: 30)),
            chat("chat_a", userChat: true, activity: BotActivity(lastActivity: 30)),
        ]
        XCTAssertEqual(BotRows.row(input(), chats: chats).children.map(\.id), ["chat_a", "chat_b", "chat_c"])
    }

    /// A child row carries its own state and count, not the bot's.
    func testChildRowStateAndBadge() {
        let asking = BotRows.row(input(), chats: [chat("chat_ask", userChat: true, activity: BotActivity(needsInput: true))])
        XCTAssertEqual(asking.children.first?.state, .needsInput)
        XCTAssertEqual(asking.children.first?.badge, .needsInput(1))
        XCTAssertEqual(asking.children.first?.stateLabel, "Input")

        let failed = BotRows.row(input(), chats: [chat("chat_fail", userChat: true, activity: BotActivity(failed: true))])
        XCTAssertEqual(failed.children.first?.state, .failed)
        XCTAssertEqual(failed.children.first?.badge, .failed(1))

        let unseen = BotRows.row(input(), chats: [chat("chat_seen", userChat: true, activity: BotActivity(unseen: true))])
        XCTAssertEqual(unseen.children.first?.state, .idle)
        XCTAssertEqual(unseen.children.first?.badge, .unread(1))

        let running = BotRows.row(input(), chats: [chat("chat_run", userChat: true, activity: BotActivity(working: true))])
        XCTAssertEqual(running.children.first?.state, .working)
        XCTAssertNil(running.children.first?.badge)
    }

    /// Its second line names where it runs and the chats reporting to it that
    /// are at work — the count the row model already has.
    func testChildSublineNamesHostAndThreads() {
        let chats = [
            chat("chat_second", userChat: true, activity: BotActivity(lastActivity: 10)),
            chat("chat_sub", thread: true, parent: "chat_second", activity: BotActivity(working: true)),
        ]
        XCTAssertEqual(BotRows.row(input(), chats: chats).children.first?.subline, "zeron @ MacBook Pro · 1 thread")
        XCTAssertEqual(BotRows.row(input(), chats: [chat("chat_second", userChat: true)]).children.first?.subline, "zeron @ MacBook Pro")
    }

    /// An offline host's chats step back with their bot: no count, the state
    /// says it cannot be reached, and the second line is when it was last
    /// known.
    func testOfflineHostChildrenClaimNothing() {
        let chats = [chat("chat_second", userChat: true, activity: BotActivity(needsInput: true, lastActivity: 10), time: "2h")]
        let row = BotRows.row(input(online: false), chats: chats)
        let child = row.children.first
        XCTAssertEqual(child?.state, .offline)
        XCTAssertNil(child?.badge)
        XCTAssertEqual(child?.subline, "2h")
        XCTAssertEqual(child?.stateLabel, "Offline")
    }

    /// Everything a bot owns counts on its row: its main conversation, its
    /// additional chats and the threads it started.
    func testBotRowCountsItsChats() {
        let chats = [
            chat("chat_main", userChat: true, main: true),
            chat("chat_second", userChat: true, activity: BotActivity(needsInput: true, lastActivity: 10)),
            chat("chat_seen", userChat: true, activity: BotActivity(unseen: true, lastActivity: 5)),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.state, .needsInput)
        XCTAssertEqual(row.badge, .needsInput(1))
        XCTAssertEqual(row.children.count, 2)
    }

    /// A working additional chat makes the bot at work, but the row's "N
    /// threads" stays a count of threads: a chat is not a thread.
    func testAWorkingChatIsNotAThread() {
        let chats = [
            chat("chat_main", userChat: true, main: true),
            chat("chat_second", userChat: true, activity: BotActivity(working: true)),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.state, .working)
        XCTAssertEqual(row.badge, .running(1))
        XCTAssertEqual(row.runningThreads, 0)
        XCTAssertEqual(row.subline, "claude-code @ MacBook Pro")
    }

    /// A bot's execution thread is never a row of the home tree (ADR 0043).
    /// The bot's own threads reach the row through `input.threads` (the
    /// synced thread chats plus the host ledger `AppModel` folds into it); the
    /// chat rows only feed the children, and this one is not drawn there.
    func testBotExecutionThreadsAreNeverRows() {
        let chats = [
            chat("chat_main", userChat: true, main: true),
            chat("chat_thread", thread: true, parent: "chat_main", activity: BotActivity(working: true)),
        ]
        let row = BotRows.row(input(threads: [thread("running", chat: "chat_thread")]), chats: chats)
        XCTAssertTrue(row.children.isEmpty)
        XCTAssertEqual(row.state, .working)
        XCTAssertEqual(row.runningThreads, 1)
    }

    /// Archiving an additional chat takes it out of the branch, as it does on
    /// the desktop tree: the bot's row must not keep drawing a chat the person
    /// put away, nor count its attention.
    func testArchivedChatLeavesTheBranch() {
        let chats = [
            chat("chat_live", userChat: true, activity: BotActivity(needsInput: true, lastActivity: 10)),
            chat("chat_put_away", userChat: true, archived: true, activity: BotActivity(needsInput: true, lastActivity: 20)),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.children.map(\.id), ["chat_live"])
        XCTAssertEqual(row.badge, .needsInput(1))
    }

    /// The Archived shelf keeps an additional bot chat, so archiving it does
    /// not lose its only phone surface; the bot's conversation stays its row
    /// and a thread stays a count.
    func testArchivedShelfKeepsAnAdditionalChat() {
        XCTAssertTrue(BotRows.listsAmongArchived(isBotConversation: false, isBotUserChat: true, isBotChildThread: false))
        XCTAssertTrue(BotRows.listsAmongArchived(isBotConversation: false, isBotUserChat: false, isBotChildThread: false))
        XCTAssertFalse(BotRows.listsAmongArchived(isBotConversation: true, isBotUserChat: true, isBotChildThread: false))
        XCTAssertFalse(BotRows.listsAmongArchived(isBotConversation: false, isBotUserChat: false, isBotChildThread: true))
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
