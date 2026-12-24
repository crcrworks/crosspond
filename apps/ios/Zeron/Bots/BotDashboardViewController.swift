import UIKit

/// The Bot Dashboard (issue #425, brought to iOS by #496): what tapping a
/// bot's row opens, instead of one fixed conversation.
///
/// One page per bot, four sections:
///
/// - **Conversations** — the chats the person talks to the bot in: its main
///   conversation first, then the ones made with the `+`. Every row opens its
///   transcript; the `+` in the section header makes one more
///   (`NewBotChat`, issue #180) and opens it.
/// - **Tasks** — what the bot still owes (the host's open task ledger).
/// - **Automations** — its standing wirings, with the person's pause.
/// - **Threads** — what it is running now.
///
/// Conversations are synced registry rows, so the card is there even when the
/// bot's device is asleep; tasks, automations and threads are device-local
/// host state and say when the host could not be read. Nothing polls: the
/// ledgers are read when the page appears, when the app returns to the
/// foreground, and when a synced row moves (the mobile MVP refresh model,
/// ADR 0030). The gear opens the bot's older information sheet
/// (`BotInfoViewController`, issue #140), which is where the archive of
/// settled threads and the waits it holds still live.
final class BotDashboardViewController: UIViewController, UICollectionViewDelegate {
    enum Section: Int, CaseIterable {
        case conversations, tasks, automations, threads

        var title: String {
            switch self {
            case .conversations: return "Conversations"
            case .tasks: return "Tasks"
            case .automations: return "Automations"
            case .threads: return "Running"
            }
        }

        var empty: String {
            switch self {
            case .conversations: return BotDashboardFormat.noConversations
            case .tasks: return BotDashboardFormat.noTasks
            case .automations: return BotDashboardFormat.noAutomations
            case .threads: return "Nothing running."
            }
        }
    }

    enum Item: Hashable {
        case header(Section)
        case conversation(String)
        case task(String)
        case automation(String)
        case thread(String)
        case empty(Section)
        case notice
    }

    private let app: AppModel
    let botId: String

    /// Open a chat's transcript the way the app does everywhere else (push
    /// above the Dashboard on iPhone, in the main column on iPad).
    var openChat: ((String) -> Void)?

    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!

    private var conversations: [BotConversationSummary] = []
    private var tasks: [TaskSummary] = []
    private var automations: [AutomationSummary] = []
    private var threads: [BotThreadSummary] = []
    private var notice: String?
    /// A `+` is in flight: the second press while one is pending makes no
    /// second call (the same rule the desktop's `+` keeps).
    private var making = false
    private var loadCount = 0
    private var loadScheduled = false
    private var tokens: [AnyObject] = []
    private var foreground: NSObjectProtocol?

    private var bot: BotSummary? { app.client?.bot(botId: botId) }
    private var deviceId: String? { bot?.deviceId }
    private var deviceName: String { deviceId.map { app.deviceName($0) } ?? "" }
    /// The main conversation's id, so a row's place never comes from its
    /// title — the bot's row is the only truth.
    private var mainChatId: String? { bot?.conversationChatId }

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
            cell.configure(
                title: section.title,
                count: self.count(for: section),
                action: section == .conversations ? "New conversation" : nil
            ) { [weak self] in
                self?.newConversation()
            }
        }
        let conversation = UICollectionView.CellRegistration<BotInfoRowCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.conversations.first(where: { $0.chatId == id }) else { return }
            cell.configure(
                glyph: BotDashboardFormat.conversationGlyph(indicator: row.indicator, unseen: row.unseen),
                title: BotDashboardFormat.conversationTitle(row),
                subtitle: BotDashboardFormat.conversationSubtitle(row, deviceName: self.app.deviceName(row.deviceId)),
                trailing: BotDashboardFormat.conversationWord(row),
                tone: row.indicator == .errored ? Palette.danger : Palette.secondary,
                chevron: true
            )
            cell.accessibilityLabel = BotDashboardFormat.conversationAccessibilityLabel(row)
            cell.accessibilityIdentifier = "bot-dashboard-chat-\(id)"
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
            case let .conversation(id): return cv.dequeueConfiguredReusableCell(using: conversation, for: path, item: id)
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
        // A chat opened above this page changed what it shows (unseen, a
        // status): re-read both the synced rows and the host's ledgers.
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

    /// Conversations always come from the synced workspace (never the host);
    /// the three ledgers are separate calls, so one that fails (a sleeping
    /// host) keeps what the others answered rather than blanking the page.
    private func load() {
        guard let client = app.client else {
            conversations = []
            notice = nil
            apply()
            return
        }
        // Empty chats take no row until their first message, as on desktop
        // (`visible_chats_of`, issue #672): `+` reopens one instead.
        conversations = client.botConversations(botId: botId).filter { !$0.empty }
        guard let deviceId else {
            notice = "This bot isn't in the workspace yet."
            apply()
            return
        }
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

    /// One more conversation of the bot, then open it: the same `NewBotChat`
    /// the desktop's Dashboard and sidebar `+` call (issue #180).
    private func newConversation() {
        guard !making else { return }
        guard let bot else { return }
        making = true
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
        app.newBotConversation(botId: bot.botId) { [weak self] chatId in
            guard let self else { return }
            self.making = false
            guard let chatId else {
                Toast.show("Couldn't start a conversation with \(bot.name).", in: self.view.window)
                return
            }
            self.load()
            self.openChat?(chatId)
            // Opening in the main column on iPad does not push here; the list
            // still follows the row once it arrives.
            self.scheduleReload()
        }
    }

    private func showInfo() {
        guard let bot else { return }
        // The info sheet is scoped by a conversation; a bot with none yet
        // makes its main one first (the same `OpenBotConversation` the row
        // used to call), so the sheet always has one to read the ledgers by.
        let chatId = bot.conversationChatId
        let present: (String) -> Void = { [weak self] chatId in
            guard let self else { return }
            let info = BotInfoViewController(app: self.app, botId: self.botId, chatId: chatId)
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
            self.present(nav, animated: true)
        }
        if let chatId {
            present(chatId)
            return
        }
        app.openBotConversation(botId: botId) { [weak self] chatId in
            guard let self else { return }
            if let chatId {
                present(chatId)
            } else {
                Toast.show("Couldn't open \(bot.name)'s details.", in: self.view.window)
            }
        }
    }

    /// The person's pause, asked of the device that fires the automation; the
    /// row it answers with is what the page shows.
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
        case .conversations: return conversations.count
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
            case .conversations:
                items += conversations.map { .conversation($0.chatId) }
                if conversations.isEmpty { items.append(.empty(section)) }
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
        case .conversation, .task, .thread: return true
        default: return false
        }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        switch dataSource.itemIdentifier(for: indexPath) {
        case let .conversation(id):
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

/// A section's name and how many rows it holds, plus — on Conversations — the
/// `+` that makes one more.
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
        add.setImage(UIImage(systemName: "plus", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold)), for: .normal)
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

    func configure(title text: String, count number: Int?, action: String?, onAction: @escaping () -> Void) {
        title.text = text
        title.font = Fonts.ui(.sansSemibold, TypeScale.size(13.5))
        count.text = number.map(String.init)
        count.isHidden = number == nil
        count.font = Fonts.ui(.monoMedium, TypeScale.size(12))
        onAdd = onAction
        add.isHidden = action == nil
        add.accessibilityLabel = action
        add.accessibilityIdentifier = action == nil ? nil : "bot-dashboard-new-chat"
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
