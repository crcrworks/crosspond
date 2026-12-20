package sh.zeron.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import sh.zeron.android.core.AppModel
import sh.zeron.android.core.botDirectoryRows
import sh.zeron.android.core.botDirectoryRowsMatching
import sh.zeron.android.design.ZIcon
import sh.zeron.android.design.ZIcons
import uniffi.zeron_core.AutomationSummary
import uniffi.zeron_core.BotThreadSummary
import uniffi.zeron_core.TaskSummary

/** The Bots directory (issue #917, Unit 8): live bots with descriptions and room counts. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BotDirectoryScreen(model: AppModel, onBack: () -> Unit, onOpenBot: (String) -> Unit) {
    val workspace by model.workspace.collectAsState()
    val rows = remember(workspace) {
        botDirectoryRows(workspace?.bots.orEmpty(), model.roomRows(), model::deviceName)
    }
    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            TopAppBar(
                title = { Text("Bots", style = MaterialTheme.typography.titleLargeEmphasized, modifier = Modifier.padding(start = 8.dp)) },
                navigationIcon = { TonalCircleButton(ZIcons.Back, "Back", onClick = onBack, modifier = Modifier.padding(start = 8.dp), size = 44.dp) },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.background),
            )
        },
    ) { padding ->
        LazyColumn(
            Modifier.padding(top = padding.calculateTopPadding()).fillMaxSize(),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            if (rows.isEmpty()) item { EmptyLine("No bots yet.") }
            items(rows, key = { it.id }) { row ->
                Surface(
                    shape = RoundedCornerShape(18.dp),
                    color = cardColor(),
                    modifier = Modifier.fillMaxWidth().clickable(onClickLabel = "Open ${row.name}") { onOpenBot(row.id) },
                ) {
                    Row(Modifier.padding(horizontal = 12.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                        BotAvatar(row.id, 36.dp)
                        Spacer(Modifier.width(12.dp))
                        Column(Modifier.weight(1f)) {
                            Text(row.name, style = MaterialTheme.typography.titleSmallEmphasized, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            Text(row.summary, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        }
                        Spacer(Modifier.width(8.dp))
                        Text(
                            if (row.roomCount == 1) "1 room" else "${row.roomCount} rooms",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

/** A bot's profile/home (issue #917, Unit 8): profile, rooms, tasks, automations and running work. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BotProfileScreen(model: AppModel, botId: String, onBack: () -> Unit, onOpenChat: (String) -> Unit) {
    val client by model.client.collectAsState()
    val workspace by model.workspace.collectAsState()
    val bot = remember(workspace, botId) { model.botById(botId) }
    val rooms = remember(workspace) { model.roomsOfBot(botId) }
    val scope = rememberCoroutineScope()
    var editing by remember { mutableStateOf(false) }
    var tasks by remember { mutableStateOf<List<TaskSummary>>(emptyList()) }
    var automations by remember { mutableStateOf<List<AutomationSummary>>(emptyList()) }
    var threads by remember { mutableStateOf<List<BotThreadSummary>>(emptyList()) }
    var notice by remember { mutableStateOf<String?>(null) }
    val deviceId = bot?.deviceId.orEmpty()
    LaunchedEffect(deviceId, workspace) {
        val c = client ?: return@LaunchedEffect
        if (deviceId.isEmpty()) return@LaunchedEffect
        val t = runCatching { c.listTasks(deviceId, botId, null, true) }.getOrNull()
        val a = runCatching { c.listAutomations(deviceId, botId, null) }.getOrNull()
        val th = runCatching { c.listBotThreads(deviceId, botId, null) }.getOrNull()
        tasks = t.orEmpty()
        automations = a.orEmpty()
        threads = th.orEmpty().filter { it.status !in setOf("completed", "failed", "cancelled") }
        notice = if (t == null && a == null && th == null) "Couldn't reach ${model.deviceName(deviceId)} right now." else null
    }
    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            TopAppBar(
                title = { Text(bot?.name ?: "Bot", style = MaterialTheme.typography.titleLargeEmphasized, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(start = 8.dp)) },
                navigationIcon = { TonalCircleButton(ZIcons.Back, "Back", onClick = onBack, modifier = Modifier.padding(start = 8.dp), size = 44.dp) },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.background),
            )
        },
    ) { padding ->
        val b = bot
        if (b == null) {
            Box(Modifier.padding(top = padding.calculateTopPadding()).fillMaxSize().padding(24.dp)) { EmptyLine("This bot isn't in the workspace yet.") }
            return@Scaffold
        }
        LazyColumn(
            Modifier.padding(top = padding.calculateTopPadding()).fillMaxSize(),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            item("profile") {
                Surface(shape = RoundedCornerShape(24.dp), color = cardColor(), modifier = Modifier.fillMaxWidth()) {
                    Column(Modifier.padding(16.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            BotAvatar(b.botId, 48.dp)
                            Spacer(Modifier.width(12.dp))
                            Column(Modifier.weight(1f)) {
                                Text(b.name, style = MaterialTheme.typography.titleLargeEmphasized, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                Text(
                                    listOf("@${b.handle}", b.harness, model.deviceName(b.deviceId)).filter { it.isNotEmpty() }.joinToString(" · "),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        Text(
                            b.description?.trim().orEmpty().ifEmpty { "No description yet — add one so rooms know what this bot does." },
                            style = MaterialTheme.typography.bodyMedium,
                            color = if (b.description.isNullOrBlank()) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onSurface,
                        )
                        Spacer(Modifier.height(8.dp))
                        TextButton(onClick = { editing = true }) { Text("Edit description") }
                    }
                }
            }
            item("rooms-head") {
                SectionHeader("Rooms", Modifier.padding(horizontal = 0.dp), trailing = { Text("${rooms.size}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant) })
            }
            item("start-room") {
                FilledTonalButton(
                    onClick = {
                        scope.launch {
                            runCatching { model.createRoom(botId, b.deviceId) }
                                .onSuccess { onOpenChat(it) }
                                .onFailure { model.toast("Couldn't start a room with ${b.name}.") }
                        }
                    },
                    modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                ) { Text("Start a room") }
            }
            if (rooms.isEmpty()) item("rooms-empty") { EmptyLine("No rooms yet.") }
            items(rooms, key = { "r-${it.id}" }) { room ->
                WorkRow(
                    title = room.title,
                    subtitle = room.project?.name ?: (room.deviceName ?: "No project"),
                    trailing = room.timeLabel,
                    onClick = { onOpenChat(room.id) },
                )
            }
            if (notice != null) item("notice") { EmptyLine(notice!!) }
            item("tasks-head") {
                SectionHeader("Tasks", Modifier.padding(horizontal = 0.dp), trailing = { Text("${tasks.size}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant) })
            }
            if (tasks.isEmpty()) item("tasks-empty") { EmptyLine("No open tasks.") }
            items(tasks, key = { "t-${it.taskId}" }) { task ->
                WorkRow(task.title, task.status, null) {}
            }
            item("automations-head") {
                SectionHeader("Automations", Modifier.padding(horizontal = 0.dp), trailing = { Text("${automations.size}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant) })
            }
            if (automations.isEmpty()) item("automations-empty") { EmptyLine("No automations.") }
            items(automations, key = { "a-${it.automationId}" }) { auto ->
                WorkRow(auto.name, if (auto.paused) "Paused" else (auto.status ?: "Active"), null) {}
            }
            item("running-head") {
                SectionHeader("Running", Modifier.padding(horizontal = 0.dp), trailing = { Text("${threads.size}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant) })
            }
            if (threads.isEmpty()) item("running-empty") { EmptyLine("Nothing running.") }
            items(threads, key = { "th-${it.threadId}" }) { thread ->
                WorkRow(thread.title.ifEmpty { "Thread" }, thread.status, null) { onOpenChat(thread.childChatId) }
            }
        }
    }
    if (editing && bot != null) {
        val profileBot = bot
        var text by remember(profileBot.botId) { mutableStateOf(profileBot.description.orEmpty()) }
        AlertDialog(
            onDismissRequest = { editing = false },
            title = { Text("Edit description") },
            text = {
                OutlinedTextField(text, { text = it }, placeholder = { Text("@${profileBot.handle}") }, modifier = Modifier.fillMaxWidth())
            },
            confirmButton = {
                TextButton(onClick = {
                    editing = false
                    scope.launch {
                        runCatching { model.setBotDescription(botId, text.trim().ifEmpty { null }) }
                            .onFailure { model.toast("Couldn't save the description.") }
                    }
                }) { Text("Save") }
            },
            dismissButton = { TextButton(onClick = { editing = false }) { Text("Cancel") } },
        )
    }
}
