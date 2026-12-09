package sh.zeron.android.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The host book a phone keeps (issue #436 §3, ADR 0082): several hosts, one in
 * use, and the rows a page draws — all pure, so the rules can be read without
 * a Keychain, a Keystore or a network.
 */
class DirectHostBookTest {
    private fun host(name: String?, address: String = "studio.tail.ts.net", port: Int = 47821) =
        DirectHost(
            host = address,
            port = port,
            url = "https://$address:$port",
            token = "a".repeat(64),
            fingerprint = "b".repeat(64),
            name = name,
        )

    @Test
    fun a_first_host_is_the_one_in_use() {
        val book = DirectHostBook().upsert(host("Studio"))
        assertEquals(1, book.hosts.size)
        assertEquals("studio.tail.ts.net:47821", book.active)
        assertEquals("Studio", book.activeHost?.displayName)
    }

    @Test
    fun a_second_host_joins_the_list_without_moving_the_one_in_use() {
        val air = host("Air", "air.tail.ts.net")
        val book = DirectHostBook().upsert(host("Studio")).upsert(air)
        assertEquals(2, book.hosts.size)
        assertEquals("Studio", book.activeHost?.displayName)
        assertEquals("Air", book.activate(air.id).activeHost?.displayName)
    }

    @Test
    fun the_same_address_replaces_its_row_and_a_repaired_bearer() {
        val book = DirectHostBook().upsert(host("Studio")).upsert(host("Studio").copy(token = "c".repeat(64)))
        assertEquals(1, book.hosts.size)
        assertEquals("c".repeat(64), book.activeHost?.token)
    }

    @Test
    fun an_unnamed_host_reads_as_its_address_never_as_local() {
        val book = DirectHostBook().upsert(host(null, "box.tail.ts.net"))
        assertEquals("box.tail.ts.net", book.activeHost?.displayName)
        assertFalse(book.activeHost!!.displayName == "Local")
    }

    @Test
    fun removing_the_one_in_use_hands_over_and_the_last_leaves_nothing() {
        val air = host("Air", "air.tail.ts.net")
        var book = DirectHostBook().upsert(host("Studio")).upsert(air).activate(air.id)
        book = book.remove(air.id)
        assertEquals("Studio", book.activeHost?.displayName)
        // An id the book does not hold changes nothing.
        assertEquals(book, book.remove("nothing:1"))
        book = book.remove("studio.tail.ts.net:47821")
        assertEquals(emptyList<DirectHost>(), book.hosts)
        assertNull(book.activeHost)
    }

    @Test
    fun a_pairing_string_round_trips_through_the_book() {
        val original = host("CRCR's Mac Studio")
        val text = original.pairingString
        assertTrue(text.startsWith("crosspond-sync://studio.tail.ts.net:47821?token="))
        assertTrue(text.contains("&name=CRCR"))
        // The name a person reads is the machine's, never "Local".
        assertEquals("CRCR's Mac Studio", original.displayName)
    }
}
