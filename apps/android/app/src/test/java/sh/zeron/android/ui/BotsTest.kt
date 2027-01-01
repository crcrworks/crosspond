package sh.zeron.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sh.zeron.android.core.BotChildRow
import sh.zeron.android.core.BotRowState
import sh.zeron.android.core.botChatRows
import sh.zeron.android.core.botRows
import sh.zeron.android.core.listsAmongArchived
import sh.zeron.android.core.listsAmongChats
import sh.zeron.android.core.newestEmptyChat
import uniffi.zeron_core.AutomationSummary
import uniffi.zeron_core.BotConversationSummary
import uniffi.zeron_core.BotSummary
import uniffi.zeron_core.BotThreadSummary
import uniffi.zeron_core.ChatIndicator
import uniffi.zeron_core.DeviceView
import uniffi.zeron_core.ReplyExpectationSummary
import uniffi.zeron_core.SessionRow
import uniffi.zeron_core.TaskSummary
import uniffi.zeron_core.TaskThread

class BotsTest {
    private fun row(
        id: String,
        botId: String? = null,
        isConversation: Boolean = false,
        isUserChat: Boolean = false,
        isChildThread: Boolean = false,
        title: String = id,
        deviceId: String = "mac",
        createdAtMs: Long = 0,
        lastActivityMs: Long = 0,
        indicator: ChatIndicator = ChatIndicator.IDLE,
        unseen: Boolean = false,
        unreadCount: UInt = 0u,
        runningSubagents: UInt = 0u,
        workingSideChats: UInt = 0u,
        archived: Boolean = false,
        empty: Boolean = false,
        timeLabel: String = "",
    ) = SessionRow(
        id = id, revision = 0u, title = title, hasTitle = true, preview = null, project = null,
        deviceId = deviceId, deviceName = null, deviceOnline = true, isCloud = false,
        harness = "claude-code", harnessLabel = null, model = null, modelLabel = null, reasoning = null,
        branch = null, cwd = null, indicator = indicator, hostIndicator = indicator,
        workingSinceMs = null, lastActivityMs = lastActivityMs, timeLabel = timeLabel, createdAtMs = createdAtMs,
        unseen = unseen, unreadCount = unreadCount, runningSubagents = runningSubagents,
        workingSideChats = workingSideChats, archived = archived, pinned = false, sectionId = null, pullRequest = null,
        sendState = null, parentChatId = null, delegated = false, waitingOn = emptyList(),
        waitingSinceMs = null, childAsks = false, roomGen = 2u, sleepUntilMs = null, wokeAtMs = null, waitsOnProcess = false,
        botId = botId, isPlainSession = botId == null, isBotConversation = isConversation,
        isBotUserChat = isUserChat, isBotChildThread = isChildThread, empty = empty,
    )

    private fun bot(id: String = "bot-atlas", device: String = "mac", conversation: String? = "chat-atlas") = BotSummary(
        botId = id, name = "Atlas", handle = "atlas", deviceId = device, homePath = null,
        conversationChatId = conversation, harness = "claude-code", model = null, reasoning = null,
        archived = false, createdAtMs = 0, updatedAtMs = null,
    )

    private fun device(id: String = "mac", online: Boolean = true) = DeviceView(
        id = id, name = "MacBook", platform = "macos", online = online, lastSeenMs = null,
        version = null, capabilities = emptyList(), isExecutionHost = true, isSelf = false, sessionCount = 0u,
    )

    private fun thread(
        id: String,
        botId: String = "bot-atlas",
        parentChatId: String = "chat-atlas",
        childChatId: String = "chat-$id",
        status: String = "running",
        resultTurnId: String? = null,
        chipChatId: String? = null,
        createdAtMs: Long = 0,
        settledAtMs: Long? = null,
        workspace: String? = null,
    ) = BotThreadSummary(
        threadId = id, botId = botId, parentChatId = parentChatId, parentTurnId = "turn",
        childChatId = childChatId, deviceId = "mac", title = id, brief = "", harness = null, model = null,
        workspace = workspace?.let { uniffi.zeron_core.BotThreadWorkspace("space", it, null) },
        status = status, createdAtMs = createdAtMs, settledAtMs = settledAtMs, resultTurnId = resultTurnId,
        chipChatId = chipChatId, chipTurnId = null, subbotId = null, reasoning = null, messageId = "", updatedAtMs = null,
    )

    private fun task(
        id: String,
        botId: String = "bot-atlas",
        parentChatId: String = "chat-atlas",
        title: String = id,
        status: String = "open",
        open: Boolean = true,
        workflow: String? = null,
        stage: String? = null,
        threads: List<TaskThread> = emptyList(),
        createdAtMs: Long = 0,
        updatedAtMs: Long = 0,
    ) = TaskSummary(
        taskId = id, botId = botId, parentChatId = parentChatId, parentTurnId = null, title = title,
        status = status, open = open, workflow = workflow, stage = stage, threads = threads,
        createdAtMs = createdAtMs, updatedAtMs = updatedAtMs, closedAtMs = null,
    )

    @Test
    fun bot_branch_plan_closes_on_the_last_chat_or_the_folded_more_row() {
        val children = (1..7).map {
            BotChildRow("c$it", "Chat $it", BotRowState.Idle, unseen = false, unreadCount = 0, runningSubagents = 0, timeLabel = "", lastActivity = 0)
        }

        val folded = botBranchPlan(children, expanded = false)
        assertEquals(5, folded.shown.size)
        assertTrue(folded.more)
        assertTrue(folded.shown.none { it.last })

        val opened = botBranchPlan(children, expanded = true)
        assertEquals(7, opened.shown.size)
        assertFalse(opened.more)
        assertEquals(listOf(false, false, false, false, false, false, true), opened.shown.map { it.last })

        val two = botBranchPlan(children.take(2), expanded = false)
        assertFalse(two.more)
        assertEquals(listOf(false, true), two.shown.map { it.last })
    }

    @Test
    fun option_c_branch_geometry_matches_the_flat_list_mock() {
        // Avatar 28dp centred in the 48dp bot row: bottom at 38dp, spine starts 2dp below.
        assertEquals(48f, BOT_ROW_HEIGHT.value)
        assertEquals(40f, BOT_CHILD_ROW_HEIGHT.value)
        assertEquals(28f, BOT_TRUNK_X.value)
        assertEquals(48f, BOT_BRANCH_ARM_END.value)
        assertEquals(1.5f, BOT_BRANCH_STROKE.value)
        assertEquals(40f, BOT_BRANCH_START.value)
        // Child rows begin after the bot row; each elbow sits at its row centre.
        assertEquals(listOf(68f, 108f), botBranchCenters(shownRows = 2, more = false))
        // A folded branch closes on the "N more" row's centre instead.
        assertEquals(listOf(68f, 108f, 148f), botBranchCenters(shownRows = 2, more = true))
    }

    @Test
    fun bot_chats_stay_out_of_the_ordinary_chat_and_archive_lists() {
        val conversation = row("conv", botId = "bot-atlas", isConversation = true, isUserChat = true)
        val extra = row("extra", botId = "bot-atlas", isUserChat = true, archived = true)
        val child = row("child", botId = "bot-atlas", isChildThread = true)
        val mine = row("mine")

        assertFalse(listsAmongChats(conversation))
        assertFalse(listsAmongChats(extra))
        assertFalse(listsAmongChats(child))
        assertTrue(listsAmongChats(mine))

        assertFalse(listsAmongArchived(conversation))
        assertTrue(listsAmongArchived(extra))
        assertFalse(listsAmongArchived(child))
        assertTrue(listsAmongArchived(mine))
    }

    @Test
    fun a_bots_row_carries_its_chats_main_first_and_reads_their_state() {
        val rows = listOf(
            row("chat-atlas", botId = "bot-atlas", isConversation = true, isUserChat = true, title = "Atlas", lastActivityMs = 10, indicator = ChatIndicator.WORKING),
            row("chat-atlas-2", botId = "bot-atlas", isUserChat = true, title = "Second", lastActivityMs = 30, indicator = ChatIndicator.AWAITING_INPUT, unreadCount = 2u, runningSubagents = 1u, workingSideChats = 1u),
            row("chat-atlas-3", botId = "bot-atlas", isUserChat = true, title = "Third", lastActivityMs = 20, empty = true),
            row("chat-atlas-thread", botId = "bot-atlas", isChildThread = true, title = "Thread", indicator = ChatIndicator.WORKING),
            row("mine", title = "My chat"),
        )
        val out = botRows(
            bots = listOf(bot()),
            devices = listOf(device()),
            rows = rows,
            ledgers = mapOf("bot-atlas" to listOf(thread("t1", childChatId = "chat-atlas-thread"))),
        )
        assertEquals(1, out.size)
        val b = out[0]
        assertEquals(BotRowState.NeedsInput, b.state)
        assertEquals(listOf("chat-atlas", "chat-atlas-2"), b.children.map { it.id })
        val second = b.children[1]
        assertEquals(BotRowState.NeedsInput, second.state)
        assertEquals(2, second.unreadCount)
        assertEquals(2, second.runningSubagents)
        assertTrue(second.unseen)
        // Child rows are the bot's user chats only; its threads are not children.
        assertEquals(2, b.children.size)
    }

    @Test
    fun an_offline_host_quiets_live_state_but_keeps_synced_unread() {
        val rows = listOf(
            row("chat-atlas", botId = "bot-atlas", isConversation = true, isUserChat = true, indicator = ChatIndicator.WORKING),
            row("chat-atlas-2", botId = "bot-atlas", isUserChat = true, indicator = ChatIndicator.WORKING, unreadCount = 3u, runningSubagents = 2u),
        )
        val b = botRows(listOf(bot(device = "studio")), listOf(device("studio", online = false)), rows).single()
        assertEquals(BotRowState.Offline, b.state)
        assertEquals(BotRowState.Offline, b.children[1].state)
        assertEquals(3, b.children[1].unreadCount)
        assertEquals(0, b.children[1].runningSubagents)
    }

    @Test
    fun plus_reuses_the_newest_empty_chat_on_the_bots_own_device() {
        val chats = botChatRows(
            listOf(
                row("old", botId = "bot-atlas", isUserChat = true, deviceId = "mac", createdAtMs = 10, empty = true),
                row("new", botId = "bot-atlas", isUserChat = true, deviceId = "mac", createdAtMs = 30, empty = true),
                row("other-device", botId = "bot-atlas", isUserChat = true, deviceId = "studio", createdAtMs = 40, empty = true),
                row("filled", botId = "bot-atlas", isUserChat = true, deviceId = "mac", createdAtMs = 50, empty = false),
            ),
        )
        assertEquals("new", newestEmptyChat("bot-atlas", "mac", chats)?.id)
        assertNull(newestEmptyChat("bot-atlas", "vps", chats))
    }

    @Test
    fun plus_does_not_reuse_an_archived_empty_chat() {
        val chats = botChatRows(
            listOf(
                row("archived-empty", botId = "bot-atlas", isUserChat = true, deviceId = "mac", createdAtMs = 30, empty = true, archived = true),
                row("live-empty", botId = "bot-atlas", isUserChat = true, deviceId = "mac", createdAtMs = 10, empty = true),
            ),
        )
        assertEquals("live-empty", newestEmptyChat("bot-atlas", "mac", chats)?.id)
        assertNull(
            "an archived empty chat alone is not reused; + makes a fresh chat",
            newestEmptyChat(
                "bot-atlas",
                "mac",
                botChatRows(
                    listOf(
                        row("archived-empty", botId = "bot-atlas", isUserChat = true, deviceId = "mac", createdAtMs = 5, empty = true, archived = true),
                    ),
                ),
            ),
        )
    }

    @Test
    fun open_threads_keep_failed_ones_until_the_result_is_handed_back() {
        val threads = listOf(
            thread("running"),
            thread("queued", status = "queued"),
            thread("asking", status = "awaitingInput"),
            thread("done", status = "completed"),
            thread("cancelled", status = "cancelled"),
            thread("failed-open", status = "failed"),
            thread("failed-handed", status = "failed", resultTurnId = "turn-result"),
        )
        assertEquals(
            listOf("running", "queued", "asking", "failed-open"),
            botOpenThreads(threads).map { it.threadId },
        )
    }

    @Test
    fun threads_scope_by_parent_or_chip_chat() {
        val threads = listOf(
            thread("a", parentChatId = "chat-1"),
            thread("b", parentChatId = "chat-2", chipChatId = "chat-1"),
            thread("c", parentChatId = "chat-2"),
        )
        assertEquals(listOf("a", "b"), botThreadsFor(threads, "chat-1").map { it.threadId })
    }

    @Test
    fun formats_read_the_wire_statuses_in_words() {
        val now = 1_000_000_000L
        assertEquals("In progress", botTaskWord("inProgress"))
        assertEquals("Waiting on you", botTaskWord("waitingUser"))
        assertEquals("Working", botThreadWord("running"))
        assertEquals("Needs input", botThreadWord("awaitingInput"))
        assertEquals("development · implement · 5m ago", botTaskSubtitle(task("t", workflow = "development", stage = "implement", updatedAtMs = now - 5 * 60_000), now))
        assertEquals("every day 7:00 · won't fire", botAutomationSubtitle(AutomationSummary("a", "bot-atlas", "Triage", "", "every day 7:00", "paused", "mac", true, null, null, null, 0, 0), now))
        assertEquals("settled 12m ago · zeron", botThreadSubtitle(thread("t", status = "completed", createdAtMs = now - 60 * 60_000, settledAtMs = now - 12 * 60_000, workspace = "zeron"), "MacBook", now))
        assertEquals("now", botShort(10_000))
        assertEquals("3h", botShort(3 * 3600_000L))
    }

    @Test
    fun conversations_and_waits_follow_the_dashboard_rules() {
        val c = BotConversationSummary(
            chatId = "c", botId = "bot-atlas", title = "Atlas", hasTitle = true, isMainConversation = true,
            archived = false, indicator = ChatIndicator.COMPLETED, unseen = true, lastActivityMs = 0, timeLabel = "4m",
            deviceId = "mac", deviceName = "MacBook", deviceOnline = true, harness = "claude-code", model = null,
            createdAtMs = 0, empty = false,
        )
        assertEquals("New", botConversationWord(c))
        assertEquals("Main conversation · claude-code @ MacBook · 4m", botConversationSubtitle(c, "MacBook"))
        assertEquals("New conversation", botConversationTitle(c.copy(title = "New session", hasTitle = false)))

        val now = 1_000_000_000L
        val waits = buildBotWaits(
            expectations = listOf(
                ReplyExpectationSummary("e", "bot-atlas", "chat-atlas", "bot-hermes", "chat-hermes", "Question", "Body", "pending", now + 60_000, null, now - 30_000, now - 30_000),
            ),
            tasks = listOf(
                task("wait", status = "waitingUser", updatedAtMs = now - 10_000, threads = listOf(TaskThread("t-held", "chat-held", now))),
            ),
            threads = listOf(
                thread("held", childChatId = "chat-held", status = "awaitingInput", createdAtMs = now - 5_000),
                thread("loose", childChatId = "chat-loose", status = "awaitingInput", createdAtMs = now - 20_000),
            ),
            botId = "bot-atlas",
            handleOf = { if (it == "bot-hermes") "hermes" else it },
            deviceName = "MacBook",
            now = now,
        )
        assertEquals(listOf("e", "thread:loose", "task:wait"), waits.map { it.id })
        assertEquals("Waiting on @hermes · just now", waits[0].detail)
        assertEquals(BotWait.Kind.Thread("chat-loose"), waits[1].kind)
    }
}
