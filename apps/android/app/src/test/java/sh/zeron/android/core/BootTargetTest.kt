package sh.zeron.android.core

import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * What a launch opens (issue #436 phase 3, ADR 0083): the ways in, and the
 * rule that a direct client is opened **only** from the book — never from a
 * `Credentials.Direct` on its own (review finding 1). There is no account
 * any more, so none is a target.
 */
class BootTargetTest {
    private fun choose(
        dev: Pair<String, String>? = null,
        demo: Boolean = false,
        routeDemo: Boolean = false,
        hostId: String? = null,
    ) = BootTarget.choose(dev, demo, routeDemo, hostId)

    @Test
    fun a_paired_host_is_opened_over_anything_else() {
        assertEquals(BootTarget.Host("studio:47821"), choose(hostId = "studio:47821"))
    }

    @Test
    fun the_offline_demo_opens_when_there_is_nothing_else() {
        assertEquals(BootTarget.Demo, choose(demo = true))
        assertEquals(BootTarget.Demo, choose(routeDemo = true))
        // A route with a host does not displace it.
        assertEquals(BootTarget.Host("box:1"), choose(routeDemo = true, hostId = "box:1"))
        // An explicit demo does (screenshots and the UI tests ask for it).
        assertEquals(BootTarget.Demo, choose(demo = true, hostId = "box:1"))
    }

    @Test
    fun a_dev_bearer_wins_everything() {
        assertEquals(
            BootTarget.Dev("u", "o"),
            choose(dev = "u" to "o", demo = true, hostId = "box:1"),
        )
    }

    @Test
    fun nothing_stored_opens_the_welcome_page_never_a_bare_bearer() {
        // The review's failure: a pairing's bearer with no book row. There is
        // no parameter that could turn that into a client — a host id can
        // only come from the book.
        assertEquals(BootTarget.None, choose())
    }
}
