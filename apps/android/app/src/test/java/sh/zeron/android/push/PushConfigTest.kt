package sh.zeron.android.push

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PushConfigTest {
    private val config = """
        {
          "project_info": {
            "project_number": "123456789",
            "project_id": "zeron-prod"
          },
          "client": [
            {
              "client_info": {
                "mobilesdk_app_id": "1:123456789:android:other",
                "android_client_info": { "package_name": "sh.zeron.other" }
              },
              "api_key": [{ "current_key": "other-key" }]
            },
            {
              "client_info": {
                "mobilesdk_app_id": "1:123456789:android:zeron",
                "android_client_info": { "package_name": "sh.zeron.android" }
              },
              "api_key": [{ "current_key": "zeron-key" }]
            }
          ]
        }
    """.trimIndent()

    @Test
    fun picks_the_client_for_the_app_package() {
        assertEquals(
            FirebaseConfig(
                applicationId = "1:123456789:android:zeron",
                projectId = "zeron-prod",
                senderId = "123456789",
                apiKey = "zeron-key",
            ),
            PushConfig.parse(config, "sh.zeron.android"),
        )
    }

    @Test
    fun falls_back_to_the_first_client_when_packages_differ() {
        assertEquals("1:123456789:android:other", PushConfig.parse(config, "sh.zeron.debug")?.applicationId)
    }

    @Test
    fun missing_or_broken_config_stays_dormant() {
        assertNull(PushConfig.parse("not json", "sh.zeron.android"))
        assertNull(PushConfig.parse("""{"project_info": {}}""", "sh.zeron.android"))
        assertNull(PushConfig.parse("""{"project_info":{"project_number":"1","project_id":"p"}}""", "sh.zeron.android"))
    }
}
