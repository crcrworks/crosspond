package sh.zeron.android.design

import android.graphics.Bitmap
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * A bot's placeholder, as the desktop draws it (`ds/avatar`): three
 * neighbouring palette hues washed through each other in bands that bend,
 * every choice seeded from the bot's id. The same arithmetic as iOS
 * `BotWash` and the desktop shader, drawn once into a small bitmap per seed
 * and pixel size.
 */
object BotWash {
    /** One hue with the light, middle and deep steps the wash draws from. */
    data class Hue(val light: Int, val mid: Int, val deep: Int)

    /** The palette's hues round the wheel (no gray), as desktop's palette. */
    val wheel = arrayOf(
        Hue(0xFFADA6, 0xE4605B, 0xC54744), // red
        Hue(0xFFB58F, 0xE07434, 0xC25A14), // orange
        Hue(0xF5C283, 0xD68D0A, 0xB47501), // amber
        Hue(0xE6D288, 0xC6A81C, 0xA88C04), // yellow
        Hue(0xBBDB95, 0x86B241, 0x6D9624), // lime
        Hue(0x9EDAA5, 0x4DAE60, 0x329248), // green
        Hue(0x91DAB5, 0x27AC7A, 0x039062), // emerald
        Hue(0x8ED8CB, 0x18AA99, 0x068D7E), // teal
        Hue(0x8AD5E1, 0x09A6B7, 0x058A98), // cyan
        Hue(0x8BD0F4, 0x149DD2, 0x0482AF), // sky
        Hue(0xA3C8FE, 0x4B8FF3, 0x3375D4), // blue
        Hue(0xB5C2FF, 0x7584F4, 0x5E6AD5), // indigo
        Hue(0xC6BBFE, 0x9579EE, 0x7C5FD0), // violet
        Hue(0xD6B4FE, 0xA971E3, 0x8F58C5), // purple
        Hue(0xEBACEE, 0xC367C9, 0xA64EAC), // fuchsia
        Hue(0xFAA9CF, 0xD6629E, 0xB84984), // pink
        Hue(0xFFABB5, 0xE25E76, 0xC3445E), // rose
    )

    /** How one id seeds the wash: its three colours and the four band numbers. */
    data class Seed(val light: Int, val mid: Int, val deep: Int, val phase: DoubleArray) {
        override fun equals(other: Any?): Boolean =
            other is Seed && light == other.light && mid == other.mid && deep == other.deep && phase.contentEquals(other.phase)

        override fun hashCode(): Int {
            var h = light
            h = 31 * h + mid
            h = 31 * h + deep
            h = 31 * h + phase.contentHashCode()
            return h
        }
    }

    /** FNV-1a over the id's UTF-8 bytes, as the desktop and iOS hash it. */
    fun hash(seed: String): Long {
        var h = 2166136261L
        for (byte in seed.toByteArray(Charsets.UTF_8)) {
            h = (h xor (byte.toLong() and 0xFF)) and 0xFFFFFFFFL
            h = (h * 16777619L) and 0xFFFFFFFFL
        }
        return h
    }

    fun seed(id: String): Seed {
        var state = hash(id)
        fun next(): Double {
            state = (state * 1664525L + 1013904223L) and 0xFFFFFFFFL
            return state / 4294967296.0
        }
        val base = floor(next() * wheel.size).toInt()
        val light = wheel[base % wheel.size].light
        val mid = wheel[(base + 1) % wheel.size].mid
        val deep = wheel[(base + wheel.size - 1) % wheel.size].deep
        return Seed(light, mid, deep, doubleArrayOf(next(), next(), next(), next()))
    }

    private val cache = object : LinkedHashMap<String, ImageBitmap>(64, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ImageBitmap>?): Boolean = size > 96
    }

    /** The wash at `pixels` square, cached by seed and size. */
    @Synchronized
    fun image(seed: String, pixels: Int): ImageBitmap {
        val key = "$seed|$pixels"
        cache[key]?.let { return it }
        val image = draw(seed(seed), pixels).asImageBitmap()
        cache[key] = image
        return image
    }

    private fun draw(seed: Seed, pixels: Int): Bitmap {
        val side = maxOf(1, pixels)
        val c0 = rgb(seed.light)
        val c1 = rgb(seed.mid)
        val c2 = rgb(seed.deep)
        val (s0, s1, s2, s3) = seed.phase
        val turn = 2 * Math.PI
        val angle = s0 * turn
        val k = 2.2 + s1 * 2.4
        val cosA = cos(angle)
        val sinA = sin(angle)
        val out = IntArray(side * side)
        val n = side.toDouble()
        for (y in 0 until side) {
            val v = (y + 0.5) / n - 0.5
            for (x in 0 until side) {
                val u = (x + 0.5) / n - 0.5
                val rx = cosA * u - sinA * v
                val ry = sinA * u + cosA * v
                val t1 = 0.5 + 0.5 * sin(rx * k + s2 * turn + 1.6 * sin(ry * k * 1.3 + s3 * turn))
                val t2 = 0.5 + 0.5 * sin(ry * k * 0.9 - s3 * turn + 1.3 * sin(rx * k * 1.1 + s2 * turn))
                val first = mix(c0, c1, smoothstep(0.15, 0.85, t1))
                val colour = mix(first, c2, 0.65 * smoothstep(0.3, 0.95, t2))
                val r = (colour[0] * 255).roundToInt().coerceIn(0, 255)
                val g = (colour[1] * 255).roundToInt().coerceIn(0, 255)
                val b = (colour[2] * 255).roundToInt().coerceIn(0, 255)
                out[y * side + x] = (0xFF shl 24) or (r shl 16) or (g shl 8) or b
            }
        }
        return Bitmap.createBitmap(out, side, side, Bitmap.Config.ARGB_8888)
    }

    private fun rgb(hex: Int): DoubleArray = doubleArrayOf(
        ((hex shr 16) and 0xFF) / 255.0,
        ((hex shr 8) and 0xFF) / 255.0,
        (hex and 0xFF) / 255.0,
    )

    private fun mix(a: DoubleArray, b: DoubleArray, t: Double): DoubleArray = doubleArrayOf(
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    )

    private fun smoothstep(edge0: Double, edge1: Double, x: Double): Double {
        val t = minOf(1.0, maxOf(0.0, (x - edge0) / (edge1 - edge0)))
        return t * t * (3 - 2 * t)
    }
}
