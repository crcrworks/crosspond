package sh.zeron.android.push

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import sh.zeron.android.ZeronApplication

/**
 * FCM entry point: token refreshes keep the edge's /push-target current, and
 * data messages (or foreground notification messages) are handed to
 * [PushNotifications], which stays quiet while the app is open and shows a
 * tap-to-open notification in the background.
 */
class ZeronFirebaseMessagingService : FirebaseMessagingService() {
    private val push get() = (application as ZeronApplication).model.push

    override fun onNewToken(token: String) {
        push.onToken(token)
    }

    override fun onMessageReceived(message: RemoteMessage) {
        // A notification payload is displayed by the system when backgrounded;
        // onMessageReceived in the foreground only needs to stay quiet.
        if (message.notification != null) return
        push.onMessage(message.data)
    }
}
