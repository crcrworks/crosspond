package sh.zeron.android.ui

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader

/**
 * Reads a QR code out of the camera's luminance plane. Pure Kotlin + ZXing so
 * the rotation and decode path can be tested without a camera or Android
 * framework (issue #978).
 */
internal object QrDecoder {
    private val hints = mapOf(
        DecodeHintType.TRY_HARDER to true,
        DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
    )

    /** The QR payload in `luminance` (row-major, `width` × `height`), or null. */
    fun decodeLuminance(luminance: ByteArray, width: Int, height: Int, rotationDegrees: Int = 0): String? {
        if (width <= 0 || height <= 0 || luminance.size < width * height) return null
        return try {
            val (data, dims) = rotateForDisplay(luminance, width, height, rotationDegrees)
            val (rotatedWidth, rotatedHeight) = dims
            val source = PlanarYUVLuminanceSource(data, rotatedWidth, rotatedHeight, 0, 0, rotatedWidth, rotatedHeight, false)
            QRCodeReader().decode(BinaryBitmap(HybridBinarizer(source)), hints).text
        } catch (_: Exception) {
            null
        }
    }

    /** Rotate camera bytes clockwise to match `ImageInfo.rotationDegrees`. */
    fun rotateForDisplay(bytes: ByteArray, width: Int, height: Int, degrees: Int): Pair<ByteArray, Pair<Int, Int>> {
        return when (((degrees % 360) + 360) % 360) {
            90 -> {
                val out = ByteArray(width * height)
                for (y in 0 until height) {
                    for (x in 0 until width) {
                        out[x * height + (height - 1 - y)] = bytes[y * width + x]
                    }
                }
                out to (height to width)
            }
            180 -> {
                val out = ByteArray(width * height)
                for (y in 0 until height) {
                    for (x in 0 until width) {
                        out[(height - 1 - y) * width + (width - 1 - x)] = bytes[y * width + x]
                    }
                }
                out to (width to height)
            }
            270 -> {
                val out = ByteArray(width * height)
                for (y in 0 until height) {
                    for (x in 0 until width) {
                        out[(width - 1 - x) * height + y] = bytes[y * width + x]
                    }
                }
                out to (height to width)
            }
            else -> bytes to (width to height)
        }
    }
}
