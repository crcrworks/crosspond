package sh.zeron.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.IconButton
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sh.zeron.android.core.AppModel
import sh.zeron.android.design.ZIcon
import sh.zeron.android.design.ZIcons
import uniffi.zeron_core.AutomationSummary
import uniffi.zeron_core.BotConversationSummary
import uniffi.zeron_core.BotSummary
import uniffi.zeron_core.BotThreadSummary
import uniffi.zeron_core.ChatIndicator
import uniffi.zeron_core.CoreClient
import uniffi.zeron_core.TaskSummary
import uniffi.zeron_core.WorkflowRunSummary

/** A bot-ledger row's status glyph (the sidebar's states, Android's ink). */
@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun BotStatusGlyph(status: BotActivityStatus, modifier: Modifier = Modifier) {
    val scheme = MaterialTheme.colorScheme
    when (status) {
        BotActivityStatus.Working -> LoadingIndicator(modifier.size(18.dp), color = scheme.primary)
        BotActivityStatus.Waiting -> ZIcon(ZIcons.StatusInput, null, modifier.size(16.dp), tint = warningColor())
        BotActivityStatus.Done -> ZIcon(ZIcons.Check, null, modifier.size(16.dp), tint = successColor())
        BotActivityStatus.Failed -> Box(modifier.size(16.dp), contentAlignment = Alignment.Center) {
            Box(Modifier.size(8.dp).clip(CircleShape).background(scheme.error))
        }
        BotActivityStatus.Owed, BotActivityStatus.Cancelled -> Box(modifier.size(16.dp), contentAlignment = Alignment.Center) {
            Box(Modifier.size(8.dp).clip(CircleShape).background(scheme.outline))
        }
    }
}

@Composable
fun botStatusTone(status: BotActivityStatus): Color = when (status) {
    BotActivityStatus.Owed, BotActivityStatus.Cancelled -> MaterialTheme.colorScheme.outline
    BotActivityStatus.Working -> MaterialTheme.colorScheme.primary
    BotActivityStatus.Waiting -> warningColor()
    BotActivityStatus.Done -> successColor()
    BotActivityStatus.Failed -> MaterialTheme.colorScheme.error
}

@Composable
fun BotTopBar(
    title: String,
    subtitle: String,
    onBack: () -> Unit,
    actions: @Composable RowScope.() -> Unit = {},
) {
    Row(
        Modifier.fillMaxWidth().statusBarsPadding().padding(start = 12.dp, end = 12.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        TonalCircleButton(ZIcons.Back, "Back", onClick = onBack, container = MaterialTheme.colorScheme.surfaceContainerHighest)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
            Text(title, style = MaterialTheme.typography.titleLargeEmphasized, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (subtitle.isNotEmpty()) {
                Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        actions()
    }
}

@Composable
fun BotSectionHeader(title: String, count: Int? = null, action: (@Composable () -> Unit)? = null) {
    Row(
        Modifier.fillMaxWidth().padding(start = 28.dp, end = 16.dp, top = 20.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, style = MaterialTheme.typography.titleSmallEmphasized, color = MaterialTheme.colorScheme.primary, modifier = Modifier.weight(1f))
        if (count != null) {
            Text("$count", style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (action != null) {
            Spacer(Modifier.width(8.dp))
            action()
        }
    }
}

@Composable
fun BotEmptyLine(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(start = 28.dp, end = 28.dp, top = 4.dp, bottom = 12.dp),
    )
}

@Composable
fun BotNoticeLine(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodyMedium,
        color = warningColor(),
        modifier = Modifier.padding(start = 28.dp, end = 28.dp, top = 6.dp, bottom = 6.dp),
    )
}

/** One ledger row: glyph, title over a quiet line, optional trailing word / control. */
@Composable
fun BotLedgerRow(
    glyph: @Composable () -> Unit,
    title: String,
    subtitle: String,
    trailing: String? = null,
    trailingTone: Color = MaterialTheme.colorScheme.onSurfaceVariant,
    chevron: Boolean = false,
    onClick: (() -> Unit)? = null,
    trailingContent: (@Composable () -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = cardColor(),
        modifier = modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 2.dp),
    ) {
        Row(
            Modifier.fillMaxWidth()
                .then(if (onClick != null) Modifier.clickable(onClickLabel = title, onClick = onClick) else Modifier)
                .padding(horizontal = 16.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.size(20.dp), contentAlignment = Alignment.Center) { glyph() }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (subtitle.isNotEmpty()) {
                    Spacer(Modifier.height(2.dp))
                    Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            }
            if (trailing != null) {
                Spacer(Modifier.width(10.dp))
                Text(trailing, style = MaterialTheme.typography.labelLarge, color = trailingTone, maxLines = 1)
            }
            if (trailingContent != null) {
                Spacer(Modifier.width(10.dp))
                trailingContent()
            }
            if (chevron) {
                Spacer(Modifier.width(6.dp))
                ZIcon(ZIcons.ChevronRight, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.outline)
            }
        }
    }
}

@Composable
fun BotAutomationRow(a: AutomationSummary, onToggle: (Boolean) -> Unit) {
    val status = when {
        a.paused -> BotActivityStatus.Cancelled
        a.status == "blocked" -> BotActivityStatus.Failed
        a.status == "held" -> BotActivityStatus.Waiting
        else -> BotActivityStatus.Working
    }
    BotLedgerRow(
        glyph = { BotStatusGlyph(status) },
        title = a.name,
        subtitle = botAutomationSubtitle(a),
        trailingContent = {
            Switch(checked = !a.paused, onCheckedChange = { onToggle(!it) })
        },
    )
}

@Composable
fun BotTaskRow(task: TaskSummary, onClick: () -> Unit) {
    val status = BotActivityStatus.ofTask(task.status)
    BotLedgerRow(
        glyph = { BotStatusGlyph(status) },
        title = task.title.trim().ifEmpty { "Task" },
        subtitle = botTaskSubtitle(task),
        trailing = botTaskWord(task.status),
        trailingTone = if (status == BotActivityStatus.Waiting) warningColor() else botStatusTone(status),
        chevron = true,
        onClick = onClick,
    )
}

@Composable
fun BotThreadRow(thread: BotThreadSummary, deviceName: String, indent: Boolean = false, onClick: () -> Unit) {
    val status = BotActivityStatus.ofThread(thread.status)
    BotLedgerRow(
        glyph = { BotStatusGlyph(status) },
        title = thread.title.trim().ifEmpty { "Thread" },
        subtitle = "${botThreadWord(thread.status)} · ${botThreadSubtitle(thread, deviceName)}",
        trailing = null,
        chevron = true,
        onClick = onClick,
        modifier = if (indent) Modifier.padding(start = 24.dp) else Modifier,
    )
}

@Composable
fun BotConversationRow(c: BotConversationSummary, deviceName: String, onClick: () -> Unit) {
    val status = when (c.indicator) {
        ChatIndicator.WORKING, ChatIndicator.WAITING -> BotActivityStatus.Working
        ChatIndicator.AWAITING_INPUT -> BotActivityStatus.Waiting
        ChatIndicator.ERRORED -> BotActivityStatus.Failed
        ChatIndicator.COMPLETED -> if (c.unseen) BotActivityStatus.Done else BotActivityStatus.Owed
        ChatIndicator.IDLE -> BotActivityStatus.Owed
    }
    val word = botConversationWord(c)
    BotLedgerRow(
        glyph = { BotStatusGlyph(status) },
        title = botConversationTitle(c),
        subtitle = botConversationSubtitle(c, deviceName),
        trailing = word,
        trailingTone = if (c.indicator == ChatIndicator.ERRORED) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        chevron = true,
        onClick = onClick,
    )
}

// ── Bot Dashboard ─────────────────────────────────────────────────────────

/**
 * What tapping a bot row opens (iOS `BotDashboardViewController`): its
 * conversations with a `+`, its open tasks, automations and running threads,
 * and the way into the bot's Info sheet.
 */
@Composable
fun BotDashboardScreen(
    model: AppModel,
    botId: String,
    onBack: () -> Unit,
    onOpenChat: (String) -> Unit,
    onOpenInfo: (String, String?) -> Unit,
) {
    val client by model.client.collectAsState()
    val workspace by model.workspace.collectAsState()
    val scope = rememberCoroutineScope()
    val bot = remember(workspace, botId, client) { client?.bot(botId) }
    val deviceName = remember(workspace, bot?.deviceId) { bot?.deviceId?.let { model.deviceName(it) } ?: "" }
    val botOnline = remember(workspace, bot?.deviceId) {
        workspace?.devices?.firstOrNull { it.id == bot?.deviceId }?.online ?: true
    }
    var conversations by remember { mutableStateOf<List<BotConversationSummary>>(emptyList()) }
    var tasks by remember { mutableStateOf<List<TaskSummary>>(emptyList()) }
    var automations by remember { mutableStateOf<List<AutomationSummary>>(emptyList()) }
    var threads by remember { mutableStateOf<List<BotThreadSummary>>(emptyList()) }
    var notice by remember { mutableStateOf<String?>(null) }
    var loaded by remember { mutableStateOf(false) }
    var making by remember { mutableStateOf(false) }
    var detailTask by remember { mutableStateOf<TaskSummary?>(null) }

    LaunchedEffect(botId, workspace?.revision, client) {
        val c = client ?: return@LaunchedEffect
        conversations = c.botConversations(botId).filter { !it.empty }
        val deviceId = c.bot(botId)?.deviceId
        if (deviceId == null) {
            notice = "This bot isn't in the workspace yet."
            loaded = true
            return@LaunchedEffect
        }
        val nextTasks = runCatching { c.listTasks(deviceId, botId, null, true) }
        val nextAutomations = runCatching { c.listAutomations(deviceId, botId, null) }
        val nextThreads = runCatching { c.listBotThreads(deviceId, botId, null) }
        notice = if (nextTasks.isFailure && nextAutomations.isFailure && nextThreads.isFailure) {
            if (deviceName.isEmpty()) "Couldn't read this bot's tasks and automations right now." else "Couldn't reach $deviceName right now."
        } else null
        nextTasks.getOrNull()?.let { tasks = it }
        nextAutomations.getOrNull()?.let { automations = it }
        nextThreads.getOrNull()?.let { list -> threads = list.filter { !botSettled(it.status) } }
        loaded = true
    }

    fun newConversation() {
        if (making) return
        making = true
        scope.launch {
            val id = model.newBotConversation(botId)
            making = false
            if (id != null) {
                model.refreshWorkspace()
                onOpenChat(id)
            } else {
                model.toast("Couldn't start a conversation with ${bot?.name ?: "this bot"}.")
            }
        }
    }

    fun openInfo() {
        val chat = bot?.conversationChatId
        if (chat != null) {
            onOpenInfo(botId, chat)
        } else {
            scope.launch {
                val id = model.openBotConversation(botId)
                if (id != null) onOpenInfo(botId, id) else model.toast("Couldn't open ${bot?.name ?: "this bot"}'s details.")
            }
        }
    }

    val subtitle = listOfNotNull(
        bot?.handle?.takeIf { it.isNotEmpty() }?.let { "@$it" },
        bot?.harness?.takeIf { it.isNotEmpty() },
        deviceName.takeIf { it.isNotEmpty() },
        if (bot?.archived == true) "archived" else null,
    ).joinToString(" · ")

    Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
        BotTopBar(
            title = bot?.name ?: "Bot",
            subtitle = subtitle,
            onBack = onBack,
            actions = {
                IconButton(onClick = { openInfo() }) {
                    ZIcon(ZIcons.Info, "Bot details", Modifier.size(22.dp))
                }
            },
        )
        LazyColumn(contentPadding = PaddingValues(bottom = 40.dp), modifier = Modifier.fillMaxSize()) {
            item("h-conv") {
                BotSectionHeader("Conversations", conversations.size) {
                    IconButton(onClick = { newConversation() }, enabled = !making && botOnline) {
                        ZIcon(ZIcons.Plus, "New conversation", Modifier.size(20.dp))
                    }
                }
            }
            if (conversations.isEmpty()) item("empty-conv") { BotEmptyLine("No conversations yet.") }
            items(conversations, key = { "conv/${it.chatId}" }) { row ->
                BotConversationRow(row, model.deviceName(row.deviceId)) { onOpenChat(row.chatId) }
            }

            item("h-tasks") {
                BotSectionHeader("Tasks", if (tasks.isEmpty()) null else tasks.size)
            }
            notice?.let { item("notice") { BotNoticeLine(it) } }
            if (tasks.isEmpty()) item("empty-tasks") { BotEmptyLine(if (loaded) "No open tasks." else "Reading the ledger…") }
            items(tasks, key = { "task/${it.taskId}" }) { task ->
                BotTaskRow(task) { detailTask = task }
            }

            item("h-auto") {
                BotSectionHeader("Automations", if (automations.isEmpty()) null else automations.size)
            }
            if (automations.isEmpty()) item("empty-auto") { BotEmptyLine("No automations.") }
            items(automations, key = { "auto/${it.automationId}" }) { row ->
                BotAutomationRow(row) { paused ->
                    val device = row.deviceId.ifEmpty { bot?.deviceId ?: "" }
                    if (device.isEmpty()) return@BotAutomationRow
                    automations = automations.map { if (it.automationId == row.automationId) it.copy(paused = paused) else it }
                    scope.launch {
                        val updated = runCatching { c(client, device, row.automationId, paused) }.getOrNull()
                        if (updated != null) {
                            automations = automations.map { if (it.automationId == row.automationId) updated else it }
                        } else {
                            automations = automations.map { if (it.automationId == row.automationId) row else it }
                            model.toast(if (paused) "Couldn't pause this automation" else "Couldn't resume this automation")
                        }
                    }
                }
            }

            item("h-threads") {
                BotSectionHeader("Running", if (threads.isEmpty()) null else threads.size)
            }
            if (threads.isEmpty()) item("empty-threads") { BotEmptyLine("Nothing running.") }
            items(threads, key = { "thread/${it.threadId}" }) { thread ->
                BotThreadRow(thread, deviceName) { onOpenChat(thread.childChatId) }
            }
        }
    }

    detailTask?.let { task ->
        TaskDetailSheet(
            model = model,
            task = task,
            threads = threads,
            deviceId = bot?.deviceId,
            onDismiss = { detailTask = null },
            onOpenChat = { chat ->
                detailTask = null
                onOpenChat(chat)
            },
        )
    }
}

private suspend fun c(client: CoreClient?, device: String, automationId: String, paused: Boolean): AutomationSummary? {
    val core = client ?: return null
    return core.setAutomationPaused(device, automationId, paused)
}

// ── Bot Info ──────────────────────────────────────────────────────────────

/** A bot's information surface (iOS `BotInfoViewController`): running threads, open tasks, automations, waits and the settled archive. */
@Composable
fun BotInfoScreen(
    model: AppModel,
    botId: String,
    chatId: String?,
    onBack: () -> Unit,
    onOpenChat: (String) -> Unit,
) {
    val client by model.client.collectAsState()
    val workspace by model.workspace.collectAsState()
    val scope = rememberCoroutineScope()
    val bot = remember(workspace, botId, client) { client?.bot(botId) }
    val scopeInfo = remember(workspace, botId, client) { client?.botLedgerScope(botId) }
    val deviceId = scopeInfo?.deviceId ?: bot?.deviceId
    val deviceName = remember(workspace, deviceId) { deviceId?.let { model.deviceName(it) } ?: "" }
    val effectiveChat = scopeInfo?.chatId ?: chatId ?: bot?.conversationChatId ?: ""
    var threads by remember { mutableStateOf<List<BotThreadSummary>>(emptyList()) }
    var tasks by remember { mutableStateOf<List<TaskSummary>>(emptyList()) }
    var automations by remember { mutableStateOf<List<AutomationSummary>>(emptyList()) }
    var waits by remember { mutableStateOf<List<BotWait>>(emptyList()) }
    var notice by remember { mutableStateOf<String?>(null) }
    var detailTask by remember { mutableStateOf<TaskSummary?>(null) }

    LaunchedEffect(botId, chatId, workspace?.revision, client) {
        val c = client ?: return@LaunchedEffect
        val device = deviceId
        if (device == null) {
            notice = "This bot's ledgers are unavailable on this phone."
            return@LaunchedEffect
        }
        val scopedChat = effectiveChat.takeIf { it.isNotEmpty() }
        val nextThreads = runCatching { c.listBotThreads(device, botId, chatId ?: scopedChat) }
        val nextTasks = runCatching { c.listTasks(device, botId, scopedChat, true) }
        val nextAutomations = runCatching { c.listAutomations(device, botId, scopedChat) }
        val nextExpectations = runCatching { c.listReplyExpectations(device, scopedChat, false, 100u) }
        notice = if (nextThreads.isFailure && nextTasks.isFailure && nextAutomations.isFailure && nextExpectations.isFailure) {
            if (deviceName.isEmpty()) "Couldn't read this bot's ledgers right now." else "Couldn't reach $deviceName right now."
        } else null
        val loadedThreads = nextThreads.getOrNull()
        val loadedTasks = nextTasks.getOrNull()
        val loadedAutomations = nextAutomations.getOrNull()
        val loadedExpectations = nextExpectations.getOrNull()
        if (loadedThreads != null) {
            val scopeChat = chatId ?: effectiveChat
            threads = if (scopeChat.isNotEmpty()) botThreadsFor(loadedThreads, scopeChat) else loadedThreads
        }
        if (loadedTasks != null) tasks = loadedTasks
        if (loadedAutomations != null) automations = loadedAutomations
        if (loadedExpectations != null) {
            waits = buildBotWaits(
                expectations = loadedExpectations,
                tasks = loadedTasks ?: tasks,
                threads = loadedThreads?.let { list ->
                    val scopeChat = chatId ?: effectiveChat
                    if (scopeChat.isNotEmpty()) botThreadsFor(list, scopeChat) else list
                } ?: threads,
                botId = botId,
                handleOf = { id -> c.bot(id)?.handle ?: id },
                deviceName = deviceName,
            )
        }
    }

    val runningThreads = threads.filter { !botSettled(it.status) }
    val settledThreads = threads.filter { botSettled(it.status) }.sortedByDescending { it.settledAtMs ?: it.createdAtMs }
    val openTasks = tasks.filter { it.open }
    val subtitle = listOfNotNull(
        bot?.handle?.takeIf { it.isNotEmpty() }?.let { "@$it" },
        deviceName.takeIf { it.isNotEmpty() },
        when {
            runningThreads.any { it.status == "awaitingInput" } -> "Needs input"
            runningThreads.isNotEmpty() -> "Working"
            else -> "Idle"
        },
    ).joinToString(" · ")

    Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
        BotTopBar(title = bot?.name ?: "Bot", subtitle = subtitle, onBack = onBack)
        LazyColumn(contentPadding = PaddingValues(bottom = 40.dp), modifier = Modifier.fillMaxSize()) {
            item("h-running") { BotSectionHeader("Running", runningThreads.size) }
            notice?.let { item("notice") { BotNoticeLine(it) } }
            if (runningThreads.isEmpty()) item("empty-running") { BotEmptyLine("No threads running.") }
            items(runningThreads, key = { "run/${it.threadId}" }) { thread ->
                BotThreadRow(thread, deviceName) { onOpenChat(thread.childChatId) }
            }

            item("h-tasks") { BotSectionHeader("Tasks", openTasks.size) }
            if (openTasks.isEmpty()) item("empty-tasks") { BotEmptyLine("No open tasks.") }
            items(openTasks, key = { "task/${it.taskId}" }) { task ->
                BotTaskRow(task) { detailTask = task }
            }

            item("h-auto") { BotSectionHeader("Automations", automations.size) }
            if (automations.isEmpty()) item("empty-auto") { BotEmptyLine("No automations.") }
            items(automations, key = { "auto/${it.automationId}" }) { row ->
                BotAutomationRow(row) { paused ->
                    val device = row.deviceId.ifEmpty { deviceId ?: "" }
                    if (device.isEmpty()) return@BotAutomationRow
                    automations = automations.map { if (it.automationId == row.automationId) it.copy(paused = paused) else it }
                    scope.launch {
                        val updated = runCatching { c(client, device, row.automationId, paused) }.getOrNull()
                        if (updated != null) {
                            automations = automations.map { if (it.automationId == row.automationId) updated else it }
                        } else {
                            automations = automations.map { if (it.automationId == row.automationId) row else it }
                            model.toast(if (paused) "Couldn't pause this automation" else "Couldn't resume this automation")
                        }
                    }
                }
            }

            item("h-waiting") { BotSectionHeader("Waiting", waits.size) }
            if (waits.isEmpty()) item("empty-waiting") { BotEmptyLine("Nothing is waiting.") }
            items(waits, key = { "wait/${it.id}" }) { wait ->
                BotLedgerRow(
                    glyph = {
                        Box(Modifier.size(16.dp), contentAlignment = Alignment.Center) {
                            Box(Modifier.size(8.dp).clip(CircleShape).background(if (wait.overdue) MaterialTheme.colorScheme.error else warningColor()))
                        }
                    },
                    title = wait.title,
                    subtitle = wait.detail,
                    chevron = wait.kind.navigable,
                    onClick = if (wait.kind.navigable) {
                        {
                            when (val k = wait.kind) {
                                is BotWait.Kind.Thread -> onOpenChat(k.chatId)
                                is BotWait.Kind.Task -> tasks.firstOrNull { it.taskId == k.taskId }?.let { detailTask = it }
                                else -> Unit
                            }
                        }
                    } else null,
                )
            }

            item("h-archive") { BotSectionHeader("Archive", settledThreads.size) }
            if (settledThreads.isEmpty()) item("empty-archive") { BotEmptyLine("No settled threads yet.") }
            items(settledThreads, key = { "arch/${it.threadId}" }) { thread ->
                BotThreadRow(thread, deviceName) { onOpenChat(thread.childChatId) }
            }
        }
    }

    detailTask?.let { task ->
        TaskDetailSheet(
            model = model,
            task = task,
            threads = threads,
            deviceId = deviceId,
            onDismiss = { detailTask = null },
            onOpenChat = { chat ->
                detailTask = null
                onOpenChat(chat)
            },
        )
    }
}

// ── Task detail ───────────────────────────────────────────────────────────

/** A task's read-only detail (iOS `BotTaskSheetViewController`): status, workflow, criteria and attached threads. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TaskDetailSheet(
    model: AppModel,
    task: TaskSummary,
    threads: List<BotThreadSummary>,
    deviceId: String?,
    onDismiss: () -> Unit,
    onOpenChat: (String) -> Unit,
) {
    val sheet = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var run by remember(task.taskId) { mutableStateOf<WorkflowRunSummary?>(null) }
    LaunchedEffect(task.taskId) {
        val device = deviceId ?: task.botId.let { model.bot(it)?.deviceId } ?: return@LaunchedEffect
        run = runCatching { model.listBotWorkflowRuns(device, task.parentChatId, null) }
            .getOrNull()?.firstOrNull { it.taskId == task.taskId }
    }
    val status = BotActivityStatus.ofTask(task.status)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheet, containerColor = MaterialTheme.colorScheme.surfaceContainerLow) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 24.dp, end = 24.dp, bottom = 36.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    BotStatusGlyph(status)
                    Spacer(Modifier.width(6.dp))
                    Text(status.word, style = MaterialTheme.typography.labelLarge, color = botStatusTone(status))
                }
                Text(task.title.trim().ifEmpty { "Task" }, style = MaterialTheme.typography.headlineSmallEmphasized)
                Text(
                    "Created ${botAgo(task.createdAtMs)} · updated ${botAgo(task.updatedAtMs)}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            val workflow = run?.workflow ?: task.workflow
            val stage = run?.stage ?: task.stage
            if (!workflow.isNullOrEmpty() || run?.loops?.isNotEmpty() == true) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text("Workflow", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    if (!workflow.isNullOrEmpty()) {
                        Text(listOfNotNull(workflow, stage?.takeIf { it.isNotEmpty() }).joinToString(" · "), style = MaterialTheme.typography.bodyLarge)
                        run?.summary?.takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                    }
                    run?.loops?.takeIf { it.isNotEmpty() }?.let { loops ->
                        Text(
                            "Loops: " + loops.entries.sortedBy { it.key }.joinToString(" · ") { "${it.key} ×${it.value}" },
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (run?.finished == true) {
                        Text("Finished · this stage ends the workflow", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
            val criteria = run?.criteria.orEmpty()
            if (criteria.isNotEmpty()) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text("Acceptance criteria", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    for (criterion in criteria) {
                        Row {
                            Text("•", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            Spacer(Modifier.width(8.dp))
                            Text(criterion, style = MaterialTheme.typography.bodyMedium)
                        }
                    }
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text("Threads", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (task.threads.isEmpty()) {
                    Text("No threads attached", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                } else {
                    val byId = threads.associateBy { it.threadId }
                    for (attached in task.threads) {
                        val thread = byId[attached.threadId]
                        val title = thread?.title?.trim()?.ifEmpty { null } ?: model.row(attached.chatId)?.title ?: "Thread"
                        Row(
                            Modifier.fillMaxWidth().clickable(onClickLabel = title) { onOpenChat(attached.chatId) }.padding(vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (thread != null) BotStatusGlyph(BotActivityStatus.ofThread(thread.status))
                            else ZIcon(ZIcons.Chat, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                            Spacer(Modifier.width(10.dp))
                            Text(title, style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                            ZIcon(ZIcons.ChevronRight, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.outline)
                        }
                    }
                }
            }
            task.parentTurnId?.let { turn ->
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text("Asked in", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Text(task.parentChatId, style = MaterialTheme.typography.bodyMedium)
                    Text(turn, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
}

// ── Composer tray state and sheet ─────────────────────────────────────────

/** A bot conversation's pulled ledgers (tasks, threads, workflow runs). */
@Stable
class BotActivityState {
    var tasks by mutableStateOf<List<TaskSummary>>(emptyList())
        private set
    var threads by mutableStateOf<List<BotThreadSummary>>(emptyList())
        private set
    var runs by mutableStateOf<Map<String, WorkflowRunSummary>>(emptyMap())
        private set
    var loaded by mutableStateOf(false)
        private set
    private var reading = false
    private var pending = false
    private var lastRead = 0L
    private var generation = 0

    val openThreads: List<BotThreadSummary> get() = botOpenThreads(threads)

    fun threadsFor(task: TaskSummary): List<BotThreadSummary> {
        val byId = threads.associateBy { it.threadId }
        return task.threads.mapNotNull { byId[it.threadId] }
    }

    suspend fun refresh(client: CoreClient, bot: BotSummary, chatId: String, force: Boolean = false) {
        if (reading) {
            if (force) pending = true
            return
        }
        val now = System.currentTimeMillis()
        if (!force && now - lastRead < 2_000L) return
        lastRead = now
        reading = true
        generation += 1
        val gen = generation
        val tasksResult = runCatching { client.listTasks(bot.deviceId, bot.botId, chatId, true) }
        val threadsResult = runCatching { client.listBotThreads(bot.deviceId, bot.botId, chatId) }
        val runsResult = runCatching { client.listWorkflowRuns(bot.deviceId, chatId, true) }
        reading = false
        if (gen != generation) return
        tasksResult.getOrNull()?.let { tasks = it }
        threadsResult.getOrNull()?.let { list -> threads = botThreadsFor(list, chatId) }
        runsResult.getOrNull()?.let { list -> runs = list.associateBy { it.taskId } }
        loaded = true
        if (pending) {
            pending = false
            refresh(client, bot, chatId, force = true)
        }
    }
}

@Composable
fun rememberBotActivity(model: AppModel, bot: BotSummary?, chatId: String): BotActivityState? {
    val client by model.client.collectAsState()
    if (bot == null || client == null) return null
    val state = remember(bot.botId, chatId, client) { BotActivityState() }
    LaunchedEffect(state, bot.botId, bot.deviceId, chatId) {
        val core = client ?: return@LaunchedEffect
        val dirty = Channel<Unit>(Channel.CONFLATED)
        launch { model.sessionEvents.collect { if (it == chatId) dirty.trySend(Unit) } }
        launch { model.workspace.collect { dirty.trySend(Unit) } }
        state.refresh(core, bot, chatId, force = true)
        for (unit in dirty) {
            delay(500)
            dirty.tryReceive()
            state.refresh(core, bot, chatId)
        }
    }
    return state
}

/** The chips' reading of a bot chat's ledgers (iOS `CompanionStrip.State`). */
data class BotStripState(
    val tasks: Int,
    val waitingTasks: Int,
    val threads: Int,
    val runningThreads: Int,
    val askingThreads: Int,
) {
    val isEmpty: Boolean get() = tasks == 0 && threads == 0
}

fun botStripState(state: BotActivityState?): BotStripState? {
    if (state == null || !state.loaded) return null
    val tasks = state.tasks
    val threads = state.openThreads
    return BotStripState(
        tasks = tasks.size,
        waitingTasks = tasks.count { it.status == "waitingUser" },
        threads = threads.size,
        runningThreads = threads.count { it.status == "running" },
        askingThreads = threads.count { it.status == "awaitingInput" },
    )
}

enum class BotTrayTab(val title: String) { Tasks("Tasks"), Threads("Threads") }

/** The composer's Tasks / Threads tray (iOS `BotActivityTrayViewController`). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BotActivityTraySheet(
    state: BotActivityState,
    online: Boolean,
    initialTab: BotTrayTab,
    onDismiss: () -> Unit,
    onOpenTask: (TaskSummary) -> Unit,
    onOpenThread: (BotThreadSummary) -> Unit,
) {
    val sheet = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var tab by remember(initialTab) { mutableStateOf(initialTab) }
    val openThreads = state.openThreads
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheet, containerColor = MaterialTheme.colorScheme.surfaceContainerLow) {
        Column(Modifier.fillMaxWidth().padding(bottom = 20.dp)) {
            Text("Activity", style = MaterialTheme.typography.headlineSmallEmphasized, modifier = Modifier.padding(start = 24.dp, end = 24.dp, bottom = 10.dp))
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 24.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Pill("Tasks ${state.tasks.size}", tab == BotTrayTab.Tasks, onClick = { tab = BotTrayTab.Tasks })
                Pill("Threads ${openThreads.size}", tab == BotTrayTab.Threads, onClick = { tab = BotTrayTab.Threads })
            }
            LazyColumn(
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (!online) item("offline") { BotNoticeLine("Host offline — showing the last read") }
                if (!state.loaded && state.tasks.isEmpty() && openThreads.isEmpty()) {
                    item("loading") { BotEmptyLine(if (online) "Reading the ledger…" else "The host is away") }
                } else {
                    when (tab) {
                        BotTrayTab.Tasks -> {
                            if (state.tasks.isEmpty()) {
                                item("empty-tasks") { BotEmptyLine(if (online) "No open tasks" else "The host is away") }
                            } else {
                                for (task in state.tasks) {
                                    item("task/${task.taskId}") {
                                        BotTaskRow(task) { onOpenTask(task) }
                                    }
                                    val attached = state.threadsFor(task)
                                    if (attached.isNotEmpty()) {
                                        items(attached, key = { "task-thread/${task.taskId}/${it.threadId}" }) { thread ->
                                            BotThreadRow(thread, "", onClick = { onOpenThread(thread) }, indent = true)
                                        }
                                    }
                                }
                            }
                        }
                        BotTrayTab.Threads -> {
                            if (openThreads.isEmpty()) {
                                item("empty-threads") { BotEmptyLine(if (online) "No running threads" else "The host is away") }
                            } else {
                                items(openThreads, key = { "thread/${it.threadId}" }) { thread ->
                                    BotThreadRow(thread, "", onClick = { onOpenThread(thread) })
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
