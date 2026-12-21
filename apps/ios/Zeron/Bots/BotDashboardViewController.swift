import UIKit

/// A bot's profile/home (issue #917, Unit 8): what tapping a bot in the
/// directory, a room's participant sheet or a search match opens.
///
/// One page per bot:
/// - **Profile** — avatar, name, handle, description (editable), binding and
///   where it runs.
/// - **Rooms** — every room the bot is an active participant of, with a CTA to
///   start a new room with it.
/// - **Tasks** / **Automations** / **Running** — the host's device-local
///   ledgers, as before. Ledgers are read on appear, on foreground and when a
///   synced row moves.
final class BotDashboardViewController: UIViewController, UICollectionViewDelegate {
    enum Section: Int, CaseIterable {
        case profile, rooms, tasks, automations, threads

        var title: String {
            switch self {
            case .profile: return "Profile"
            case .rooms: return "Rooms"
            case .tasks: return "Tasks"
            case .automations: return "Automations"
            case .threads: return "Running"
            }
        }

        var empty: String {
            switch self {
            case .profile: return ""
            case .rooms: return "No rooms yet."
            case .tasks: return "No open tasks."
            case .automations: return "No automations."
            case .threads: return "Nothing running."
            }
        }
    }

    enum Item: Hashable {
        case header(Section)
        case profile
        case room(String)
        case task(String)
        case automation(String)
        case thread(String)
        case empty(Section)
        case notice
    }

    private let app: AppModel
    let botId: String
    /// Open a room's transcript the way the app does everywhere else.
    var openChat: ((String) -> Void)?

    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!

    private var rooms: [SessionRowVM] = []
    private var tasks: [TaskSummary] = []
    private var automations: [AutomationSummary] = []
    private var threads: [BotThreadSummary] = []
    private var notice: String?
    private var loadCount = 0
    private var loadScheduled = false
    private var tokens: [AnyObject] = []
    private var foreground: NSObjectProtocol?

    private var bot: BotSummary? { app.botById(botId) }
    private var deviceId: String? { bot?.deviceId }
    private var deviceName: String { deviceId.map { app.deviceName($0) } ?? "" }

    init(app: AppModel, botId: String) {
        self.app = app
        self.botId = botId
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        view.accessibilityIdentifier = "bot-dashboard"
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.title = bot?.name ?? "Bot"
        navigationItem.subtitle = subtitle()
        navigationItem.rightBarButtonItem = UIBarButtonItem(
            image: UIImage(systemName: "info.circle"),
            primaryAction: UIAction { [weak self] _ in self?.showInfo() }
        )
        navigationItem.rightBarButtonItem?.accessibilityLabel = "Bot details"
        navigationItem.rightBarButtonItem?.accessibilityIdentifier = "bot-dashboard-info"

        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.backgroundColor = .clear
        config.showsSeparators = false
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.translatesAutoresizingMaskIntoConstraints = false
        collectionView.backgroundColor = .clear
        collectionView.contentInset = UIEdgeInsets(top: 4, left: 0, bottom: 28, right: 0)
        collectionView.delegate = self
        collectionView.accessibilityIdentifier = "bot-dashboard-list"
        view.addSubview(collectionView)
        NSLayoutConstraint.activate([
            collectionView.topAnchor.constraint(equalTo: view.topAnchor),
            collectionView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            collectionView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            collectionView.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])

        let header = UICollectionView.CellRegistration<BotDashboardHeaderCell, Section> { [weak self] cell, _, section in
            guard let self else { return }
            let action: String?
            let symbol: String?
            switch section {
            case .profile:
                action = "Edit description"
                symbol = "pencil"
            case .rooms:
                action = "Start a room"
                symbol = "plus"
            default:
                action = nil
                symbol = nil
            }
            cell.configure(title: section.title, count: self.count(for: section), action: action, symbol: symbol) { [weak self] in
                switch section {
                case .profile: self?.editDescription()
                case .rooms: self?.startRoom()
                default: break
                }
            }
        }
        let profile = UICollectionView.CellRegistration<BotProfileCell, String> { [weak self] cell, _, _ in
            guard let self, let bot = self.bot else { return }
            cell.configure(bot: bot, deviceName: self.deviceName)
        }
        let room = UICollectionView.CellRegistration<BotInfoRowCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.rooms.first(where: { $0.id == id }) else { return }
            let corner = SessionCell.corner(row)
            cell.configure(
                glyph: corner?.glyph ?? .dot(StatusTone.idle),
                title: row.title,
                subtitle: [row.projectName, row.timeLabel].joined(separator: " · "),
                trailing: corner?.word,
                tone: row.status == .errored ? Palette.danger : Palette.secondary,
                chevron: true
            )
            cell.accessibilityIdentifier = "bot-room-\(id)"
        }
        let task = UICollectionView.CellRegistration<BotInfoRowCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.tasks.first(where: { $0.taskId == id }) else { return }
            cell.configure(
                glyph: BotInfoFormat.taskGlyph(row),
                title: row.title,
                subtitle: BotInfoFormat.taskSubtitle(row),
                trailing: BotInfoFormat.taskWord(row.status),
                tone: row.status == "waitingUser" ? Palette.warning : Palette.secondary,
                chevron: true
            )
            cell.accessibilityIdentifier = "bot-dashboard-task-\(id)"
        }
        let automation = UICollectionView.CellRegistration<BotInfoAutomationCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.automations.first(where: { $0.automationId == id }) else { return }
            cell.configure(row: row, host: self.deviceName) { [weak self] paused in
                self?.setAutomation(id, paused: paused)
            }
            cell.accessibilityIdentifier = "bot-dashboard-automation-\(id)"
        }
        let thread = UICollectionView.CellRegistration<BotInfoRowCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.threads.first(where: { $0.threadId == id }) else { return }
            cell.configure(
                glyph: BotInfoFormat.threadGlyph(row.status),
                title: row.title.isEmpty ? "Thread" : row.title,
                subtitle: BotInfoFormat.threadSubtitle(row, deviceName: self.deviceName),
                trailing: BotInfoFormat.threadWord(row.status),
                tone: row.status == "failed" ? Palette.danger : Palette.secondary,
                chevron: true
            )
            cell.accessibilityIdentifier = "bot-dashboard-thread-\(id)"
        }
        let empty = UICollectionView.CellRegistration<BotInfoEmptyCell, Section> { cell, _, section in
            cell.configure(section.empty)
        }
        let noticeCell = UICollectionView.CellRegistration<BotInfoNoticeCell, String> { cell, _, text in
            cell.configure(text)
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            switch item {
            case let .header(section): return cv.dequeueConfiguredReusableCell(using: header, for: path, item: section)
            case .profile: return cv.dequeueConfiguredReusableCell(using: profile, for: path, item: "profile")
            case let .room(id): return cv.dequeueConfiguredReusableCell(using: room, for: path, item: id)
            case let .task(id): return cv.dequeueConfiguredReusableCell(using: task, for: path, item: id)
            case let .automation(id): return cv.dequeueConfiguredReusableCell(using: automation, for: path, item: id)
            case let .thread(id): return cv.dequeueConfiguredReusableCell(using: thread, for: path, item: id)
            case let .empty(section): return cv.dequeueConfiguredReusableCell(using: empty, for: path, item: section)
            case .notice: return cv.dequeueConfiguredReusableCell(using: noticeCell, for: path, item: self.notice ?? "")
            }
        }

        tokens.append(app.observe { [weak self] in self?.scheduleReload() })
        foreground = NotificationCenter.default.addObserver(
            forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main
        ) { [weak self] _ in
            self?.load()
        }
        load()
    }

    deinit {
        if let foreground { NotificationCenter.default.removeObserver(foreground) }
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        load()
    }

    // MARK: Reading

    private func scheduleReload() {
        guard !loadScheduled else { return }
        loadScheduled = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
            self?.loadScheduled = false
            self?.load()
        }
    }

    private func load() {
        rooms = app.rooms(ofBot: botId)
        apply()
        guard let client = app.client, let deviceId else { return }
        loadCount += 1
        let count = loadCount
        Task { @MainActor in
            async let tasks = try? client.listTasks(deviceId: deviceId, botId: self.botId, chatId: nil, open: true)
            async let automations = try? client.listAutomations(deviceId: deviceId, botId: self.botId, chatId: nil)
            async let threads = try? client.listBotThreads(deviceId: deviceId, botId: self.botId, chatId: nil)
            let (nextTasks, nextAutomations, nextThreads) = await (tasks, automations, threads)
            guard count == self.loadCount else { return }
            if nextTasks == nil, nextAutomations == nil, nextThreads == nil {
                self.notice = self.deviceName.isEmpty
                    ? "Couldn't read this bot's tasks and automations right now."
                    : "Couldn't reach \(self.deviceName) right now."
            } else {
                self.notice = nil
            }
            if let nextTasks { self.tasks = nextTasks }
            if let nextAutomations { self.automations = nextAutomations }
            if let nextThreads { self.threads = nextThreads.filter { !BotInfoFormat.settled($0.status) } }
            self.apply()
        }
    }

    // MARK: Actions

    /// Create a room on the bot's device and invite it (issue #917, Unit 8):
    /// the CTA that replaces the old implicit bot conversation.
    private func startRoom() {
        guard let bot else { return }
        Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                let chatId = try await self.app.createRoom(inviting: bot.botId, deviceId: bot.deviceId)
                self.load()
                self.openChat?(chatId)
            } catch {
                Toast.show("Couldn't start a room with \(bot.name).", in: self.view.window)
            }
        }
    }

    private func editDescription() {
        guard let bot else { return }
        let alert = UIAlertController(title: "Edit description", message: "A short line for rooms and the directory.", preferredStyle: .alert)
        alert.addTextField { field in
            field.text = bot.description ?? ""
            field.placeholder = "@\(bot.handle)"
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Save", style: .default) { [weak self] _ in
            let text = alert.textFields?.first?.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            guard let self else { return }
            Task { @MainActor in
                do {
                    try await self.app.setBotDescription(botId: bot.botId, description: text.isEmpty ? nil : text)
                    self.load()
                } catch {
                    Toast.show("Couldn't save the description.", in: self.view.window)
                }
            }
        })
        present(alert, animated: true)
    }

    private func showInfo() {
        guard let bot else { return }
        // The information sheet reads host ledgers scoped by a room or the
        // bot's legacy conversation; without either there is nothing to scope.
        guard let chatId = rooms.first?.id ?? bot.conversationChatId else {
            Toast.show("\(bot.name) has no room yet.", in: self.view.window)
            return
        }
        let info = BotInfoViewController(app: app, botId: botId, chatId: chatId)
        let nav = UINavigationController(rootViewController: info)
        nav.navigationBar.titleTextAttributes = [.font: Fonts.ui(.sansSemibold, 17), .foregroundColor: Palette.text]
        nav.navigationBar.tintColor = Palette.text
        if let sheet = nav.sheetPresentationController {
            sheet.detents = [.medium(), .large()]
            sheet.prefersGrabberVisible = true
            sheet.prefersScrollingExpandsWhenScrolledToEdge = false
        }
        info.openChat = { [weak self, weak nav] id in
            nav?.dismiss(animated: true) { self?.openChat?(id) }
        }
        present(nav, animated: true)
    }

    private func setAutomation(_ id: String, paused: Bool) {
        guard let client = app.client, let row = automations.first(where: { $0.automationId == id }) else { return }
        if let index = automations.firstIndex(where: { $0.automationId == id }) {
            automations[index].paused = paused
            apply()
        }
        let device = row.deviceId.isEmpty ? deviceId : row.deviceId
        guard let device, !device.isEmpty else { return }
        Task { @MainActor in
            do {
                let updated = try await client.setAutomationPaused(deviceId: device, automationId: id, paused: paused)
                if let index = self.automations.firstIndex(where: { $0.automationId == id }) {
                    self.automations[index] = updated
                    self.apply()
                }
            } catch {
                NSLog("automation \(paused ? "pause" : "resume") failed: \(error)")
                UINotificationFeedbackGenerator().notificationOccurred(.error)
                self.notice = paused ? "Couldn't pause this automation" : "Couldn't resume this automation"
                self.apply()
            }
            self.load()
        }
    }

    // MARK: Rendering

    private var runningThreads: [BotThreadSummary] {
        BotThreadFilter.loose(threads, tasks: tasks)
    }

    private func count(for section: Section) -> Int? {
        switch section {
        case .profile: return nil
        case .rooms: return rooms.isEmpty ? nil : rooms.count
        case .tasks: return tasks.isEmpty ? nil : tasks.count
        case .automations: return automations.isEmpty ? nil : automations.count
        case .threads: return runningThreads.isEmpty ? nil : runningThreads.count
        }
    }

    private func subtitle() -> String {
        guard let bot else { return "" }
        var parts: [String] = []
        if !bot.handle.isEmpty { parts.append("@" + bot.handle) }
        if !bot.harness.isEmpty { parts.append(bot.harness) }
        if !deviceName.isEmpty { parts.append(deviceName) }
        if bot.archived { parts.append("archived") }
        return parts.joined(separator: " · ")
    }

    private func apply() {
        navigationItem.title = bot?.name ?? "Bot"
        navigationItem.subtitle = subtitle()
        var snapshot = NSDiffableDataSourceSnapshot<Section, Item>()
        for section in Section.allCases {
            snapshot.appendSections([section])
            var items: [Item] = [.header(section)]
            switch section {
            case .profile:
                if bot != nil { items.append(.profile) }
            case .rooms:
                items += rooms.map { .room($0.id) }
                if rooms.isEmpty { items.append(.empty(section)) }
            case .tasks:
                if notice != nil { items.append(.notice) }
                items += tasks.map { .task($0.taskId) }
                if tasks.isEmpty { items.append(.empty(section)) }
            case .automations:
                items += automations.map { .automation($0.automationId) }
                if automations.isEmpty { items.append(.empty(section)) }
            case .threads:
                items += runningThreads.map { .thread($0.threadId) }
                if runningThreads.isEmpty { items.append(.empty(section)) }
            }
            snapshot.appendItems(items, toSection: section)
        }
        dataSource.apply(snapshot, animatingDifferences: view.window != nil)
    }

    // MARK: Selection

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        switch dataSource.itemIdentifier(for: indexPath) {
        case .room, .task, .thread: return true
        default: return false
        }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        switch dataSource.itemIdentifier(for: indexPath) {
        case let .room(id):
            openChat?(id)
        case let .task(id):
            guard let task = tasks.first(where: { $0.taskId == id }) else { return }
            let detail = TaskDetailViewController(app: app, task: task)
            detail.openChat = { [weak self] chatId in self?.openChat?(chatId) }
            navigationController?.pushViewController(detail, animated: true)
        case let .thread(id):
            guard let thread = threads.first(where: { $0.threadId == id }) else { return }
            openChat?(thread.childChatId)
        default:
            break
        }
    }
}

// MARK: - Cells

/// A section's name and how many rows it holds, with an optional trailing
/// action (`Start a room`, `Edit description`).
final class BotDashboardHeaderCell: UICollectionViewListCell {
    static var height: CGFloat { (42 * TypeScale.factor).rounded() }
    private let title = UILabel()
    private let count = UILabel()
    private let add = UIButton(type: .system)
    private var onAdd: (() -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.textColor = Palette.secondary
        count.textColor = Palette.tertiary
        add.tintColor = Palette.accent
        add.addAction(UIAction { [weak self] _ in self?.onAdd?() }, for: .touchUpInside)
        add.isHidden = true
        for view in [title, count, add] as [UIView] { contentView.addSubview(view) }
        var bg = UIBackgroundConfiguration.clear()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        accessibilityTraits = .header
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(title text: String, count number: Int?, action: String?, symbol: String? = "plus", onAction: @escaping () -> Void) {
        title.text = text
        title.font = Fonts.ui(.sansSemibold, TypeScale.size(13.5))
        count.text = number.map(String.init)
        count.isHidden = number == nil
        count.font = Fonts.ui(.monoMedium, TypeScale.size(12))
        onAdd = onAction
        add.isHidden = action == nil
        add.setImage(UIImage(systemName: symbol ?? "plus", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold)), for: .normal)
        add.accessibilityLabel = action
        add.accessibilityIdentifier = action == nil ? nil : (symbol == "pencil" ? "bot-edit-description" : "bot-start-room")
        accessibilityLabel = number.map { "\(text), \($0)" } ?? text
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let h: CGFloat = 20
        let y = b.height - h - 6
        let addSide: CGFloat = add.isHidden ? 0 : 28
        if !add.isHidden {
            add.frame = CGRect(x: b.width - 20 - addSide, y: (b.height - addSide) / 2, width: addSide, height: addSide)
        }
        let tw = ceil(title.sizeThatFits(b.size).width)
        title.frame = CGRect(x: 20, y: y, width: min(tw, b.width - 60 - addSide), height: h)
        let cw = ceil(count.sizeThatFits(b.size).width)
        count.frame = CGRect(x: title.frame.maxX + 7, y: y, width: cw, height: h)
    }
}

/// The bot profile card: wash avatar, name and handle, description, and the
/// binding / device it runs on, with an Edit action.
final class BotProfileCell: UICollectionViewListCell {
    static var height: CGFloat { (120 * TypeScale.factor).rounded() }
    private let avatar = WavesAvatarView()
    private let name = UILabel()
    private let handleLine = UILabel()
    private let summary = UILabel()
    private let meta = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        name.textColor = Palette.text
        handleLine.textColor = Palette.secondary
        summary.textColor = Palette.text
        meta.textColor = Palette.tertiary
        summary.numberOfLines = 2
        for view in [avatar, name, handleLine, summary, meta] as [UIView] { contentView.addSubview(view) }
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(bot: BotSummary, deviceName: String) {
        avatar.configure(id: bot.botId)
        name.text = bot.name
        name.font = Fonts.ui(.sansSemibold, TypeScale.size(17))
        handleLine.text = ["@\(bot.handle)", bot.harness, deviceName].filter { !$0.isEmpty }.joined(separator: " · ")
        handleLine.font = Fonts.ui(.monoMedium, TypeScale.size(12))
        let description = bot.description?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        summary.text = description.isEmpty ? "No description yet — add one so rooms know what this bot does." : description
        summary.font = Fonts.ui(.sans, TypeScale.size(13.5))
        summary.textColor = description.isEmpty ? Palette.tertiary : Palette.text
        var parts: [String] = []
        if let model = bot.model { parts.append(model) }
        if bot.archived { parts.append("archived") }
        meta.text = parts.joined(separator: " · ")
        meta.font = Fonts.ui(.sans, TypeScale.size(12))
        accessibilityIdentifier = "bot-profile-card"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let k = TypeScale.factor
        let side = (46 * k).rounded()
        avatar.frame = CGRect(x: 20, y: 14, width: side, height: side)
        let left = avatar.frame.maxX + 12
        let right = b.width - 20
        name.frame = CGRect(x: left, y: 12, width: max(0, right - left), height: 22)
        handleLine.frame = CGRect(x: left, y: 34, width: max(0, right - left), height: 16)
        summary.frame = CGRect(x: 20, y: 68, width: max(0, b.width - 40), height: 32)
        meta.frame = CGRect(x: 20, y: 100, width: max(0, b.width - 40), height: 16)
    }
}
