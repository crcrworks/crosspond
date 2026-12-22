package sh.zeron.android.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The QR payload a pairing code carries (issue #978, iOS
 * `PairingScannerController.pairingCode`): the same parser the paste sheet
 * runs, so a scan and a paste cannot disagree.
 */
class PairingCodeTest {
    private val pin = "ab".repeat(32)
    private val pairing = "crosspond-sync://mac-studio.example:47821?token=test-token&pin=$pin"

    @Test
    fun a_code_carries_the_trimmed_pairing_string() {
        assertEquals(pairing, PairingCode.fromQr("  $pairing\n"))
        assertEquals(pairing, PairingCode.fromQr(pairing))
    }

    @Test
    fun only_a_complete_crosspond_pairing_string_is_accepted() {
        assertNull(PairingCode.fromQr("https://example.com/$pairing"))
        assertNull(PairingCode.fromQr("crosspond-sync://mac-studio.example:47821?token=test-token"))
        assertNull(PairingCode.fromQr("crosspond-sync://mac-studio.example:47821?token=test-token&pin=abcd"))
        assertNull(PairingCode.fromQr("crosspond-sync://mac-studio.example:47821?token=test-token&pin=${"zz".repeat(32)}"))
        assertNull(PairingCode.fromQr("crosspond-sync://:47821?token=test-token&pin=$pin"))
        assertNull(PairingCode.fromQr("crosspond-sync://mac-studio.example?token=test-token&pin=$pin"))
        assertNull(PairingCode.fromQr("crosspond-sync://mac-studio.example:notaport?token=test-token&pin=$pin"))
        assertNull(PairingCode.fromQr("CROSSPOND-SYNC://mac-studio.example:47821?token=test-token&pin=$pin"))
        assertNull(PairingCode.fromQr(""))
        assertNull(PairingCode.fromQr("not a code"))
    }

    @Test
    fun a_name_and_extra_parameters_are_read_like_the_engine() {
        val named = "$pairing&name=CRCR%27s%20Mac%20Studio&extra=ignored"
        assertTrue(PairingCode.isPairingString(named))
        assertEquals(named, PairingCode.fromQr(named))
        // Uppercase hex is folded to lowercase, as the engine does.
        val upperPin = "AB".repeat(32)
        val upper = "crosspond-sync://box.local:47821?token=t&pin=$upperPin"
        assertTrue(PairingCode.isPairingString(upper))
        // Empty token is still a token field (the probe rejects it as a bearer).
        assertTrue(PairingCode.isPairingString("crosspond-sync://box.local:47821?token=&pin=$pin"))
        // Missing pin is refused.
        assertFalse(PairingCode.isPairingString("crosspond-sync://box.local:47821?token=t"))
    }
}
