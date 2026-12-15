package sh.zeron.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Test

/** Host-change and stale-answer races in the composer's Queue/Steer state (issue #614). */
class ComposerSendModeTest {
    @Test
    fun a_host_change_falls_back_to_steer_and_ignores_the_old_hosts_answer() {
        val a = ComposerSendModeState().forHost("host-a")
        val resolvedA = a.applyResolved(Delivery.Queue, a.generation, "host-a")
        assertEquals(Delivery.Queue, resolvedA.resolvedDelivery)
        assertEquals(Delivery.Queue, resolvedA.delivery)

        val b = resolvedA.choose(Delivery.Queue).forHost("host-b")
        assertEquals("host-b", b.host)
        assertEquals(Delivery.Steer, b.resolvedDelivery)
        assertEquals(Delivery.Steer, b.delivery)
        assertFalse(b.deliveryChosen)

        // A late answer from host A must not reapply Queue on host B.
        assertSame(b, b.applyResolved(Delivery.Queue, a.generation, "host-a"))
        assertEquals(Delivery.Steer, b.delivery)

        val resolvedB = b.applyResolved(Delivery.Queue, b.generation, "host-b")
        assertEquals(Delivery.Queue, resolvedB.resolvedDelivery)
        assertEquals(Delivery.Queue, resolvedB.delivery)
    }

    @Test
    fun choosing_persists_and_a_stale_read_or_write_is_ignored() {
        val host = ComposerSendModeState().forHost("host-a")
        val read = host.generation
        val chosen = host.choose(Delivery.Queue)
        assertEquals(Delivery.Queue, chosen.delivery)

        // A read that was already in flight cannot overwrite the person's pick.
        assertSame(chosen, chosen.applyResolved(Delivery.Steer, read, "host-a"))

        // The host's resolved answer for this choice applies (a bot override wins).
        val saved = chosen.applyPersisted(Delivery.Steer, chosen.generation, "host-a")
        assertEquals(Delivery.Steer, saved.delivery)
        assertEquals(Delivery.Steer, saved.resolvedDelivery)

        // A later choice invalidates the earlier write's answer.
        val newer = saved.choose(Delivery.Queue)
        assertSame(newer, newer.applyPersisted(Delivery.Queue, chosen.generation, "host-a"))

        // A host change invalidates the write too.
        val moved = newer.forHost("host-b")
        assertSame(moved, moved.applyPersisted(Delivery.Queue, newer.generation, "host-a"))
    }

    @Test
    fun stop_and_send_is_one_shot() {
        val base = ComposerSendModeState().forHost("host-a")
        val state = base.applyResolved(Delivery.Queue, base.generation, "host-a")
            .choose(Delivery.Interrupt)
        assertEquals(Delivery.Interrupt, state.delivery)
        assertEquals(Delivery.Queue, state.afterInterrupt().delivery)
    }
}
