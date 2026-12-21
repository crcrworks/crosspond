import UIKit

/// The room participants sheet (issue #917, Unit 8): reached by tapping the
/// avatar stack in a room's header. Lists who takes part (active and invited),
/// lets the person invite another bot, leave/kick a bot, open its profile, and
/// shows the room's work (open tasks and running threads).
final class RoomParticipantsViewController: UIViewController, UICollectionViewDelegate {
    enum Section: Int, CaseIterable {
        case participants, invite, work
        var title: String {
            switch self {
            case .participants: return "Participants"
            case .invite: return "Invite a bot"
            case .work: return "Room work"
            }
        }
        var empty: String {
            switch self {
            case .participants: return "No bots in this room yet."
            case .invite: return "Every live bot is already here."
            case .work: return "Nothing running in this room."
            }
        }
    }

    enum Item: Hashable {
        case header(Section)
        case participant(String)
        case invite(String)
        case task(String)
        case thread(String)
        case empty(Section)
    }

    private let app: AppModel
    let chatId: String
    var onOpenBot: ((String) -> Void)?
    var onOpenChat: ((String) -> Void)?

    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!
    private var participants: [RoomParticipantVM] = []
    private var candidates: [BotSummary] = []
    private var tasks: [TaskSummary] = []
    private var threads: [BotThreadSummary] = []
    private var tokens: [AnyObject] = []
    private var loadCount = 0

    init(app: AppModel, chatId: String) {
        self.app = app
        self.chatId = chatId
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        view.accessibilityIdentifier = "room-participants"
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.title = app.row(chatId)?.title ?? "Room"
        navigationItem.subtitle = "Participants"
        navigationItem.rightBarButtonItem = UIBarButtonItem(
            image: UIImage(systemName: "plus"),
            primaryAction: UIAction { [weak self] _ in self?.inviteFirstCandidate() }
        )
        navigationItem.rightBarButtonItem?.accessibilityLabel = "Invite a bot"
        navigationItem.rightBarButtonItem?.accessibilityIdentifier = "room-invite"
        if navigationController?.viewControllers.first === self {
            navigationItem.leftBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
                self?.dismiss(animated: true)
            })
        }
        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.backgroundColor = .clear
        config.showsSeparators = false
        config.trailingSwipeActionsConfigurationProvider = { [weak self] path in
            self?.trailingSwipe(path)
        }
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.translatesAutoresizingMaskIntoConstraints = false
        collectionView.backgroundColor = .clear
        collectionView.delegate = self
        collectionView.accessibilityIdentifier = "room-participants-list"
        view.addSubview(collectionView)
        NSLayoutConstraint.activate([
            collectionView.topAnchor.constraint(equalTo: view.topAnchor),
            collectionView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            collectionView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            collectionView.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])

        let header = UICollectionView.CellRegistration<BotInfoHeaderCell, Section> { [weak self] cell, _, section in
            cell.configure(title: section.title, count: self?.count(for: section))
        }
        let participant = UICollectionView.CellRegistration<RoomParticipantCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.participants.first(where: { $0.botId == id }) else { return }
            let bot = self.app.botById(id)
            let description = bot?.description?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let detail = description.isEmpty ? "@\(bot?.handle ?? id)" : description
            cell.configure(row: row, detail: detail)
        }
        let invite = UICollectionView.CellRegistration<BotDirectoryCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.app.botDirectoryRow(id) else { return }
            cell.configure(row)
        }
        let task = UICollectionView.CellRegistration<BotInfoRowCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.tasks.first(where: { $0.taskId == id }) else { return }
            cell.configure(glyph: BotInfoFormat.taskGlyph(row), title: row.title, subtitle: BotInfoFormat.taskSubtitle(row), trailing: BotInfoFormat.taskWord(row.status), tone: row.status == "waitingUser" ? Palette.warning : Palette.secondary, chevron: true)
            cell.accessibilityIdentifier = "room-task-\(id)"
        }
        let thread = UICollectionView.CellRegistration<BotInfoRowCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.threads.first(where: { $0.threadId == id }) else { return }
            cell.configure(glyph: BotInfoFormat.threadGlyph(row.status), title: row.title.isEmpty ? "Thread" : row.title, subtitle: BotInfoFormat.threadSubtitle(row, deviceName: self.app.deviceName(self.app.row(self.chatId)?.deviceId ?? "")), trailing: BotInfoFormat.threadWord(row.status), tone: row.status == "failed" ? Palette.danger : Palette.secondary, chevron: true)
            cell.accessibilityIdentifier = "room-thread-\(id)"
        }
        let empty = UICollectionView.CellRegistration<BotInfoEmptyCell, Section> { cell, _, section in
            cell.configure(section.empty)
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            switch item {
            case let .header(section): return cv.dequeueConfiguredReusableCell(using: header, for: path, item: section)
            case let .participant(id): return cv.dequeueConfiguredReusableCell(using: participant, for: path, item: id)
            case let .invite(id): return cv.dequeueConfiguredReusableCell(using: invite, for: path, item: id)
            case let .task(id): return cv.dequeueConfiguredReusableCell(using: task, for: path, item: id)
            case let .thread(id): return cv.dequeueConfiguredReusableCell(using: thread, for: path, item: id)
            case let .empty(section): return cv.dequeueConfiguredReusableCell(using: empty, for: path, item: section)
            }
        }
        tokens.append(app.observe { [weak self] in self?.load() })
        load()
    }

    private func count(for section: Section) -> Int? {
        switch section {
        case .participants: return participants.filter(\.isActive).count
        case .invite: return candidates.count
        case .work: return tasks.count + threads.count
        }
    }

    private func load() {
        let row = app.row(chatId)
        let mapped = row.map(RoomRules.participants) ?? []
        participants = mapped.filter(\.isActive)
        candidates = RoomRules.inviteCandidates(bots: app.bots, participants: mapped)
        let deviceId = row?.deviceId ?? ""
        guard let client = app.client, !deviceId.isEmpty else {
            tasks = []
            threads = []
            apply()
            return
        }
        loadCount += 1
        let count = loadCount
        Task { @MainActor [weak self] in
            guard let self else { return }
            async let tasks = try? client.listTasks(deviceId: deviceId, botId: nil, chatId: self.chatId, open: true)
            async let threads = try? client.listBotThreads(deviceId: deviceId, botId: nil, chatId: self.chatId)
            let (nextTasks, nextThreads) = await (tasks, threads)
            guard count == self.loadCount else { return }
            self.tasks = nextTasks ?? []
            self.threads = (nextThreads ?? []).filter { !BotInfoFormat.settled($0.status) }
            self.apply()
        }
    }

    private func apply() {
        var snapshot = NSDiffableDataSourceSnapshot<Section, Item>()
        for section in Section.allCases {
            snapshot.appendSections([section])
            var items: [Item] = [.header(section)]
            switch section {
            case .participants:
                items += participants.map { .participant($0.botId) }
                if participants.isEmpty { items.append(.empty(section)) }
            case .invite:
                items += candidates.map { .invite($0.botId) }
                if candidates.isEmpty { items.append(.empty(section)) }
            case .work:
                items += tasks.map { .task($0.taskId) }
                items += threads.map { .thread($0.threadId) }
                if tasks.isEmpty && threads.isEmpty { items.append(.empty(section)) }
            }
            snapshot.appendItems(items, toSection: section)
        }
        dataSource.apply(snapshot, animatingDifferences: view.window != nil)
    }

    private func inviteFirstCandidate() {
        guard let first = candidates.first else { return }
        invite(first.botId)
    }

    private func invite(_ botId: String) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                try await self.app.inviteParticipant(chatId: self.chatId, botId: botId)
                self.load()
            } catch {
                Toast.show("Couldn't invite this bot.", in: self.view.window)
            }
        }
    }

    private func participant(_ id: String) -> RoomParticipantVM? {
        participants.first { $0.botId == id }
    }

    private func trailingSwipe(_ path: IndexPath) -> UISwipeActionsConfiguration? {
        guard case let .participant(id) = dataSource.itemIdentifier(for: path), let row = participant(id), row.isActive else { return nil }
        let leave = UIContextualAction(style: .normal, title: "Leave") { [weak self] _, _, done in
            guard let self else { return done(false) }
            Task { @MainActor in
                do { try await self.app.leaveParticipant(chatId: self.chatId, botId: id); self.load() } catch { Toast.show("Couldn't make \(row.name) leave.", in: self.view.window) }
            }
            done(true)
        }
        leave.backgroundColor = Palette.secondary
        let kick = UIContextualAction(style: .destructive, title: "Kick") { [weak self] _, _, done in
            guard let self else { return done(false) }
            Task { @MainActor in
                do { try await self.app.kickParticipant(chatId: self.chatId, botId: id); self.load() } catch { Toast.show("Couldn't remove \(row.name).", in: self.view.window) }
            }
            done(true)
        }
        kick.backgroundColor = Palette.danger
        return UISwipeActionsConfiguration(actions: [kick, leave])
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        switch dataSource.itemIdentifier(for: indexPath) {
        case let .participant(id):
            openBot(id)
        case let .invite(id):
            invite(id)
        case let .task(id):
            guard let task = tasks.first(where: { $0.taskId == id }) else { return }
            let detail = TaskDetailViewController(app: app, task: task)
            detail.openChat = { [weak self] chatId in self?.openChat(chatId) }
            navigationController?.pushViewController(detail, animated: true)
        case let .thread(id):
            guard let thread = threads.first(where: { $0.threadId == id }) else { return }
            openChat(thread.childChatId)
        default:
            break
        }
    }

    private func openBot(_ id: String) {
        if let onOpenBot { return onOpenBot(id) }
        let profile = BotDashboardViewController(app: app, botId: id)
        profile.openChat = { [weak self] chatId in self?.openChat(chatId) }
        navigationController?.pushViewController(profile, animated: true)
    }

    private func openChat(_ id: String) {
        if let onOpenChat { return onOpenChat(id) }
        navigationController?.pushViewController(SessionViewController(app: app, chatId: id) ?? UIViewController(), animated: true)
    }
}

/// A participant row: wash avatar, name over description/handle, and status.
final class RoomParticipantCell: UICollectionViewListCell {
    static var height: CGFloat { (56 * TypeScale.factor).rounded() }
    private let avatar = WavesAvatarView()
    private let name = UILabel()
    private let detail = UILabel()
    private let status = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        name.textColor = Palette.text
        detail.textColor = Palette.tertiary
        status.textColor = Palette.secondary
        status.textAlignment = .right
        for v in [avatar, name, detail, status] as [UIView] { contentView.addSubview(v) }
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

    func configure(row: RoomParticipantVM, detail detailText: String) {
        avatar.configure(id: row.botId)
        name.text = row.name
        name.font = Fonts.ui(.sansMedium, TypeScale.size(14.5))
        detail.text = detailText
        detail.font = Fonts.ui(.sans, TypeScale.size(12.5))
        status.text = row.statusLabel
        status.font = Fonts.ui(.sansMedium, TypeScale.size(12))
        status.textColor = row.status == "invited" ? Palette.warning : row.status == "kicked" ? Palette.danger : Palette.secondary
        accessibilityLabel = "\(row.name), \(row.statusLabel), \(detailText)"
        accessibilityIdentifier = "room-participant-\(row.botId)"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let side = (30 * TypeScale.factor).rounded()
        avatar.frame = CGRect(x: 20, y: ((b.height - side) / 2).rounded(), width: side, height: side)
        let left = avatar.frame.maxX + 12
        let sw = ceil(status.sizeThatFits(CGSize(width: 120, height: 20)).width)
        status.frame = CGRect(x: b.width - 18 - sw, y: (b.height - 18) / 2, width: sw, height: 18)
        let right = status.frame.minX - 10
        name.frame = CGRect(x: left, y: 9, width: max(0, right - left), height: 19)
        detail.frame = CGRect(x: left, y: 29, width: max(0, right - left), height: 17)
    }
}
