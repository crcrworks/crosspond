package sh.zeron.android.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class CountBadgeTest {
    @Test
    fun count_pills_clamp_past_99_like_the_desktop() {
        assertEquals("1", countBadgeText(1u))
        assertEquals("99", countBadgeText(99u))
        assertEquals("99+", countBadgeText(100u))
        assertEquals("99+", countBadgeText(250u))
    }

    @Test
    fun running_threads_sum_subagents_and_working_side_chats() {
        // The desktop sidebar's row total (`sidebar.luau`).
        assertEquals(0u, runningThreadCount(0u, 0u))
        assertEquals(2u, runningThreadCount(2u, 0u))
        assertEquals(5u, runningThreadCount(2u, 3u))
    }

    @Test
    fun count_pills_name_what_they_count() {
        assertEquals("1 unread message", unreadBadgeDescription(1u))
        assertEquals("3 unread messages", unreadBadgeDescription(3u))
        assertEquals("1 subagent running", subagentsBadgeDescription(1u))
        assertEquals("2 subagents running", subagentsBadgeDescription(2u))
    }
}
