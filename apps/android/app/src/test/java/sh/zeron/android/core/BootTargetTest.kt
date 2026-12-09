package sh.zeron.android.core

import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * What a launch opens (issue #436 phase 3): the three ways in, and the rule
 * that a direct client is opened **only** from the book — never from a
 * `Credentials.Direct` on its own (review finding 1).
 */
class BootTargetTest {
    private fun choose(
        dev: Pair<String, String>? = null,
        demo: Boolean = false,
        routeDemo: Boolean = false,
        hostId: String? = null,
        hasAccount: Boolean = false,
    ) = BootTarget.choose(dev, demo, routeDemo, hostId, hasAccount)

    @Test
    fun a_paired_host_outranks_a_signed_in_account() {
        assertEquals(BootTarget.Host("studio:47821"), choose(hostId = "studio:47821", hasAccount = true))
    }

    @Test
    fun an_account_is_opened_when_no_host_is_paired() {
        assertEquals(BootTarget.Account, choose(hasAccount = true))
    }

    @Test
    fun the_offline_demo_opens_when_there_is_nothing_else() {
        assertEquals(BootTarget.Demo, choose(demo = true))
        assertEquals(BootTarget.Demo, choose(routeDemo = true))
        // A route with an account or a host does not displace either.
        assertEquals(BootTarget.Account, choose(routeDemo = true, hasAccount = true))
        assertEquals(BootTarget.Host("box:1"), choose(routeDemo = true, hostId = "box:1"))
        // An explicit demo does (screenshots and the UI tests ask for it).
        assertEquals(BootTarget.Demo, choose(demo = true, hasAccount = true))
    }

    @Test
    fun a_dev_bearer_wins_everything() {
        assertEquals(
            BootTarget.Dev("u", "o"),
            choose(dev = "u" to "o", demo = true, hostId = "box:1", hasAccount = true),
        )
    }

    @Test
    fun nothing_stored_opens_the_welcome_page_never_a_bare_bearer() {
        // The review's failure: a pairing's bearer with no book row. There is
        // no parameter that could turn that into a client — a host id can
        // only come from the book.
        assertEquals(BootTarget.None, choose())
        assertEquals(BootTarget.None, choose(hasAccount = false))
    }
}
