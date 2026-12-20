import UIKit

/// One bot participant of a room (issue #917, Unit 8), as the mobile room
/// list avatars, the participant sheet and the bot profile read it.
struct RoomParticipantVM: Hashable {
    let botId: String
    let name: String
    /// `invited`, `member`, `left` or `kicked`.
    let status: String
    let isActive: Bool
    let invitedBy: String?
    let leftReason: String?

    var statusLabel: String {
        switch status {
        case "invited": return "Invited"
        case "member": return "Member"
        case "left": return "Left"
        case "kicked": return "Kicked"
        default: return status
        }
    }
}

/// Pure room-list rules shared by the home list, the room header, the
/// participant sheet and the bot profile. Kept out of views so they can be
/// checked without a host or a cell.
enum RoomRules {
    /// How many participant avatars a room row overlaps before saying `+N`.
    static let maxRowAvatars = 3

    /// The participants a room row carries, from the synced chat row's
    /// explicit rows (or its legacy `bot_id` read as one member by the core).
    static func participants(of row: SessionRow) -> [RoomParticipantVM] {
        row.participants.map { p in
            RoomParticipantVM(
                botId: p.botId,
                name: p.name.isEmpty ? p.botId : p.name,
                status: p.status,
                isActive: p.isActive,
                invitedBy: p.invitedBy,
                leftReason: p.leftReason
            )
        }
    }

    /// Active participants (invited or member), in invitation order.
    static func active(_ participants: [RoomParticipantVM]) -> [RoomParticipantVM] {
        participants.filter(\.isActive)
    }

    /// The seeds of the avatars a room row overlaps: active participants first,
    /// capped so the row's title keeps its room.
    static func avatarSeeds(_ participants: [RoomParticipantVM], limit: Int = maxRowAvatars) -> [String] {
        Array(active(participants).prefix(max(0, limit))).map(\.botId)
    }

    /// Bots that can still be invited into a room: live bots that are not
    /// already active participants, ordered as the workspace lists them.
    static func inviteCandidates(bots: [BotSummary], participants: [RoomParticipantVM]) -> [BotSummary] {
        let active = Set(participants.filter(\.isActive).map(\.botId))
        return bots.filter { !$0.archived && !active.contains($0.botId) }
    }

    /// Whether a chat row belongs in the room lists: every top-level chat is a
    /// room, including a legacy bot-owned chat, while side chats, subagents
    /// and bot threads stay in their parent's work panel.
    static func listsAmongRooms(_ row: SessionRow) -> Bool { row.isRoom }

    /// Rooms a bot takes an active part in, most recently moved first.
    static func rooms(ofBot botId: String, rows: [SessionRow]) -> [SessionRow] {
        rows.filter { row in
            row.isRoom && row.participants.contains { $0.botId == botId && $0.isActive }
        }
        .sorted { a, b in
            a.lastActivityMs == b.lastActivityMs ? a.id < b.id : a.lastActivityMs > b.lastActivityMs
        }
    }
}

/// What a bot directory row says: its identity, short description and where it
/// runs, plus how many rooms it takes part in.
struct BotDirectoryRowVM: Hashable {
    let id: String
    let name: String
    let handle: String
    let summary: String
    let deviceName: String
    let roomCount: Int
    let archived: Bool
}

enum BotDirectory {
    static func rows(_ bots: [BotSummary], rows: [SessionRow], deviceName: (String) -> String, includeArchived: Bool = false) -> [BotDirectoryRowVM] {
        bots.filter { includeArchived || !$0.archived }.map { bot in
            let rooms = RoomRules.rooms(ofBot: bot.botId, rows: rows).count
            let description = bot.description?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return BotDirectoryRowVM(
                id: bot.botId,
                name: bot.name,
                handle: bot.handle,
                summary: description.isEmpty ? "@\(bot.handle)" : description,
                deviceName: deviceName(bot.deviceId),
                roomCount: rooms,
                archived: bot.archived
            )
        }
    }

    static func matching(_ bots: [BotDirectoryRowVM], query: String) -> [BotDirectoryRowVM] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return bots }
        return bots.filter { row in
            row.name.lowercased().contains(q)
                || row.handle.lowercased().contains(q)
                || row.summary.lowercased().contains(q)
        }
    }
}

/// Overlapping bot wash avatars for a room row, the room header and the
/// participant sheet. Draws up to `maxCount` circles with a background ring so
/// overlap stays legible in both themes.
final class RoomAvatarStackView: UIView {
    private var imageViews: [UIImageView] = []
    private var seeds: [String] = []
    private var side: CGFloat = 22
    private var overlap: CGFloat = 8
    private let moreLabel = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        isUserInteractionEnabled = false
        isAccessibilityElement = false
        moreLabel.textColor = Palette.secondary
        moreLabel.font = Fonts.ui(.sansMedium, 11)
        moreLabel.textAlignment = .center
        addSubview(moreLabel)
    }

    required init?(coder: NSCoder) { fatalError() }

    var shownSeeds: [String] { seeds }

    func configure(seeds: [String], side: CGFloat = 22, maxCount: Int = RoomRules.maxRowAvatars) {
        self.seeds = Array(seeds.prefix(max(0, maxCount)))
        self.side = side
        overlap = (side * 0.36).rounded()
        while imageViews.count < self.seeds.count {
            let iv = UIImageView()
            iv.contentMode = .scaleAspectFill
            iv.layer.cornerCurve = .continuous
            iv.layer.masksToBounds = true
            iv.layer.borderWidth = 2
            iv.layer.borderColor = Palette.background.cgColor
            addSubview(iv)
            imageViews.append(iv)
        }
        for (i, iv) in imageViews.enumerated() {
            if i < self.seeds.count {
                iv.isHidden = false
                let id = self.seeds[i]
                let scale = UITraitCollection.current.displayScale > 0 ? UITraitCollection.current.displayScale : 3
                let pixels = Int((side * scale).rounded())
                iv.image = BotWash.image(seed: id, pixels: pixels)
                iv.layer.borderColor = Palette.background.cgColor
            } else {
                iv.isHidden = true
            }
        }
        let extra = max(0, seeds.count - self.seeds.count)
        moreLabel.isHidden = extra == 0
        moreLabel.text = "+\(extra)"
        invalidateIntrinsicContentSize()
        setNeedsLayout()
    }

    override var intrinsicContentSize: CGSize {
        guard !seeds.isEmpty else { return .zero }
        let width = side + CGFloat(max(0, seeds.count - 1)) * (side - overlap)
        return CGSize(width: width, height: side)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let scale = UITraitCollection.current.displayScale > 0 ? UITraitCollection.current.displayScale : 3
        let pixels = Int((side * scale).rounded())
        for (i, seed) in seeds.enumerated() where i < imageViews.count {
            let iv = imageViews[i]
            iv.frame = CGRect(x: CGFloat(i) * (side - overlap), y: 0, width: side, height: side)
            iv.layer.cornerRadius = side / 2
            if iv.image == nil {
                iv.image = BotWash.image(seed: seed, pixels: pixels)
            }
        }
    }
}

/// A directory row (the Bots listing and search): avatar, name, description
/// and where it runs with how many rooms it takes part in.
final class BotDirectoryCell: UICollectionViewListCell {
    static var height: CGFloat { (60 * TypeScale.factor).rounded() }
    private let avatar = WavesAvatarView()
    private let name = UILabel()
    private let detail = UILabel()
    private let trailing = UILabel()
    private let chevron = UIImageView(image: UIImage(systemName: "chevron.right", withConfiguration: UIImage.SymbolConfiguration(pointSize: 11, weight: .semibold)))
    private var vm: BotDirectoryRowVM?

    override init(frame: CGRect) {
        super.init(frame: frame)
        name.textColor = Palette.text
        detail.textColor = Palette.tertiary
        trailing.textColor = Palette.secondary
        trailing.textAlignment = .right
        chevron.tintColor = Palette.tertiary
        chevron.contentMode = .center
        for v in [avatar, name, detail, trailing, chevron] as [UIView] { contentView.addSubview(v) }
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: BotDirectoryCell, _) in
            if let vm = cell.vm { cell.configure(vm) }
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Palette.controlFill : .clear
        bg.cornerRadius = 12
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 1, leading: 8, bottom: 1, trailing: 8)
        backgroundConfiguration = bg
    }

    func configure(_ vm: BotDirectoryRowVM) {
        self.vm = vm
        avatar.configure(id: vm.id)
        name.text = vm.name
        name.font = Fonts.ui(.sansMedium, TypeScale.size(15.5))
        detail.text = vm.summary
        detail.font = Fonts.ui(.sans, TypeScale.size(12.5))
        trailing.text = vm.roomCount == 1 ? "1 room" : "\(vm.roomCount) rooms"
        trailing.font = Fonts.ui(.sansMedium, TypeScale.size(12))
        accessibilityLabel = [vm.name, vm.summary, vm.roomCount == 0 ? "No rooms" : "\(vm.roomCount) rooms"].joined(separator: ", ")
        accessibilityIdentifier = "bot-\(vm.id)"
        let dim: CGFloat = vm.archived ? 0.5 : 1
        [avatar, name, detail, trailing, chevron].forEach { $0.alpha = dim }
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let k = TypeScale.factor
        let side = (30 * k).rounded()
        avatar.frame = CGRect(x: 20, y: ((b.height - side) / 2).rounded(), width: side, height: side)
        chevron.frame = CGRect(x: b.width - 30, y: (b.height - 16) / 2, width: 16, height: 16)
        let trailingWidth = ceil(trailing.sizeThatFits(CGSize(width: 120, height: 20)).width)
        trailing.frame = CGRect(x: chevron.frame.minX - 10 - trailingWidth, y: (b.height - 18) / 2, width: trailingWidth, height: 18)
        let left = avatar.frame.maxX + 12
        let right = trailing.isHidden ? chevron.frame.minX - 10 : trailing.frame.minX - 10
        name.frame = CGRect(x: left, y: 10, width: max(0, right - left), height: 20)
        detail.frame = CGRect(x: left, y: 31, width: max(0, right - left), height: 17)
    }
}

/// A room's navigation header (issue #917, Unit 8): its title and the
/// overlapping avatars of its active participants. Tapping opens the
/// participant sheet.
final class RoomHeaderView: UIView {
    private let titleLabel = UILabel()
    private let avatars = RoomAvatarStackView()
    private let plus = UIImageView(image: UIImage(systemName: "person.badge.plus", withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .medium)))
    private var title = ""

    var onTap: (() -> Void)? {
        didSet {
            isUserInteractionEnabled = onTap != nil
            accessibilityTraits = onTap == nil ? [] : .button
        }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        titleLabel.textColor = Palette.text
        titleLabel.font = Fonts.ui(.sansSemibold, 17)
        titleLabel.lineBreakMode = .byTruncatingTail
        plus.tintColor = Palette.secondary
        plus.contentMode = .center
        plus.isHidden = true
        addSubview(avatars)
        addSubview(plus)
        addSubview(titleLabel)
        let tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
        addGestureRecognizer(tap)
        isAccessibilityElement = true
        accessibilityIdentifier = "room-header"
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(title: String, participants: [RoomParticipantVM]) {
        self.title = title
        titleLabel.text = title
        let seeds = RoomRules.avatarSeeds(participants, limit: 3)
        let activeCount = participants.filter(\.isActive).count
        avatars.configure(seeds: seeds, side: 22)
        avatars.isHidden = seeds.isEmpty
        plus.isHidden = !seeds.isEmpty
        accessibilityLabel = [
            title,
            activeCount == 0 ? "No participants" : activeCount == 1 ? "1 participant" : "\(activeCount) participants",
        ].joined(separator: ", ")
        invalidateIntrinsicContentSize()
        let size = intrinsicContentSize
        frame = CGRect(x: 0, y: 0, width: max(80, size.width), height: size.height)
        setNeedsLayout()
    }

    override var intrinsicContentSize: CGSize {
        let leading: CGFloat = avatars.isHidden ? 20 : avatars.intrinsicContentSize.width
        let titleWidth = min(220, ceil(titleLabel.sizeThatFits(CGSize(width: 220, height: 24)).width))
        return CGSize(width: leading + 6 + titleWidth, height: 40)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let leading: CGFloat = avatars.isHidden ? 20 : avatars.intrinsicContentSize.width
        let titleWidth = min(220, ceil(titleLabel.sizeThatFits(CGSize(width: 220, height: 24)).width))
        let total = leading + 6 + titleWidth
        let x = max(0, (bounds.width - total) / 2)
        if avatars.isHidden {
            plus.frame = CGRect(x: x, y: (bounds.height - 20) / 2, width: 20, height: 20)
        } else {
            avatars.frame = CGRect(x: x, y: (bounds.height - 22) / 2, width: leading, height: 22)
        }
        titleLabel.frame = CGRect(x: x + leading + 6, y: (bounds.height - 22) / 2, width: titleWidth, height: 22)
    }

    @objc private func tapped() { onTap?() }
}

/// A one-line note in place of rows (an empty room list or search).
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
