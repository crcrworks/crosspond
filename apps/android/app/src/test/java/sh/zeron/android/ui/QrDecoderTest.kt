package sh.zeron.android.ui

import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The camera-frame half of QR pairing (issue #978): decode and rotation. */
class QrDecoderTest {
    private val pairing = "crosspond-sync://mac-studio.example:47821?token=test-token&pin=${"ab".repeat(32)}"

    private fun luminance(text: String, size: Int = 360): ByteArray {
        val matrix = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, size, size)
        return ByteArray(size * size) { i ->
            val x = i % size
            val y = i / size
            if (matrix[x, y]) 0.toByte() else 255.toByte()
        }
    }

    @Test
    fun reads_a_pairing_qr_at_every_camera_rotation() {
        val bytes = luminance(pairing)
        for (rotation in listOf(0, 90, 180, 270)) {
            assertEquals("rotation $rotation", pairing, QrDecoder.decodeLuminance(bytes, 360, 360, rotation))
        }
    }

    @Test
    fun an_empty_frame_has_no_code() {
        assertNull(QrDecoder.decodeLuminance(ByteArray(360 * 360) { 255.toByte() }, 360, 360))
        assertNull(QrDecoder.decodeLuminance(ByteArray(0), 0, 0))
    }

    @Test
    fun rotation_moves_pixels_clockwise() {
        val bytes = byteArrayOf(1, 2, 3, 4) // 2x2: [1 2; 3 4]
        val (rotated, dims) = QrDecoder.rotateForDisplay(bytes, 2, 2, 90)
        assertEquals(2 to 2, dims)
        assertEquals(listOf<Byte>(3, 1, 4, 2), rotated.toList())
    }
}
