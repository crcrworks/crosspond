package sh.zeron.android.core

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONObject
import uniffi.zeron_core.AuthTokens
import uniffi.zeron_core.Credentials

/**
 * Credentials and the signed-in account's display identity, in app-private
 * storage (the client itself only knows ids). Tokens are sealed with an
 * Android Keystore key (the iOS Keychain's counterpart): the key never
 * leaves the keystore, so a copied preferences file can't be replayed.
 *
 * **An account and a pairing keep their own slots** (`sealed` / `direct`).
 * One slot for both meant pairing with a host threw away a signed-in
 * account's tokens — and the next launch then opened a `Direct` client with
 * no host behind it. They are two ways in (ADR 0038), and one must not
 * overwrite the other; which one a launch takes is the host book's call
 * (`AppModel.boot`), not the store's.
 */
class CredentialStore(context: Context) {
    private val prefs = context.getSharedPreferences("credentials", Context.MODE_PRIVATE)

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build(),
        )
        return generator.generateKey()
    }

    private fun seal(plain: String): String {
        val cipher = Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.iv + cipher.doFinal(plain.toByteArray())
        return Base64.encodeToString(sealed, Base64.NO_WRAP)
    }

    private fun open(sealed: String): String? = runCatching {
        val bytes = Base64.decode(sealed, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, 12))
        String(cipher.doFinal(bytes, 12, bytes.size - 12))
    }.getOrNull()

    private fun storedJson(slot: String): String? {
        prefs.getString(slot, null)?.let { return open(it) }
        // Builds before the keystore stored plain JSON: seal it on first read.
        // (`credentials` was the account's, so it can only seed that slot.)
        if (slot != SLOT_ACCOUNT) return null
        val legacy = prefs.getString("credentials", null) ?: return null
        prefs.edit().putString(SLOT_ACCOUNT, seal(legacy)).remove("credentials").apply()
        return legacy
    }

    /** The signed-in account (never a pairing: that is [direct]'s slot). */
    fun stored(): Credentials? =
        storedJson(SLOT_ACCOUNT)?.let { parse(it) }?.takeIf { it !is Credentials.Direct }

    private fun parse(text: String): Credentials? {
        val json = runCatching { JSONObject(text) }.getOrNull() ?: return null
        return when (json.optString("kind")) {
            "workos" -> Credentials.WorkOs(
                json.getString("userId"),
                json.getString("orgId"),
                AuthTokens(json.getString("access"), json.getString("refresh")),
            )
            "dev" -> Credentials.Dev(json.getString("userId"), json.getString("orgId"))
            // A paired host (ADR 0038): its bearer, static for the pairing's
            // life. The host itself — address, pin, name — is the host
            // book's (`DirectHostStore`), which is what a launch reads.
            "direct" -> Credentials.Direct(json.getString("token"))
            else -> null
        }
    }

    fun store(credentials: Credentials) {
        // A pairing and an account are different slots: pairing must not
        // overwrite the account someone signed in with.
        if (credentials is Credentials.Direct) {
            prefs.edit().putString(SLOT_DIRECT, seal(JSONObject().put("kind", "direct").put("token", credentials.token).toString())).apply()
            return
        }
        val json = when (credentials) {
            is Credentials.WorkOs -> JSONObject()
                .put("kind", "workos")
                .put("userId", credentials.userId)
                .put("orgId", credentials.orgId)
                .put("access", credentials.tokens.accessToken)
                .put("refresh", credentials.tokens.refreshToken)
            is Credentials.Dev -> JSONObject().put("kind", "dev").put("userId", credentials.userId).put("orgId", credentials.orgId)
            is Credentials.Direct, is Credentials.Demo -> return
        }
        prefs.edit().putString(SLOT_ACCOUNT, seal(json.toString())).remove("credentials").apply()
    }

    /** Forget the pairing's bearer (the last host is gone). The account stays. */
    fun clearDirect() {
        prefs.edit().remove(SLOT_DIRECT).apply()
    }

    fun updateTokens(tokens: AuthTokens) {
        val current = stored() as? Credentials.WorkOs ?: return
        store(Credentials.WorkOs(current.userId, current.orgId, tokens))
    }

    /**
     * Forget both ways in and the account's display identity (a sign-out of
     * the app, or `--es signedOut`). The profile keys are cleared too: nothing
     * renders them without a client, but leaving a signed-out name and email
     * on disk is not what "clear" says.
     */
    fun clear() {
        prefs.edit()
            .remove(SLOT_ACCOUNT)
            .remove(SLOT_DIRECT)
            .remove("credentials")
            .remove("name")
            .remove("email")
            .remove("orgName")
            .apply()
    }

    data class Profile(val name: String? = null, val email: String? = null, val orgName: String? = null)

    var profile: Profile
        get() = Profile(prefs.getString("name", null), prefs.getString("email", null), prefs.getString("orgName", null))
        set(value) {
            prefs.edit().putString("name", value.name).putString("email", value.email).putString("orgName", value.orgName).apply()
        }

    private companion object {
        const val KEY_ALIAS = "zeron-credentials"
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        /** The signed-in account's sealed JSON (what `sealed` held before). */
        const val SLOT_ACCOUNT = "sealed"
        /** The paired host's bearer, sealed the same way, in its own slot. */
        const val SLOT_DIRECT = "direct"
    }
}
