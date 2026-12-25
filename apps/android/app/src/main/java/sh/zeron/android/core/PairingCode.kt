package sh.zeron.android.core

/**
 * The string a scanned QR code stands for (issue #978, iOS
 * `PairingScannerController.pairingCode`): the code carries exactly the
 * pairing string, so a scan is the paste path with the camera for a pasteboard.
 *
 * The check mirrors the engine's `Pairing::parse` (`crates/sync/src/direct/pairing.rs`):
 * the same `crosspond-sync://host:port?token=…&pin=…` shape, the same required
 * token and 64-hex-digit pin. The pairing itself still runs through
 * `parsePairing` and `probePairedHost` in [AppModel.pairWithString], so a
 * scanned code and a pasted string cannot disagree about what they pair with.
 */
object PairingCode {
    private const val SCHEME = "crosspond-sync://"

    /** The trimmed pairing string a scanned code stands for, or null when it is not one. */
    fun fromQr(raw: String): String? {
        val text = raw.trim()
        if (!text.startsWith(SCHEME)) return null
        return if (isPairingString(text)) text else null
    }

    /** Whether `text` is a complete pairing string, with the engine's rules. */
    fun isPairingString(text: String): Boolean {
        val trimmed = text.trim()
        if (!trimmed.startsWith(SCHEME)) return false
        val rest = trimmed.removePrefix(SCHEME)
        val queryAt = rest.indexOf('?')
        if (queryAt < 0) return false
        val authority = rest.substring(0, queryAt)
        val query = rest.substring(queryAt + 1)

        val colon = authority.lastIndexOf(':')
        if (colon < 0) return false
        val host = authority.substring(0, colon)
        val portText = authority.substring(colon + 1)
        if (host.isEmpty()) return false
        if (portText.isEmpty() || !portText.all { it in '0'..'9' }) return false
        val port = portText.toIntOrNull() ?: return false
        if (port !in 0..65535) return false

        var token: String? = null
        var fingerprint: String? = null
        for (pair in query.split('&')) {
            val eq = pair.indexOf('=')
            if (eq < 0) continue
            val key = pair.substring(0, eq)
            val value = pair.substring(eq + 1)
            when (key) {
                "token" -> token = value
                "pin" -> fingerprint = value.lowercase()
                // `name=` is informational; the parser accepts any (including empty) value.
            }
        }
        if (token == null) return false
        val pin = fingerprint ?: return false
        if (pin.length != 64) return false
        return pin.all { it in '0'..'9' || it in 'a'..'f' }
    }
}
