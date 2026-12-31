package sh.zeron.android.ui

import uniffi.zeron_core.AutomationSummary
import uniffi.zeron_core.BotConversationSummary
import uniffi.zeron_core.BotThreadSummary
import uniffi.zeron_core.ChatIndicator
import uniffi.zeron_core.ReplyExpectationSummary
import uniffi.zeron_core.TaskSummary

/** How a bot-ledger row reads, matching iOS `BotActivityStatus`. */
enum class BotActivityStatus(val word: String) {
    Owed("Open"),
    Working("Working"),
    Waiting("Waiting for you"),
    Done("Done"),
    Failed("Failed"),
    Cancelled("Cancelled");

    companion object {
        fun ofTask(status: String): BotActivityStatus = when (status) {
            "inProgress" -> Working
            "waitingUser" -> Waiting
            "done" -> Done
            "cancelled" -> Cancelled
            else -> Owed
        }

        fun ofThread(status: String): BotActivityStatus = when (status) {
            "running" -> Working
            "awaitingInput" -> Waiting
            "completed" -> Done
            "failed" -> Failed
            "cancelled" -> Cancelled
            else -> Owed
        }
    }
}

private val SETTLED = setOf("completed", "failed", "cancelled")

fun botSettled(status: String): Boolean = status in SETTLED

/** Threads still someone's to watch (the tray's Threads tab). */
fun botOpenThreads(threads: List<BotThreadSummary>): List<BotThreadSummary> =
    threads.filter { thread ->
        when (BotActivityStatus.ofThread(thread.status)) {
            BotActivityStatus.Done, BotActivityStatus.Cancelled -> false
            BotActivityStatus.Failed -> thread.resultTurnId == null
            BotActivityStatus.Owed, BotActivityStatus.Working, BotActivityStatus.Waiting -> true
        }
    }

/** Which of a bot's threads belong to one of its chats. */
fun botThreadsFor(threads: List<BotThreadSummary>, chatId: String): List<BotThreadSummary> =
    threads.filter { it.parentChatId == chatId || it.chipChatId == chatId }

fun botThreadWord(status: String): String = when (status) {
    "running" -> "Working"
    "awaitingInput" -> "Needs input"
    "failed" -> "Failed"
    "completed" -> "Done"
    "cancelled" -> "Cancelled"
    "queued" -> "Queued"
    else -> status
}

fun botTaskWord(status: String): String = when (status) {
    "open" -> "Open"
    "inProgress" -> "In progress"
    "waitingUser" -> "Waiting on you"
    "done" -> "Done"
    "cancelled" -> "Cancelled"
    else -> status
}

fun botAutomationWord(a: AutomationSummary): String {
    if (a.paused) return "Paused"
    return when (a.status) {
        "active" -> "Active"
        "paused" -> "Paused"
        "held" -> "On hold"
        "blocked" -> "Blocked"
        else -> a.status?.ifEmpty { "Active" } ?: "Active"
    }
}

fun botThreadSubtitle(thread: BotThreadSummary, deviceName: String, now: Long = System.currentTimeMillis()): String {
    val parts = mutableListOf<String>()
    if (botSettled(thread.status) && thread.settledAtMs != null) {
        parts.add("settled ${botAgo(thread.settledAtMs!!, now)}")
    } else {
        parts.add(botAgo(thread.createdAtMs, now))
    }
    val workspace = thread.workspace?.name
    if (!workspace.isNullOrEmpty()) parts.add(workspace) else if (deviceName.isNotEmpty()) parts.add(deviceName)
    return parts.joinToString(" · ")
}

fun botTaskSubtitle(task: TaskSummary, now: Long = System.currentTimeMillis()): String {
    val parts = mutableListOf<String>()
    val workflow = task.workflow
    if (!workflow.isNullOrEmpty()) {
        val stage = task.stage
        parts.add(if (!stage.isNullOrEmpty()) "$workflow · $stage" else workflow)
    }
    parts.add(botAgo(task.updatedAtMs, now))
    return parts.joinToString(" · ")
}

fun botAutomationSubtitle(a: AutomationSummary, now: Long = System.currentTimeMillis()): String {
    val parts = mutableListOf<String>()
    val trigger = a.triggerText
    if (!trigger.isNullOrEmpty()) parts.add(trigger)
    if (a.paused) {
        parts.add("won't fire")
    } else if (a.nextDueAtMs != null && a.nextDueAtMs!! > now) {
        parts.add("next ${botUntil(a.nextDueAtMs!!, now)}")
    } else if (a.lastFiredAtMs != null) {
        parts.add("last fired ${botAgo(a.lastFiredAtMs!!, now)}")
    } else if (a.status == "blocked") {
        parts.add("waiting for this host to settle")
    }
    return parts.joinToString(" · ")
}

fun botConversationTitle(c: BotConversationSummary): String {
    val title = c.title.trim()
    if (c.hasTitle && title.isNotEmpty()) return title
    return "New conversation"
}

fun botConversationWord(c: BotConversationSummary): String? = when (c.indicator) {
    ChatIndicator.WORKING, ChatIndicator.WAITING -> "Working"
    ChatIndicator.AWAITING_INPUT -> "Needs input"
    ChatIndicator.ERRORED -> "Failed"
    ChatIndicator.COMPLETED -> if (c.unseen) "New" else null
    ChatIndicator.IDLE -> null
}

fun botConversationSubtitle(c: BotConversationSummary, deviceName: String): String {
    val parts = mutableListOf<String>()
    if (c.isMainConversation) parts.add("Main conversation")
    val harness = c.harness
    if (!harness.isNullOrEmpty()) {
        parts.add(if (deviceName.isEmpty()) harness else "$harness @ $deviceName")
    } else if (deviceName.isNotEmpty()) {
        parts.add(deviceName)
    }
    if (c.archived) {
        parts.add("archived")
    } else if (c.timeLabel.isNotEmpty()) {
        parts.add(c.timeLabel)
    }
    return parts.joinToString(" · ")
}

fun botHostName(name: String?, id: String): String =
    if (!name.isNullOrEmpty()) name else id

/** "now" / "12m" / "4h" / "2d" / "3w". */
fun botShort(elapsedMs: Long): String {
    val seconds = (maxOf(0L, elapsedMs) / 1000L)
    if (seconds < 60) return "now"
    val minutes = seconds / 60
    if (minutes < 60) return "${minutes}m"
    val hours = minutes / 60
    if (hours < 24) return "${hours}h"
    val days = hours / 24
    if (days < 7) return "${days}d"
    return "${days / 7}w"
}

fun botSince(ms: Long, now: Long = System.currentTimeMillis()): String = botShort(now - ms)

fun botAgo(ms: Long, now: Long = System.currentTimeMillis()): String {
    val text = botSince(ms, now)
    return if (text == "now") "just now" else "$text ago"
}

fun botUntil(ms: Long, now: Long = System.currentTimeMillis()): String {
    val seconds = maxOf(0L, ms - now) / 1000L
    if (seconds < 60) return "in <1m"
    if (seconds < 3600) return "in ${seconds / 60}m"
    if (seconds < 86_400) return "in ${seconds / 3600}h"
    return "in ${seconds / 86_400}d"
}

/** A wait a bot holds: a reply expectation, a waiting task, or a thread asking the person. */
data class BotWait(
    val id: String,
    val kind: Kind,
    val title: String,
    val detail: String,
    val sinceMs: Long,
    val overdue: Boolean,
) {
    sealed interface Kind {
        data class Asked(val botId: String) : Kind
        data class AskedBy(val botId: String) : Kind
        data class Task(val taskId: String) : Kind
        data class Thread(val chatId: String) : Kind

        val navigable: Boolean get() = this is Task || this is Thread
    }
}

fun botReplyWait(
    e: ReplyExpectationSummary,
    botId: String,
    handleOf: (String) -> String,
    now: Long = System.currentTimeMillis(),
): BotWait {
    val mine = e.senderBotId == botId
    val otherId = if (mine) e.recipientBotId else e.senderBotId
    val other = "@${handleOf(otherId)}"
    val title = if (e.subject.isEmpty()) e.body else e.subject
    var detail = if (mine) "Waiting on $other" else "$other is waiting on this bot"
    detail += " · ${botAgo(e.createdAtMs, now)}"
    if (e.checkAtMs <= now) detail += " · check due"
    return BotWait(
        id = e.expectationId,
        kind = if (mine) BotWait.Kind.Asked(otherId) else BotWait.Kind.AskedBy(otherId),
        title = if (title.isEmpty()) "Question to $other" else title,
        detail = detail,
        sinceMs = e.createdAtMs,
        overdue = e.checkAtMs <= now,
    )
}

fun botTaskWait(task: TaskSummary, now: Long = System.currentTimeMillis()): BotWait = BotWait(
    id = "task:${task.taskId}",
    kind = BotWait.Kind.Task(task.taskId),
    title = task.title,
    detail = "Task · waiting on you · ${botAgo(task.updatedAtMs, now)}",
    sinceMs = task.updatedAtMs,
    overdue = false,
)

fun botThreadWait(thread: BotThreadSummary, deviceName: String = "", now: Long = System.currentTimeMillis()): BotWait {
    val detail = mutableListOf("Thread · asking you", botAgo(thread.createdAtMs, now))
    val workspace = thread.workspace?.name
    if (!workspace.isNullOrEmpty()) detail.add(workspace) else if (deviceName.isNotEmpty()) detail.add(deviceName)
    return BotWait(
        id = "thread:${thread.threadId}",
        kind = BotWait.Kind.Thread(thread.childChatId),
        title = thread.title,
        detail = detail.joinToString(" · "),
        sinceMs = thread.createdAtMs,
        overdue = false,
    )
}

/** All waits a bot holds, oldest first. */
fun buildBotWaits(
    expectations: List<ReplyExpectationSummary>,
    tasks: List<TaskSummary>,
    threads: List<BotThreadSummary>,
    botId: String,
    handleOf: (String) -> String,
    deviceName: String = "",
    now: Long = System.currentTimeMillis(),
): List<BotWait> {
    val rows = mutableListOf<BotWait>()
    rows += expectations.filter { it.status == "pending" }.map { botReplyWait(it, botId, handleOf, now) }
    val waitingTasks = tasks.filter { it.status == "waitingUser" }
    rows += waitingTasks.map { botTaskWait(it, now) }
    val held = waitingTasks.flatMap { t -> t.threads.map { it.chatId } }.toSet()
    rows += threads
        .filter { it.status == "awaitingInput" && it.childChatId !in held }
        .map { botThreadWait(it, deviceName, now) }
    return rows.sortedBy { it.sinceMs }
}
