import UIKit

/// A bot's row on the home page: its seed-drawn wash, name, and the `+` that
/// starts one more conversation with it (issue #595). Desktop draws a bot's
/// row as one line of identity, with no `@handle` and no harness/device
/// subtitle (issues #349, #585, #591, #781). Nothing about what it is doing
/// belongs here: the chat rows under it carry their own state, unread count
/// and running threads.
///
/// Laid out by hand like `SessionCell` (fixed height, no Auto Layout solving,
/// no per-cell measurement), so the Bots list costs the same to scroll as the
/// chats under it. Its tone and type are the app's own: `Palette`, `Fonts`,
/// `TypeScale`.
///
///   [◍]  Hermes                         +
final class BotCell: UICollectionViewListCell {
    /// One line at the phone's tap floor (44pt), not the old 48: Desktop
    /// gives the bot row and its chats the same 30pt slot and the same type
    /// (`SessionRow.SLOT`, `ds/bot_row.luau`), so the parent reads bigger
    /// only through its avatar, never through a taller, airier row.
    static var height: CGFloat { (44 * TypeScale.factor).rounded() }

    private let avatar = WavesAvatarView()
    private let identity = FadingLabel()
    /// The trailing `+`: one more conversation with this bot (issue #595).
    /// The Dashboard's Conversations `+` keeps the same action; this is the
    /// fast path from the row, as the desktop sidebar has it (issue #180).
    let newConversationButton = UIButton(type: .system)
    /// A draft waits in the chat `+` would open (issue #800): a small round
    /// dot over the `+`'s top-right corner, out of the flow so the button
    /// never moves for it.
    let newConversationDraftDot = UIView()
    var onNewConversation: (() -> Void)?
    private var vm: BotRowVM?

    override init(frame: CGRect) {
        super.init(frame: frame)
        identity.textColor = Palette.text
        newConversationButton.setImage(
            UIImage(systemName: "plus", withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold)),
            for: .normal
        )
        newConversationButton.tintColor = Palette.secondary
        newConversationButton.addTarget(self, action: #selector(newConversationPressed), for: .touchUpInside)
        newConversationDraftDot.backgroundColor = Palette.accent
        newConversationDraftDot.isUserInteractionEnabled = false
        newConversationDraftDot.isHidden = true
        newConversationButton.addSubview(newConversationDraftDot)
        for v in [avatar, identity, newConversationButton] as [UIView] { contentView.addSubview(v) }
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        // The wash is drawn from its id and does not follow the theme; the
        // words do.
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

    func configure(_ vm: BotRowVM) {
        self.vm = vm
        avatar.configure(id: vm.id)
        identity.text = vm.name
        identity.font = Fonts.ui(.sansMedium, TypeScale.size(16.5))
        identity.textColor = Palette.text
        // A host the phone cannot reach cannot make the chat: the `+` stays
        // visible (the row's shape does not move) and is disabled instead of
        // failing after the press.
        newConversationButton.isEnabled = vm.deviceOnline
        newConversationButton.accessibilityLabel = "New conversation with \(vm.name)"
        newConversationButton.accessibilityIdentifier = "bot-new-conversation-\(vm.id)"
        newConversationDraftDot.isHidden = !vm.newChatDraft
        newConversationDraftDot.accessibilityIdentifier = "bot-new-chat-draft-\(vm.id)"

        // An offline host's row keeps its last words but steps back.
        // (An archived bot has no row to dim: `BotRows.rows` leaves it out,
        // issue #698.)
        let dim: CGFloat = vm.deviceOnline ? 1 : 0.5
        [avatar, identity, newConversationButton].forEach { $0.alpha = dim }

        accessibilityLabel = vm.name
        accessibilityIdentifier = "bot-\(vm.id)"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let k = TypeScale.factor
        let left: CGFloat = 20
        let right: CGFloat = 8
        // Desktop's avatar is 22 in its 30pt slot; 30 here keeps that
        // proportion instead of letting the wash dwarf the chat rows below.
        let side = (30 * k).rounded()
        avatar.frame = CGRect(x: left, y: ((b.height - side) / 2).rounded(), width: side, height: side)

        let plusSide = (44 * k).rounded()
        newConversationButton.frame = CGRect(x: b.width - right - plusSide, y: ((b.height - plusSide) / 2).rounded(), width: plusSide, height: plusSide)
        // The dot's top-right corner sits on the `+` glyph's, inside the
        // button (which is also what carries the offline dimming).
        let glyphSide = (14 * k).rounded()
        let dotSide = (6 * k).rounded()
        let glyphTopRight = CGPoint(
            x: newConversationButton.bounds.midX + glyphSide / 2,
            y: newConversationButton.bounds.midY - glyphSide / 2
        )
        newConversationDraftDot.frame = CGRect(
            x: glyphTopRight.x - dotSide / 2,
            y: glyphTopRight.y - dotSide / 2,
            width: dotSide,
            height: dotSide
        )
        newConversationDraftDot.layer.cornerRadius = dotSide / 2

        let textX = avatar.frame.maxX + 10
        let nameH = (22 * k).rounded()
        let top = ((b.height - nameH) / 2).rounded()

        let textRight = newConversationButton.frame.minX - 8
        identity.frame = CGRect(x: textX, y: top, width: max(0, textRight - textX), height: nameH)
    }

    @objc private func newConversationPressed() {
        guard newConversationButton.isEnabled else { return }
        onNewConversation?()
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
