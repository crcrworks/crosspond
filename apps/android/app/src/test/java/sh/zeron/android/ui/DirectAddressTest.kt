package sh.zeron.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * The address a person types on the Find-a-host sheet (issue #436 phase 3).
 * Strict on purpose: a misread address fails as "nothing answered", which
 * looks like a network fault rather than a typo.
 */
class DirectAddressTest {
    @Test
    fun a_plain_host_takes_the_default_port() {
        assertEquals("192.168.1.20" to 47821, parseAddress("192.168.1.20"))
        assertEquals("studio.tail.ts.net" to 47821, parseAddress("  studio.tail.ts.net  "))
    }

    @Test
    fun a_named_port_is_used_and_a_scheme_or_slash_is_ignored() {
        assertEquals("studio.tail.ts.net" to 47821, parseAddress("studio.tail.ts.net:47821"))
        assertEquals("studio.tail.ts.net" to 5000, parseAddress("https://studio.tail.ts.net:5000/"))
        assertEquals("box.local" to 1, parseAddress("box.local:1"))
    }

    @Test
    fun ipv6_is_written_the_way_a_url_writes_it() {
        assertEquals("::1" to 47821, parseAddress("[::1]"))
        assertEquals("::1" to 47821, parseAddress("[::1]:47821"))
        assertEquals("fd7a::1" to 5000, parseAddress("[fd7a::1]:5000"))
        // A bare IPv6 is refused, not read as host "" + port "1".
        assertNull(parseAddress("::1"))
        assertNull(parseAddress("fd7a:115c:a1e0::1"))
        // A bracket with something after it that is not a port.
        assertNull(parseAddress("[::1]junk"))
    }

    @Test
    fun a_port_that_is_not_a_port_is_a_typo_not_the_default() {
        assertNull(parseAddress("host:notaport"))
        assertNull(parseAddress("host:"))
        assertNull(parseAddress("host:0"))
        assertNull(parseAddress("host:70000"))
        assertNull(parseAddress(""))
        assertNull(parseAddress("   "))
        assertNull(parseAddress("[::1"))
    }
}
