package sh.zeron.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedListItem
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import sh.zeron.android.core.AppModel
import sh.zeron.android.core.DirectHost
import sh.zeron.android.core.DirectHostBook
import sh.zeron.android.design.ZIcons
import uniffi.zeron_core.Connectivity
import uniffi.zeron_core.ConnectivityState
import uniffi.zeron_core.DiscoveredHost

/**
 * The hosts this phone works with (issue #436 §3, ADR 0081): every one it
 * paired with, the one in use first, and the ways to add another — scan the
 * QR code a host shows, paste the string it prints, ask a host this phone
 * found, or switch to a host already paired.
 *
 * This is the Android half of the same book iOS keeps: several registrations,
 * one authority at a time (ADR 0038). A switch restarts the client on the
 * other host, exactly as a launch would.
 */
@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun DirectHostsScreen(
    model: AppModel,
    onBack: () -> Unit,
    onPaired: () -> Unit = {},
    initialSheet: HostsSheet? = null,
    initialPaste: String = "",
) {
    val book by model.hostBook.collectAsState()
    val active by model.directHost.collectAsState()
    val connectivity by model.connectivity.collectAsState()
    val scope = rememberCoroutineScope()
    var sheet by remember { mutableStateOf(initialSheet) }
    var prefill by remember { mutableStateOf(initialPaste) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var confirmRemove by remember { mutableStateOf<DirectHost?>(null) }

    // Android 17 keeps this app off the local network until it is allowed
    // there: asked the first time this page is opened, which is the first
    // place a direct connection is wanted.
    RequestLocalNetworkOnce(model, wanted = true)

    Box(Modifier.fillMaxSize()) {
        LazyColumn(
            Modifier.fillMaxSize(),
            contentPadding = PaddingValues(
                top = WindowInsets.statusBars.asPaddingValues().calculateTopPadding() + 8.dp,
                bottom = 48.dp,
            ),
            verticalArrangement = Arrangement.spacedBy(ListItemDefaults.SegmentedGap),
        ) {
            item {
                Box(Modifier.padding(start = 12.dp, top = 4.dp)) {
                    TonalCircleButton(ZIcons.Back, "Back", onClick = onBack, container = MaterialTheme.colorScheme.surfaceContainerHighest)
                }
            }
            item { ScreenHeader("Hosts", "This phone works with one host at a time") }

            if (book.hosts.isEmpty()) {
                item {
                    Surface(
                        shape = RoundedCornerShape(28.dp),
                        color = MaterialTheme.colorScheme.surfaceContainerHigh,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp),
                    ) {
                        Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text("No host yet", style = MaterialTheme.typography.titleMedium)
                            Text(
                                "Scan the QR code or paste the pairing string from your computer (Settings → Devices in the desktop app). No account is needed.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }

            if (book.hosts.isNotEmpty()) {
                item { SectionLabel("Paired hosts") }
                items(book.hosts.size) { index ->
                    val host = ordered(book).getOrNull(index) ?: return@items
                    HostRow(
                        host = host,
                        active = host.id == active?.id,
                        state = if (host.id == active?.id) connectivityLine(connectivity) else null,
                        first = index == 0,
                        last = index == book.hosts.lastIndex,
                        onSwitch = {
                            if (host.id != active?.id) {
                                model.switchHost(host.id)
                                onPaired()
                            }
                        },
                        onRemove = { confirmRemove = host },
                    )
                }
            }

            item { SectionLabel("Add a host") }
            item {
                Column(Modifier.padding(horizontal = 16.dp)) {
                    SegmentedListItem(
                        onClick = {
                            prefill = ""
                            sheet = HostsSheet.Scan
                        },
                        shapes = segmentedShapes(0, 3),
                        colors = ListItemDefaults.segmentedColors(containerColor = cardColor()),
                        leadingContent = { IconTile(ZIcons.Camera) },
                        supportingContent = { Text("Point the camera at the QR code on your computer") },
                    ) { Text("Scan pairing code") }
                    SegmentedListItem(
                        onClick = {
                            prefill = ""
                            sheet = HostsSheet.Paste
                        },
                        shapes = segmentedShapes(1, 3),
                        colors = ListItemDefaults.segmentedColors(containerColor = cardColor()),
                        leadingContent = { IconTile(ZIcons.Link) },
                        supportingContent = { Text("Paste the string from the host's Settings → Devices") },
                    ) { Text("Pair with a string") }
                    SegmentedListItem(
                        onClick = {
                            prefill = ""
                            sheet = HostsSheet.Find
                        },
                        shapes = segmentedShapes(2, 3),
                        colors = ListItemDefaults.segmentedColors(containerColor = cardColor()),
                        leadingContent = { IconTile(ZIcons.Search) },
                        supportingContent = { Text("Ask a computer on your network to pair this phone") },
                    ) { Text("Find a host") }
                }
            }

            item { SectionLabel("Local network") }
            item {
                SegmentedListItem(
                    onClick = {},
                    shapes = segmentedShapes(0, 1),
                    colors = ListItemDefaults.segmentedColors(containerColor = cardColor()),
                    leadingContent = { IconTile(ZIcons.Globe) },
                    supportingContent = {
                        Text(
                            "A direct connection reaches a computer on your Wi-Fi. " +
                                "Android asks for Local Network access the first time one is needed; " +
                                "without it the direct link stays on the relay.",
                        )
                    },
                ) { Text("Access") }
            }
        }
    }

    error?.let { message ->
        AlertDialog(
            onDismissRequest = { error = null },
            title = { Text("Couldn't pair") },
            text = { Text(message) },
            confirmButton = { TextButton(onClick = { error = null }) { Text("OK") } },
        )
    }

    confirmRemove?.let { host ->
        val rest = book.hosts.filter { it.id != host.id }
        AlertDialog(
            onDismissRequest = { confirmRemove = null },
            title = { Text("Remove ${host.displayName}?") },
            text = {
                Text(
                    if (rest.isEmpty()) "This phone forgets the pairing and its local copy. The host keeps its own sessions."
                    else "This phone forgets the pairing and its local copy. ${rest.first().displayName} takes over.",
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    confirmRemove = null
                    model.removeHost(host.id)
                }) { Text("Remove", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { confirmRemove = null }) { Text("Cancel") } },
        )
    }

    when (val open = sheet) {
        null -> Unit
        HostsSheet.Scan -> PairingScannerScreen(
            onClose = { sheet = null },
            onManual = {
                prefill = ""
                sheet = HostsSheet.Paste
            },
            onScanned = { pairing ->
                prefill = pairing
                sheet = HostsSheet.Paste
            },
        )
        HostsSheet.Paste -> PasteSheet(
            prefill = prefill,
            busy = busy,
            onDismiss = { if (!busy) sheet = null },
            onPair = { text ->
                busy = true
                scope.launch {
                    val result = model.pairWithString(text)
                    busy = false
                    result.onSuccess {
                        sheet = null
                        error = null
                        onPaired()
                    }.onFailure { error = it.message ?: it.toString() }
                }
            },
        )
        HostsSheet.Find -> FindSheet(
            busy = busy,
            onDismiss = { if (!busy) sheet = null },
            identify = { host, port -> runCatching { model.identifyHost(host, port) }.getOrNull() },
            onPair = { found ->
                busy = true
                scope.launch {
                    val result = model.pairWithDiscoveredHost(found)
                    busy = false
                    result.onSuccess {
                        sheet = null
                        error = null
                        onPaired()
                    }.onFailure { error = it.message ?: it.toString() }
                }
            },
        )
    }
}

enum class HostsSheet { Scan, Paste, Find }

/** In use first, then by name: the row a person reaches for is at the top. */
private fun ordered(book: DirectHostBook): List<DirectHost> =
    book.hosts.sortedWith(compareByDescending<DirectHost> { it.id == book.activeHost?.id }.thenBy { it.displayName.lowercase() })

private fun connectivityLine(connectivity: Connectivity?): String {
    if (connectivity == null) return "Connecting…"
    return when (connectivity.state) {
        ConnectivityState.CONNECTED -> "Connected directly"
        ConnectivityState.OFFLINE -> "Unreachable — this phone is offline"
        ConnectivityState.RECONNECTING ->
            connectivity.lastFailure?.takeIf { it.isNotBlank() }?.let { "Unreachable — $it" } ?: "Connecting…"
        ConnectivityState.DISABLED -> "Connecting…"
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun HostRow(
    host: DirectHost,
    active: Boolean,
    state: String?,
    first: Boolean,
    last: Boolean,
    onSwitch: () -> Unit,
    onRemove: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        SegmentedListItem(
            onClick = onSwitch,
            shapes = segmentedShapes(if (first) 0 else 1, if (last) 1 else 2),
            colors = ListItemDefaults.segmentedColors(containerColor = cardColor()),
            leadingContent = { IconTile(if (host.platform == "linux") ZIcons.Server else ZIcons.Laptop) },
            supportingContent = {
                Column {
                    Text(host.id, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    state?.let { Text(it, style = MaterialTheme.typography.labelSmall) }
                }
            },
            trailingContent = {
                if (active) {
                    Box(Modifier.size(10.dp).clip(CircleShape).background(successColor()))
                } else {
                    TextButton(onClick = onRemove) {
                        Text("Remove", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.error)
                    }
                }
            },
            modifier = Modifier.weight(1f),
        ) { Text(if (active) "${host.displayName} · In use" else host.displayName) }
    }
}

@Composable
private fun SectionLabel(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.titleSmallEmphasized,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 28.dp, top = 24.dp, bottom = 4.dp),
    )
}

/** The string a host prints: proven (pin and token) before it is kept. */
@Composable
private fun PasteSheet(prefill: String, busy: Boolean, onDismiss: () -> Unit, onPair: (String) -> Unit) {
    var text by remember(prefill) { mutableStateOf(prefill) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Pair with a string") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    "On the host, open Settings → Devices and copy its pairing string. It looks like crosspond-sync://host:port?token=…&pin=…",
                    style = MaterialTheme.typography.bodyMedium,
                )
                OutlinedTextField(
                    value = text,
                    onValueChange = { text = it },
                    label = { Text("Pairing string") },
                    singleLine = false,
                    minLines = 3,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Done),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            Button(
                onClick = { onPair(text) },
                enabled = !busy && text.isNotBlank(),
            ) {
                if (busy) {
                    CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    Spacer(Modifier.width(8.dp))
                }
                Text("Pair")
            }
        },
        dismissButton = { TextButton(onClick = onDismiss, enabled = !busy) { Text("Cancel") } },
    )
}

/**
 * A host on this network: its address is typed, and what answers there is
 * asked who it is. A host that publishes a pin can then be asked to pair this
 * phone (a person at the host approves it); one that does not needs its
 * string instead. Android has no Tailscale CLI, so there is no sweep here —
 * a tailnet address is typed the same way a LAN one is.
 */
@Composable
private fun FindSheet(
    busy: Boolean,
    onDismiss: () -> Unit,
    identify: suspend (String, Int) -> DiscoveredHost?,
    onPair: (DiscoveredHost) -> Unit,
) {
    var address by remember { mutableStateOf("") }
    var asking by remember { mutableStateOf(false) }
    var found by remember { mutableStateOf<DiscoveredHost?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Find a host") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    "Type the computer's address on your network (a LAN address, or a tailnet one). This phone asks it who it is, then asks it to pair.",
                    style = MaterialTheme.typography.bodyMedium,
                )
                OutlinedTextField(
                    value = address,
                    onValueChange = {
                        address = it
                        found = null
                        problem = null
                    },
                    label = { Text("Address") },
                    placeholder = { Text("192.168.1.20:47821") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Search),
                    modifier = Modifier.fillMaxWidth(),
                )
                found?.let { host ->
                    Text("${host.name} · ${host.host}:${host.port}", style = MaterialTheme.typography.titleSmall)
                    Text(
                        if (host.fingerprint != null) "Found it. Pairing asks the computer's person to approve this phone."
                        else "Found it, but it is older than pairing by approval — paste its string instead.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                problem?.let {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
            }
        },
        confirmButton = {
            if (found == null) {
                Button(
                    onClick = {
                        asking = true
                        problem = null
                        scope.launch {
                            val parsed = parseAddress(address)
                            val answered = parsed?.let { identify(it.first, it.second) }
                            found = answered
                            problem = if (answered == null) {
                                "Nothing Crosspond answered there. Check the address, and that the host serves direct sync."
                            } else {
                                null
                            }
                            asking = false
                        }
                    },
                    enabled = !asking && !busy && address.isNotBlank(),
                ) {
                    if (asking) {
                        CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                        Spacer(Modifier.width(8.dp))
                    }
                    Text("Check")
                }
            } else {
                Button(onClick = { found?.let(onPair) }, enabled = !busy) { Text("Ask to pair") }
            }
        },
        dismissButton = { TextButton(onClick = onDismiss, enabled = !busy) { Text("Cancel") } },
    )
}

/**
 * `host[:port]` as a host and its port (47821 unless one is named).
 *
 * Strict, because a mistyped address fails with "nothing answered" and looks
 * like a network problem: a bracket-less IPv6 (`::1`) is refused rather than
 * read as host `""` + port `1`, and a port that is not a number is refused
 * rather than quietly taken as the default. IPv6 is written the way a URL
 * writes it — `[::1]:47821`.
 */
internal fun parseAddress(text: String): Pair<String, Int>? {
    var trimmed = text.trim().removePrefix("https://").removePrefix("http://").trimEnd('/')
    if (trimmed.isEmpty()) return null

    val host: String
    val portText: String?
    if (trimmed.startsWith("[")) {
        val close = trimmed.indexOf(']')
        if (close < 0) return null
        host = trimmed.substring(1, close)
        val rest = trimmed.substring(close + 1)
        portText = when {
            rest.isEmpty() -> null
            rest.startsWith(":") -> rest.substring(1)
            else -> return null
        }
    } else {
        val at = trimmed.indexOf(':')
        if (at < 0) {
            host = trimmed
            portText = null
        } else {
            host = trimmed.substring(0, at)
            portText = trimmed.substring(at + 1)
        }
    }
    if (host.isEmpty() || ' ' in host) return null
    if (portText == null) return host to DEFAULT_DIRECT_PORT
    // Named, so it must be a port: `host:` and `host:notaport` are typos.
    val port = portText.toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
    return host to port
}

/** The port a host serves its direct listener on unless it says otherwise. */
private const val DEFAULT_DIRECT_PORT = 47821
