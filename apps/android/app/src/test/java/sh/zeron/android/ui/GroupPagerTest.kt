package sh.zeron.android.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class GroupPagerTest {
    @Test
    fun a_group_that_fits_has_no_pager() {
        assertEquals(GroupPager.NONE, groupPager(0, expanded = false))
        assertEquals(GroupPager.NONE, groupPager(5, expanded = false))
        assertEquals(GroupPager.NONE, groupPager(5, expanded = true))
    }

    // Desktop's pager (issue #835): folded it offers the rest, opened whole
    // it offers to fold back to the first five — never a dead end.
    @Test
    fun a_group_past_five_folds_then_closes() {
        assertEquals(5, GROUP_SHOWN_WHEN_COLLAPSED)
        assertEquals(GroupPager.MORE, groupPager(8, expanded = false))
        assertEquals(GroupPager.LESS, groupPager(8, expanded = true))
        assertEquals(GroupPager.MORE, groupPager(6, expanded = false))
    }
}
