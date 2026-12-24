package sh.zeron.android.ui

import android.net.Uri
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import sh.zeron.android.design.HarnessMark
import sh.zeron.android.transcript.TranscriptState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.focus.FocusRequester
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import uniffi.zeron_core.QueueEditAction
import uniffi.zeron_core.QueueEditLease
import uniffi.zeron_core.QueueEditStart
import java.util.UUID
import sh.zeron.android.design.ZIcon
import sh.zeron.android.design.ZIcons
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.ToggleButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import sh.zeron.android.core.AppModel
import uniffi.zeron_core.BusyPolicy
import uniffi.zeron_core.ChatConfig
import uniffi.zeron_core.ComposerState
import uniffi.zeron_core.CoreClient
import uniffi.zeron_core.InputRequest
import uniffi.zeron_core.ModelInfo
import uniffi.zeron_core.QueueGate
import uniffi.zeron_core.QueueItem
import uniffi.zeron_core.SandboxLevel
import uniffi.zeron_core.SendRequest
import uniffi.zeron_core.SessionHandle
import uniffi.zeron_core.SessionRow
import uniffi.zeron_core.UserInputAnswer
import uniffi.zeron_core.fallbackModels
import uniffi.zeron_core.reasoningLabel

internal enum class Delivery(val label: String) {
    Queue("Queue"),
    Steer("Steer"),
    Interrupt("Stop & send");

    /** What a send while a turn runs becomes: Steer when the agent takes it mid-turn, else the queue. */
    fun whileBusy(canSteer: Boolean): Delivery = if (this == Steer && !canSteer) Queue else this
}

/**
 * The composer's send-mode state for one session. A host change forgets the
 * old host's resolved mode at once (Steer until the new host answers) and
 * invalidates answers still in flight for that old host (issue #614).
 */
internal data class ComposerSendModeState(
    val host: String = "",
    val resolvedDelivery: Delivery = Delivery.Steer,
    val delivery: Delivery = Delivery.Steer,
    val deliveryChosen: Boolean = false,
    val generation: Int = 0,
) {
    /** Follow the chat's current host; a different host starts from defaults. */
    fun forHost(nextHost: String): ComposerSendModeState =
        if (nextHost == host) this
        else ComposerSendModeState(host = nextHost, generation = generation + 1)

    /** Apply a host read's answer only when it still belongs to this host/generation. */
    fun applyResolved(mode: Delivery?, generation: Int, host: String): ComposerSendModeState {
        if (host != this.host || generation != this.generation) return this
        val next = if (mode == Delivery.Queue) Delivery.Queue else Delivery.Steer
        return copy(
            resolvedDelivery = next,
            delivery = if (deliveryChosen) delivery else next,
        )
    }

    /** The person picked a mode in the chip; Queue/Steer invalidate older reads/writes. */
    fun choose(mode: Delivery): ComposerSendModeState {
        val persistent = mode == Delivery.Queue || mode == Delivery.Steer
        return copy(
            delivery = mode,
            deliveryChosen = true,
            generation = if (persistent) generation + 1 else generation,
        )
    }

    /** Apply the host's resolved mode after a persisted choice for this same generation. */
    fun applyPersisted(mode: Delivery?, generation: Int, host: String): ComposerSendModeState {
        if (host != this.host || generation != this.generation) return this
        val next = if (mode == Delivery.Queue) Delivery.Queue else Delivery.Steer
        return copy(resolvedDelivery = next, delivery = next)
    }

    /** Stop-and-send is one-shot; Queue/Steer is the person's choice. */
    fun afterInterrupt(): ComposerSendModeState =
        if (delivery == Delivery.Interrupt) copy(delivery = resolvedDelivery) else this
}

/**
 * The session composer: the shared surface plus this chat's context chips,
 * staged photos, `@` mentions, and editing of messages queued behind the
 * live turn (a host lease, renewed while the edit is open).
 */
@Composable
fun Composer(
    model: AppModel,
    client: CoreClient,
    handle: SessionHandle,
    c: ComposerState,
    row: SessionRow?,
    transcript: TranscriptState,
    draft: ComposerModel,
    /** Asked before a new message goes out; false keeps it (a Cloud chat out of credits). */
    beforeSend: () -> Boolean = { true },
    /** Open the model picker once (a debug launch extra, for screenshots). */
    openModelPicker: Boolean = false,
) {
    val scope = rememberCoroutineScope()
    // The model picker lives here, not in the chips: those leave with the expanded card.
    var picker by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        if (openModelPicker) {
            kotlinx.coroutines.delay(600)
            picker = true
        }
    }
    SessionModelPicker(client, c, row, picker, onDismiss = { picker = false })
    val focus = remember { FocusRequester() }
    var error by remember { mutableStateOf<String?>(null) }
    // Steer is the built-in default (ADR 0075 / #482). The core resolves the
    // chat's bot row over the host's setting over that default (#494); the
    // person's pick in the chip persists through the shared host API and wins
    // for this session, and a host change resets it before the new read (#614).
    val hostId = c.host.deviceId
    var sendModeState by remember(c.chatId) { mutableStateOf(ComposerSendModeState()) }
    val currentSendMode = sendModeState.forHost(hostId)
    LaunchedEffect(c.chatId, hostId) {
        val request = sendModeState.forHost(hostId)
        sendModeState = request
        val resolved = runCatching { handle.sendMode() }.getOrNull()
        val resolvedDelivery = when (resolved) {
            uniffi.zeron_core.SendMode.QUEUE -> Delivery.Queue
            uniffi.zeron_core.SendMode.STEER -> Delivery.Steer
            null -> null
        }
        sendModeState = sendModeState.applyResolved(resolvedDelivery, request.generation, hostId)
    }

    fun chooseDelivery(next: Delivery) {
        val chosen = sendModeState.forHost(hostId).choose(next)
        sendModeState = chosen
        if (next != Delivery.Queue && next != Delivery.Steer) return
        val generation = chosen.generation
        scope.launch {
            val mode = if (next == Delivery.Queue) uniffi.zeron_core.SendMode.QUEUE else uniffi.zeron_core.SendMode.STEER
            val saved = runCatching { handle.setSendMode(mode) }.getOrNull() ?: return@launch
            val effective = if (saved == uniffi.zeron_core.SendMode.QUEUE) Delivery.Queue else Delivery.Steer
            sendModeState = sendModeState.applyPersisted(effective, generation, hostId)
        }
    }
    // Read the host's provider catalog so mid-turn steering is known, not
    // only when the picker happens to open between turns (#494).
    LaunchedEffect(c.host.deviceId) {
        if (c.host.deviceId.isNotEmpty()) runCatching { client.listHarnesses(c.host.deviceId) }
    }
    // A turn saved mid-stream with no path or no host reads as running, but a stop would
    // only wait in the doc and could land on a later turn.
    val running = c.live.turnRunning && c.live.canInterrupt
    val canSteer = c.host.capabilities.midTurnSteering == true

    // Queue editing: the row being edited, its lease, and the user's own draft parked meanwhile.
    var editingId by remember { mutableStateOf<String?>(null) }
    var lease by remember { mutableStateOf<QueueEditLease?>(null) }
    var editBase by remember { mutableStateOf<Pair<String, String>?>(null) }
    var renewal by remember { mutableStateOf<Job?>(null) }
    var stash by remember { mutableStateOf<Pair<String, List<StagedImage>>?>(null) }
    var editPending by remember { mutableStateOf(false) }

    fun restoreStash() {
        stash?.let { (text, images) ->
            draft.clear()
            draft.setText(text)
            draft.images.addAll(images)
        }
        stash = null
    }

    fun finishEdit(text: String?) {
        val held = lease ?: return
        val base = editBase
        renewal?.cancel()
        lease = null
        editBase = null
        editingId = null
        // Unchanged: release the row as it was (a commit would drop what the composer never showed).
        val body = if (text != null && base != null) {
            if (text == base.second) null else replacingVisible(base.first, base.second, text)
        } else {
            text
        }
        scope.launch { runCatching { handle.finishQueuedEdit(held, if (body == null) QueueEditAction.CANCEL else QueueEditAction.COMMIT, body) } }
    }

    fun beginEdit(id: String) {
        if (editPending) return
        editPending = true
        scope.launch {
            try {
                if (editingId != null) {
                    finishEdit(null)
                    restoreStash()
                }
                val start = runCatching { handle.beginQueuedEdit(id, UUID.randomUUID().toString()) }.getOrNull()
                if (start !is QueueEditStart.Acquired) {
                    error = "Can't edit right now — another device is editing it, or it was just sent."
                    return@launch
                }
                lease = start.lease
                renewal = scope.launch {
                    while (true) {
                        delay(20_000)
                        val held = lease ?: break
                        if (!runCatching { handle.renewQueuedEdit(held) }.getOrDefault(false)) break
                    }
                }
                val item = handle.composer().queue.firstOrNull { it.id == id }
                editBase = item?.let { it.text to it.visibleText }
                if (stash == null) stash = draft.text to draft.images.toList()
                draft.clear()
                draft.setText(item?.visibleText ?: "")
                editingId = id
                error = null
                focus.requestFocus()
            } finally {
                editPending = false
            }
        }
    }

    fun send() {
        if (!draft.hasContent) return
        if (editingId != null) {
            finishEdit(draft.encoded())
            restoreStash()
            return
        }
        if (!beforeSend()) return
        val body = draft.encoded()
        try {
            val delivery = currentSendMode.delivery
            val effective = if (running) delivery.whileBusy(canSteer) else delivery
            val queued = running && effective == Delivery.Queue
            if (delivery == Delivery.Interrupt && running) handle.interrupt()
            handle.send(
                SendRequest(
                    body,
                    draft.images.map { it.outgoing },
                    null,
                    if (running && effective == Delivery.Steer) BusyPolicy.STEER else BusyPolicy.QUEUE,
                    // (Answering an entry is iOS-only for now: Android sends a fresh turn.)
                    null,
                ),
            )
            model.noteDeliveryActivity()
            draft.clear()
            model.drafts.save(c.chatId, "")
            error = null
            // Stop-and-send is one-shot; Queue/Steer is the person's choice.
            if (delivery == Delivery.Interrupt) {
                sendModeState = sendModeState.forHost(hostId).afterInterrupt()
            }
            // An immediate send gets the runway; one queued behind a live turn
            // takes it over once its bubble lands.
            if (queued) transcript.expectQueuedTurn() else transcript.beginOwnTurn()
        } catch (e: Exception) {
            error = "Couldn't send: ${e.message}"
        }
    }

    // The user's own draft (never a queued message being edited) is kept
    // across navigation, the question panel, and the app going away.
    fun saveDraft() = model.drafts.save(c.chatId, stash?.first ?: draft.text)
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    DisposableEffect(c.chatId, lifecycle) {
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            if (event == androidx.lifecycle.Lifecycle.Event.ON_STOP) saveDraft()
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            saveDraft()
            // Leaving the session gives an edited row straight back.
            if (editingId != null) {
                finishEdit(null)
                restoreStash()
            }
        }
    }

    Column(Modifier.padding(horizontal = 12.dp).padding(bottom = 8.dp)) {
        if (c.queue.isNotEmpty()) QueuePanel(c.queue, handle, editingId, onEdit = ::beginEdit)
        MentionSuggestions(draft, search = { q ->
            client.searchFiles(c.host.deviceId, c.chatId, null, q)
        })
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(start = 16.dp, bottom = 6.dp))
        }
        if (editingId != null) {
            StatusBanner("Editing queued message", "Cancel" to {
                finishEdit(null)
                restoreStash()
            })
        }
        ComposerSurface(
            model = draft,
            placeholder = if (editingId != null) "Edit queued message" else "Message ${row?.harnessLabel ?: "the agent"}",
            action = when {
                editingId != null -> ComposerAction.Send
                running && !draft.hasContent -> ComposerAction.Stop
                running -> ComposerAction.Queue
                else -> ComposerAction.Send
            },
            onAction = { if (editingId == null && running && !draft.hasContent) runCatching { handle.interrupt() } else send() },
            attach = editingId == null,
            focusRequester = focus,
        ) {
            if (running && editingId == null) DeliveryChip(currentSendMode.delivery, canSteer) { chooseDelivery(it) }
            SessionChips(client, c, row, onOpenPicker = { picker = true })
        }
    }
}

/** The row's raw text with its visible part replaced, keeping the hidden context after it. */
private fun replacingVisible(raw: String, visible: String, edited: String): String {
    if (edited.isBlank() || raw == visible) return edited
    val body = raw.trimStart()
    if (body.startsWith(visible)) return edited + body.substring(visible.length)
    // Attachment-only rows show a placeholder: all of the raw text is context.
    return if (body.isEmpty()) edited else edited + "\n\n" + body
}

@Composable
private fun DeliveryChip(current: Delivery, canSteer: Boolean, onChange: (Delivery) -> Unit) {
    var open by remember { mutableStateOf(false) }
    ContextChip(
        current.label,
        leading = { ZIcon(ZIcons.Queue, null, Modifier.size(16.dp)) },
        onClick = { open = true },
        tint = MaterialTheme.colorScheme.primary,
    ) {
        ChoiceMenu(
            open,
            { open = false },
            listOf(
                MenuSection(
                    "While the agent works",
                    listOfNotNull(
                        MenuChoice("Queue", current == Delivery.Queue, "Send when this turn ends") { onChange(Delivery.Queue) },
                        if (canSteer) MenuChoice("Steer", current == Delivery.Steer, "Add to the running turn") { onChange(Delivery.Steer) } else null,
                        MenuChoice("Stop & send", current == Delivery.Interrupt, "Stop the turn, then send") { onChange(Delivery.Interrupt) },
                    ),
                ),
            ),
        )
    }
}

/** Bot chats configure their model and effort in bot settings, never in the composer chips. */
internal fun showsModelAndEffortChips(isBotUserChat: Boolean): Boolean = !isBotUserChat

@Composable
private fun SessionChips(client: CoreClient, c: ComposerState, row: SessionRow?, onOpenPicker: () -> Unit) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val harness = row?.harness ?: "claude-code"
    var models by remember { mutableStateOf<List<ModelInfo>?>(null) }
    var menu by remember { mutableStateOf<String?>(null) }

    fun open(which: String) {
        menu = which
        if (models == null) scope.launch {
            models = runCatching { client.listModels(c.host.deviceId, harness) }.getOrNull() ?: fallbackModels(harness)
        }
    }

    fun setConfig(change: (ChatConfig) -> ChatConfig) {
        val current = client.sessionConfig(c.chatId) ?: ChatConfig(harness, row?.model, row?.reasoning, emptyMap(), SandboxLevel.WORKSPACE_WRITE)
        runCatching { client.setSessionConfig(c.chatId, change(current)) }
    }

    // A bot chat's model and reasoning effort belong to the bot, not the
    // per-chat composer: hide both chips (issue #725).
    val showsModelChips = showsModelAndEffortChips(isBotUserChat = row?.isBotUserChat == true)
    // No model of its own: it runs the provider's default, so that's the one named.
    val fallback = remember(harness) { fallbackModels(harness).firstOrNull() }
    val modelLabel = row?.modelLabel ?: fallback?.label ?: row?.harnessLabel
    if (showsModelChips && modelLabel != null) {
        ContextChip(modelLabel, leading = { HarnessMark(harness, 14.dp) }, onClick = onOpenPicker)
    }
    if (showsModelChips) row?.reasoning?.takeIf { it.isNotEmpty() }?.let { level ->
        ContextChip(reasoningLabel(level), leading = { ZIcon(ZIcons.Effort, null, Modifier.size(16.dp)) }, onClick = { open("effort") }) {
            val levels = models?.let { list -> (list.firstOrNull { it.id == row.model } ?: list.firstOrNull())?.reasoningLevels }.orEmpty()
            ChoiceMenu(menu == "effort", { menu = null }, listOf(MenuSection("Reasoning effort", levels.map { l ->
                MenuChoice(reasoningLabel(l), l == level) { setConfig { it.copy(reasoning = l) } }
            })))
        }
    }
    val pr = row?.pullRequest
    if (pr != null) {
        val clipboard = androidx.compose.ui.platform.LocalClipboardManager.current
        ContextChip("#${pr.number}", leading = { ZIcon(ZIcons.PullRequest, null, Modifier.size(16.dp)) }, onClick = { menu = "pr" }) {
            ActionMenu(
                menu == "pr",
                { menu = null },
                listOf(
                    MenuAction("Open pull request", ZIcons.Link) { CustomTabsIntent.Builder().build().launchUrl(context, Uri.parse(pr.url)) },
                    MenuAction("Copy link", ZIcons.Copy) { clipboard.setText(androidx.compose.ui.text.AnnotatedString(pr.url)) },
                ),
            )
        }
    } else {
        row?.branch?.takeIf { it.isNotEmpty() }?.let {
            ContextChip(it, leading = { ZIcon(ZIcons.Branch, null, Modifier.size(16.dp)) }, onClick = {})
        }
    }
    val tokens = c.contextUsage?.tokens
    val window = c.contextUsage?.window
    if (tokens != null && window != null && window > 0u) {
        val fraction = tokens.toDouble() / window.toDouble()
        if (fraction >= 0.5) {
            ContextChip(
                "${(fraction * 100).toInt()}% context",
                leading = { ZIcon(if (fraction >= 0.85) ZIcons.Warning else ZIcons.Context, null, Modifier.size(16.dp)) },
                onClick = {},
                tint = if (fraction >= 0.85) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
fun StatusBanner(text: String, action: Pair<String, () -> Unit>?) {
    Surface(
        shape = RoundedCornerShape(50),
        color = MaterialTheme.colorScheme.secondaryContainer,
        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp),
    ) {
        Row(Modifier.padding(start = 16.dp, end = if (action != null) 4.dp else 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(text, style = MaterialTheme.typography.labelLarge, modifier = Modifier.padding(vertical = 10.dp).weight(1f, fill = false))
            action?.let { (label, run) -> TextButton(onClick = run) { Text(label) } }
        }
    }
}

/** Messages queued behind the live turn (shared across devices). */
@Composable
fun QueuePanel(queue: List<QueueItem>, handle: SessionHandle, editingId: String?, onEdit: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxWidth().padding(bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        queue.forEachIndexed { i, item ->
            val editing = item.id == editingId
            Surface(
                shape = segmentShape(i, queue.size, outer = 20.dp, inner = 6.dp),
                color = if (editing) MaterialTheme.colorScheme.secondaryContainer else composerContainer(),
                border = androidx.compose.foundation.BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(Modifier.padding(start = 14.dp, end = 4.dp, top = 6.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    ZIcon(ZIcons.Queue, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.primary)
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f)) {
                        Text(
                            item.visibleText.ifEmpty { "Attachment" },
                            style = MaterialTheme.typography.bodyMedium,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                        (if (editing) "Editing" else gate(item))?.let {
                            Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    var menu by remember { mutableStateOf(false) }
                    Box {
                        IconButton(onClick = { menu = true }) { ZIcon(ZIcons.More, "Queued message actions", Modifier.size(20.dp)) }
                        ActionMenu(
                            menu,
                            { menu = false },
                            listOfNotNull(
                                MenuAction("Send now", ZIcons.Send) { scope.launch { runCatching { handle.deliverQueuedNow(item.id) } } },
                                if (!editing && item.gate == null) MenuAction("Edit", ZIcons.Rename) { onEdit(item.id) } else null,
                                if (i > 0) MenuAction("Move up", ZIcons.ChevronUp) { runCatching { handle.moveQueuedBy(item.id, -1) } } else null,
                                if (i < queue.size - 1) MenuAction("Move down", ZIcons.ChevronDown) { runCatching { handle.moveQueuedBy(item.id, 1) } } else null,
                                MenuAction("Remove", ZIcons.Delete, destructive = true) { scope.launch { runCatching { handle.removeQueued(item.id) } } },
                            ),
                        )
                    }
                }
            }
        }
    }
}

private fun gate(item: QueueItem): String? = when (val g = item.gate) {
    is QueueGate.Editing -> if (g.mine) "Editing" else "Being edited"
    is QueueGate.ReviewRequired -> "Needs review"
    null -> if (item.actionPending) "Updating" else null
}


/**
 * The session's model picker (iOS `CoreSessionSource.modelPicker`): the
 * chat's provider first, then — between turns, on a host that can switch —
 * the others it offers, each noting the chat continues there.
 */
@Composable
private fun SessionModelPicker(client: CoreClient, c: ComposerState, row: SessionRow?, open: Boolean, onDismiss: () -> Unit) {
    val harness = row?.harness ?: "claude-code"
    fun setConfig(change: (ChatConfig) -> ChatConfig) {
        val current = client.sessionConfig(c.chatId) ?: ChatConfig(harness, row?.model, row?.reasoning, emptyMap(), SandboxLevel.WORKSPACE_WRITE)
        runCatching { client.setSessionConfig(c.chatId, change(current)) }
    }
    // Another provider only between turns, on a host that can switch (and not while a send is on its way).
    val sendPending = c.sendState == uniffi.zeron_core.SendState.SENDING || c.sendState == uniffi.zeron_core.SendState.QUEUED
    val hostSwitches = c.host.capabilities.providerSwitch
    val canSwitch = hostSwitches && !c.live.turnRunning && !sendPending
    val cloud = row?.isCloud == true
    // The host's providers, read ahead so the picker opens with its tabs.
    var hostHarnesses by remember { mutableStateOf<List<uniffi.zeron_core.HarnessInfo>>(emptyList()) }
    LaunchedEffect(c.host.deviceId, canSwitch, cloud) {
        if (canSwitch && !cloud && hostHarnesses.isEmpty()) hostHarnesses = runCatching { client.listHarnesses(c.host.deviceId) }.getOrNull().orEmpty()
    }
    // No model of its own: it runs the provider's default, so that's the one named and ticked.
    val fallback = remember(harness) { fallbackModels(harness).firstOrNull() }
    val currentModel = row?.model ?: fallback?.id
    if (open) {
        suspend fun rowsFor(h: String): List<ModelPickerRow> {
            // A host that doesn't answer gets the built-in catalog, as one that errors does.
            val listed = within(5_000) {
                if (cloud) runCatching { client.cloudModels(h) }.getOrNull() else runCatching { client.listModels(c.host.deviceId, h) }.getOrNull()
            }
            return (listed?.takeIf { it.isNotEmpty() } ?: fallbackModels(h)).map { ModelPickerRow(it.id, it.label, it.description) }
        }
        val label = row?.harnessLabel ?: uniffi.zeron_core.agentLoginRules(harness).name.ifEmpty { harness }
        // A computer offers what it reports; Cloud runs the agents it has accounts for.
        val others = if (!canSwitch) emptyList() else if (cloud) {
            sh.zeron.android.core.CloudStore.agents.map { it.harness to it.name }
        } else {
            hostHarnesses.filter { it.offered }.map { it.id to it.label }
        }
        val tabs = listOf(ModelPickerTab(harness, label) { rowsFor(harness) }) +
            others.filter { it.first != harness }.map { (h, l) -> ModelPickerTab(h, l, "Your next message continues this chat with $l.") { rowsFor(h) } }
        val note = when {
            canSwitch -> null
            c.live.turnRunning -> "You can switch provider when this turn ends."
            hostSwitches -> null
            else -> "This computer needs a newer Crosspond to switch provider."
        }
        ModelPickerSheet(
            tabs,
            harness,
            currentModel,
            host = if (cloud) "Cloud" else c.host.name ?: "This computer",
            hostIcon = if (cloud) ZIcons.Cloud else ZIcons.Laptop,
            note = note,
            onPick = { picked, model ->
                // Re-checked at the pick: a turn may have started since the sheet opened.
                if (picked == harness || canSwitch) {
                    setConfig {
                        // The old provider's effort and options don't carry over.
                        val switched = if (picked != it.harness) it.copy(harness = picked, reasoning = null, modelOptions = emptyMap()) else it
                        switched.copy(model = model.id)
                    }
                }
            },
            onDismiss = onDismiss,
        )
    }
}
