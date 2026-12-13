import UIKit

/// A bot's row on the home page: its seed-drawn wash, name and `@handle`,
/// where it runs (and how many threads it has under way), and — at the
/// trailing edge — what it is doing.
///
/// The one count at a row's far edge belongs to the chat it is about, never
/// to the bot's own row (issue #585): the desktop keeps its counts on chats,
/// and the chats hanging under this row already say theirs. So a bot's row
/// ends at its state, and no count is repeated here.
///
/// Laid out by hand like `SessionCell` (fixed height, no Auto Layout solving,
/// no per-cell measurement), so the Bots list costs the same to scroll as the
/// chats under it. Its tone, type and glyphs are the app's own: `Palette`,
/// `Fonts`, `TypeScale`, `StatusGlyph`.
///
///   [◍]  Hermes @hermes ··············· ⠿ Working
///        claude-code @ MacBook Pro · 2 threads
final class BotCell: UICollectionViewListCell {
    static var height: CGFloat { (60 * TypeScale.factor).rounded() }

    private let avatar = WavesAvatarView()
    private let identity = FadingLabel()
    private let subline = FadingLabel()
    private let state = UILabel()
    private let glyph = StatusGlyph()
    private var vm: BotRowVM?

    override init(frame: CGRect) {
        super.init(frame: frame)
        identity.textColor = Palette.text
        subline.textColor = Palette.tertiary
        state.textAlignment = .right
        for v in [avatar, identity, subline, state, glyph] as [UIView] { contentView.addSubview(v) }
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        // The wash is drawn from its id and does not follow the theme; the
        // state's tone and the words do.
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: BotCell, _) in
            if let vm = cell.vm { cell.configure(vm) }
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Palette.controlFill : .clear
        bg.cornerRadius = 16
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 1, leading: 8, bottom: 1, trailing: 8)
        backgroundConfiguration = bg
    }

    /// Fixed height: skip Auto Layout self-sizing entirely.
    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    /// The state's word, tone and glyph (the desktop sidebar's tones, the
    /// same `StatusTone` the chats use).
    static func corner(_ state: BotRowVM.State) -> (word: String, color: UIColor, glyph: StatusGlyph.Kind) {
        switch state {
        case .working: return ("Working", StatusTone.working, .spinner)
        case .needsInput: return ("Input", StatusTone.input, .dot(StatusTone.input))
        case .failed: return ("Failed", StatusTone.failed, .dot(StatusTone.failed))
        case .idle: return ("Idle", Palette.tertiary, .none)
        case .offline: return ("Offline", Palette.tertiary, .none)
        }
    }

    func configure(_ vm: BotRowVM) {
        self.vm = vm
        avatar.configure(id: vm.id)
        let nameFont = Fonts.ui(vm.needsYou ? .sansSemibold : .sansMedium, TypeScale.size(16.5))
        let handleFont = Fonts.ui(.sans, TypeScale.size(12.5))
        let text = NSMutableAttributedString(string: vm.name, attributes: [.font: nameFont, .foregroundColor: Palette.text])
        if !vm.handle.isEmpty {
            text.append(NSAttributedString(string: "  @" + vm.handle, attributes: [.font: handleFont, .foregroundColor: Palette.tertiary]))
        }
        identity.attributedText = text
        subline.text = vm.subline
        subline.font = Fonts.ui(.sans, TypeScale.size(13.5))

        let corner = Self.corner(vm.state)
        state.text = corner.word
        state.textColor = corner.color
        state.font = Fonts.ui(.sansMedium, TypeScale.size(11.5))
        switch vm.state {
        case .idle, .offline:
            glyph.kind = .none
            glyph.isHidden = true
        default:
            glyph.kind = corner.glyph
            glyph.isHidden = false
        }
        // (Only a chat row draws a count now: a bot's row ends at its state,
        // issue #585.)
        // An offline host's row keeps its last words but steps back, and an
        // archived bot's row sits quieter still.
        let dim: CGFloat = vm.deviceOnline ? (vm.archived ? 0.55 : 1) : 0.5
        [avatar, identity, subline, state, glyph].forEach { $0.alpha = dim }

        accessibilityLabel = [vm.name, "@" + vm.handle, corner.word]
            .compactMap { $0 }.joined(separator: ", ")
        accessibilityIdentifier = "bot-\(vm.id)"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let k = TypeScale.factor
        let left: CGFloat = 20
        let right: CGFloat = 20
        let side = (38 * k).rounded()
        avatar.frame = CGRect(x: left, y: ((b.height - side) / 2).rounded(), width: side, height: side)

        let textX = avatar.frame.maxX + 12
        let nameH = (22 * k).rounded()
        let subH = (18 * k).rounded()
        let blockH = nameH + subH
        let top = ((b.height - blockH) / 2).rounded()

        // The trailing column keeps the row's far edge at its own width: the
        // state line, and nothing under it (a count is the chat's own, issue
        // #585).
        let stateH = (15 * k).rounded()
        let stateWidth = ceil(state.sizeThatFits(CGSize(width: 160, height: stateH)).width)
        let glyphSide = glyph.isHidden ? 0 : (12 * k).rounded()
        let column = stateWidth + glyphSide + (glyph.isHidden ? 0 : 5)
        let columnX = b.width - right - column
        let stateY = top

        if glyph.isHidden {
            state.frame = CGRect(x: columnX, y: stateY + (stateH - state.font.lineHeight) / 2, width: stateWidth, height: stateH)
        } else {
            glyph.frame = CGRect(x: columnX, y: stateY + (stateH - glyphSide) / 2, width: glyphSide, height: glyphSide)
            state.frame = CGRect(x: glyph.frame.maxX + 5, y: stateY + (stateH - state.font.lineHeight) / 2, width: stateWidth, height: stateH)
        }
        let textRight = columnX - 10
        identity.frame = CGRect(x: textX, y: top, width: max(0, textRight - textX), height: nameH)
        subline.frame = CGRect(x: textX, y: top + nameH, width: max(0, textRight - textX), height: subH)
    }
}

/// The one count at a chat row's far edge: a pill, tinted by what it counts
/// (a question in the accent, a failure in danger, unseen and running calm).
/// A bot's own row has none (issue #585): the count is the chat's.
final class BotBadgeView: UIView {
    private let label = UILabel()
    private var size: CGFloat = 11.5

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.cornerCurve = .continuous
        label.textAlignment = .center
        addSubview(label)
        isUserInteractionEnabled = false
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ badge: BotRowVM.Badge) {
        size = TypeScale.size(11.5)
        label.text = "\(min(badge.count, 99))"
        switch badge {
        case .needsInput:
            backgroundColor = Palette.accent
            label.textColor = Palette.dual(UIColor(hex: 0xFFFFFF), UIColor(hex: 0x0B0B0C))
            label.font = Fonts.ui(.sansBold, size)
        case .failed:
            backgroundColor = Palette.danger.withAlphaComponent(0.18)
            label.textColor = Palette.danger
            label.font = Fonts.ui(.sansBold, size)
        case .unread:
            backgroundColor = Palette.controlFill
            label.textColor = Palette.text
            label.font = Fonts.ui(.sansBold, size)
        case .running:
            backgroundColor = Palette.controlFill
            label.textColor = Palette.secondary
            label.font = Fonts.ui(.sansMedium, size)
        }
    }

    override var intrinsicContentSize: CGSize {
        let side = (20 * TypeScale.factor).rounded()
        let w = ceil(label.sizeThatFits(CGSize(width: 120, height: side)).width)
        return CGSize(width: max(side, w + (12 * TypeScale.factor).rounded()), height: side)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        layer.cornerRadius = bounds.height / 2
        label.frame = bounds
    }
}

/// A one-line note in place of rows (an empty Bots or Chats section).
final class ListNoteCell: UICollectionViewListCell {
    static var height: CGFloat { (58 * TypeScale.factor).rounded() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(_ text: String, detail: String) {
        var c = UIListContentConfiguration.subtitleCell()
        c.text = text
        c.textProperties.font = Fonts.ui(.sansMedium, TypeScale.size(15))
        c.textProperties.color = Palette.secondary
        c.secondaryText = detail
        c.secondaryTextProperties.font = Fonts.ui(.sans, TypeScale.size(13))
        c.secondaryTextProperties.color = Palette.tertiary
        c.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 6, leading: 20, bottom: 6, trailing: 20)
        contentConfiguration = c
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        accessibilityIdentifier = "list-note"
        selectedBackgroundView = nil
    }
}
