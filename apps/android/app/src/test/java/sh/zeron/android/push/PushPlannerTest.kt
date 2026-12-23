package sh.zeron.android.push

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.zeron_core.PushPrefs

class PushPlannerTest {
    private val prefs = PushPrefs(done = true, input = false, failed = true)

    private fun plan(
        canRegister: Boolean = true,
        configured: Boolean = true,
        enabled: Boolean = true,
        permissionGranted: Boolean = true,
        token: String? = "fcm-token-123456789012345678901234567890",
        prefs: PushPrefs = this.prefs,
    ) = PushPlanner.plan(canRegister, configured, enabled, permissionGranted, token, prefs)

    @Test
    fun registers_the_fcm_token_with_the_phone_choices() {
        assertEquals(
            PushAction.Register(
                token = "fcm-token-123456789012345678901234567890",
                environment = "production",
                prefs = prefs,
            ),
            plan(),
        )
    }

    @Test
    fun turning_notifications_off_unregisters() {
        assertEquals(PushAction.Unregister, plan(enabled = false))
        assertEquals(PushAction.Unregister, plan(enabled = false, token = null))
    }

    @Test
    fun a_dormant_build_or_denied_permission_registers_nothing() {
        assertEquals(PushAction.Idle, plan(configured = false))
        assertEquals(PushAction.Idle, plan(permissionGranted = false))
        assertEquals(PushAction.Idle, plan(token = null))
        assertEquals(PushAction.Idle, plan(token = "  "))
    }

    @Test
    fun demo_and_paired_hosts_never_talk_to_push_target() {
        assertEquals(PushAction.Idle, plan(canRegister = false))
        assertEquals(PushAction.Idle, plan(canRegister = false, enabled = false))
    }

    @Test
    fun notifications_need_the_build_permission_and_master_switch() {
        assertTrue(PushState(configured = true, enabled = true, permissionGranted = true).notificationsOn)
        assertFalse(PushState(configured = false, enabled = true, permissionGranted = true).notificationsOn)
        assertFalse(PushState(configured = true, enabled = false, permissionGranted = true).notificationsOn)
        assertFalse(PushState(configured = true, enabled = true, permissionGranted = false).notificationsOn)
    }
}
