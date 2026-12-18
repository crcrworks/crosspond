package sh.zeron.android.design

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

/** The seeded wash matches the desktop and iOS `BotWash` arithmetic. */
class BotWashTest {
    @Test
    fun seedIsStableAndPinnedToTheDesktop() {
        val seed = BotWash.seed("bot_abc")
        // sky 300 / blue 500 / cyan 600: the base hue, its next and previous.
        assertEquals(0x8BD0F4, seed.light)
        assertEquals(0x4B8FF3, seed.mid)
        assertEquals(0x058A98, seed.deep)
        assertEquals(0.7201066554989666, seed.phase[0], 1e-12)
        assertEquals(0.7668123901821673, seed.phase[1], 1e-12)
    }

    @Test
    fun seedKeepsItsFace() {
        assertEquals(BotWash.seed("bot_abc"), BotWash.seed("bot_abc"))
        assertNotEquals(BotWash.seed("bot_abc"), BotWash.seed("bot_abd"))
    }
}
