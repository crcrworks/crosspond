package sh.zeron.android.core

import android.app.Application
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import sh.zeron.android.design.Appearance
import sh.zeron.android.design.ThemeMode
import sh.zeron.android.push.PushNotifications
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.zeron_core.ConnectivityState
import uniffi.zeron_core.ProjectView
import uniffi.zeron_core.SendState
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import uniffi.zeron_core.ChatConfig
import uniffi.zeron_core.ClientEvent
import uniffi.zeron_core.ClientListener
import uniffi.zeron_core.Connectivity
import uniffi.zeron_core.CoreClient
import uniffi.zeron_core.CoreConfig
import uniffi.zeron_core.Credentials
import uniffi.zeron_core.DemoFixture
import uniffi.zeron_core.DemoOptions
import uniffi.zeron_core.NewSession
import uniffi.zeron_core.SandboxLevel
import uniffi.zeron_core.SendRequest
import uniffi.zeron_core.BusyPolicy
import uniffi.zeron_core.SessionRow
import uniffi.zeron_core.BotSummary
import uniffi.zeron_core.BotConversationSummary
import uniffi.zeron_core.BotThreadSummary
import uniffi.zeron_core.TaskSummary
import uniffi.zeron_core.AutomationSummary
import uniffi.zeron_core.WorkflowRunSummary
import uniffi.zeron_core.BotLedgerScope
import uniffi.zeron_core.SessionTarget
import uniffi.zeron_core.StreamSpeed
import uniffi.zeron_core.TranscriptScale
import uniffi.zeron_core.WorkspaceSnapshot
import uniffi.zeron_core.WorktreeSpec
import uniffi.zeron_core.authProductionEdgeUrl
import uniffi.zeron_core.DiscoveredHost
import uniffi.zeron_core.PairOutcome
import uniffi.zeron_core.PairedHost
import uniffi.zeron_core.parsePairing
import uniffi.zeron_core.probePairedHost
import uniffi.zeron_core.requestPairing
import java.io.File
import java.util.UUID

/** How the app was launched (adb extras mirror the iOS launch arguments). */
data class LaunchOptions(
    val demo: Boolean = false,
    val fast: Boolean = false,
    val longReply: Boolean = false,
    val big: Boolean = false,
    val huge: Boolean = false,
    val noProjects: Boolean = false,
    val signedOut: Boolean = false,
    val route: String? = null,
    /** `--es scan-code <pairing>`: behave as a code just read by the scanner (debuggable builds, screenshots). */
    val scanCode: String? = null,
    /** `--es companion companions|terminal|side-chat:<id>|subagent:<tool id>`: open it over the routed chat (screenshots). */
    val companion: String? = null,
    /** `--ez terminal-demo true`: the opened terminal types a short script. */
    val terminalDemo: Boolean = false,
    /** `--ez cloud true`: offer Cloud in the demo (its pages read the demo's Cloud). */
    val cloud: Boolean = false,
    val wallpaper: String? = null,
    val wallpaperEffect: String? = null,
    /** `--ez voice-preview true`: the scripted call (debuggable builds). */
    val voicePreview: Boolean = false,
    /** `--ez voice-stage true`: open the call stage at launch (with the preview). */
    val voiceStage: Boolean = false,
    /** `--ez remote-voice true`: offer voice before any host advertises it. */
    val remoteVoice: Boolean = false,
    /** `--ez voice-selftest true`: log a host-less WebRTC offer (debuggable builds). */
    val voiceSelfTest: Boolean = false,
    /** `--es dev-user <id> --es dev-org <id>`: a dev bearer for an `AUTH_MODE=dev` edge, not persisted (debuggable builds). */
    val dev: Pair<String, String>? = null,
    /** `--es edge <url>`: a local edge in place of production (debuggable builds). */
    val edge: String? = null,
    /** `--ez no-relay-layer true`: behave as a build without the relay layer does, an old phone in an account of new devices (debuggable builds). */
    val noRelayLayer: Boolean = false,
    /** `--es send-on-open <text>`: with `route chat:<id>`, send this once the session is open, for rigs (debuggable builds). */
    val sendOnOpen: String? = null,
)

/**
 * App-wide state owner: holds the Rust [CoreClient], republishes its
 * snapshots as flows, and fans session events out to screens. Core events
 * arrive on Rust threads and hop to the main thread here.
 */
class AppModel(private val app: Application) {
    private val scope = MainScope()
    private val main = Handler(Looper.getMainLooper())
    val credentials = CredentialStore(app)
    val wallpaper = WallpaperStore(app)

    /**
     * The hosts this phone paired with and which one it uses (issue #436 §3,
     * ADR 0081). Several registrations, one authority at a time: the client
     * dials the active one, and a switch restarts it on the other.
     */
    val directHosts = DirectHostStore(app)
    private val _hostBook = MutableStateFlow(DirectHostBook())
    val hostBook: StateFlow<DirectHostBook> = _hostBook.asStateFlow()
    /** The host the running client dials (`null` on an account or the demo). */
    private val _directHost = MutableStateFlow<DirectHost?>(null)
    val directHost: StateFlow<DirectHost?> = _directHost.asStateFlow()

    /** The app-wide voice call (one at a time, outlives screens). */
    val voice: sh.zeron.android.voice.VoiceController by lazy {
        sh.zeron.android.voice.VoiceController(app, client, workspace)
    }

    private val _client = MutableStateFlow<CoreClient?>(null)
    val client: StateFlow<CoreClient?> = _client.asStateFlow()

    /** Session notifications: FCM token registration, choices and tap routing. */
    val push: PushNotifications by lazy { PushNotifications(app, this) }

    private val _workspace = MutableStateFlow<WorkspaceSnapshot?>(null)
    val workspace: StateFlow<WorkspaceSnapshot?> = _workspace.asStateFlow()

    /** The Bots section's rows (bots, their chats, and host thread state). */
    private val _bots = MutableStateFlow<List<BotRow>>(emptyList())
    val bots: StateFlow<List<BotRow>> = _bots.asStateFlow()
    private var botThreads: Map<String, List<BotThreadSummary>> = emptyMap()
    private var botLedgerSignature = ""
    private var botLedgerJob: Job? = null

    private val _connectivity = MutableStateFlow<Connectivity?>(null)
    val connectivity: StateFlow<Connectivity?> = _connectivity.asStateFlow()

    /** Chat ids whose session or composer changed. */
    private val _sessionEvents = MutableSharedFlow<String>(extraBufferCapacity = 256)
    val sessionEvents: SharedFlow<String> = _sessionEvents

    /** App-wide snackbars ("Archived · Undo", open failures) shown by the shell. */
    val toasts = MutableSharedFlow<Toast>(extraBufferCapacity = 8)

    fun toast(message: String, action: String? = null, run: (() -> Unit)? = null) {
        toasts.tryEmit(Toast(message, action, run))
    }

    private val settings = app.getSharedPreferences("settings", 0)
    private val _appearance = MutableStateFlow(
        Appearance(
            runCatching { ThemeMode.valueOf(settings.getString("theme", "System")!!) }.getOrDefault(ThemeMode.System),
            settings.getBoolean("dynamicColor", false),
        ),
    )
    val appearance: StateFlow<Appearance> = _appearance.asStateFlow()

    fun setAppearance(value: Appearance) {
        _appearance.value = value
        settings.edit().putString("theme", value.mode.name).putBoolean("dynamicColor", value.dynamicColor).apply()
    }

    /** Sessions grouped by project in place of the flat Recent list. */
    private val _groupByProject = MutableStateFlow(settings.getBoolean("groupByProject", false))
    val groupByProject: StateFlow<Boolean> = _groupByProject.asStateFlow()

    fun setGroupByProject(on: Boolean) {
        _groupByProject.value = on
        settings.edit().putBoolean("groupByProject", on).apply()
    }

    /** Folded sidebar groups (pinned, recent, project groups), kept on this device. */
    private val _collapsed = MutableStateFlow(settings.getStringSet("collapsedGroups", emptySet())!!.toSet())
    val collapsed: StateFlow<Set<String>> = _collapsed.asStateFlow()

    fun setGroupCollapsed(id: String, collapsed: Boolean) {
        _collapsed.value = if (collapsed) _collapsed.value + id else _collapsed.value - id
        settings.edit().putStringSet("collapsedGroups", _collapsed.value).apply()
    }

    /** Unsent composer text per chat (and the new-session page), kept across launches. */
    val drafts = Drafts(app)

    /** The demo keeps the new-session page in memory only: one run's leftovers must not seed the next. */
    private val persistsNewSession get() = !launch.demo
    private var volatileNewSessionText = ""

    /** What was typed on the new-session page when it was closed unsent. */
    var newSessionText: String
        get() = if (persistsNewSession) drafts.load(Drafts.NEW_SESSION) else volatileNewSessionText
        set(value) {
            if (persistsNewSession) drafts.save(Drafts.NEW_SESSION, value) else volatileNewSessionText = value
        }

    /** Images staged there (this launch only). */
    var newSessionImages: List<sh.zeron.android.ui.StagedImage> = emptyList()

    /** The new-session page's options (project, host, branch, model, effort), kept across launches. */
    var lastDraft: NewSessionDraft = storedDraft()
        set(value) {
            field = value
            if (persistsNewSession) {
                settings.edit()
                    .putString("draft.project", value.projectId)
                    .putString("draft.host", value.hostId)
                    .putString("draft.harness", value.harness)
                    .putString("draft.model", value.model)
                    .putString("draft.effort", value.effort)
                    .putBoolean("draft.cloud", value.cloud)
                    .apply()
            }
        }

    private fun storedDraft() = NewSessionDraft(
        projectId = settings.getString("draft.project", null),
        hostId = settings.getString("draft.host", null),
        harness = settings.getString("draft.harness", null) ?: "claude-code",
        model = settings.getString("draft.model", null),
        effort = settings.getString("draft.effort", null),
        cloud = settings.getBoolean("draft.cloud", false),
    )

    var launch = LaunchOptions()
        private set

    val isDemo: Boolean get() = _client.value?.isDemo() == true
    private var refreshScheduled = false
    /** The pending sign-in's OAuth `state` (persisted: the process may die while the browser is up). */

    private val listener = object : ClientListener {
        override fun onEvent(event: ClientEvent) {
            main.post { handle(event) }
        }
    }

    fun boot(options: LaunchOptions) {
        launch = options
        if (_client.value != null) return
        if (options.signedOut) credentials.clear()
        // The demo starts from the in-memory defaults, never a real account's options.
        if (options.demo) lastDraft = NewSessionDraft()
        watchNetwork()
        // `wallpaper <path>` / `wallpaper none` and `wallpaper-effect <name>`:
        // set the wallpaper at launch (screenshots, tests).
        options.wallpaper?.let { path ->
            if (path == "none") wallpaper.remove() else scope.launch { wallpaper.set(File(path)) }
        }
        options.wallpaperEffect?.let { name ->
            WallpaperStore.effects.firstOrNull { it.name.equals(name, ignoreCase = true) }?.let(wallpaper::setEffect)
        }
        if (options.remoteVoice) voice.forced = true
        if (options.voicePreview && voice.preview() && options.voiceStage) voice.requestStage()
        if (options.voiceSelfTest) voice.selfTest()
        _hostBook.value = directHosts.load()
        // A paired host outranks the launch-argument demo path: the person
        // chose this host, and its link is the whole workspace (iOS
        // AppModel.init takes the same order). The book is the only source a
        // direct client is opened from (BootTarget, and review finding 1: a
        // `Credentials.Direct` without a host opened a non-direct shell
        // against the production edge). There is no account to prefer any
        // more (ADR 0083).
        val host = directHosts.active()
        when (
            val target = BootTarget.choose(
                dev = options.dev,
                demo = options.demo,
                // `scan` / `pair` are the signed-out welcome rigs, not demo routes.
                routeDemo = options.route != null && options.route != "scan" && options.route != "pair",
                hostId = host?.id,
            )
        ) {
            is BootTarget.Dev -> start(Credentials.Dev(target.userId, target.orgId))
            BootTarget.Demo -> start(Credentials.Demo(demoOptions()))
            is BootTarget.Host -> startHost(host!!)
            BootTarget.None -> Unit
        }
        // Relative times ("4m") and staleness age without events.
        scope.launch {
            while (true) {
                delay(30_000)
                // Nothing is looking, and this process may not be suspended for a long time.
                if (inForeground) refreshWorkspace()
            }
        }
    }

    fun demoOptions() = DemoOptions(
        fixture = if (launch.noProjects) DemoFixture.NO_PROJECTS else DemoFixture.STANDARD,
        transcriptScale = when {
            launch.huge -> TranscriptScale.Huge
            launch.big -> TranscriptScale.Big
            else -> TranscriptScale.Normal
        },
        streamSpeed = if (launch.fast) StreamSpeed.FAST else StreamSpeed.REALISTIC,
        longReply = launch.longReply,
    )

    private val coreDir get() = File(app.filesDir, "core")

    /** Local docs belong to one identity: another starts empty. */
    private fun claimCoreDir(credentials: Credentials) {
        val owner = when (credentials) {
            is Credentials.Dev -> "${credentials.userId}/${credentials.orgId}"
            // A pairing's store is `core/direct/<host:port>` (startHost), not
            // the shared directory: one host's rows must not be another's.
            is Credentials.Direct -> return
            is Credentials.Demo -> return
        }
        val marker = File(coreDir, ".owner")
        if (runCatching { marker.readText() }.getOrNull() != owner) coreDir.deleteRecursively()
        coreDir.mkdirs()
        marker.writeText(owner)
    }

    private fun start(credentials: Credentials): Boolean {
        val demo = credentials is Credentials.Demo
        val dir = if (demo) File(app.filesDir, "demo") else coreDir
        if (!demo) claimCoreDir(credentials)
        dir.mkdirs()
        _directHost.value = null
        val config = CoreConfig(
            edgeUrl = edgeUrl,
            dataDir = dir.path,
            deviceId = deviceId,
            deviceName = deviceName(),
            platform = "android",
            appVersion = app.packageManager.getPackageInfo(app.packageName, 0).versionName ?: "0",
            // Not behind a remote flag: rooms have to hear this from the build for the 14 days
            // before any engine flips (docs/design/relay-mobile.md). The room's answer decides the rest.
            relayLayer = !launch.noRelayLayer,
        )
        return try {
            val client = CoreClient(config, credentials, listener)
            // Only a pairing persists; dev bearers come from launch args.
            if (credentials is Credentials.Direct) this.credentials.store(credentials)
            _client.value = client
            client.setNetworkOnline(networkPath.online)
            refreshWorkspace()
            client.preloadSessions()
            cloud.refresh()
            push.onClientChanged()
            true
        } catch (e: Exception) {
            Log.e("Zeron", "core start failed", e)
            false
        }
    }

    fun startDemo() {
        start(Credentials.Demo(demoOptions()))
    }

    // ── direct hosts (ADR 0038, ADR 0081, issue #436) ──────────────────────

    /**
     * Start (or restart) on a paired host: the string's URL is the edge URL,
     * its pin is the TLS pin, and its bearer is the credential. Nothing here
     * writes the book — `pair`/`switchHost` do, so a launch argument or a
     * migrated row does not rewrite it.
     */
    private fun startHost(host: DirectHost): Boolean {
        stopLiveClient()
        // One paired host's store is not another's: a switch moves to the
        // other host's files instead of showing the last host's sessions
        // (ADR 0038's "one authority" is one host's rows on screen).
        val dir = File(coreDir, "direct/" + host.id.replace("/", "_"))
        dir.mkdirs()
        val config = CoreConfig(
            edgeUrl = host.url,
            dataDir = dir.path,
            deviceId = deviceId,
            deviceName = deviceName(),
            platform = "android",
            appVersion = app.packageManager.getPackageInfo(app.packageName, 0).versionName ?: "0",
            relayLayer = !launch.noRelayLayer,
            directFingerprint = host.fingerprint,
        )
        return try {
            val client = CoreClient(config, Credentials.Direct(host.token), listener)
            // The bearer is kept in the pairing's own slot (never the
            // account's), so the book's row and its credential agree.
            credentials.store(Credentials.Direct(host.token))
            _client.value = client
            _directHost.value = host
            client.setNetworkOnline(networkPath.online)
            refreshWorkspace()
            client.preloadSessions()
            cloud.refresh()
            push.onClientChanged()
            true
        } catch (e: Exception) {
            Log.e("Zeron", "direct host start failed", e)
            _directHost.value = null
            false
        }
    }

    /** Stop the client and the pieces that ride on it before another identity claims the store. */
    private fun stopLiveClient() {
        voice.stop()
        terminals.signOut()
        endDeliveryHold()
        push.signingOut(_client.value)
        _client.value?.shutdown()
        _client.value = null
        _workspace.value = null
        _connectivity.value = null
        clearBots()
    }

    private fun clearBots() {
        botLedgerJob?.cancel()
        botLedgerJob = null
        botLedgerSignature = ""
        botThreads = emptyMap()
        _bots.value = emptyList()
    }

    /**
     * Pair with a host by the string it prints (ADR 0039): prove the pin and
     * the token first — a wrong paste is a message on the sheet, not a
     * workspace that never fills — then keep it and dial it. No account.
     */
    suspend fun pairWithString(text: String): Result<DirectHost> = runCatching {
        val paired = parsePairing(text.trim())
        probePairedHost(paired)
        val host = DirectHost.from(paired)
        if (!startHost(host)) throw IllegalStateException("Couldn't open the host's workspace.")
        _hostBook.value = directHosts.add(host)
        host
    }

    /**
     * Pair with a host this phone found (issue #436 §3): ask it with the pin
     * its `/healthz` published, and keep the bearer a person at the host
     * approved. Polling is what keeps the ask approvable, so nothing is
     * minted for a phone that stopped asking.
     */
    suspend fun pairWithDiscoveredHost(host: DiscoveredHost): Result<DirectHost> = runCatching {
        val fingerprint = host.fingerprint ?: throw IllegalArgumentException(
            "This host is older than pairing by approval — paste its pairing string instead.",
        )
        val outcome = requestPairing(
            host = host.host,
            port = host.port,
            fingerprint = fingerprint,
            name = deviceName(),
            platform = "android",
            hostName = host.name,
        )
        when (outcome) {
            is PairOutcome.Approved -> {
                val paired = DirectHost.from(outcome.pairing).copy(
                    name = (outcome.pairing.name ?: host.name.takeIf { it.isNotBlank() }),
                    platform = host.platform,
                )
                if (!startHost(paired)) throw IllegalStateException("Couldn't open the host's workspace.")
                _hostBook.value = directHosts.add(paired)
                paired
            }
            PairOutcome.Refused -> throw IllegalStateException("The host declined this phone. Try again, or paste its pairing string.")
            PairOutcome.TimedOut -> throw IllegalStateException("Nobody answered at the host in time. Ask them to approve this phone in Settings → Devices, then try again.")
        }
    }

    /** Work with a host this phone already paired with. */
    fun switchHost(id: String) {
        val book = directHosts.load()
        val host = book.hosts.firstOrNull { it.id == id } ?: return
        if (host.id == _directHost.value?.id) return
        _hostBook.value = directHosts.activate(id)
        startHost(host)
    }

    /**
     * Forget one host. The one in use hands over to the next (or signs out,
     * if it was the last): its store and its bearer go with it, so a relaunch
     * never starts a pairing with no host behind it.
     */
    fun removeHost(id: String) {
        val wasActive = _directHost.value?.id == id || directHosts.load().activeHost?.id == id
        val removed = directHosts.load().hosts.firstOrNull { it.id == id }
        val book = directHosts.remove(id)
        _hostBook.value = book
        // The confirm says the phone forgets the pairing *and its local copy*,
        // so that host's store goes whether or not it was the one in use —
        // otherwise re-pairing the same address would resume the old cache.
        if (removed != null) File(coreDir, "direct/" + removed.id.replace("/", "_")).deleteRecursively()
        if (!wasActive) return
        stopLiveClient()
        _directHost.value = null
        cloud.reset()
        val next = book.activeHost
        if (next != null) {
            _hostBook.value = directHosts.activate(next.id)
            startHost(next)
        } else {
            // Nothing dials a host any more: the pairing's bearer must not be
            // left in a slot a launch could pick up without an address.
            credentials.clearDirect()
        }
    }

    /** Unpair everything this phone paired with: the direct connection's sign-out. */
    fun unpairAll() {
        stopLiveClient()
        _directHost.value = null
        directHosts.clear()
        _hostBook.value = DirectHostBook()
        File(coreDir, "direct").deleteRecursively()
        credentials.clearDirect()
        cloud.reset()
    }

    /** Forget this phone's pairing: the last host gone, and its local copy. */
    fun signOutDirect() {
        unpairAll()
        credentials.clear()
    }

    /** What the host at `host:port` says it is (its `/healthz`), unauthenticated. */
    suspend fun identifyHost(host: String, port: Int): DiscoveredHost? =
        uniffi.zeron_core.identifyDirectHost(host, port.toUShort())

    val edgeUrl: String get() = launch.edge ?: authProductionEdgeUrl()

    private val deviceId: String
        get() {
            val prefs = app.getSharedPreferences("device", 0)
            prefs.getString("deviceId", null)?.let { return it }
            val id = "android-" + UUID.randomUUID().toString().take(8)
            prefs.edit().putString("deviceId", id).apply()
            return id
        }

    private fun deviceName(): String =
        Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL

    // ── leaving ────────────────────────────────────────────────────────────

    /** Leave the demo: it keeps nothing between runs. */
    fun signOut() = signOutLocally(forget = true)

    /** Drop the client and everything that rode on it. */
    private fun signOutLocally(forget: Boolean) {
        voice.stop()
        val wasDemo = isDemo
        endDeliveryHold()
        lastDeliveryActivity = 0L
        terminals.signOut()
        cloud.reset()
        push.signingOut(_client.value)
        _client.value?.shutdown()
        _client.value = null
        _workspace.value = null
        _connectivity.value = null
        clearBots()
        if (!wasDemo) {
            credentials.clear()
            if (forget) coreDir.deleteRecursively()
        }
        _directHost.value = null
        // Nothing of the last one stays in memory (or seeds the next new session).
        lastDraft = NewSessionDraft()
        newSessionText = ""
        newSessionImages = emptyList()
    }

    val accountName: String
        get() = when {
            isDemo -> "Demo"
            _directHost.value != null -> _directHost.value!!.displayName
            _client.value == null -> "Not connected"
            else -> "This phone"
        }

    val accountDetail: String
        get() = when {
            isDemo -> "Offline demo workspace"
            _directHost.value != null -> "Direct host · ${_directHost.value!!.id}"
            else -> "Pair a computer in Settings → Devices"
        }

    /** This client is on a paired host rather than a demo (ADR 0038). */
    val isDirect: Boolean get() = _directHost.value != null

    // ── events ─────────────────────────────────────────────────────────────

    private fun handle(event: ClientEvent) {
        when (event) {
            is ClientEvent.WorkspaceChanged -> scheduleRefresh()
            is ClientEvent.SessionChanged -> _sessionEvents.tryEmit(event.chatId)
            is ClientEvent.ComposerChanged -> _sessionEvents.tryEmit(event.chatId)
            is ClientEvent.ConnectivityChanged -> _connectivity.value = event.connectivity
        }
    }

    /** Coalesce bursts of registry frames into one rebuild per loop turn. */
    private fun scheduleRefresh() {
        if (refreshScheduled) return
        refreshScheduled = true
        main.post {
            refreshScheduled = false
            refreshWorkspace()
        }
    }

    fun refreshWorkspace() {
        val client = _client.value ?: return
        _workspace.value = client.workspace()
        rebuildBots(client)
        sweepFreshSideChats()
        pullBotLedgers()
    }

    /** Every row the snapshot carries (bot chats and child threads included). */
    private fun allRows(client: CoreClient): LinkedHashMap<String, SessionRow> {
        val ws = _workspace.value ?: return LinkedHashMap()
        val all = LinkedHashMap<String, SessionRow>()
        for (r in ws.front.pinned) all[r.id] = r
        for (s in ws.front.sections) for (r in s.sessions) all[r.id] = r
        for (r in ws.front.recent) all[r.id] = r
        for (p in ws.projects) for (r in p.sessions) if (r.id !in all) all[r.id] = r
        for (r in ws.archived) if (r.id !in all) all[r.id] = r
        for (id in all.values.filter { it.botId != null && it.isBotUserChat }.map { it.id }) {
            for (r in client.childSessions(id)) all[r.id] = r
        }
        return all
    }

    private fun rebuildBots(client: CoreClient) {
        val ws = _workspace.value ?: return
        _bots.value = botRows(ws.bots, ws.devices, allRows(client).values, botThreads)
    }

    /** Ask each online bot's device for its thread ledger (pulled, never synced). */
    private fun pullBotLedgers(force: Boolean = false) {
        val client = _client.value ?: return
        val ws = _workspace.value ?: return
        val online = ws.devices.filter { it.online }.map { it.id }.toSet()
        val asks = ws.bots.filter { !it.archived && it.deviceId in online }
        val signature = asks.joinToString("|") { bot ->
            val rev = bot.conversationChatId?.let { row(it)?.revision } ?: 0u
            "${bot.botId}:${bot.conversationChatId ?: "-"}:$rev"
        }
        if (!force && signature == botLedgerSignature) return
        botLedgerSignature = signature
        botLedgerJob?.cancel()
        botLedgerJob = scope.launch {
            val ledgers = HashMap<String, List<BotThreadSummary>>()
            for (bot in asks) {
                val list = runCatching { client.listBotThreads(bot.deviceId, bot.botId, null) }.getOrNull() ?: continue
                ledgers[bot.botId] = list
            }
            botThreads = ledgers
            _client.value?.let { rebuildBots(it) }
        }
    }

    // ── bots (Bots section, Dashboard, Info, composer tray) ────────────────

    fun bot(botId: String): BotSummary? = _client.value?.bot(botId)

    fun botConversations(botId: String): List<BotConversationSummary> =
        _client.value?.botConversations(botId).orEmpty()

    fun botLedgerScope(botId: String): BotLedgerScope? = _client.value?.botLedgerScope(botId)

    /** The bot a chat belongs to, when it is one of a bot's user-facing chats. */
    fun botForChat(chatId: String): BotSummary? {
        val r = row(chatId) ?: return null
        if (!r.isBotUserChat) return null
        return r.botId?.let { _client.value?.bot(it) }
    }

    /** One more conversation of the bot, reusing an empty one on its device. */
    suspend fun newBotConversation(botId: String): String? {
        val client = _client.value ?: return null
        val bot = client.bot(botId) ?: return null
        val chats = botChatRows(allRows(client).values)
        newestEmptyChat(bot.botId, bot.deviceId, chats)?.let { return it.id }
        return try {
            val conversation = client.newBotConversation(bot.deviceId, bot.botId, null)
            // The client holds the row from the reply, so the first look finds
            // it. The wait only covers an older host that answers `chatId`
            // alone and leaves the row to registry sync.
            refreshWorkspace()
            for (i in 0 until 12) {
                if (client.sessionRow(conversation.chatId) != null) break
                delay(250)
                refreshWorkspace()
            }
            conversation.chatId
        } catch (e: Exception) {
            Log.w("Zeron", "new bot conversation failed", e)
            null
        }
    }

    /** The bot's conversation: the one it has, or the one its host makes now. */
    suspend fun openBotConversation(botId: String): String? {
        val client = _client.value ?: return null
        val bot = client.bot(botId) ?: return null
        val existing = bot.conversationChatId
        if (existing != null && client.sessionRow(existing) != null) return existing
        return try {
            val conversation = client.openBotConversation(bot.deviceId, bot.botId)
            refreshWorkspace()
            for (i in 0 until 12) {
                if (client.sessionRow(conversation.chatId) != null) break
                delay(250)
                refreshWorkspace()
            }
            conversation.chatId
        } catch (e: Exception) {
            Log.w("Zeron", "open bot conversation failed", e)
            null
        }
    }

    suspend fun listBotTasks(deviceId: String, botId: String?, chatId: String?, open: Boolean?): List<TaskSummary> =
        _client.value?.listTasks(deviceId, botId, chatId, open) ?: emptyList()

    suspend fun listBotThreads(deviceId: String, botId: String?, chatId: String?): List<BotThreadSummary> =
        _client.value?.listBotThreads(deviceId, botId, chatId) ?: emptyList()

    suspend fun listBotAutomations(deviceId: String, botId: String?, chatId: String?): List<AutomationSummary> =
        _client.value?.listAutomations(deviceId, botId, chatId) ?: emptyList()

    suspend fun setBotAutomationPaused(deviceId: String, automationId: String, paused: Boolean): AutomationSummary? =
        _client.value?.setAutomationPaused(deviceId, automationId, paused)

    suspend fun listBotWorkflowRuns(deviceId: String, chatId: String?, active: Boolean?): List<WorkflowRunSummary> =
        _client.value?.listWorkflowRuns(deviceId, chatId, active) ?: emptyList()

    suspend fun listBotReplyExpectations(deviceId: String, chatId: String?, includeClosed: Boolean?, limit: UInt?): List<uniffi.zeron_core.ReplyExpectationSummary> =
        _client.value?.listReplyExpectations(deviceId, chatId, includeClosed, limit) ?: emptyList()

    private var inForeground = true

    /**
     * iOS suspends a backgrounded app, which is what stops its sockets. Android may not for
     * hours (before 14, a process just stays running with its keepalives waking the radio),
     * so once delivery has had its time the core is told to let go of them. Not during a
     * call, which runs in the background on purpose.
     */
    private val rest = object : Runnable {
        override fun run() {
            if (inForeground) return
            if (voice.live) main.postDelayed(this, REST_RECHECK_MS) else _client.value?.onBackgroundIdle()
        }
    }

    fun onForeground() {
        inForeground = true
        push.foreground = true
        main.removeCallbacks(rest)
        endDeliveryHold()
        _client.value?.onForeground()
        refreshWorkspace()
        push.refresh()
        pullBotLedgers(force = true)
    }

    /** When the user last sent something (elapsed realtime). */
    private var lastDeliveryActivity = 0L

    fun noteDeliveryActivity() {
        lastDeliveryActivity = SystemClock.elapsedRealtime()
    }

    fun onBackground() {
        inForeground = false
        push.foreground = false
        // Give the already-durable room outbox and host wake time to reach
        // the edge when the user leaves right after tapping Send.
        endDeliveryHold()
        val recent = lastDeliveryActivity != 0L && SystemClock.elapsedRealtime() - lastDeliveryActivity < 120_000
        val pending = _workspace.value?.let { ws ->
            (ws.front.pinned + ws.front.sections.flatMap { it.sessions } + ws.front.recent)
                .any { it.sendState == SendState.SENDING || it.sendState == SendState.QUEUED }
        } == true
        if (_client.value != null && !isDemo && (recent || pending)) DeliveryService.hold(app, 25_000)
        _client.value?.onBackground()
        main.removeCallbacks(rest)
        main.postDelayed(rest, REST_AFTER_MS)
    }

    private fun endDeliveryHold() = DeliveryService.release(app)

    /**
     * Pull to refresh: redial the registry and rooms and re-probe health (the
     * same resync as returning to the foreground), then return once the
     * workspace has updated — at least [minimum] ms so the spinner doesn't
     * flicker, at most [maximum] if nothing changes.
     */
    suspend fun refresh(minimum: Long = 600, maximum: Long = 3_000) {
        val started = SystemClock.elapsedRealtime()
        val before = _workspace.value
        onForeground()
        withTimeoutOrNull(maximum) {
            // A reconnecting/offline blip from the redial isn't the resync landing.
            combine(_workspace, _connectivity) { ws, c -> ws to c }.first { (ws, c) ->
                ws != before && c?.state != ConnectivityState.RECONNECTING && c?.state != ConnectivityState.OFFLINE
            }
        }
        val wait = minimum - (SystemClock.elapsedRealtime() - started)
        if (wait > 0) delay(wait)
    }

    private val networkPath = NetworkPathTracker(
        setOnline = {
            Log.i("Zeron", "network: ${if (it) "online" else "no path"}")
            _client.value?.setNetworkOnline(it)
        },
        pathChanged = {
            Log.i("Zeron", "network: path changed")
            _client.value?.networkPathChanged()
        },
    )

    private fun watchNetwork() {
        val cm = app.getSystemService(ConnectivityManager::class.java) ?: return
        networkPath.seed(cm.activeNetwork?.let { n -> cm.getNetworkCapabilities(n)?.let { networkShape(n, it) } })
        cm.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            // onAvailable says nothing here that this doesn't: it always follows immediately.
            override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                val shape = networkShape(network, capabilities)
                main.post { networkPath.update(shape) }
            }

            override fun onBlockedStatusChanged(network: Network, blocked: Boolean) {
                main.post { networkPath.setBlocked(blocked) }
            }

            override fun onLost(network: Network) {
                main.post { networkPath.update(null) }
            }
        })
    }

    // ── writes ─────────────────────────────────────────────────────────────

    private inline fun attempt(what: String, body: () -> Unit) {
        try {
            body()
        } catch (e: Exception) {
            Log.w("Zeron", "$what failed", e)
        }
    }

    fun setPinned(id: String, pinned: Boolean) = attempt("pin") {
        val c = _client.value ?: return
        if (pinned) c.pinSession(id) else c.unpinSession(id)
    }

    /** Archive from anywhere, with an Undo snackbar. */
    fun archive(id: String) {
        attempt("archive") { _client.value?.archiveSession(id) }
        toast("Archived", "Undo") { unarchive(id) }
    }

    fun unarchive(id: String) = attempt("unarchive") { _client.value?.unarchiveSession(id) }
    fun rename(id: String, title: String) = attempt("rename") { _client.value?.renameSession(id, title) }
    fun markSeen(id: String) = attempt("seen") { _client.value?.markSeen(id) }
    fun setSectionCollapsed(id: String, collapsed: Boolean) = attempt("collapse") { _client.value?.setSectionCollapsed(id, collapsed) }
    fun move(id: String, toSection: String?) = attempt("assign") { _client.value?.assignSection(id, toSection) }
    fun movePin(id: String, after: String?, before: String?) = attempt("move pin") { _client.value?.movePin(id, after, before) }
    fun createSection(name: String): String? = try {
        _client.value?.createSection(name)
    } catch (e: Exception) {
        Log.w("Zeron", "section failed", e)
        null
    }
    fun renameSection(id: String, name: String) = attempt("rename section") { _client.value?.renameSection(id, name) }
    fun deleteSection(id: String) = attempt("delete section") { _client.value?.deleteSection(id) }

    fun row(id: String): SessionRow? = _client.value?.sessionRow(id)

    /** Delete for good (the desktop's "Delete session"). */
    fun delete(id: String) = attempt("delete") {
        _client.value?.deleteSession(id)
        drafts.save(id, "")
        refreshWorkspace()
    }

    /** A device's name ("MacBook Pro"), or a stand-in. */
    fun deviceName(deviceId: String): String =
        _workspace.value?.devices?.firstOrNull { it.id == deviceId }?.name ?: "its computer"

    // ── companions (side chats, subagents, terminals) ──────────────────────

    /** Cloud for this account (status, GitHub, agent logins, billing). */
    val cloud = CloudStore(scope, { _client.value }, { refreshWorkspace() })

    /** Pages opened in the browser that hand back through a `zeron://` link. */
    val browser = BrowserReturns()

    /** Cloud is offered here (the demo shows it with `--ez cloud true`). */
    val cloudOffered: Boolean get() = if (isDemo) launch.cloud else cloud.available

    /** Every chat's terminals (shells on their hosts). */
    val terminals = TerminalStore(app) { _client.value }

    /** A session's side chats, newest first (the chats its agent delegated to are its subagents instead). */
    fun sideChats(chatId: String): List<SessionRow> =
        sh.zeron.android.ui.sideChatsOf(_client.value?.childSessions(chatId).orEmpty())

    /** Stop a chat's turn (a delegated subagent's Stop) through its own session, let go after. */
    fun interruptChat(chatId: String) {
        val client = _client.value ?: return
        try {
            val handle = client.session(chatId) ?: client.openSession(chatId)
            try {
                handle.interrupt()
            } finally {
                handle.close()
            }
        } catch (e: Exception) {
            Log.w("Zeron", "interrupt failed", e)
            toast("Couldn't stop it")
        }
    }

    /** The subagents a session's agent spawned (its open transcript), then the chats it delegated to. */
    fun sessionSubagents(chatId: String): List<uniffi.zeron_core.SubagentRow> {
        val client = _client.value ?: return emptyList()
        if ("--sub--" in chatId) return emptyList()
        val handle = client.session(chatId) ?: runCatching { client.openSession(chatId) }.getOrNull()
        return handle?.subagents().orEmpty()
    }

    /**
     * Side chats started here that nothing has been sent in yet: closed
     * unused, they go (the desktop only writes one at its first send). Kept
     * across launches, so one left open when the app was killed goes too.
     */
    private var freshSideChats: Set<String> = settings.getStringSet("freshSideChats", emptySet())!!.toSet()
        set(value) {
            field = value
            settings.edit().putStringSet("freshSideChats", value).apply()
        }

    fun isFreshSideChat(id: String) = id in freshSideChats
    fun forgetFreshSideChat(id: String) { freshSideChats = freshSideChats - id }

    /** Chats with a session screen up (the sweep leaves those alone). */
    val openChats = HashSet<String>()

    /** Fresh side chats nobody has open: empty a minute on, they go; one that got a message is just a side chat now. */
    private fun sweepFreshSideChats() {
        if (freshSideChats.isEmpty()) return
        val now = System.currentTimeMillis()
        for (id in freshSideChats) {
            val row = row(id) ?: continue
            if (row.preview != null) {
                forgetFreshSideChat(id)
            } else if (id !in openChats && now - row.createdAtMs > 60_000) {
                forgetFreshSideChat(id)
                delete(id)
            }
        }
    }

    /** A fresh side chat under `parentId`; null when it couldn't be made. */
    fun createSideChat(parentId: String): String? = try {
        _client.value?.createSideChat(parentId)?.also {
            freshSideChats = freshSideChats + it
            refreshWorkspace()
        }
    } catch (e: Exception) {
        Log.w("Zeron", "side chat failed", e)
        null
    }

    /** Fork `sourceId` into a side chat (its host copies the conversation). */
    suspend fun forkSideChat(sourceId: String): String {
        val client = _client.value ?: throw uniffi.zeron_core.CoreException.Closed()
        return client.forkSideChat(sourceId).also { refreshWorkspace() }
    }

    /** Open composers by chat: text handed to a chat (terminal output) lands in its draft. */
    val composerSinks = HashMap<String, (String) -> Unit>()

    /** Text into a chat's composer, after what's there (or its saved draft when it isn't open). */
    fun appendToComposer(chatId: String, text: String) {
        composerSinks[chatId]?.let { return it(text) }
        val draft = drafts.load(chatId)
        drafts.save(chatId, if (draft.isEmpty()) text else draft + "\n" + text)
    }

    /** A Cloud chat created whose first message didn't go out yet (key → chat). */
    private var unsentCloudChat: Pair<String, String>? = null

    /**
     * A session on its own Cloud machine in `draft.projectId` (a Cloud
     * project, or any project whose repository Cloud reaches): the edge mints
     * the machine, then the first message is sent as usual — it waits in the
     * chat until the machine is up.
     */
    suspend fun createCloudSession(draft: NewSessionDraft, text: String, attachments: List<uniffi.zeron_core.OutgoingAttachment>): String {
        val client = _client.value ?: throw uniffi.zeron_core.CoreException.Closed()
        val spaceId = draft.projectId ?: throw uniffi.zeron_core.CoreException.InvalidArgument("Choose a project")
        val config = ChatConfig(draft.harness, draft.model, draft.effort, emptyMap(), SandboxLevel.WORKSPACE_WRITE)
        // A retry after a failed first send reuses that chat (and machine), while nothing it was made with changed.
        val key = "$spaceId|${draft.branch.orEmpty()}|${draft.harness}|${draft.model.orEmpty()}"
        val chatId = unsentCloudChat?.takeIf { it.first == key && client.sessionRow(it.second) != null }?.second
            ?: client.createCloudSession(spaceId, config, draft.branch, null).also { unsentCloudChat = key to it }
        client.openSession(chatId).send(SendRequest(text, attachments, null, BusyPolicy.QUEUE, null))
        unsentCloudChat = null
        noteDeliveryActivity()
        refreshWorkspace()
        return chatId
    }

    /** Create the chat and send its first message. */
    fun createSession(draft: NewSessionDraft, text: String, attachments: List<uniffi.zeron_core.OutgoingAttachment> = emptyList()): String? {
        val client = _client.value ?: return null
        val target = when {
            draft.projectId != null -> SessionTarget.Project(draft.projectId)
            draft.hostId != null -> SessionTarget.Projectless(draft.hostId)
            else -> return null
        }
        val config = ChatConfig(draft.harness, draft.model, draft.effort, emptyMap(), SandboxLevel.WORKSPACE_WRITE)
        return try {
            val chatId = client.createSession(NewSession(target, config, if (draft.worktree) null else draft.branch, null, null))
            val handle = client.openSession(chatId)
            val project = _workspace.value?.projects?.firstOrNull { it.id == draft.projectId }
            val worktree = if (draft.worktree && project != null) WorktreeSpec(project.path, draft.branch ?: "HEAD", project.id) else null
            handle.send(SendRequest(text, attachments, worktree, BusyPolicy.QUEUE, null))
            noteDeliveryActivity()
            refreshWorkspace()
            chatId
        } catch (e: Exception) {
            Log.w("Zeron", "create session failed", e)
            null
        }
    }
}

/** Past [DeliveryService]'s 25 s, so a message sent just before leaving goes first. */
private const val REST_AFTER_MS = 30_000L
private const val REST_RECHECK_MS = 60_000L

/** A snackbar raised from anywhere in the app. */
class Toast(val message: String, val action: String? = null, val run: (() -> Unit)? = null)

/** A Group by Project bucket: checkouts of one repository, or a device's home. */
data class ProjectGroup(val id: String, val name: String, val sessions: List<SessionRow>)

/**
 * Like the desktop's project grouping: checkouts of one repository share a
 * group (named for its representative), project-less sessions group per
 * device. Groups and rows keep the incoming recency order.
 */
fun projectGroups(rows: List<SessionRow>, projects: List<ProjectView>): List<ProjectGroup> {
    val byId = HashMap<String, ProjectView>()
    for (p in projects) byId.putIfAbsent(p.id, p)
    val groups = LinkedHashMap<String, Pair<String, MutableList<SessionRow>>>()
    for (row in rows) {
        val ref = row.project
        val (id, name) = if (ref != null) {
            val project = byId[ref.id]
            ("project:" + (project?.groupKey ?: ref.id)) to (project?.groupName ?: ref.name)
        } else {
            ("home:" + row.deviceId) to (row.deviceName?.let { "Home · $it" } ?: "Home")
        }
        groups.getOrPut(id) { name to mutableListOf() }.second.add(row)
    }
    return groups.map { (id, v) -> ProjectGroup(id, v.first, v.second) }
}

/** The new-session page's options (kept across launches). */
data class NewSessionDraft(
    val projectId: String? = null,
    val hostId: String? = null,
    val harness: String = "claude-code",
    val model: String? = null,
    val effort: String? = null,
    val branch: String? = null,
    val worktree: Boolean = false,
    /** Run on its own Cloud machine (a project whose repository Cloud reaches). */
    val cloud: Boolean = false,
)
