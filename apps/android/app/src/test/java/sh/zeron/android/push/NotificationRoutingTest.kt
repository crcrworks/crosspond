package sh.zeron.android.push

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class NotificationRoutingTest {
    @Test
    fun a_notification_tap_carries_the_chat_to_open() {
        assertEquals("chat-veil", NotificationRouting.chatId(mapOf("chatId" to "chat-veil")))
        assertEquals("chat-veil", NotificationRouting.chatId(mapOf("chatId" to "  chat-veil  ")))
        assertNull(NotificationRouting.chatId(emptyMap()))
        assertNull(NotificationRouting.chatId(mapOf("chatId" to "  ")))
        assertNull(NotificationRouting.chatId(mapOf("chatId" to 42)))
    }

    @Test
    fun the_category_maps_to_the_same_kinds_as_ios_and_edge() {
        assertEquals(PushKind.DONE, NotificationRouting.category(mapOf("category" to "done")))
        assertEquals(PushKind.INPUT, NotificationRouting.category(mapOf("category" to "input")))
        assertEquals(PushKind.FAILED, NotificationRouting.category(mapOf("category" to "failed")))
        assertNull(NotificationRouting.category(mapOf("category" to "unknown")))
        assertNull(NotificationRouting.category(emptyMap()))
    }

    @Test
    fun edge_labels_match_the_desktop_words() {
        assertEquals("Run finished", PushKind.DONE.label)
        assertEquals("Waiting on your input", PushKind.INPUT.label)
        assertEquals("Run failed", PushKind.FAILED.label)
    }
}
