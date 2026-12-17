package sh.zeron.android.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Bot chats hide the model and reasoning effort chips from the composer (issue #725). */
class ComposerModelChipsTest {
    @Test
    fun bot_chats_hide_model_and_effort_chips() {
        assertFalse(showsModelAndEffortChips(isBotUserChat = true))
    }

    @Test
    fun ordinary_chats_keep_model_and_effort_chips() {
        assertTrue(showsModelAndEffortChips(isBotUserChat = false))
    }
}
