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
    /// where the ledger has nothing to say. The engine's counts survive a
    /// ledger status that says work is under way (issue #811).
    func testLedgerStatusAndSyncedChatAgree() {
        let synced = BotRows.activity(indicator: .completed, unseen: true, lastActivity: 42)
        let activity = BotRows.activity(status: "completed", synced: synced)
        XCTAssertEqual(activity, synced)
        XCTAssertFalse(activity.working)

        let withCounts = BotRows.activity(
            indicator: .completed,
            unseen: true,
            lastActivity: 42,
            unreadCount: 4,
            runningSubagents: 2
        )
        let running = BotRows.activity(status: "running", synced: withCounts)
        XCTAssertTrue(running.working)
        XCTAssertEqual(running.unreadCount, 4, "the ledger's status must not drop the synced unread count")
        XCTAssertEqual(running.runningSubagents, 2)
        XCTAssertTrue(running.unseen)

        let awaiting = BotRows.activity(status: "completed", synced: BotRows.activity(indicator: .awaitingInput, unseen: false, lastActivity: 1))
        XCTAssertTrue(awaiting.needsInput)

        // An unread count alone keeps the row unseen even if an older caller
        // passed `unseen: false`, and a ledger status cannot erase it either.
        let counted = BotRows.activity(indicator: .idle, unseen: false, lastActivity: 0, unreadCount: 2)
        XCTAssertTrue(counted.unseen)
        var older = BotActivity(unseen: false, lastActivity: 7, unreadCount: 2)
        let settled = BotRows.activity(status: "completed", synced: older)
        XCTAssertTrue(settled.unseen)
        XCTAssertEqual(settled.unreadCount, 2)
        older.unreadCount = 0
        XCTAssertFalse(BotRows.activity(status: "completed", synced: older).unseen)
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
        device: String = "dev_1",
        created: TimeInterval = 0,
        empty: Bool = false,
        activity: BotActivity = BotActivity()
    ) -> BotChatRow {
        BotChatRow(
            id: id,
            botId: bot,
            title: title ?? id,
            harness: "zeron",
            deviceName: "MacBook Pro",
            deviceId: device,
            createdAt: created,
            isBotConversation: main,
            isBotUserChat: userChat,
            isBotChildThread: thread,
            parentChatId: parent,
            archived: archived,
            empty: empty,
            activity: activity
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

    /// A bot's user-facing chats hang under its row in update order only — the
    /// main conversation is not pinned first, matching the desktop bot branch;
    /// a thread it started is never a row, nor an ordinary chat or another
    /// bot's (issue #227, #651).
    func testUserChatsHangUnderTheirBotInUpdateOrder() {
        let chats = [
            chat("chat_main", userChat: true, main: true),
            chat("chat_second", userChat: true, activity: BotActivity(lastActivity: 10)),
            chat("chat_thread", thread: true, parent: "chat_main", activity: BotActivity(working: true, lastActivity: 20)),
            chat("chat_mine"),
            chat("chat_other_bot", bot: "bot_2", userChat: true),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.children.map(\.id), ["chat_second", "chat_main"])
    }

    /// The main conversation is a child row even when only its classification
    /// names it (the id it is matched by may not have arrived yet).
    func testMainConversationIsAChildRow() {
        let chats = [chat("chat_main", userChat: true, main: true)]
        let row = BotRows.row(input(conversationChatId: nil), chats: chats)
        XCTAssertEqual(row.children.map(\.id), ["chat_main"])
    }

    /// The main conversation's row reads what is happening: its own state,
    /// and how many threads it is running underneath it (from the host row,
    /// issue #692). Its subtitle is gone (issue #781).
    func testMainConversationRowCarriesItsStateAndThreads() {
        let chats = [
            chat("chat_main", userChat: true, main: true, activity: BotActivity(working: true, lastActivity: 10, runningSubagents: 1)),
            chat("chat_thread", thread: true, parent: "chat_main", activity: BotActivity(working: true, lastActivity: 20)),
        ]
        let row = BotRows.row(input(), chats: chats)
        let main = row.children.first
        XCTAssertEqual(main?.id, "chat_main")
        XCTAssertEqual(main?.state, .working)
        XCTAssertEqual(main?.stateLabel, "Working")
        XCTAssertEqual(main?.subline, "")
        XCTAssertEqual(main?.runningSubagents, 1)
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

    /// A bot's branch shows its first five chats before the rest fold under
    /// "N more" (issue #797; was three).
    func testBotChatsCollapseAfterFive() {
        XCTAssertEqual(BotChildRowVM.shownWhenCollapsed, 5)
    }

    /// The branch's foot row follows Desktop's pager (issue #835): folded it
    /// counts the rest, opened it offers "Show less", and a branch that
    /// fits has neither.
    func testBotBranchPagerFoldsAndCloses() {
        XCTAssertEqual(BotChildRowVM.pager(childCount: 5, expanded: false), .none)
        XCTAssertEqual(BotChildRowVM.pager(childCount: 5, expanded: true), .none)
        XCTAssertEqual(BotChildRowVM.pager(childCount: 8, expanded: false), .more(count: 3))
        XCTAssertEqual(BotChildRowVM.pager(childCount: 8, expanded: true), .less)
    }

    /// "Show less" is the foot row's own wording and stop (Desktop's
    /// `ds.sidebar.show_less`, issue #835).
    func testBotShowLessRowSaysShowLess() {
        let cell = BotMoreCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotMoreCell.height))
        cell.configureShowLess(botId: "bot_1")
        XCTAssertEqual(cell.accessibilityLabel, "Show less")
        XCTAssertEqual(cell.accessibilityIdentifier, "bot-less-bot_1")
    }

    /// A child row carries its own state and counts, not the bot's. Unread
    /// messages and running subagents are separate pills, not the attention
    /// badge (issue #692 / #781).
    func testChildRowStateAndBadge() {
        let asking = BotRows.row(input(), chats: [chat("chat_ask", userChat: true, activity: BotActivity(needsInput: true))])
        XCTAssertEqual(asking.children.first?.state, .needsInput)
        XCTAssertEqual(asking.children.first?.badge, .needsInput(1))
        XCTAssertEqual(asking.children.first?.stateLabel, "Input")

        let failed = BotRows.row(input(), chats: [chat("chat_fail", userChat: true, activity: BotActivity(failed: true))])
        XCTAssertEqual(failed.children.first?.state, .failed)
        XCTAssertEqual(failed.children.first?.badge, .failed(1))

        let unseen = BotRows.row(input(), chats: [chat("chat_seen", userChat: true, activity: BotActivity(unseen: true, unreadCount: 2))])
        XCTAssertEqual(unseen.children.first?.state, .idle)
        XCTAssertNil(unseen.children.first?.badge)
        XCTAssertEqual(unseen.children.first?.unreadCount, 2)

        let running = BotRows.row(input(), chats: [chat("chat_run", userChat: true, activity: BotActivity(working: true, runningSubagents: 3))])
        XCTAssertEqual(running.children.first?.state, .working)
        XCTAssertNil(running.children.first?.badge)
        XCTAssertEqual(running.children.first?.unreadCount, 0)
        XCTAssertEqual(running.children.first?.runningSubagents, 3)

        // A chat can carry both a question and a failure: the count shows the
        // failure, so a failed chat cannot hide behind a question (the
        // priority the bot row used to apply to the counts it kept).
        let both = BotRows.row(input(), chats: [chat("chat_both", userChat: true, activity: BotActivity(needsInput: true, failed: true))])
        XCTAssertEqual(both.children.first?.badge, .failed(1))
    }

    /// A bot chat row has no harness/device subtitle; its running-thread count
    /// is its own synced field, drawn as a pill (issues #692, #781).
    func testChildSublineIsGoneAndRunningCountIsSeparate() {
        let chats = [
            chat("chat_second", userChat: true, activity: BotActivity(lastActivity: 10, runningSubagents: 1)),
            chat("chat_sub", thread: true, parent: "chat_second", activity: BotActivity(working: true)),
        ]
        let child = BotRows.row(input(), chats: chats).children.first
        XCTAssertEqual(child?.subline, "")
        XCTAssertEqual(child?.runningSubagents, 1)
    }

    /// An offline host's chats step back with their bot: no attention badge or
    /// live thread count, the state says it cannot be reached, and the second
    /// line is when it was last known. Its synced unread count still shows
    /// beside the unseen title (issue #811).
    func testOfflineHostChildrenClaimNothing() {
        let chats = [chat("chat_second", userChat: true, activity: BotActivity(needsInput: true, unseen: true, lastActivity: 10, unreadCount: 2))]
        let row = BotRows.row(input(online: false), chats: chats)
        let child = row.children.first
        XCTAssertEqual(child?.state, .offline)
        XCTAssertNil(child?.badge)
        XCTAssertEqual(child?.subline, "")
        XCTAssertEqual(child?.unreadCount, 2)
        XCTAssertEqual(child?.unseen, true)
        XCTAssertEqual(child?.runningSubagents, 0)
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
        XCTAssertEqual(row.subline, "")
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

    // MARK: Empty chats and the `+` rule (ADR 0044, issue #212)

    /// An empty chat takes no row in the bot tree until its first message
    /// (issue #672), but it is still the chat `+` reopens.
    func testEmptyChatsStayHiddenAndTheNewestIsReused() {
        let chats = [
            chat("chat_old_empty", userChat: true, created: 10, empty: true),
            chat("chat_new_empty", userChat: true, created: 30, empty: true),
            chat("chat_used", userChat: true, created: 20),
            chat("chat_other_device", userChat: true, device: "dev_2", created: 40, empty: true),
            chat("chat_other_bot", bot: "bot_2", userChat: true, created: 50, empty: true),
            chat("chat_thread", thread: true, created: 60, empty: true),
        ]
        let row = BotRows.row(input(), chats: chats)
        XCTAssertEqual(row.children.map(\.id), ["chat_used"])
        let empty = BotRows.newestEmptyChat(botId: "bot_1", deviceId: "dev_1", chats: chats)
        XCTAssertEqual(empty?.id, "chat_new_empty", "newest empty on the bot's own device")
        XCTAssertNil(
            BotRows.newestEmptyChat(botId: "bot_1", deviceId: "dev_3", chats: chats),
            "another device's empty chat is never reused"
        )
    }

    /// An archived empty chat is not reused (issue #863): like the desktop
    /// `empty_chat`, archiving it retires it from reuse, so `+` makes a new
    /// chat instead of pulling the archived one back up.
    func testArchivedEmptyChatIsNotReused() {
        let chats = [
            chat("chat_archived_empty", userChat: true, archived: true, created: 20, empty: true),
            chat("chat_live_empty", userChat: true, created: 10, empty: true),
        ]
        let empty = BotRows.newestEmptyChat(botId: "bot_1", deviceId: "dev_1", chats: chats)
        XCTAssertEqual(empty?.id, "chat_live_empty", "a live empty chat is reused, never the archived one")
        XCTAssertNil(
            BotRows.newestEmptyChat(
                botId: "bot_1",
                deviceId: "dev_1",
                chats: [chat("chat_archived_empty", userChat: true, archived: true, created: 5, empty: true)]
            ),
            "an archived empty chat alone is not reused"
        )
        XCTAssertTrue(BotRows.row(input(), chats: chats).children.isEmpty)
    }

    /// Once the empty chat has a message it counts as used: no reuse, and it
    /// takes its row in the tree.
    func testAMessageMakesTheChatUsed() {
        let chats = [chat("chat_now_used", userChat: true, created: 10, empty: false)]
        XCTAssertNil(BotRows.newestEmptyChat(botId: "bot_1", deviceId: "dev_1", chats: chats))
        XCTAssertEqual(BotRows.row(input(), chats: chats).children.map(\.id), ["chat_now_used"])
    }

    // MARK: Draft dot on row `+` (issue #800)

    /// The dot follows the chat `+` would reopen: only the newest empty chat
    /// on the bot's own device, and only when that chat holds a draft. A
    /// draft in another empty chat, a used chat, another bot's chat or another
    /// device's chat never lights this row.
    func testNewChatDraftFollowsTheNewestEmptyChatItOpens() {
        let chats = [
            chat("chat_old_empty", userChat: true, created: 10, empty: true),
            chat("chat_new_empty", userChat: true, created: 30, empty: true),
            chat("chat_used", userChat: true, created: 20),
            chat("chat_other_device", userChat: true, device: "dev_2", created: 40, empty: true),
            chat("chat_other_bot", bot: "bot_2", userChat: true, created: 50, empty: true),
        ]
        XCTAssertFalse(BotRows.row(input(), chats: chats).newChatDraft)
        XCTAssertTrue(BotRows.row(input(), chats: chats, drafted: ["chat_new_empty"]).newChatDraft)
        XCTAssertFalse(BotRows.row(input(), chats: chats, drafted: ["chat_old_empty"]).newChatDraft)
        XCTAssertFalse(BotRows.row(input(), chats: chats, drafted: ["chat_used"]).newChatDraft)
        XCTAssertFalse(BotRows.row(input(), chats: chats, drafted: ["chat_other_device"]).newChatDraft)
        XCTAssertFalse(BotRows.row(input(), chats: chats, drafted: ["chat_other_bot"]).newChatDraft)
        XCTAssertFalse(BotRows.row(input(), chats: chats, drafted: ["not_a_chat"]).newChatDraft)
        // No empty chat to reopen: a draft elsewhere gives the `+` no dot.
        let used = [chat("chat_used", userChat: true, created: 20)]
        XCTAssertFalse(BotRows.row(input(), chats: used, drafted: ["chat_used"]).newChatDraft)
    }

    /// An archived empty chat is not reused (issue #863), so its draft does
    /// not light the `+`: a live empty chat's draft does.
    func testArchivedEmptyChatDraftDoesNotLightThePlus() {
        let archived = chat("chat_archived_empty", userChat: true, archived: true, created: 20, empty: true)
        XCTAssertFalse(
            BotRows.row(input(), chats: [archived], drafted: ["chat_archived_empty"]).newChatDraft
        )
        let chats = [archived, chat("chat_live_empty", userChat: true, created: 10, empty: true)]
        XCTAssertFalse(
            BotRows.row(input(), chats: chats, drafted: ["chat_archived_empty"]).newChatDraft
        )
        XCTAssertTrue(
            BotRows.row(input(), chats: chats, drafted: ["chat_live_empty"]).newChatDraft
        )
    }

    /// The cell hides the dot by default, shows it over the `+`'s top-right
    /// corner when the row's empty chat has a draft, and never moves the `+`
    /// for it.
    func testBotCellShowsDraftDotOverPlusWithoutMovingIt() {
        let chats = [chat("chat_empty", userChat: true, created: 10, empty: true)]
        let cell = BotCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotCell.height))
        cell.configure(BotRows.row(input(), chats: chats))
        cell.layoutIfNeeded()
        XCTAssertTrue(cell.newConversationDraftDot.isHidden)
        let plusFrame = cell.newConversationButton.frame

        cell.configure(BotRows.row(input(), chats: chats, drafted: ["chat_empty"]))
        cell.layoutIfNeeded()
        let dot = cell.newConversationDraftDot
        let button = cell.newConversationButton
        XCTAssertFalse(dot.isHidden)
        XCTAssertEqual(dot.accessibilityIdentifier, "bot-new-chat-draft-bot_1")
        XCTAssertEqual(cell.newConversationButton.frame, plusFrame, "the + never moves for the dot")
        XCTAssertTrue(button.bounds.contains(dot.frame), "the dot stays inside the +")
        let dotSide = (6 * TypeScale.factor).rounded()
        XCTAssertEqual(dot.frame.width, dotSide)
        XCTAssertEqual(dot.frame.height, dotSide)
        XCTAssertGreaterThan(dot.frame.midX, button.bounds.midX)
        XCTAssertLessThan(dot.frame.midY, button.bounds.midY)

        cell.configure(BotRows.row(input(), chats: chats))
        cell.layoutIfNeeded()
        XCTAssertTrue(dot.isHidden, "an empty draft clears the dot")
        XCTAssertEqual(cell.newConversationButton.frame, plusFrame)
    }

    /// Drafts keep presence, post only when a chat gains or loses one, and
    /// list the chats holding one.
    func testDraftsPresencePostsChangesAndListsDraftedChats() {
        let id = "chat_draft_test_\(UUID().uuidString)"
        defer { Drafts.save(id, "") }
        var posts = 0
        let token = NotificationCenter.default.addObserver(forName: Drafts.didChange, object: id, queue: nil) { _ in
            posts += 1
        }
        defer { NotificationCenter.default.removeObserver(token) }

        Drafts.save(id, "")
        XCTAssertEqual(posts, 0)
        XCTAssertFalse(Drafts.draftedChatIds().contains(id))

        Drafts.save(id, "hello")
        XCTAssertEqual(posts, 1)
        XCTAssertTrue(Drafts.draftedChatIds().contains(id))

        Drafts.save(id, "hello again")
        XCTAssertEqual(posts, 1, "editing an existing draft keeps its presence")
        XCTAssertEqual(Drafts.load(id), "hello again")

        Drafts.save(id, "   ")
        XCTAssertEqual(posts, 2)
        XCTAssertFalse(Drafts.draftedChatIds().contains(id))
        XCTAssertTrue(Drafts.load(id).isEmpty)

        Drafts.save(id, "")
        XCTAssertEqual(posts, 2)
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

    /// The Bots section keeps the shared desktop sidebar order in `ws.bots`,
    /// filtering archived bots without re-sorting (issue #798).
    func testBotRowsKeepTheSharedSidebarOrder() {
        let inputs = [
            input("bot_zeta"),
            input("bot_mid", archived: true),
            input("bot_alpha"),
        ]
        XCTAssertEqual(BotRows.rows(inputs).map(\.id), ["bot_zeta", "bot_alpha"])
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

    // MARK: Rows (issue #781)

    /// Desktop bot rows are one line of identity: no harness/device subtitle
    /// on the bot row or its chats (issue #781).
    func testBotRowsCarryNoHarnessDeviceSubtitle() {
        XCTAssertEqual(BotRows.row(input()).subline, "")
        XCTAssertEqual(BotRows.row(input(device: nil)).subline, "")
        XCTAssertEqual(BotRows.row(input(threads: [thread("running")])).subline, "")
        let child = BotRows.row(input(), chats: [chat("chat_main", userChat: true, main: true)]).children.first
        XCTAssertEqual(child?.subline, "")
    }

    /// An idle bot chat has no corner word: its relative time is gone (issue
    /// #1019) and the title keeps its right edge.
    func testIdleBotChatRowShowsNoTime() {
        let vm = BotRows.row(input(), chats: [chat("chat_idle", userChat: true)]).children[0]
        XCTAssertNil(BotChildCell.corner(vm).word)
        let cell = BotChildCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotChildCell.height))
        cell.configure(vm, last: true)
        cell.layoutIfNeeded()
        XCTAssertTrue(cell.contentView.bounds.contains(cell.chatIcon.frame))
    }

    /// A read bot chat shows its chat icon; an unread one replaces it with the
    /// solid unread pill, and running threads sit beside the corner (Desktop
    /// #728 / #692).
    func testBotChildCellMovesUnreadToTheLeadingSlotAndShowsSubagentsPill() {
        let cell = BotChildCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotChildCell.height))
        let vm = BotRows.row(input(), chats: [
            chat("chat_unread", userChat: true, activity: BotActivity(unreadCount: 2, runningSubagents: 3)),
        ]).children[0]
        cell.configure(vm, last: true)
        cell.layoutIfNeeded()
        XCTAssertFalse(cell.unreadPill.isHidden)
        XCTAssertTrue(cell.chatIcon.isHidden)
        XCTAssertFalse(cell.subagentsPill.isHidden)
        XCTAssertEqual(cell.unreadPill.shownText, "2")
        XCTAssertEqual(cell.subagentsPill.shownText, "3")
        XCTAssertTrue(cell.contentView.bounds.contains(cell.unreadPill.frame))
        XCTAssertTrue(cell.contentView.bounds.contains(cell.subagentsPill.frame))
        XCTAssertLessThanOrEqual(cell.unreadPill.frame.maxX, cell.subagentsPill.frame.minX)
        XCTAssertNotNil(cell.accessibilityLabel?.contains("2 unread messages"))
        XCTAssertNotNil(cell.accessibilityLabel?.contains("3 subagents running"))

        let read = BotChildCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotChildCell.height))
        read.configure(BotRows.row(input(), chats: [chat("chat_read", userChat: true)]).children[0], last: true)
        read.layoutIfNeeded()
        XCTAssertTrue(read.unreadPill.isHidden)
        XCTAssertFalse(read.chatIcon.isHidden)
        XCTAssertTrue(read.subagentsPill.isHidden)
    }

    /// The bot row itself shows only its name (no handle/subtitle), and the
    /// normal session row draws both count pills.
    func testBotCellAndSessionCellShowCountsWithoutSubtitles() {
        let botCell = BotCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotCell.height))
        botCell.configure(BotRows.row(input()))
        botCell.layoutIfNeeded()
        XCTAssertEqual(botCell.accessibilityLabel, "Hermes")

        let session = SessionRowVM(
            id: "s1",
            title: "Work",
            projectName: "Crosspond",
            hasProject: true,
            colorIndex: 0,
            harness: "claude-code",
            branch: nil,
            pr: nil,
            prNumber: nil,
            status: .working,
            unseen: false,
            unreadCount: 4,
            runningSubagents: 2,
            pinned: false,
            sendFailed: false
        )
        let cell = SessionCell(frame: CGRect(x: 0, y: 0, width: 390, height: SessionCell.height))
        cell.configure(session)
        cell.layoutIfNeeded()
        XCTAssertFalse(cell.unreadPill.isHidden)
        XCTAssertFalse(cell.subagentsPill.isHidden)
        XCTAssertEqual(cell.unreadPill.shownText, "4")
        XCTAssertEqual(cell.subagentsPill.shownText, "2")
        XCTAssertTrue(cell.contentView.bounds.contains(cell.unreadPill.frame))
        XCTAssertTrue(cell.contentView.bounds.contains(cell.subagentsPill.frame))
    }
}
