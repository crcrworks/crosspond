package sh.zeron.android.push

import android.content.Intent
import uniffi.zeron_core.PushPrefs

/** The edge's notification categories (`edge/src/push-notify.ts`, iOS Kind). */
enum class PushKind(
    val key: String,
    val label: String,
    val onboardingTitle: String,
    val onboardingDetail: String,
) {
    DONE("done", "Run finished", "Finished", "A session is done"),
    INPUT("input", "Waiting on your input", "Needs you", "An agent is waiting on an answer"),
    FAILED("failed", "Run failed", "Something went wrong", "A run failed");

    companion object {
        fun fromKey(key: String?): PushKind? = entries.firstOrNull { it.key == key }
    }
}

/** Pure parsing of a notification tap's extras (unit tested without Android). */
object NotificationRouting {
    const val EXTRA_CHAT_ID = "chatId"
    const val EXTRA_CATEGORY = "category"

    fun chatId(extras: Map<String, Any?>): String? =
        (extras[EXTRA_CHAT_ID] as? String)?.trim()?.takeIf { it.isNotEmpty() }

    fun category(extras: Map<String, Any?>): PushKind? =
        PushKind.fromKey(extras[EXTRA_CATEGORY] as? String)

    fun chatId(intent: Intent?): String? {
        val raw = intent?.getStringExtra(EXTRA_CHAT_ID) ?: return null
        return raw.trim().takeIf { it.isNotEmpty() }
    }

    fun category(intent: Intent?): PushKind? =
        PushKind.fromKey(intent?.getStringExtra(EXTRA_CATEGORY))
}

/** What the phone should tell the edge now. Pure so the registration rule is unit tested. */
sealed interface PushAction {
    data class Register(val token: String, val environment: String, val prefs: PushPrefs) : PushAction
    data object Unregister : PushAction
    data object Idle : PushAction
}

/**
 * The registration rule, mirroring iOS PushNotifications.sync: only a live
 * edge client (never demo or a paired direct host, ADR 0039) talks to
 * /push-target; turning notifications off removes the target; registering
 * needs a configured build, permission, and a token.
 */
object PushPlanner {
    const val ENVIRONMENT = "production"

    fun plan(
        canRegister: Boolean,
        configured: Boolean,
        enabled: Boolean,
        permissionGranted: Boolean,
        token: String?,
        prefs: PushPrefs,
    ): PushAction = when {
        !canRegister -> PushAction.Idle
        !enabled -> PushAction.Unregister
        !configured || !permissionGranted || token.isNullOrBlank() -> PushAction.Idle
        else -> PushAction.Register(token, ENVIRONMENT, prefs)
    }
}
