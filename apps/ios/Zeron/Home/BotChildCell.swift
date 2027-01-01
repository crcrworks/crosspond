import UIKit

/// One of a bot's chats — its main conversation or an additional one — hung
/// under the bot's own row (issue #227, ADR 0045): indented by 28pt with a
/// hairline branch from the bot's avatar, a chat-round icon at its lead (the
/// desktop bot chat row's `chat-round-line`, issue #651), one line of title,
/// unread badge in the leading slot in place of the chat icon (issue #728),
/// and the running-subagent pill beside the corner state (issue #692). The
/// harness/device subtitle is gone (issue #781), matching Desktop.
///
///   [AT]  Atlas  @atlas ··················· +
///    │    [bubble] Audit #141 の残り ········· Working
///    └    [3]      Changelog draft ·········· [⧉ 2]
///
/// Laid out by hand like `BotCell` and `SessionCell` (fixed height, no Auto
/// Layout solving), so a bot's tree costs the same to scroll as the chats
/// below it.
final class BotChildCell: UICollectionViewListCell {
    /// One line, tighter than the old 46: a single-line row at 46 left
    /// 12pt of air above and below the title while the bot row above it
    /// loomed at 48 with a 38pt avatar. Desktop holds both rows at one
    /// 30pt slot (`SessionRow.SLOT`); 40 keeps a tappable one-line row
    /// whose title fills it the way Desktop's does.
    static var height: CGFloat { (40 * TypeScale.factor).rounded() }
    /// The bot avatar's centre (BotCell: 20pt lead + a 30pt avatar), where
    /// the branch line hangs.
    static let branchX: CGFloat = 35
    /// How far the child's text sits inside the row's edge.
    static let indent: CGFloat = 28

    private let branch = BranchLineView()
    /// The chat-round icon at the row's lead (desktop `chat-round-line`).
    let chatIcon = UIImageView()
    /// Unread messages in place of the chat icon while there are any
    /// (desktop issue #728).
    let unreadPill = CountPillView(style: .unread)
    /// Threads running under this chat, beside its corner.
    let subagentsPill = CountPillView(style: .subagents)
    private let title = FadingLabel()
    private let state = UILabel()
    private let glyph = StatusGlyph()
    private var vm: BotChildRowVM?
    /// The session open beside this list (iPad sidebar): drawn as current.
    var isCurrent = false { didSet { if isCurrent != oldValue { setNeedsUpdateConfiguration() } } }
    /// The last row under its bot: the branch stops at its middle instead of
    /// running on to the next row.
    var isLast = true { didSet { branch.isLast = isLast } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.textColor = Palette.text
        state.textAlignment = .right
        chatIcon.image = UIImage(
            systemName: "bubble.left",
            withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .medium)
        )
        chatIcon.tintColor = Palette.tertiary
        chatIcon.contentMode = .center
        chatIcon.isAccessibilityElement = false
        chatIcon.accessibilityIdentifier = "bot-chat-icon"
        for v in [branch, chatIcon, unreadPill, title, state, glyph, subagentsPill] as [UIView] { contentView.addSubview(v) }
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        // The state's tone is a resolved colour: redraw it in the new mode.
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: BotChildCell, _) in
            if let vm = cell.vm { cell.configure(vm, last: cell.isLast) }
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Palette.controlFill : isCurrent ? Palette.rowActive : .clear
        bg.cornerRadius = 16
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 1, leading: 8, bottom: 1, trailing: 8)
        backgroundConfiguration = bg
    }

    /// Fixed height: skip Auto Layout self-sizing entirely.
    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    /// The corner's word, tone and glyph: what it is doing; an idle chat has
    /// no corner (its relative time is gone, issue #1019). An offline host's
    /// chat claims nothing but `Offline`.
    static func corner(_ vm: BotChildRowVM) -> (word: String?, color: UIColor, glyph: StatusGlyph.Kind) {
        switch vm.state {
        case .working: return ("Working", StatusTone.working, .spinner)
        case .needsInput: return ("Input", StatusTone.input, .dot(StatusTone.input))
        case .failed: return ("Failed", StatusTone.failed, .dot(StatusTone.failed))
        case .idle: return (nil, StatusTone.time, .none)
        case .offline: return ("Offline", Palette.tertiary, .none)
        }
    }

    func configure(_ vm: BotChildRowVM, last: Bool) {
        self.vm = vm
        isLast = last
        branch.isLast = last
        title.text = vm.title
        // Near the bot row's and a session row's 16.5, as Desktop holds
        // one type size for bot, chat and session titles alike.
        title.font = Fonts.ui(vm.unseen ? .sansSemibold : .sansMedium, TypeScale.size(16))
        title.textColor = Palette.text

        // Desktop #728: unread messages take the leading slot, in place of
        // the chat icon; read, the chat icon comes back.
        unreadPill.configure(count: vm.unreadCount)
        chatIcon.isHidden = vm.unreadCount > 0
        subagentsPill.configure(count: vm.runningSubagents)

        let corner = Self.corner(vm)
        state.text = corner.word
        state.isHidden = corner.word == nil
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
        // An offline host's chats step back like its bot's row: last words,
        // nothing that reads as live.
        let dim: CGFloat = vm.state == .offline ? 0.5 : 1
        [chatIcon, unreadPill, title, state, glyph, subagentsPill].forEach { $0.alpha = dim }

        accessibilityLabel = [
            vm.title,
            corner.word,
            unreadPill.isHidden ? nil : unreadPill.accessibilityLabel,
            subagentsPill.isHidden ? nil : subagentsPill.accessibilityLabel,
        ]
            .compactMap { $0 }.joined(separator: ", ")
        accessibilityIdentifier = "bot-chat-\(vm.id)"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let k = TypeScale.factor
        let left: CGFloat = 20
        let right: CGFloat = 20
        // The arm runs from the trunk to just before the leading slot
        // (20 lead + 28 indent = 48), as it did at the old avatar size.
        branch.frame = CGRect(x: Self.branchX - 0.5, y: 0, width: 13, height: b.height)

        let iconSide = (16 * k).rounded()
        let slotSide = (30 * k).rounded()
        let iconGap = (6 * k).rounded()
        let textX = left + Self.indent
        let slotX = textX
        let labelX = slotX + slotSide + iconGap
        let titleH = (22 * k).rounded()
        let top = ((b.height - titleH) / 2).rounded()

        // The leading slot: chat icon when read, unread pill when not — both
        // centred where the other stands, so the title never moves.
        chatIcon.frame = CGRect(
            x: slotX + ((slotSide - iconSide) / 2).rounded(),
            y: ((b.height - iconSide) / 2).rounded(),
            width: iconSide,
            height: iconSide
        )
        let pillH = (20 * k).rounded()
        if !unreadPill.isHidden {
            let w = ceil(unreadPill.intrinsicContentSize.width)
            unreadPill.frame = CGRect(
                x: slotX + ((slotSide - w) / 2).rounded(),
                y: ((b.height - pillH) / 2).rounded(),
                width: w,
                height: pillH
            )
        }

        // The trailing edge on the row's one line: running threads, then the
        // corner's state at the far right (idle rows have none).
        let stateH = (16 * k).rounded()
        let stateWidth = state.isHidden ? 0 : ceil(state.sizeThatFits(CGSize(width: 160, height: stateH)).width)
        let glyphSide = glyph.isHidden ? 0 : (12 * k).rounded()
        let topWidth = stateWidth + glyphSide + (glyph.isHidden ? 0 : 5)
        let topX = b.width - right - topWidth
        if glyph.isHidden {
            state.frame = state.isHidden ? .zero : CGRect(x: topX, y: ((b.height - state.font.lineHeight) / 2).rounded(), width: stateWidth, height: stateH)
        } else {
            glyph.frame = CGRect(x: topX, y: ((b.height - glyphSide) / 2).rounded(), width: glyphSide, height: glyphSide)
            state.frame = CGRect(x: glyph.frame.maxX + 5, y: ((b.height - state.font.lineHeight) / 2).rounded(), width: stateWidth, height: stateH)
        }
        let hasCorner = !state.isHidden || !glyph.isHidden
        var trailingLeft = hasCorner ? topX : b.width - right
        if !subagentsPill.isHidden {
            let w = ceil(subagentsPill.intrinsicContentSize.width)
            let gap = (6 * k).rounded()
            subagentsPill.frame = CGRect(
                x: trailingLeft - gap - w,
                y: ((b.height - pillH) / 2).rounded(),
                width: w,
                height: pillH
            )
            trailingLeft = subagentsPill.frame.minX
        }
        let hasTrailing = hasCorner || !subagentsPill.isHidden
        let textRight = hasTrailing ? trailingLeft - (10 * k).rounded() : b.width - right
        title.frame = CGRect(x: labelX, y: top, width: max(0, textRight - labelX), height: titleH)
    }
}

/// The attention badge at a bot chat row's far edge: a question in the
/// accent, a failure in danger. Unread messages and running subagents have
/// their own `CountPillView`s (issue #692 / #781). A bot's own row has none
/// (issue #585).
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

    func configure(_ badge: BotChildRowVM.Badge) {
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

/// "＋ 2 more" at the foot of a bot's branch: one line, the folded chats named
/// quietly at its right. Tapping it opens that bot's branch only. Open, the
/// same row reads "Show less" (issue #835; Desktop's pager says `show_less`
/// where its branch is opened whole) and tapping it folds the branch back.
final class BotMoreCell: UICollectionViewListCell {
    static var height: CGFloat { (30 * TypeScale.factor).rounded() }

    private let branch = BranchLineView()
    private let label = UILabel()
    private let detail = UILabel()
    private var shown: (count: Int, detail: String)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        label.textColor = Palette.secondary
        detail.textColor = Palette.tertiary
        detail.textAlignment = .right
        for v in [branch, label, detail] as [UIView] { contentView.addSubview(v) }
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        branch.isLast = true
    }

    required init?(coder: NSCoder) { fatalError() }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Palette.controlFill : .clear
        bg.cornerRadius = 16
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 1, leading: 8, bottom: 1, trailing: 8)
        backgroundConfiguration = bg
    }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(count: Int, detail titles: String, botId: String) {
        label.text = "＋ \(count) more"
        detail.text = titles
        label.font = Fonts.ui(.sansMedium, TypeScale.size(13))
        detail.font = Fonts.ui(.sans, TypeScale.size(12))
        if shown?.count != count || shown?.detail != titles {
            shown = (count, titles)
            setNeedsLayout()
        }
        accessibilityLabel = "\(count) more chats: \(titles)"
        accessibilityIdentifier = "bot-more-\(botId)"
        accessibilityTraits = .button
    }

    /// The expanded branch's foot row: Desktop's "Show less" pager.
    func configureShowLess(botId: String) {
        label.text = "Show less"
        detail.text = ""
        label.font = Fonts.ui(.sansMedium, TypeScale.size(13))
        detail.font = Fonts.ui(.sans, TypeScale.size(12))
        if shown?.count != 0 || shown?.detail != "" {
            shown = (count: 0, detail: "")
            setNeedsLayout()
        }
        accessibilityLabel = "Show less"
        accessibilityIdentifier = "bot-less-\(botId)"
        accessibilityTraits = .button
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let k = TypeScale.factor
        let left: CGFloat = 20
        let right: CGFloat = 20
        branch.frame = CGRect(x: BotChildCell.branchX - 0.5, y: 0, width: 13, height: b.height)
        let h = (17 * k).rounded()
        let y = ((b.height - h) / 2).rounded()
        let detailW = detail.text?.isEmpty == false ? min(b.width * 0.45, ceil(detail.sizeThatFits(CGSize(width: b.width * 0.45, height: h)).width)) : 0
        detail.frame = CGRect(x: b.width - right - detailW, y: y, width: detailW, height: h)
        let textX = left + BotChildCell.indent
        let labelW = detailW > 0 ? max(0, detail.frame.minX - 10 - textX) : max(0, b.width - right - textX)
        label.frame = CGRect(x: textX, y: y, width: labelW, height: h)
    }
}

/// The hairline that hangs a bot's chats off its row: a vertical line at the
/// avatar's centre, and an arm curving off it into the child's text — the
/// desktop tree's bend (`ds/tree_line`, 6), not a square elbow (issue #585).
/// The last row under a bot stops at its middle, so the branch closes rather
/// than pointing at nothing.
///
/// The trunk and the arm are stroked once under one alpha rather than filled
/// as two shapes: where they overlap they would otherwise draw twice and the
/// joint would read darker than the rest of the hairline.
final class BranchLineView: UIView {
    /// How far out the arm bends before it runs level, as the desktop's tree
    /// bends.
    static let bend: CGFloat = 6

    var isLast = true { didSet { if isLast != oldValue { setNeedsDisplay() } } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        isOpaque = false
        isUserInteractionEnabled = false
        contentMode = .redraw
    }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        guard let ctx = UIGraphicsGetCurrentContext() else { return }
        let line: CGFloat = 1
        let mid = (bounds.midY).rounded()
        // The trunk's own half: the hairline is centred on the pixel column
        // the frame starts at.
        let x = line / 2
        let bend = min(Self.bend, max(0, mid))
        let tip = bounds.width - line / 2
        let path = UIBezierPath()
        path.lineWidth = line
        path.lineCapStyle = .butt
        path.lineJoinStyle = .round
        path.move(to: CGPoint(x: x, y: 0))
        if isLast {
            path.addLine(to: CGPoint(x: x, y: mid - bend))
        } else {
            // It goes on to the row under this one; the arm leaves it here.
            path.addLine(to: CGPoint(x: x, y: bounds.maxY))
            path.move(to: CGPoint(x: x, y: mid - bend))
        }
        path.addQuadCurve(to: CGPoint(x: x + bend, y: mid), controlPoint: CGPoint(x: x, y: mid))
        path.addLine(to: CGPoint(x: tip, y: mid))
        // The alpha is set on the context, not the colour: overlapping
        // strokes then read as one hairline instead of two.
        ctx.saveGState()
        ctx.setAlpha(0.12)
        Palette.text.setStroke()
        path.stroke()
        ctx.restoreGState()
    }
}
