package sh.zeron.android.push

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.messaging.FirebaseMessaging
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import sh.zeron.android.MainActivity
import sh.zeron.android.R
import sh.zeron.android.core.AppModel
import uniffi.zeron_core.CoreClient
import uniffi.zeron_core.PushPrefs

/** What the notification UI reads (iOS PushNotifications choices + Android permission). */
data class PushState(
    val configured: Boolean = false,
    val enabled: Boolean = true,
    val permissionGranted: Boolean = false,
    val asked: Boolean = false,
    val done: Boolean = true,
    val input: Boolean = true,
    val failed: Boolean = true,
) {
    /** On when this phone wants them, the build can send them, and Android allows them. */
    val notificationsOn: Boolean get() = configured && enabled && permissionGranted

    fun isOn(kind: PushKind): Boolean = when (kind) {
        PushKind.DONE -> done
        PushKind.INPUT -> input
        PushKind.FAILED -> failed
    }
}

/**
 * Session notifications, Android's half of iOS PushNotifications.swift: asks
 * for permission, gets an FCM token, registers it with the edge's
 * `/push-target` (including the per-kind choices), stays quiet while the app
 * is open, and opens the chat a notification was tapped for.
 *
 * Without Firebase config the manager stays dormant: no token, no
 * registration, no permission prompt, and the UI says so.
 */
class PushNotifications(private val context: Context, private val model: AppModel) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val prefs = context.getSharedPreferences("notifications", 0)
    private val firebaseConfig: FirebaseConfig? = PushConfig.load(context)

    private val _state = MutableStateFlow(readState())
    val state: StateFlow<PushState> = _state.asStateFlow()

    private var token: String? = null
    private var fetchingToken = false
    private var pendingChat: String? = null
    /** Opens a chat once the shell is up (set by MainNav). */
    var openChat: ((String) -> Boolean)? = null
    /** Whether the app is in front: notifications stay quiet while open (iOS parity).
     * False until ProcessLifecycle reports ON_START, so a process cold-started
     * by FCM in the background still shows its data message. */
    @Volatile var foreground: Boolean = false

    private fun key(kind: PushKind) = "notifications.${kind.key}"

    private fun readState(): PushState {
        val configured = firebaseConfig != null
        return PushState(
            configured = configured,
            enabled = prefs.getBoolean("notifications.enabled", true),
            permissionGranted = hasPermission(),
            asked = prefs.getBoolean("notifications.asked", false),
            done = prefs.getBoolean(key(PushKind.DONE), true),
            input = prefs.getBoolean(key(PushKind.INPUT), true),
            failed = prefs.getBoolean(key(PushKind.FAILED), true),
        )
    }

    private fun publish() {
        _state.value = readState()
    }

    fun hasPermission(): Boolean =
        Build.VERSION.SDK_INT < 33 ||
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

    /** At launch: initialize Firebase (when configured) and the notification channel. */
    fun install() {
        ensureChannel()
        val cfg = firebaseConfig
        if (cfg != null) {
            runCatching {
                if (FirebaseApp.getApps(context).none { it.name == FirebaseApp.DEFAULT_APP_NAME }) {
                    val options = FirebaseOptions.Builder()
                        .setApplicationId(cfg.applicationId)
                        .setProjectId(cfg.projectId)
                        .setGcmSenderId(cfg.senderId)
                        .setApiKey(cfg.apiKey)
                        .build()
                    FirebaseApp.initializeApp(context, options)
                }
            }.onFailure { Log.w(TAG, "Firebase init failed", it) }
        }
        publish()
        sync()
    }

    /** Signed in / foregrounded / back from Android Settings: re-check permission and keep the edge fresh. */
    fun refresh() {
        publish()
        sync()
    }

    fun markAsked() {
        prefs.edit().putBoolean("notifications.asked", true).apply()
        publish()
    }

    fun onPermissionResult(granted: Boolean) {
        prefs.edit().putBoolean("notifications.asked", true).apply()
        if (granted) prefs.edit().putBoolean("notifications.enabled", true).apply()
        publish()
        sync()
    }

    fun setEnabled(on: Boolean) {
        prefs.edit().putBoolean("notifications.enabled", on).apply()
        publish()
        sync()
    }

    fun setKind(kind: PushKind, on: Boolean) {
        prefs.edit().putBoolean(key(kind), on).apply()
        publish()
        sync()
    }

    private fun prefsValue(): PushPrefs = PushPrefs(
        done = _state.value.done,
        input = _state.value.input,
        failed = _state.value.failed,
    )

    fun onToken(value: String) {
        if (value.isBlank()) return
        token = value
        sync()
    }

    private fun canRegister(): Boolean = model.client.value != null && !model.isDemo && !model.isDirect

    private fun sync() {
        scope.launch {
            val client = model.client.value
            val canRegister = canRegister()
            val st = _state.value
            val action = PushPlanner.plan(
                canRegister = canRegister,
                configured = st.configured,
                enabled = st.enabled,
                permissionGranted = st.permissionGranted,
                token = token,
                prefs = prefsValue(),
            )
            when (action) {
                PushAction.Idle -> {
                    // Enabled and allowed, but no token yet: ask FCM for this device's token.
                    if (canRegister && client != null && st.configured && st.enabled && st.permissionGranted && token.isNullOrBlank()) {
                        fetchToken()
                    }
                }
                PushAction.Unregister -> {
                    if (client != null) {
                        runCatching { client.unregisterPushTarget() }
                            .onFailure { Log.w(TAG, "push unregister failed", it) }
                    }
                }
                is PushAction.Register -> {
                    if (client != null) {
                        runCatching { client.registerPushTarget(action.token, action.environment, action.prefs) }
                            .onFailure { Log.w(TAG, "push registration failed", it) }
                    }
                }
            }
        }
    }

    private fun fetchToken() {
        if (firebaseConfig == null || fetchingToken) return
        fetchingToken = true
        runCatching {
            FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
                fetchingToken = false
                if (task.isSuccessful) task.result?.let(::onToken) else Log.w(TAG, "FCM token failed", task.exception)
            }
        }.onFailure {
            fetchingToken = false
            Log.w(TAG, "FCM unavailable", it)
        }
    }

    /** Signing out: this phone stops getting the account's notifications. */
    fun signingOut(client: CoreClient?) {
        token = null
        if (client != null && !model.isDemo && !model.isDirect) {
            scope.launch { runCatching { client.unregisterPushTarget() } }
        }
    }

    /** A new client started: register if this build is configured and allowed. */
    fun onClientChanged() {
        publish()
        sync()
    }

    // ── delivery and taps ─────────────────────────────────────────────────

    /** A data-only (or locally shown) FCM message; notification payloads are shown by the system in background. */
    fun onMessage(data: Map<String, String>) {
        if (foreground) return
        val chatId = NotificationRouting.chatId(data) ?: return
        val kind = NotificationRouting.category(data) ?: PushKind.DONE
        val title = data["title"]?.takeIf { it.isNotBlank() } ?: "New session"
        val body = data["body"]?.takeIf { it.isNotBlank() } ?: kind.label
        showNotification(chatId, title, body, kind.key)
    }

    fun onNotificationIntent(intent: Intent?) {
        val chatId = NotificationRouting.chatId(intent) ?: return
        intent?.removeExtra(NotificationRouting.EXTRA_CHAT_ID)
        open(chatId)
    }

    private fun open(chatId: String) {
        val cb = openChat
        if (cb != null && cb(chatId)) pendingChat = null else pendingChat = chatId
    }

    /** The shell is up: open a chat tapped before it was. */
    fun shellReady() {
        val chat = pendingChat ?: return
        if (openChat?.invoke(chat) == true) pendingChat = null
    }

    /** Post the session notification for [chatId] (also the debug rig's local demo). */
    fun showNotification(chatId: String, title: String, body: String, category: String) {
        if (!hasPermission()) return
        ensureChannel()
        val intent = Intent(context, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            putExtra(NotificationRouting.EXTRA_CHAT_ID, chatId)
            putExtra(NotificationRouting.EXTRA_CATEGORY, category)
        }
        val pending = PendingIntent.getActivity(
            context,
            chatId.hashCode(),
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notification = NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.zi_bell)
            .setContentTitle(title.ifBlank { "Zeron" })
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setContentIntent(pending)
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .build()
        runCatching { NotificationManagerCompat.from(context).notify(chatId, NOTIFICATION_ID, notification) }
            .onFailure { Log.w(TAG, "notification failed", it) }
    }

    /** Debug rig: show a session notification without FCM (screenshots / tap tests). */
    fun demoNotify(chatId: String, category: String? = null) {
        val kind = PushKind.fromKey(category) ?: PushKind.DONE
        val title = runCatching { model.row(chatId)?.title }.getOrNull()?.takeIf { it.isNotBlank() } ?: "New session"
        showNotification(chatId, title, kind.label, kind.key)
    }

    private fun ensureChannel() {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (manager.getNotificationChannel(CHANNEL) != null) return
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Session updates", NotificationManager.IMPORTANCE_DEFAULT).apply {
                description = "When a session finishes, needs you or fails"
                enableVibration(true)
            },
        )
    }

    companion object {
        const val TAG = "ZeronPush"
        const val CHANNEL = "session_notifications"
        private const val NOTIFICATION_ID = 7201
    }
}
