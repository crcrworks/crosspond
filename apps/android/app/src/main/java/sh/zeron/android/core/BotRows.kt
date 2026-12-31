package sh.zeron.android.core

import uniffi.zeron_core.BotSummary
import uniffi.zeron_core.BotThreadSummary
import uniffi.zeron_core.ChatIndicator
import uniffi.zeron_core.DeviceView
import uniffi.zeron_core.SessionRow

/**
 * The Bots section's model, the Android counterpart of iOS `BotRowModel`:
 * one row per live bot, its user-facing chats hung under it, and the state
 * the section reads from the same synced rows and host thread ledgers.
 */
data class BotActivity(
    val needsInput: Boolean = false,
    val failed: Boolean = false,
    val working: Boolean = false,
    val unseen: Boolean = false,
    val lastActivity: Long = 0,
    val unreadCount: Int = 0,
    val runningSubagents: Int = 0,
)

enum class BotRowState(val label: String) {
    NeedsInput("Input"),
    Failed("Failed"),
    Working("Working"),
    Idle("Idle"),
    Offline("Offline"),
}

/** One of a bot's user-facing chats (its main conversation or an additional one). */
data class BotChildRow(
    val id: String,
    val title: String,
    val state: BotRowState,
    val unseen: Boolean,
    val unreadCount: Int,
    val runningSubagents: Int,
    val timeLabel: String,
    val lastActivity: Long,
)

/** One bot's row on the Sessions page. */
data class BotRow(
    val id: String,
    val name: String,
    val handle: String,
    val harness: String,
    val deviceId: String,
    val deviceName: String?,
    val deviceOnline: Boolean,
    val conversationChatId: String?,
    val lastActivity: Long,
    val state: BotRowState,
    val children: List<BotChildRow>,
) {
    val needsYou: Boolean get() = state == BotRowState.NeedsInput || state == BotRowState.Failed
}

/** One synced chat as the bot tree classifies it. */
data class BotChatRow(
    val id: String,
    val botId: String?,
    val title: String,
    val deviceId: String,
    val createdAtMs: Long,
    val isBotConversation: Boolean,
    val isBotUserChat: Boolean,
    val isBotChildThread: Boolean,
    val archived: Boolean,
    val empty: Boolean,
    val activity: BotActivity,
    val timeLabel: String,
)

/** A thread the bot started, as its row's ledger or its child chat says it stands. */
data class BotThreadSignal(
    val chatId: String?,
    val activity: BotActivity,
)

data class BotRowInput(
    val botId: String,
    val name: String,
    val handle: String,
    val harness: String,
    val deviceId: String,
    val deviceName: String?,
    val deviceOnline: Boolean,
    val archived: Boolean = false,
    val conversationChatId: String?,
    val conversation: BotActivity? = null,
    val threads: List<BotThreadSignal> = emptyList(),
)

/** Whether a chat belongs in the ordinary Chats lists. */
fun listsAmongChats(row: SessionRow): Boolean =
    !row.isBotConversation && !row.isBotUserChat && !row.isBotChildThread

/** Whether a chat belongs on the Archived shelf. */
fun listsAmongArchived(row: SessionRow): Boolean =
    !row.isBotConversation && !row.isBotChildThread

/** Its conversation's state, from the synced chat row's host-reported indicator. */
fun botActivity(
    indicator: ChatIndicator,
    unseen: Boolean,
    lastActivityMs: Long,
    unreadCount: Int = 0,
    runningSubagents: Int = 0,
): BotActivity {
    val seen = unseen || unreadCount > 0
    return when (indicator) {
        ChatIndicator.AWAITING_INPUT -> BotActivity(needsInput = true, unseen = seen, lastActivity = lastActivityMs, unreadCount = unreadCount, runningSubagents = runningSubagents)
        ChatIndicator.ERRORED -> BotActivity(failed = true, unseen = seen, lastActivity = lastActivityMs, unreadCount = unreadCount, runningSubagents = runningSubagents)
        ChatIndicator.WORKING, ChatIndicator.WAITING -> BotActivity(working = true, unseen = seen, lastActivity = lastActivityMs, unreadCount = unreadCount, runningSubagents = runningSubagents)
        ChatIndicator.COMPLETED, ChatIndicator.IDLE -> BotActivity(unseen = seen, lastActivity = lastActivityMs, unreadCount = unreadCount, runningSubagents = runningSubagents)
    }
}

/** A thread's state, from its host ledger row's wire status. */
fun botActivity(status: String, synced: BotActivity? = null): BotActivity {
    var a = when (status) {
        "awaitingInput" -> BotActivity(needsInput = true)
        "failed" -> BotActivity(failed = true)
        "running", "queued" -> BotActivity(working = true)
        else -> BotActivity()
    }
    if (synced != null) {
        a = a.copy(
            unseen = synced.unseen || synced.unreadCount > 0,
            lastActivity = synced.lastActivity,
            unreadCount = synced.unreadCount,
            runningSubagents = synced.runningSubagents,
        )
        if (!a.needsInput && !a.failed && !a.working) {
            a = a.copy(needsInput = synced.needsInput, failed = synced.failed, working = synced.working)
        }
    }
    return a
}

/** Every synced chat as the Bots tree classifies it. */
fun botChatRows(rows: Collection<SessionRow>): List<BotChatRow> = rows.map { row ->
    BotChatRow(
        id = row.id,
        botId = row.botId,
        title = row.title,
        deviceId = row.deviceId,
        createdAtMs = row.createdAtMs,
        isBotConversation = row.isBotConversation,
        isBotUserChat = row.isBotUserChat,
        isBotChildThread = row.isBotChildThread,
        archived = row.archived,
        empty = row.empty,
        activity = botActivity(
            indicator = row.indicator,
            unseen = row.unseen,
            lastActivityMs = row.lastActivityMs,
            unreadCount = row.unreadCount.toInt(),
            runningSubagents = (row.runningSubagents + row.workingSideChats).toInt(),
        ),
        timeLabel = row.timeLabel,
    )
}

/** The Bots section's rows: one per live bot in registry order, chats under it. */
fun botRows(
    bots: List<BotSummary>,
    devices: List<DeviceView>,
    rows: Collection<SessionRow>,
    ledgers: Map<String, List<BotThreadSummary>> = emptyMap(),
): List<BotRow> {
    val byDevice = devices.associateBy { it.id }
    val byId = rows.associateBy { it.id }
    val chats = botChatRows(rows)
    val inputs = bots.map { bot ->
        val device = byDevice[bot.deviceId]
        val conversationRow = bot.conversationChatId?.let { byId[it] }
        val conversation = conversationRow?.let {
            botActivity(
                indicator = it.indicator,
                unseen = it.unseen,
                lastActivityMs = it.lastActivityMs,
                unreadCount = it.unreadCount.toInt(),
                runningSubagents = (it.runningSubagents + it.workingSideChats).toInt(),
            )
        }
        val threads = mutableListOf<BotThreadSignal>()
        val known = HashSet<String>()
        for (row in rows) {
            if (row.isBotChildThread && row.botId == bot.botId) {
                known.add(row.id)
                threads.add(
                    BotThreadSignal(
                        chatId = row.id,
                        activity = botActivity(
                            indicator = row.indicator,
                            unseen = row.unseen,
                            lastActivityMs = row.lastActivityMs,
                            unreadCount = row.unreadCount.toInt(),
                            runningSubagents = (row.runningSubagents + row.workingSideChats).toInt(),
                        ),
                    ),
                )
            }
        }
        for (thread in ledgers[bot.botId].orEmpty()) {
            if (thread.childChatId in known) continue
            val syncedRow = byId[thread.childChatId]
            val synced = syncedRow?.let {
                botActivity(
                    indicator = it.indicator,
                    unseen = it.unseen,
                    lastActivityMs = it.lastActivityMs,
                    unreadCount = it.unreadCount.toInt(),
                    runningSubagents = (it.runningSubagents + it.workingSideChats).toInt(),
                )
            }
            threads.add(BotThreadSignal(thread.childChatId, botActivity(thread.status, synced)))
        }
        BotRowInput(
            botId = bot.botId,
            name = bot.name,
            handle = bot.handle,
            harness = bot.harness,
            deviceId = bot.deviceId,
            deviceName = device?.name,
            deviceOnline = device?.online ?: true,
            archived = bot.archived,
            conversationChatId = bot.conversationChatId,
            conversation = conversation,
            threads = threads,
        )
    }
    return inputs.filter { !it.archived }.map { input ->
        val children = botChildren(input, chats)
        val asking = (if (input.conversation?.needsInput == true) 1 else 0) +
            input.threads.count { it.activity.needsInput } +
            children.count { it.state == BotRowState.NeedsInput }
        val failed = (if (input.conversation?.failed == true) 1 else 0) +
            input.threads.count { it.activity.failed } +
            children.count { it.state == BotRowState.Failed }
        val running = input.threads.count { it.activity.working } +
            children.count { it.state == BotRowState.Working }
        val workingNow = running > 0 || input.conversation?.working == true
        val state = when {
            !input.deviceOnline -> BotRowState.Offline
            asking > 0 -> BotRowState.NeedsInput
            failed > 0 -> BotRowState.Failed
            workingNow -> BotRowState.Working
            else -> BotRowState.Idle
        }
        BotRow(
            id = input.botId,
            name = input.name,
            handle = input.handle,
            harness = input.harness,
            deviceId = input.deviceId,
            deviceName = input.deviceName,
            deviceOnline = input.deviceOnline,
            conversationChatId = input.conversationChatId,
            lastActivity = input.conversation?.lastActivity ?: 0,
            state = state,
            children = children,
        )
    }
}

/** A bot's user-facing chats: main first, then the rest newest first. */
fun botChildren(input: BotRowInput, chats: List<BotChatRow>): List<BotChildRow> {
    val candidates = chats.filter { chat ->
        chat.botId == input.botId && chat.isBotUserChat && !chat.archived && !chat.empty
    }
    val isMain: (BotChatRow) -> Boolean = { it.isBotConversation || it.id == input.conversationChatId }
    return candidates
        .sortedWith(
            compareByDescending<BotChatRow> { isMain(it) }
                .thenByDescending { it.activity.lastActivity }
                .thenBy { it.id },
        )
        .map { chat ->
            val state = when {
                !input.deviceOnline -> BotRowState.Offline
                chat.activity.needsInput -> BotRowState.NeedsInput
                chat.activity.failed -> BotRowState.Failed
                chat.activity.working -> BotRowState.Working
                else -> BotRowState.Idle
            }
            BotChildRow(
                id = chat.id,
                title = chat.title,
                state = state,
                unseen = chat.activity.unseen || chat.activity.unreadCount > 0,
                unreadCount = chat.activity.unreadCount,
                runningSubagents = if (input.deviceOnline) chat.activity.runningSubagents else 0,
                timeLabel = chat.timeLabel,
                lastActivity = chat.activity.lastActivity,
            )
        }
}

/** The newest empty user-facing chat on the bot's own device, reused by `+`. */
fun newestEmptyChat(botId: String, deviceId: String, chats: List<BotChatRow>): BotChatRow? =
    chats.filter {
        it.botId == botId && it.isBotUserChat && it.deviceId == deviceId && it.empty && !it.archived
    }.sortedWith(compareByDescending<BotChatRow> { it.createdAtMs }.thenBy { it.id }).firstOrNull()
