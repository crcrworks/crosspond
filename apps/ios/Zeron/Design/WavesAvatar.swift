import UIKit

/// A bot's placeholder, as the desktop draws it (`ds/avatar`): three
/// neighbouring palette hues washed through each other in bands that bend,
/// every choice seeded from the bot's id.
///
/// The desktop's is a shader; this is the same arithmetic, drawn into a small
/// bitmap once per seed and pixel size and cached, so a list of bots costs the
/// same to scroll as its chats. Nothing about it is theme-dependent: the hues
/// are the palette's own, the way the desktop's seed-drawn faces are.
enum BotWash {
    /// The palette's hues round the wheel (no gray), at the three steps the
    /// wash draws them from: a light, a middle and a deep, so the waves have
    /// depth. `apps/zgx/ui/ds/palette.luau`.
    static let wheel: [(name: String, light: UInt32, mid: UInt32, deep: UInt32)] = [
        ("red", 0xFFADA6, 0xE4605B, 0xC54744),
        ("orange", 0xFFB58F, 0xE07434, 0xC25A14),
        ("amber", 0xF5C283, 0xD68D0A, 0xB47501),
        ("yellow", 0xE6D288, 0xC6A81C, 0xA88C04),
        ("lime", 0xBBDB95, 0x86B241, 0x6D9624),
        ("green", 0x9EDAA5, 0x4DAE60, 0x329248),
        ("emerald", 0x91DAB5, 0x27AC7A, 0x039062),
        ("teal", 0x8ED8CB, 0x18AA99, 0x068D7E),
        ("cyan", 0x8AD5E1, 0x09A6B7, 0x058A98),
        ("sky", 0x8BD0F4, 0x149DD2, 0x0482AF),
        ("blue", 0xA3C8FE, 0x4B8FF3, 0x3375D4),
        ("indigo", 0xB5C2FF, 0x7584F4, 0x5E6AD5),
        ("violet", 0xC6BBFE, 0x9579EE, 0x7C5FD0),
        ("purple", 0xD6B4FE, 0xA971E3, 0x8F58C5),
        ("fuchsia", 0xEBACEE, 0xC367C9, 0xA64EAC),
        ("pink", 0xFAA9CF, 0xD6629E, 0xB84984),
        ("rose", 0xFFABB5, 0xE25E76, 0xC3445E),
    ]

    /// How one id seeds the wash: its three colours and the four numbers that
    /// angle the bands, how tightly they wave and where the waves peak. The
    /// desktop's `hash` and generator, so a bot is the same face on both.
    struct Seed: Equatable {
        let light: UInt32
        let mid: UInt32
        let deep: UInt32
        /// The bands' angle and tightness, and their phases, 0 to 1.
        let phase: (Double, Double, Double, Double)

        static func == (a: Seed, b: Seed) -> Bool {
            a.light == b.light && a.mid == b.mid && a.deep == b.deep
                && a.phase == b.phase
        }
    }

    /// FNV-1a over the id's bytes, as the desktop hashes it.
    static func hash(_ seed: String) -> UInt32 {
        var h: UInt32 = 2_166_136_261
        for byte in seed.utf8 {
            h ^= UInt32(byte)
            h = h &* 16_777_619
        }
        return h
    }

    static func seed(_ id: String) -> Seed {
        var state = hash(id)
        func next() -> Double {
            state = state &* 1_664_525 &+ 1_013_904_223
            return Double(state) / 4_294_967_296
        }
        // A base hue, and its neighbours either side: light ahead, deep behind.
        let base = Int(next() * Double(wheel.count))
        let light = wheel[base % wheel.count].light
        let mid = wheel[(base + 1) % wheel.count].mid
        let deep = wheel[(base + wheel.count - 1) % wheel.count].deep
        return Seed(light: light, mid: mid, deep: deep, phase: (next(), next(), next(), next()))
    }

    private static let cache = NSCache<NSString, UIImage>()
    private static let avatarCache = NSCache<NSString, UIImage>()

    /// The wash at exactly `pixels` square (the points times the screen's
    /// scale), cached by id and size.
    static func image(seed id: String, pixels: Int) -> UIImage {
        let key = "\(id)|\(pixels)" as NSString
        if let cached = cache.object(forKey: key) { return cached }
        let image = draw(seed(id), pixels: pixels)
        cache.setObject(image, forKey: key)
        return image
    }

    /// The wash cut to a circle at `side` points, for controls that take an
    /// image rather than a `WavesAvatarView` (the composer's `@` list).
    static func avatarImage(seed id: String, side: CGFloat, scale: CGFloat? = nil) -> UIImage {
        let displayScale = scale ?? (UITraitCollection.current.displayScale > 0 ? UITraitCollection.current.displayScale : 3)
        let pixels = Int((side * displayScale).rounded())
        let key = "\(id)|\(pixels)|\(side)|\(displayScale)" as NSString
        if let cached = avatarCache.object(forKey: key) { return cached }
        let format = UIGraphicsImageRendererFormat()
        format.scale = displayScale
        let image = UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: format).image { _ in
            let rect = CGRect(x: 0, y: 0, width: side, height: side)
            UIBezierPath(ovalIn: rect).addClip()
            BotWash.image(seed: id, pixels: pixels).draw(in: rect)
        }
        avatarCache.setObject(image, forKey: key)
        return image
    }

    private static func draw(_ seed: Seed, pixels: Int) -> UIImage {
        let side = max(1, pixels)
        let space = CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: nil,
            width: side,
            height: side,
            bitsPerComponent: 8,
            bytesPerRow: side * 4,
            space: space,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ), let data = ctx.data else {
            return UIImage()
        }
        let c0 = rgb(seed.light)
        let c1 = rgb(seed.mid)
        let c2 = rgb(seed.deep)
        let (s0, s1, s2, s3) = seed.phase
        let turn = 2 * Double.pi
        let angle = s0 * turn
        let k = 2.2 + s1 * 2.4
        let cosA = cos(angle)
        let sinA = sin(angle)
        let out = data.bindMemory(to: UInt8.self, capacity: side * side * 4)
        let n = Double(side)
        for y in 0..<side {
            // The bitmap's rows run top-down; the wave does not care which
            // way up it is, only that it is the same every draw.
            let v = (Double(y) + 0.5) / n - 0.5
            for x in 0..<side {
                let u = (Double(x) + 0.5) / n - 0.5
                let rx = cosA * u - sinA * v
                let ry = sinA * u + cosA * v
                let t1 = 0.5 + 0.5 * sin(rx * k + s2 * turn + 1.6 * sin(ry * k * 1.3 + s3 * turn))
                let t2 = 0.5 + 0.5 * sin(ry * k * 0.9 - s3 * turn + 1.3 * sin(rx * k * 1.1 + s2 * turn))
                let first = mix(c0, c1, smoothstep(0.15, 0.85, t1))
                let colour = mix(first, c2, 0.65 * smoothstep(0.3, 0.95, t2))
                let i = (y * side + x) * 4
                out[i] = UInt8((colour.0 * 255).rounded())
                out[i + 1] = UInt8((colour.1 * 255).rounded())
                out[i + 2] = UInt8((colour.2 * 255).rounded())
                out[i + 3] = 255
            }
        }
        guard let cg = ctx.makeImage() else { return UIImage() }
        return UIImage(cgImage: cg, scale: 1, orientation: .up)
    }

    private static func rgb(_ hex: UInt32) -> (Double, Double, Double) {
        (
            Double((hex >> 16) & 0xFF) / 255,
            Double((hex >> 8) & 0xFF) / 255,
            Double(hex & 0xFF) / 255
        )
    }

    private static func mix(
        _ a: (Double, Double, Double),
        _ b: (Double, Double, Double),
        _ t: Double
    ) -> (Double, Double, Double) {
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
    }

    private static func smoothstep(_ edge0: Double, _ edge1: Double, _ x: Double) -> Double {
        let t = min(1, max(0, (x - edge0) / (edge1 - edge0)))
        return t * t * (3 - 2 * t)
    }
}

/// The circle the wash is drawn in, at a row's avatar size.
final class WavesAvatarView: UIView {
    private let wash = UIImageView()
    private var id = ""
    private var pixels = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.cornerCurve = .continuous
        layer.masksToBounds = true
        wash.contentMode = .scaleToFill
        wash.isUserInteractionEnabled = false
        addSubview(wash)
        isUserInteractionEnabled = false
        isAccessibilityElement = false
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(id: String) {
        guard self.id != id else { return }
        self.id = id
        pixels = 0
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        layer.cornerRadius = bounds.width / 2
        wash.frame = bounds
        let scale = window?.screen.scale ?? traitCollection.displayScale
        let wanted = Int((bounds.width * scale).rounded())
        guard wanted > 0, wanted != pixels, !id.isEmpty else { return }
        pixels = wanted
        wash.image = BotWash.image(seed: id, pixels: wanted)
    }
}
