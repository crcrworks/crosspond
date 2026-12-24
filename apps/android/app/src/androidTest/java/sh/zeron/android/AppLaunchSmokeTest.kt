package sh.zeron.android

import android.content.Intent
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Launches the real app on an emulator and checks that the home (Bots/sessions) screen renders. */
@RunWith(AndroidJUnit4::class)
class AppLaunchSmokeTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    @Test
    fun app_launches_to_the_home_screen() {
        val intent = Intent(ApplicationProvider.getApplicationContext(), MainActivity::class.java).apply {
            // The offline demo needs no host or account, and wins over a paired host.
            putExtra("demo", true)
        }
        ActivityScenario.launch<MainActivity>(intent).use {
            compose.waitUntil(timeoutMillis = 30_000) {
                compose.onAllNodesWithText("Search sessions").fetchSemanticsNodes().isNotEmpty()
            }
            assertTrue(compose.onAllNodesWithText("Search sessions").fetchSemanticsNodes().isNotEmpty())
            compose.onNodeWithText("Demo workspace").assertExists()
        }
    }
}
