import UIKit

/// A bot's information surface (issue #140): the mobile equivalent of the
/// desktop right sidebar in a bot's context, opened from its conversation.
/// One sheet, five sections — running child threads, open tasks, automations,
/// the waits it holds, and the archive of settled threads — read from the
/// typed host ledgers the mobile FFI exposes (`list_bot_threads`,
/// `list_tasks`, `list_automations`, `list_reply_expectations`).
///
/// This is operational visibility, not settings: threads and tasks open their
/// transcript / read-only detail, and the one write is an automation's
/// pause/resume through `SetAutomationPaused`. Nothing here polls; ledgers are
/// read when the sheet opens, when the app returns to the foreground, when the
/// bot's conversation row moves, and after a pause this sheet made (the mobile
/// MVP refresh model, ADR 0030).
final class BotInfoViewController: UIViewController, UICollectionViewDelegate {
    enum Section: Int, CaseIterable {
        case running, tasks, automations, waiting, archive

        var title: String {
            switch self {
            case .running: "Running"
            case .tasks: "Tasks"
            case .automations: "Automations"
            case .waiting: "Waiting"
            case .archive: "Archive"
            }
        }

        var empty: String {
            switch self {
            case .running: "No threads running."
            case .tasks: "No open tasks."
            case .automations: "No automations."
            case .waiting: "Nothing is waiting."
            case .archive: "No settled threads yet."
            }
        }
    }

    enum Item: Hashable {
        case header(Section)
        case thread(String)
        case task(String)
        case automation(String)
        case wait(String)
        case empty(Section)
        case notice
    }

    private let app: AppModel
    let chatId: String
    private let botId: String

    /// Dismiss the sheet, then open a chat's transcript the way the app does
    /// everywhere else.
    var openChat: ((String) -> Void)?

    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!

    private var threads: [BotThreadSummary] = []
    private var tasks: [TaskSummary] = []
    private var automations: [AutomationSummary] = []
    private var waits: [BotInfoFormat.Wait] = []
    private var notice: String?
    private var loadCount = 0
    private var loadScheduled = false
    private var tokens: [AnyObject] = []
    private var foreground: NSObjectProtocol?

    private var scope: BotLedgerScope? { app.client?.botLedgerScope(botId: botId) }
    private var bot: BotSummary? { app.client?.bot(botId: botId) }
    private var deviceId: String? { scope?.deviceId ?? bot?.deviceId }
    private var ledgerChat: String { scope?.chatId ?? chatId }
    private var deviceName: String { deviceId.map { app.deviceName($0) } ?? "" }

    init(app: AppModel, botId: String, chatId: String) {
        self.app = app
        self.botId = botId
        self.chatId = chatId
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.title = bot?.name ?? app.session(chatId)?.title ?? "Bot"
        navigationItem.subtitle = subtitle()
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        view.accessibilityIdentifier = "bot-info"

        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.backgroundColor = .clear
        config.showsSeparators = false
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.translatesAutoresizingMaskIntoConstraints = false
        collectionView.backgroundColor = .clear
        collectionView.contentInset = UIEdgeInsets(top: 4, left: 0, bottom: 28, right: 0)
        collectionView.delegate = self
        collectionView.accessibilityIdentifier = "bot-info-list"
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
            cell.accessibilityIdentifier = "bot-info-thread-\(id)"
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
            cell.accessibilityIdentifier = "bot-info-task-\(id)"
        }
        let automation = UICollectionView.CellRegistration<BotInfoAutomationCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.automations.first(where: { $0.automationId == id }) else { return }
            cell.configure(row: row, host: self.deviceName) { [weak self] paused in
                self?.setAutomation(id, paused: paused)
            }
            cell.accessibilityIdentifier = "bot-info-automation-\(id)"
        }
        let wait = UICollectionView.CellRegistration<BotInfoRowCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.waits.first(where: { $0.id == id }) else { return }
            cell.configure(
                glyph: .dot(row.overdue ? Palette.danger : Palette.warning),
                title: row.title,
                subtitle: row.detail,
                trailing: nil,
                tone: Palette.secondary,
                chevron: row.kind.isNavigable
            )
            cell.accessibilityIdentifier = "bot-info-wait-\(id)"
        }
        let empty = UICollectionView.CellRegistration<BotInfoEmptyCell, Section> { cell, _, section in
            cell.configure(section.empty)
        }
        let notice = UICollectionView.CellRegistration<BotInfoNoticeCell, String> { cell, _, text in
            cell.configure(text)
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            switch item {
            case let .header(section): return cv.dequeueConfiguredReusableCell(using: header, for: path, item: section)
            case let .thread(id): return cv.dequeueConfiguredReusableCell(using: thread, for: path, item: id)
            case let .task(id): return cv.dequeueConfiguredReusableCell(using: task, for: path, item: id)
            case let .automation(id): return cv.dequeueConfiguredReusableCell(using: automation, for: path, item: id)
            case let .wait(id): return cv.dequeueConfiguredReusableCell(using: wait, for: path, item: id)
            case let .empty(section): return cv.dequeueConfiguredReusableCell(using: empty, for: path, item: section)
            case .notice: return cv.dequeueConfiguredReusableCell(using: notice, for: path, item: self.notice ?? "")
            }
        }

        tokens.append(app.observe { [weak self] in self?.scheduleReload() })
        tokens.append(app.observeSession(chatId) { [weak self] in self?.scheduleReload() })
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
        // Coming back (a task's detail popped, the app foregrounded): the
        // ledgers are cheap and idempotent, so read them again.
        load()
    }

    // MARK: Reading the ledgers

    private func scheduleReload() {
        guard !loadScheduled else { return }
        loadScheduled = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
            self?.loadScheduled = false
            self?.load()
        }
    }

    /// Read every ledger the sheet shows, then rebuild. The four calls are
    /// separate: one failing (a sleeping host) keeps the rows the others
    /// returned rather than blanking the sheet.
    private func load() {
        guard let client = app.client, let deviceId else {
            notice = "This bot's ledgers are unavailable on this phone."
            apply()
            return
        }
        let chat = ledgerChat
        loadCount += 1
        let count = loadCount
        Task { @MainActor in
            // Threads belong to the chat this sheet was opened from (its
            // parent, or a chip anchored there), not the bot's main chat when
            // this is an additional chat (issue #651).
            let threads = try? await client.listBotThreads(deviceId: deviceId, botId: botId, chatId: chatId)
            let tasks = try? await client.listTasks(deviceId: deviceId, botId: botId, chatId: chat, open: true)
            let automations = try? await client.listAutomations(deviceId: deviceId, botId: botId, chatId: chat)
            let expectations = try? await client.listReplyExpectations(deviceId: deviceId, chatId: chat, includeClosed: false, limit: 100)
            guard count == self.loadCount else { return }
            if threads == nil, tasks == nil, automations == nil, expectations == nil {
                self.notice = self.deviceName.isEmpty
                    ? "Couldn't read this bot's ledgers right now."
                    : "Couldn't reach \(self.deviceName) right now."
            } else {
                self.notice = nil
            }
            if let threads { self.threads = BotThreadFilter.threads(threads, for: self.chatId) }
            if let tasks { self.tasks = tasks }
            if let automations { self.automations = automations }
            if let expectations { self.waits = self.waitRows(from: expectations, threads: self.threads, tasks: self.tasks) }
            self.apply()
        }
    }

    /// An open reply expectation is the bot waiting on another bot (or another
    /// bot waiting on it); a `waitingUser` task and an `awaitingInput` thread
    /// are the bot waiting on the person. Oldest first: the longest wait is
    /// the one to look at.
    private func waitRows(
        from expectations: [ReplyExpectationSummary],
        threads: [BotThreadSummary],
        tasks: [TaskSummary]
    ) -> [BotInfoFormat.Wait] {
        var rows = expectations.filter { $0.status == "pending" }.map { expectation in
            BotInfoFormat.replyWait(expectation, botId: botId) { id in
                app.client?.bot(botId: id)?.handle ?? id
            }
        }
        let waitingTasks = tasks.filter { $0.status == "waitingUser" }
        rows += waitingTasks.map(BotInfoFormat.taskWait)
        // A thread a waiting task holds is that task's row already.
        let held = Set(waitingTasks.flatMap { $0.threads.map(\.chatId) })
        rows += threads
            .filter { $0.status == "awaitingInput" && !held.contains($0.childChatId) }
            .map { BotInfoFormat.threadWait($0, deviceName: deviceName) }
        return rows.sorted { $0.since < $1.since }
    }

    // MARK: Rendering

    private var runningThreads: [BotThreadSummary] {
        BotThreadFilter.loose(
            threads.filter { !BotInfoFormat.settled($0.status) },
            tasks: tasks
        )
    }

    private var settledThreads: [BotThreadSummary] {
        threads
            .filter { BotInfoFormat.settled($0.status) }
            .sorted { ($0.settledAtMs ?? $0.createdAtMs) > ($1.settledAtMs ?? $1.createdAtMs) }
    }

    private func apply() {
        navigationItem.title = bot?.name ?? app.session(chatId)?.title ?? "Bot"
        navigationItem.subtitle = subtitle()
        var snapshot = NSDiffableDataSourceSnapshot<Section, Item>()
        for section in Section.allCases {
            snapshot.appendSections([section])
            var items: [Item] = [.header(section)]
            switch section {
            case .running:
                items += runningThreads.map { .thread($0.threadId) }
                if runningThreads.isEmpty { items.append(.empty(section)) }
            case .tasks:
                items += tasks.filter { $0.open }.map { .task($0.taskId) }
                if tasks.filter({ $0.open }).isEmpty { items.append(.empty(section)) }
            case .automations:
                items += automations.map { .automation($0.automationId) }
                if automations.isEmpty { items.append(.empty(section)) }
            case .waiting:
                items += waits.map { .wait($0.id) }
                if waits.isEmpty { items.append(.empty(section)) }
            case .archive:
                items += settledThreads.map { .thread($0.threadId) }
                if settledThreads.isEmpty { items.append(.empty(section)) }
            }
            snapshot.appendItems(items, toSection: section)
        }
        if let notice {
            snapshot.insertItems([.notice], beforeItem: .header(.running))
        }
        dataSource.applySnapshotUsingReloadData(snapshot)
    }

    /// "Hermes · @hermes · zeron @ MacBook Pro · Working". The state word is
    /// the threads' own: waiting on the person beats working.
    private func count(for section: Section) -> Int {
        switch section {
        case .running: return runningThreads.count
        case .tasks: return tasks.filter { $0.open }.count
        case .automations: return automations.count
        case .waiting: return waits.count
        case .archive: return settledThreads.count
        }
    }

    private func subtitle() -> String {
        var parts: [String] = []
        if let handle = bot?.handle, !handle.isEmpty { parts.append("@\(handle)") }
        let session = app.session(chatId)
        var place = deviceName.isEmpty ? (session?.projectName ?? "") : deviceName
        if let project = session?.projectName, !project.isEmpty, !deviceName.isEmpty {
            place = "\(project) @ \(deviceName)"
        }
        if !place.isEmpty { parts.append(place) }
        if runningThreads.contains(where: { $0.status == "awaitingInput" }) {
            parts.append("Needs input")
        } else if !runningThreads.isEmpty {
            parts.append("Working")
        } else {
            parts.append("Idle")
        }
        return parts.joined(separator: " · ")
    }

    // MARK: Rows

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        switch dataSource.itemIdentifier(for: indexPath) {
        case .thread, .task: return true
        case .wait(let id): return waits.first(where: { $0.id == id })?.kind.isNavigable ?? false
        default: return false
        }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        switch dataSource.itemIdentifier(for: indexPath) {
        case let .thread(id):
            guard let row = threads.first(where: { $0.threadId == id }) else { return }
            openChat?(row.childChatId)
        case let .task(id):
            guard let task = tasks.first(where: { $0.taskId == id }) else { return }
            let detail = TaskDetailViewController(app: app, task: task)
            detail.openChat = openChat
            navigationController?.pushViewController(detail, animated: true)
        case let .wait(id):
            guard let wait = waits.first(where: { $0.id == id }) else { return }
            switch wait.kind {
            case let .thread(chatId):
                openChat?(chatId)
            case let .task(taskId):
                guard let task = tasks.first(where: { $0.taskId == taskId }) else { return }
                let detail = TaskDetailViewController(app: app, task: task)
                detail.openChat = openChat
                navigationController?.pushViewController(detail, animated: true)
            case .asked, .askedBy:
                break
            }
        default:
            break
        }
    }

    /// The person's pause, asked of the device that fires the automation; the
    /// row it answers with is what the sheet shows, and the ledgers are read
    /// again so the rest of the section (a blocked neighbour, say) is current.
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
}

private extension BotInfoFormat.Wait.Kind {
    /// A wait whose answer is somewhere this app can open (a thread or task).
    /// A reply expectation is read-only in the MVP.
    var isNavigable: Bool {
        switch self {
        case .thread, .task: return true
        case .asked, .askedBy: return false
        }
    }
}

// MARK: - Cells

/// A section's name and how many rows it holds ("Running 2").
final class BotInfoHeaderCell: UICollectionViewListCell {
    static var height: CGFloat { (42 * TypeScale.factor).rounded() }
    private let title = UILabel()
    private let count = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.textColor = Palette.secondary
        count.textColor = Palette.tertiary
        for label in [title, count] { contentView.addSubview(label) }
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

    func configure(title text: String, count number: Int?) {
        title.text = text
        title.font = Fonts.ui(.sansSemibold, TypeScale.size(13.5))
        count.text = number.map(String.init)
        count.isHidden = number == nil
        count.font = Fonts.ui(.monoMedium, TypeScale.size(12))
        accessibilityLabel = number.map { "\(text), \($0)" } ?? text
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let h: CGFloat = 20
        let y = b.height - h - 6
        let tw = ceil(title.sizeThatFits(b.size).width)
        title.frame = CGRect(x: 20, y: y, width: min(tw, b.width - 60), height: h)
        let cw = ceil(count.sizeThatFits(b.size).width)
        count.frame = CGRect(x: title.frame.maxX + 7, y: y, width: cw, height: h)
    }
}

/// One ledger row: a status glyph, a title over a quiet line, and what the
/// row's state is (or its chevron, when it opens something).
final class BotInfoRowCell: UICollectionViewListCell {
    static var height: CGFloat { (56 * TypeScale.factor).rounded() }
    private let glyph = StatusGlyph()
    private let title = UILabel()
    private let subtitle = UILabel()
    private let trailing = UILabel()
    private let chevron = UIImageView(image: UIImage(systemName: "chevron.right", withConfiguration: UIImage.SymbolConfiguration(pointSize: 11, weight: .semibold)))

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.textColor = Palette.text
        subtitle.textColor = Palette.tertiary
        trailing.textColor = Palette.secondary
        trailing.textAlignment = .right
        chevron.tintColor = Palette.tertiary
        chevron.contentMode = .center
        for v in [glyph, title, subtitle, trailing, chevron] as [UIView] { contentView.addSubview(v) }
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

    func configure(glyph kind: StatusGlyph.Kind, title text: String, subtitle detail: String, trailing word: String?, tone: UIColor, chevron showsChevron: Bool) {
        glyph.kind = kind
        title.text = text
        title.font = Fonts.ui(.sansMedium, TypeScale.size(14.5))
        subtitle.text = detail
        subtitle.font = Fonts.ui(.sans, TypeScale.size(12.5))
        trailing.text = word
        trailing.font = Fonts.ui(.sansMedium, TypeScale.size(12.5))
        trailing.textColor = tone
        chevron.isHidden = !showsChevron
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        glyph.frame = CGRect(x: 22, y: (b.height - 12) / 2, width: 12, height: 12)
        let left = glyph.frame.maxX + 12
        let chevronSpace: CGFloat = chevron.isHidden ? 0 : 22
        let trailingWidth = trailing.text.map { ceil($0.size(withAttributes: [.font: trailing.font as Any]).width) } ?? 0
        let trailingSpace = trailing.isHidden ? 0 : trailingWidth + 12
        let right = b.width - 18 - chevronSpace - trailingSpace
        title.frame = CGRect(x: left, y: 10, width: max(0, right - left), height: 19)
        subtitle.frame = CGRect(x: left, y: 29, width: max(0, right - left), height: 17)
        if !trailing.isHidden {
            trailing.frame = CGRect(x: b.width - 18 - chevronSpace - trailingWidth, y: (b.height - 18) / 2, width: trailingWidth, height: 18)
        }
        chevron.frame = CGRect(x: b.width - 30, y: (b.height - 16) / 2, width: 16, height: 16)
    }
}

/// An automation: what fires, when, and the one control the MVP offers — the
/// person's pause, through `SetAutomationPaused`.
final class BotInfoAutomationCell: UICollectionViewListCell {
    static var height: CGFloat { (62 * TypeScale.factor).rounded() }
    private let glyph = StatusGlyph()
    private let title = UILabel()
    private let subtitle = UILabel()
    private let toggle = UISwitch()
    private var onToggle: ((Bool) -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.textColor = Palette.text
        subtitle.textColor = Palette.tertiary
        for v in [glyph, title, subtitle, toggle] as [UIView] { contentView.addSubview(v) }
        toggle.addAction(UIAction { [weak self] _ in self?.onToggle?(self?.toggle.isOn ?? false) }, for: .valueChanged)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(row: AutomationSummary, host: String, onToggle: @escaping (Bool) -> Void) {
        self.onToggle = onToggle
        glyph.kind = BotInfoFormat.automationGlyph(row)
        title.text = row.name
        title.font = Fonts.ui(.sansMedium, TypeScale.size(14.5))
        var detail = BotInfoFormat.automationSubtitle(row)
        if !host.isEmpty, detail.isEmpty { detail = host }
        subtitle.text = detail
        subtitle.font = Fonts.ui(.sans, TypeScale.size(12.5))
        toggle.isOn = !row.paused
        toggle.onTintColor = Palette.accent
        toggle.accessibilityLabel = row.paused ? "Resume \(row.name)" : "Pause \(row.name)"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        glyph.frame = CGRect(x: 22, y: (b.height - 12) / 2, width: 12, height: 12)
        let left = glyph.frame.maxX + 12
        let switchSize = toggle.intrinsicContentSize
        toggle.frame = CGRect(x: b.width - 18 - switchSize.width, y: (b.height - switchSize.height) / 2, width: switchSize.width, height: switchSize.height)
        title.frame = CGRect(x: left, y: 10, width: max(0, toggle.frame.minX - 12 - left), height: 19)
        subtitle.frame = CGRect(x: left, y: 29, width: max(0, toggle.frame.minX - 12 - left), height: 17)
    }
}

/// A section with nothing in it, in a quiet line.
final class BotInfoEmptyCell: UICollectionViewListCell {
    static var height: CGFloat { (40 * TypeScale.factor).rounded() }
    private let label = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        label.textColor = Palette.tertiary
        contentView.addSubview(label)
        var bg = UIBackgroundConfiguration.clear()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(_ text: String) {
        label.text = text
        label.font = Fonts.ui(.sans, TypeScale.size(13))
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        label.frame = CGRect(x: 22, y: (contentView.bounds.height - 18) / 2, width: contentView.bounds.width - 44, height: 18)
    }
}

/// A line at the top when the host could not be read at all.
final class BotInfoNoticeCell: UICollectionViewListCell {
    static var height: CGFloat { (46 * TypeScale.factor).rounded() }
    private let label = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        label.textColor = Palette.warning
        label.numberOfLines = 2
        contentView.addSubview(label)
        var bg = UIBackgroundConfiguration.clear()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(_ text: String) {
        label.text = text
        label.font = Fonts.ui(.sans, TypeScale.size(13))
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        label.frame = CGRect(x: 22, y: 4, width: contentView.bounds.width - 44, height: contentView.bounds.height - 8)
    }
}
