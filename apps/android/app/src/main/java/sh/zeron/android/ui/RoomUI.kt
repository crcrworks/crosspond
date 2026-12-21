package sh.zeron.android.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import sh.zeron.android.core.AppModel
import sh.zeron.android.core.RoomRules
import sh.zeron.android.core.botDirectoryRows
import sh.zeron.android.core.participantStatusLabel
import sh.zeron.android.design.BotWash
import sh.zeron.android.design.LocalDarkTheme
import uniffi.zeron_core.BotSummary
import uniffi.zeron_core.RoomParticipant
import uniffi.zeron_core.SessionRow
import uniffi.zeron_core.TaskSummary
import uniffi.zeron_core.BotThreadSummary

/** A bot's seeded wash avatar, cut to a circle. */
@Composable
fun BotAvatar(seed: String, size: Dp = 28.dp, modifier: Modifier = Modifier) {
    val density = LocalDensity.current
    val pixels = with(density) { (size * 1.5f).roundToPx() }
    Image(
        bitmap = remember(seed, pixels) { BotWash.image(seed, maxOf(1, pixels)) },
        contentDescription = null,
        modifier = modifier.size(size).clip(CircleShape),
    )
}

/** Overlapping participant avatars on a room row and in its header (issue #917, Unit 8). */
@Composable
fun RoomAvatarStack(participants: List<RoomParticipant>, size: Dp = 24.dp, max: Int = RoomRules.MAX_ROW_AVATARS, modifier: Modifier = Modifier) {
    val seeds = participants.filter { it.isActive }.take(max.coerceAtLeast(0)).map { it.botId }
    if (seeds.isEmpty()) return
    val step = size * 0.64f
    val width = size + step * (seeds.size - 1)
    val ring = MaterialTheme.colorScheme.background
    Box(modifier.size(width, size).semantics { contentDescription = "${seeds.size} participants" }) {
        seeds.forEachIndexed { i, seed ->
            BotAvatar(
                seed = seed,
                size = size,
                modifier = Modifier
                    .offset(x = step * i)
                    .clip(CircleShape)
                    .border(2.dp, ring, CircleShape)
                    .background(ring),
            )
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RoomParticipantsSheet(
    model: AppModel,
    chatId: String,
    onDismiss: () -> Unit,
    onOpenBot: (String) -> Unit,
    onOpenChat: (String) -> Unit,
) {
    val client by model.client.collectAsState()
    val workspace by model.workspace.collectAsState()
    val row = remember(workspace, chatId) { model.row(chatId) }
    val participants = row?.participants.orEmpty()
    val active = participants.filter { it.isActive }
    val candidates = RoomRules.inviteCandidates(workspace?.bots.orEmpty(), row)
    val deviceId = row?.deviceId.orEmpty()
    var tasks by remember { mutableStateOf<List<TaskSummary>>(emptyList()) }
    var threads by remember { mutableStateOf<List<BotThreadSummary>>(emptyList()) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(chatId, deviceId, workspace) {
        val c = client ?: return@LaunchedEffect
        if (deviceId.isEmpty()) return@LaunchedEffect
        tasks = runCatching { c.listTasks(deviceId, null, chatId, true) }.getOrDefault(emptyList())
        threads = runCatching { c.listBotThreads(deviceId, null, chatId) }
            .getOrDefault(emptyList())
            .filter { it.status !in setOf("completed", "failed", "cancelled") }
    }
    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = MaterialTheme.colorScheme.surfaceContainerLow) {
        LazyColumn(contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 28.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            item("title") {
                Column(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp)) {
                    Text("Room participants", style = MaterialTheme.typography.headlineSmallEmphasized)
                    Text(row?.title ?: "Room", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            item("participants-head") { SectionHeader("Participants", Modifier.padding(horizontal = 0.dp), trailing = { Text("${active.size}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant) }) }
            if (active.isEmpty()) item("participants-empty") { EmptyLine("No bots in this room yet.") }
            items(active, key = { "p-${it.botId}" }) { p ->
                ParticipantRow(
                    model = model,
                    participant = p,
                    onOpen = { onOpenBot(p.botId) },
                    onLeave = { scope.launch { runCatching { model.leaveRoom(chatId, p.botId) }.onFailure { model.toast("Couldn't make ${p.name} leave.") } } },
                    onKick = { scope.launch { runCatching { model.kickParticipant(chatId, p.botId) }.onFailure { model.toast("Couldn't remove ${p.name}.") } } },
                )
            }
            item("invite-head") { SectionHeader("Invite a bot", Modifier.padding(horizontal = 0.dp), trailing = { Text("${candidates.size}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant) }) }
            if (candidates.isEmpty()) item("invite-empty") { EmptyLine("Every live bot is already here.") }
            items(candidates, key = { "i-${it.botId}" }) { bot ->
                val description = bot.description?.trim().orEmpty()
                BotRow(
                    bot = bot,
                    subtitle = description.ifEmpty { "@${bot.handle}" },
                    trailing = null,
                    onClick = {
                        scope.launch {
                            runCatching { model.inviteParticipant(chatId, bot.botId) }
                                .onFailure { model.toast("Couldn't invite ${bot.name}.") }
                        }
                    },
                )
            }
            item("work-head") { SectionHeader("Room work", Modifier.padding(horizontal = 0.dp), trailing = { Text("${tasks.size + threads.size}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant) }) }
            if (tasks.isEmpty() && threads.isEmpty()) item("work-empty") { EmptyLine("Nothing running in this room.") }
            items(tasks, key = { "t-${it.taskId}" }) { task ->
                WorkRow(title = task.title, subtitle = task.status, trailing = null) {}
            }
            items(threads, key = { "th-${it.threadId}" }) { thread ->
                WorkRow(title = thread.title.ifEmpty { "Thread" }, subtitle = thread.status, trailing = null) { onOpenChat(thread.childChatId) }
            }
        }
    }
}

@Composable
fun EmptyLine(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
    )
}

@Composable
private fun ParticipantRow(model: AppModel, participant: RoomParticipant, onOpen: () -> Unit, onLeave: () -> Unit, onKick: () -> Unit) {
    val bot = model.botById(participant.botId)
    val description = bot?.description?.trim().orEmpty()
    val detail = description.ifEmpty { "@${bot?.handle ?: participant.botId}" }
    Surface(
        shape = RoundedCornerShape(18.dp),
        color = cardColor(),
        modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
    ) {
        Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().clickable(onClickLabel = "Open ${participant.name}", onClick = onOpen)) {
                BotAvatar(participant.botId, 32.dp)
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f)) {
                    Text(participant.name, style = MaterialTheme.typography.titleSmallEmphasized, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                Text(participantStatusLabel(participant.status), style = MaterialTheme.typography.labelMedium, color = if (participant.status == "invited") MaterialTheme.colorScheme.tertiary else MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (participant.isActive) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                    TextButton(onClick = onLeave) { Text("Leave") }
                    TextButton(onClick = onKick) { Text("Kick", color = MaterialTheme.colorScheme.error) }
                }
            }
        }
    }
}

/** A bot row in the directory, invite list and search: avatar, name, summary. */
@Composable
fun BotRow(bot: BotSummary, subtitle: String, trailing: String?, onClick: () -> Unit) {
    Surface(
        shape = RoundedCornerShape(18.dp),
        color = cardColor(),
        modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp).clickable(onClickLabel = "Open ${bot.name}", onClick = onClick),
    ) {
        Row(Modifier.padding(horizontal = 12.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            BotAvatar(bot.botId, 34.dp)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(bot.name, style = MaterialTheme.typography.titleSmallEmphasized, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            if (trailing != null) {
                Spacer(Modifier.width(8.dp))
                Text(trailing, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

@Composable
fun WorkRow(title: String, subtitle: String, trailing: String?, onClick: () -> Unit) {
    Surface(
        shape = RoundedCornerShape(18.dp),
        color = cardColor(),
        modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp).clickable(onClick = onClick),
    ) {
        Row(Modifier.padding(horizontal = 14.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.titleSmallEmphasized, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            trailing?.let { Text(it, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}

/** Room row leading tile: overlapping participant avatars when the room has them. */
@Composable
fun RoomLeading(row: SessionRow) {
    val active = row.participants.filter { it.isActive }
    if (active.isEmpty()) {
        HarnessTile(row)
        return
    }
    Box(
        Modifier.size(48.dp).clip(RoundedCornerShape(16.dp)).background(
            if (LocalDarkTheme.current) MaterialTheme.colorScheme.surfaceContainerHigh else MaterialTheme.colorScheme.surfaceContainerHigh
        ),
        contentAlignment = Alignment.Center,
    ) {
        RoomAvatarStack(active, size = 26.dp)
    }
}
