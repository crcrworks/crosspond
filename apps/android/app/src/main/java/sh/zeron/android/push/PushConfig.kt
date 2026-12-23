package sh.zeron.android.push

import android.content.Context
import org.json.JSONObject

/** The Firebase Android app options parsed from google-services.json. */
data class FirebaseConfig(
    val applicationId: String,
    val projectId: String,
    val senderId: String,
    val apiKey: String,
)

/**
 * Firebase configuration is an optional asset (`firebase/google-services.json`,
 * copied in by Gradle when `apps/android/app/google-services.json` exists).
 * Absent ⇒ push notifications stay dormant and the app builds normally.
 */
object PushConfig {
    const val ASSET = "firebase/google-services.json"

    fun load(context: Context): FirebaseConfig? =
        runCatching { context.assets.open(ASSET).bufferedReader().use { it.readText() } }
            .getOrNull()
            ?.let { parse(it, context.packageName) }

    /** Pure parse of google-services.json, choosing the client for [packageName]. */
    fun parse(json: String, packageName: String): FirebaseConfig? = runCatching {
        val root = JSONObject(json)
        val projectInfo = root.optJSONObject("project_info") ?: return null
        val projectId = projectInfo.optString("project_id").takeIf { it.isNotBlank() } ?: return null
        val senderId = projectInfo.optString("project_number").takeIf { it.isNotBlank() } ?: return null
        val clients = root.optJSONArray("client") ?: return null
        var chosen: JSONObject? = null
        for (i in 0 until clients.length()) {
            val client = clients.optJSONObject(i) ?: continue
            if (chosen == null) chosen = client
            val info = client.optJSONObject("client_info") ?: continue
            val android = info.optJSONObject("android_client_info") ?: continue
            if (android.optString("package_name") == packageName) {
                chosen = client
                break
            }
        }
        val client = chosen ?: return null
        val info = client.optJSONObject("client_info") ?: return null
        val appId = info.optString("mobilesdk_app_id").takeIf { it.isNotBlank() } ?: return null
        val keys = client.optJSONArray("api_key") ?: return null
        var apiKey: String? = null
        for (i in 0 until keys.length()) {
            val key = keys.optJSONObject(i)?.optString("current_key")?.takeIf { it.isNotBlank() }
            if (key != null) {
                apiKey = key
                break
            }
        }
        FirebaseConfig(appId, projectId, senderId, apiKey ?: return null)
    }.getOrNull()
}
