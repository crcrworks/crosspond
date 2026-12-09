package sh.zeron.android.core

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.zeron_core.Credentials
import uniffi.zeron_core.PairedHost

/**
 * A host this phone paired with (ADR 0038, ADR 0081): where it listens, the
 * bearer it minted, and the certificate pin its TLS is checked against. No
 * account sits behind it — no sign-in, no organization, no edge.
 */
data class DirectHost(
    val host: String,
    val port: Int,
    /** `https://host:port` — this host's `edgeUrl`, and the client's direct base. */
    val url: String,
    val token: String,
    /** Lowercase hex SHA-256 of the host's certificate. */
    val fingerprint: String,
    /** The host's machine name (issue #436 §4): the pairing string's `name=`. */
    val name: String? = null,
    /** `macOS` / `linux` / … when a discovery row said. */
    val platform: String? = null,
) {
    /** Its row key: `host:port`, the address and the same key the engine's book uses. */
    val id: String get() = "$host:$port"

    /** The machine name a person reads; never `"Local"` — that is a scope, not a computer. */
    val displayName: String get() = name?.takeIf { it.isNotBlank() } ?: host

    /** The whole `crosspond-sync://…` string this record keeps. A credential. */
    val pairingString: String
        get() {
            val encoded = name?.takeIf { it.isNotBlank() }
                ?.let { java.net.URLEncoder.encode(it, "UTF-8") }
                ?.takeIf { it.isNotEmpty() }
            return "crosspond-sync://$host:$port?token=$token&pin=$fingerprint" + (encoded?.let { "&name=$it" } ?: "")
        }

    fun toJson(): JSONObject = JSONObject()
        .put("host", host)
        .put("port", port)
        .put("url", url)
        .put("token", token)
        .put("fingerprint", fingerprint)
        .put("name", name)
        .put("platform", platform)

    companion object {
        fun from(paired: PairedHost): DirectHost = DirectHost(
            host = paired.host,
            port = paired.port.toInt(),
            url = paired.url,
            token = paired.token,
            fingerprint = paired.fingerprint,
            name = paired.name?.trim()?.takeIf { it.isNotEmpty() },
        )

        fun fromJson(json: JSONObject): DirectHost = DirectHost(
            host = json.getString("host"),
            port = json.getInt("port"),
            url = json.getString("url"),
            token = json.getString("token"),
            fingerprint = json.getString("fingerprint"),
            name = json.optString("name", "").takeIf { it.isNotEmpty() && !json.isNull("name") },
            platform = json.optString("platform", "").takeIf { it.isNotEmpty() && !json.isNull("platform") },
        )
    }
}

/**
 * The hosts this phone keeps, and which one is in use (issue #436 §3, ADR
 * 0081): several registrations, one authority at a time.
 */
data class DirectHostBook(
    val hosts: List<DirectHost> = emptyList(),
    /** The id (`host:port`) of the host this phone dials now. */
    val active: String? = null,
) {
    val activeHost: DirectHost?
        get() {
            val id = active ?: hosts.firstOrNull()?.id ?: return null
            return hosts.firstOrNull { it.id == id }
        }

    /** Add or replace `host`; with an empty book it becomes the one in use. */
    fun upsert(host: DirectHost): DirectHostBook {
        val existing = hosts.indexOfFirst { it.id == host.id }
        val merged = if (existing >= 0) {
            val old = hosts[existing]
            host.copy(
                name = host.name ?: old.name,
                platform = host.platform ?: old.platform,
            )
        } else {
            host
        }
        val list = if (existing >= 0) hosts.toMutableList().also { it[existing] = merged } else hosts + merged
        return copy(hosts = list, active = active ?: merged.id)
    }

    /** Work with `id` from now on. */
    fun activate(id: String): DirectHostBook =
        if (hosts.none { it.id == id }) this else copy(active = id)

    /** Forget one host; removing the active one hands over to the first left. */
    fun remove(id: String): DirectHostBook {
        val list = hosts.filterNot { it.id == id }
        return copy(hosts = list, active = if (active == id) list.firstOrNull()?.id else active)
    }

    fun toJson(): JSONObject = JSONObject()
        .put("hosts", JSONArray(hosts.map { it.toJson() }))
        .put("active", active)

    companion object {
        fun fromJson(json: JSONObject): DirectHostBook {
            val list = json.optJSONArray("hosts") ?: JSONArray()
            val hosts = (0 until list.length()).mapNotNull { i ->
                list.optJSONObject(i)?.let { runCatching { DirectHost.fromJson(it) }.getOrNull() }
            }
            return DirectHostBook(hosts, json.optString("active", "").takeIf { it.isNotEmpty() })
        }
    }
}

/**
 * The host book on disk, sealed with a Keystore key exactly as
 * [CredentialStore] seals the account's tokens: the file holds bearers, so a
 * copied preferences file can't be replayed. `direct-hosts` is a JSON object
 * (`hosts`, `active`); builds before it had no direct connection at all, so
 * there is no older shape to migrate here (the legacy single host was iOS's).
 */
class DirectHostStore(context: Context) {
    private val prefs = context.getSharedPreferences("direct", Context.MODE_PRIVATE)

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

    private fun open(sealed: String): JSONObject? = runCatching {
        val bytes = Base64.decode(sealed, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, 12))
        JSONObject(String(cipher.doFinal(bytes, 12, bytes.size - 12)))
    }.getOrNull()

    fun load(): DirectHostBook =
        prefs.getString("sealed", null)?.let(::open)?.let { runCatching { DirectHostBook.fromJson(it) }.getOrNull() }
            ?: DirectHostBook()

    fun save(book: DirectHostBook) {
        val cipher = Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.iv + cipher.doFinal(book.toJson().toString().toByteArray())
        prefs.edit().putString("sealed", Base64.encodeToString(sealed, Base64.NO_WRAP)).apply()
    }

    fun active(): DirectHost? = load().activeHost

    fun add(host: DirectHost, activate: Boolean = true): DirectHostBook {
        var book = load().upsert(host)
        if (activate) book = book.activate(host.id)
        save(book)
        return book
    }

    fun activate(id: String): DirectHostBook = load().activate(id).also(::save)

    fun remove(id: String): DirectHostBook = load().remove(id).also(::save)

    fun clear() {
        prefs.edit().clear().apply()
    }

    private companion object {
        const val KEY_ALIAS = "zeron-direct-hosts"
        const val TRANSFORMATION = "AES/GCM/NoPadding"
    }
}
