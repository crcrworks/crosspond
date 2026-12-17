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
        XCTAssertEqual(row.stateLabel, "Working")
        XCTAssertFalse(row.needsYou)
    }

    /// A question for the person outranks a failure in the bot's own *state*
    /// (the section's summary): the bot is what they are being asked.
    func testNeedsInputOutranksFailedInState() {
        let row = BotRows.row(input(threads: [thread("awaitingInput"), thread("failed")]))
        XCTAssertEqual(row.state, .needsInput)
        XCTAssertTrue(row.needsYou)
    }

    /// Leaving a status out of the ledger (`completed`) is idle, however many
    /// of its threads the person has not read: unseen work is the chat's own
    /// count (issue #585), never the bot row's.
    func testSettledIsIdle() {
        let row = BotRows.row(input(conversation: BotActivity(unseen: true)))
        XCTAssertEqual(row.state, .idle)
        XCTAssertFalse(row.needsYou)
    }

    /// An offline host keeps its last words but claims nothing: the row says
    /// it cannot be reached.
    func testOfflineHost() {
        let row = BotRows.row(input(online: false, threads: [thread("awaitingInput")]))
        XCTAssertEqual(row.state, .offline)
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

    /// A bot's user-facing chats hang under its row, the main conversation
    /// first, then the additional ones; a thread it started is never a row,
    /// nor an ordinary chat or another bot's (issue #227, #651).
    func testUserChatsHangUnderTheirBotWithTheMainConversationFirst() {
        let chats = [
            chat("chat_main", userChat: true, main: true),
            chat("chat_second", userChat: true, activity: BotActivity(lastActivity: 10)),
            chat("chat_thread", thread: true, parent: "chat_main", activity: BotActivity(working: true, lastActivity: 20)),
            chat("chat_mine"),
            chat("chat_other_bot", bot: "bot_2", userChat: true),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.children.map(\.id), ["chat_main", "chat_second"])
    }

    /// The main conversation is a child row even when only its classification
    /// names it (the id it is matched by may not have arrived yet).
    func testMainConversationIsAChildRow() {
        let chats = [chat("chat_main", userChat: true, main: true)]
        let row = BotRows.row(input(conversationChatId: nil), chats: chats)
        XCTAssertEqual(row.children.map(\.id), ["chat_main"])
    }

    /// The main conversation's row reads what is happening: its own state,
    /// unread count, and how many subagents are running underneath it.
    func testMainConversationRowCarriesItsStateAndCounts() {
        let chats = [
            chat(
                "chat_main", userChat: true, main: true,
                activity: BotActivity(working: true, lastActivity: 10, unreadCount: 3, runningSubagents: 2)
            ),
            chat("chat_thread", thread: true, parent: "chat_main", activity: BotActivity(working: true, lastActivity: 20)),
        ]
        let row = BotRows.row(input(), chats: chats)
        let main = row.children.first
        XCTAssertEqual(main?.id, "chat_main")
        XCTAssertEqual(main?.state, .working)
        XCTAssertEqual(main?.stateLabel, "Working")
        XCTAssertEqual(main?.subline, "zeron @ MacBook Pro")
        XCTAssertEqual(main?.unreadCount, 3)
        XCTAssertEqual(main?.runningSubagents, 2)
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

        let unseen = BotRows.row(input(), chats: [chat("chat_seen", userChat: true, activity: BotActivity(unseen: true, unreadCount: 4))])
        XCTAssertEqual(unseen.children.first?.state, .idle)
        XCTAssertNil(unseen.children.first?.badge, "unread is the count pill's news, not a status badge")
        XCTAssertEqual(unseen.children.first?.unreadCount, 4)

        let running = BotRows.row(input(), chats: [chat("chat_run", userChat: true, activity: BotActivity(working: true, runningSubagents: 2))])
        XCTAssertEqual(running.children.first?.state, .working)
        XCTAssertNil(running.children.first?.badge)
        XCTAssertEqual(running.children.first?.runningSubagents, 2)

        // A chat can carry both a question and a failure: the count shows the
        // failure, so a failed chat cannot hide behind a question (the
        // priority the bot row used to apply to the counts it kept).
        let both = BotRows.row(input(), chats: [chat("chat_both", userChat: true, activity: BotActivity(needsInput: true, failed: true))])
        XCTAssertEqual(both.children.first?.badge, .failed(1))
    }

    /// Its second line names where it runs; running subagents are a pill, not
    /// a suffix on the subline (G5).
    func testChildSublineNamesHostAndRunningSubagentsAreACount() {
        let chats = [
            chat("chat_second", userChat: true, activity: BotActivity(lastActivity: 10, runningSubagents: 1)),
            chat("chat_sub", thread: true, parent: "chat_second", activity: BotActivity(working: true)),
        ]
        let child = BotRows.row(input(), chats: chats).children.first
        XCTAssertEqual(child?.subline, "zeron @ MacBook Pro")
        XCTAssertEqual(child?.runningSubagents, 1)
        XCTAssertEqual(BotRows.row(input(), chats: [chat("chat_second", userChat: true)]).children.first?.subline, "zeron @ MacBook Pro")
    }

    /// An offline host's chats step back with their bot: no count, the state
    /// says it cannot be reached, and the second line is when it was last
    /// known.
    func testOfflineHostChildrenClaimNothing() {
        let chats = [chat(
            "chat_second", userChat: true,
            activity: BotActivity(needsInput: true, lastActivity: 10, unreadCount: 5, runningSubagents: 2),
            time: "2h"
        )]
        let row = BotRows.row(input(online: false), chats: chats)
        let child = row.children.first
        XCTAssertEqual(child?.state, .offline)
        XCTAssertNil(child?.badge)
        XCTAssertEqual(child?.unreadCount, 0)
        XCTAssertEqual(child?.runningSubagents, 0)
        XCTAssertEqual(child?.subline, "2h")
        XCTAssertEqual(child?.stateLabel, "Offline")
    }

    /// Everything a bot owns decides its state: its main conversation, its
    /// additional chats and the threads it started.
    func testBotRowCountsItsChats() {
        let chats = [
            chat("chat_main", userChat: true, main: true),
            chat("chat_second", userChat: true, activity: BotActivity(needsInput: true, lastActivity: 10)),
            chat("chat_seen", userChat: true, activity: BotActivity(unseen: true, lastActivity: 5)),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.state, .needsInput)
        XCTAssertEqual(row.children.count, 3)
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
        XCTAssertEqual(row.children.map(\.id), ["chat_main"], "its main conversation is a child; the thread is not")
        XCTAssertEqual(row.state, .working)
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
        XCTAssertEqual(row.state, .needsInput)
    }

    // MARK: Archived bot (issue #698)

    /// An archived bot gets no home row, as on the desktop sidebar: the Bots
    /// list is the live list only, whatever its chats are doing.
    func testAnArchivedBotHasNoRow() {
        let inputs = [
            input("bot_live"),
            input("bot_put_away", archived: true),
            input("bot_also_live"),
        ]
        XCTAssertEqual(BotRows.rows(inputs).map(\.id), ["bot_live", "bot_also_live"])
    }

    /// Archiving every bot leaves an empty Bots list, not dimmed rows.
    func testAllArchivedBotsLeaveNoRows() {
        let inputs = [input("bot_a", archived: true), input("bot_b", archived: true)]
        XCTAssertTrue(BotRows.rows(inputs).isEmpty)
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

    // MARK: Row `+` (issue #595)

    /// The row's trailing `+` is its own control: accessible, inside the row,
    /// and it calls the list's NewBotChat action once. The Dashboard's own
    /// `+` is unchanged; this is the shortcut from the home row.
    func testABotRowOffersANewConversationButton() {
        let cell = BotCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotCell.height))
        cell.configure(BotRows.row(input()))
        cell.layoutIfNeeded()
        let button = cell.newConversationButton
        XCTAssertEqual(button.accessibilityIdentifier, "bot-new-conversation-bot_1")
        XCTAssertEqual(button.accessibilityLabel, "New conversation with Hermes")
        XCTAssertTrue(button.isEnabled)
        XCTAssertTrue(cell.contentView.bounds.contains(button.frame), "the + stays inside the row")
        var pressed = 0
        cell.onNewConversation = { pressed += 1 }
        button.sendActions(for: .touchUpInside)
        XCTAssertEqual(pressed, 1)
    }

    /// An offline host cannot make the chat: the row keeps the button's shape
    /// but does not pretend a press will work.
    func testTheRowButtonIsDisabledOnAnOfflineHost() {
        let cell = BotCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotCell.height))
        cell.configure(BotRows.row(input(online: false)))
        var pressed = 0
        cell.onNewConversation = { pressed += 1 }
        XCTAssertFalse(cell.newConversationButton.isEnabled)
        cell.newConversationButton.sendActions(for: .touchUpInside)
        XCTAssertEqual(pressed, 0)
    }

    // MARK: Chat row icon (issue #651)

    /// A bot chat row carries the chat-round icon at its lead, after the
    /// branch arm and before its title.
    func testBotChildRowHasALeadIcon() {
        let cell = BotChildCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotChildCell.height))
        let vm = BotRows.row(input(), chats: [chat("chat_main", userChat: true, main: true)]).children[0]
        cell.configure(vm, last: true)
        cell.layoutIfNeeded()
        XCTAssertNotNil(cell.chatIcon.image)
        XCTAssertEqual(cell.chatIcon.accessibilityIdentifier, "bot-chat-icon")
        XCTAssertGreaterThanOrEqual(cell.chatIcon.frame.minX, BotChildCell.branchX + 9.0)
        XCTAssertLessThan(cell.chatIcon.frame.maxX, cell.bounds.width)
    }

    // MARK: Count pills (G5)

    /// A bot child row draws its unread count and running subagents as pills,
    /// each with its own accessible wording, and hides either at zero.
    func testBotChildRowDrawsUnreadAndSubagentPills() {
        let cell = BotChildCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotChildCell.height))
        let main = chat(
            "chat_main", userChat: true, main: true,
            activity: BotActivity(working: true, lastActivity: 10, unreadCount: 3, runningSubagents: 2)
        )
        let vm = BotRows.row(input(), chats: [main]).children[0]
        cell.configure(vm, last: true)
        cell.layoutIfNeeded()
        XCTAssertFalse(cell.unreadPill.isHidden)
        XCTAssertEqual(cell.unreadPill.shownText, "3")
        XCTAssertEqual(cell.unreadPill.accessibilityLabel, "3 unread messages")
        XCTAssertFalse(cell.subagentsPill.isHidden)
        XCTAssertEqual(cell.subagentsPill.shownText, "2")
        XCTAssertEqual(cell.subagentsPill.accessibilityLabel, "2 subagents running")
        XCTAssertTrue(cell.contentView.bounds.contains(cell.unreadPill.frame))
        XCTAssertTrue(cell.contentView.bounds.contains(cell.subagentsPill.frame))
        XCTAssertLessThanOrEqual(cell.subagentsPill.frame.maxX, cell.contentView.bounds.width)
        XCTAssertLessThanOrEqual(cell.unreadPill.frame.maxX, cell.subagentsPill.frame.minX)

        let quiet = chat("chat_quiet", userChat: true)
        cell.configure(BotRows.row(input(), chats: [quiet]).children[0], last: true)
        XCTAssertTrue(cell.unreadPill.isHidden)
        XCTAssertTrue(cell.subagentsPill.isHidden)
    }

    /// An ordinary session row shows the same pills, capped at 99+.
    func testSessionCellDrawsUnreadAndSubagentPills() {
        let vm = SessionRowVM(
            id: "chat-1",
            title: "Chat",
            projectName: "Project",
            hasProject: true,
            colorIndex: 0,
            harness: "claude-code",
            branch: nil,
            pr: nil,
            prNumber: nil,
            status: .working,
            timeLabel: "now",
            unseen: false,
            unreadCount: 120,
            runningSubagents: 2,
            pinned: false,
            sendFailed: false
        )
        let cell = SessionCell(frame: CGRect(x: 0, y: 0, width: 390, height: SessionCell.height))
        cell.configure(vm)
        cell.layoutIfNeeded()
        XCTAssertFalse(cell.unreadPill.isHidden)
        XCTAssertEqual(cell.unreadPill.shownText, "99+")
        XCTAssertEqual(cell.unreadPill.accessibilityLabel, "120 unread messages")
        XCTAssertFalse(cell.subagentsPill.isHidden)
        XCTAssertEqual(cell.subagentsPill.shownText, "2")
        XCTAssertTrue(cell.contentView.bounds.contains(cell.unreadPill.frame))
        XCTAssertTrue(cell.contentView.bounds.contains(cell.subagentsPill.frame))
        XCTAssertLessThanOrEqual(cell.unreadPill.frame.maxX, cell.subagentsPill.frame.minX)

        var quiet = vm
        quiet.unreadCount = 0
        quiet.runningSubagents = 0
        cell.configure(quiet)
        XCTAssertTrue(cell.unreadPill.isHidden)
        XCTAssertTrue(cell.subagentsPill.isHidden)
    }

    // MARK: Words

    func testSublineNamesOnlyWhereItRuns() {
        XCTAssertEqual(BotRows.row(input()).subline, "claude-code @ MacBook Pro")
        XCTAssertEqual(BotRows.row(input(device: nil)).subline, "claude-code")
        // Running threads are the chats' news, never the bot row's (issue #591).
        XCTAssertEqual(BotRows.row(input(threads: [thread("running")])).subline, "claude-code @ MacBook Pro")
        XCTAssertEqual(BotRows.row(input(threads: [thread("running"), thread("running")])).subline, "claude-code @ MacBook Pro")
    }
}
