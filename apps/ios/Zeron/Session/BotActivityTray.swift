import UIKit

/// What the bot's composer tray shows at one moment: the open tasks of this
/// conversation, every scoped thread (so a task can list its attached ones,
/// settled included), and the open threads the Threads tab lists. Kept plain
/// so the preview rig and unit tests can seed it without a host (issue #674).
struct BotActivityTrayModel: Equatable {
    var tasks: [TaskSummary] = []
    var threads: [BotThreadSummary] = []
    var openThreads: [BotThreadSummary] = []
    var online = true
    var loaded = false

    init(tasks: [TaskSummary] = [], threads: [BotThreadSummary] = [], openThreads: [BotThreadSummary] = [], online: Bool = true, loaded: Bool = false) {
        self.tasks = tasks
        self.threads = threads
        self.openThreads = BotThreadFilter.loose(openThreads, tasks: tasks)
        self.online = online
        self.loaded = loaded
    }

    @MainActor
    init(store: BotActivityStore) {
        tasks = store.openTasks
        threads = store.snapshot.threads
        openThreads = store.openThreads
        online = store.deviceOnline
        loaded = store.snapshot.loaded
    }

    /// The task's threads, in the order the host attached them (desktop
    /// `TaskStrip`'s nested rows): a thread not in the scoped read is skipped.
    func threads(for task: TaskSummary) -> [BotThreadSummary] {
        let byId = Dictionary(threads.map { ($0.threadId, $0) }, uniquingKeysWith: { first, _ in first })
        return task.threads.compactMap { byId[$0.threadId] }
    }
}

/// The composer's Tasks / Threads tray (issue #674): the iOS counterpart of
/// Desktop's composer dock `work` / `agents` tabs. Tasks are listed first
/// with their attached threads indented beneath them; the Threads tab lists
/// the conversation's open child threads. A task opens its detail sheet and
/// a thread opens its child chat — the phone is a viewer.
final class BotActivityTrayViewController: UIViewController {
    enum Tab: Int {
        case tasks, threads
    }

    var onOpenTask: ((TaskSummary) -> Void)?
    var onOpenThread: ((BotThreadSummary) -> Void)?

    private var model: BotActivityTrayModel
    private let initialTab: Tab
    private let segmented = UISegmentedControl(items: ["Tasks", "Threads"])
    private let scroll = UIScrollView()
    private let stack = UIStackView()
    private var currentTab: Tab

    init(model: BotActivityTrayModel, initialTab: Tab) {
        self.model = model
        self.initialTab = initialTab
        currentTab = initialTab
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        view.accessibilityIdentifier = "bot-activity-tray"
        navigationItem.title = "Activity"
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })

        segmented.selectedSegmentIndex = initialTab.rawValue
        segmented.accessibilityIdentifier = "bot-activity-tray-tab"
        segmented.addAction(UIAction { [weak self] _ in
            guard let self, let next = Tab(rawValue: self.segmented.selectedSegmentIndex) else { return }
            self.currentTab = next
            self.rebuild()
        }, for: .valueChanged)
        segmented.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(segmented)

        scroll.alwaysBounceVertical = true
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        stack.axis = .vertical
        stack.alignment = .fill
        stack.spacing = 0
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        NSLayoutConstraint.activate([
            segmented.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 12),
            segmented.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 20),
            segmented.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -20),
            scroll.topAnchor.constraint(equalTo: segmented.bottomAnchor, constant: 8),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -28),
            stack.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor, constant: -20),
        ])
        rebuild()
    }

    /// The session pushes its refreshed ledger snapshot while the tray is up.
    func apply(_ next: BotActivityTrayModel) {
        guard next != model else { return }
        model = next
        guard isViewLoaded else { return }
        rebuild()
    }

    private func rebuild() {
        segmented.selectedSegmentIndex = currentTab.rawValue
        segmented.setTitle("Tasks \(model.tasks.count)", forSegmentAt: 0)
        segmented.setTitle("Threads \(model.openThreads.count)", forSegmentAt: 1)
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        if !model.online {
            stack.addArrangedSubview(notice("Host offline — showing the last read"))
        }
        if !model.loaded, model.tasks.isEmpty, model.openThreads.isEmpty {
            stack.addArrangedSubview(empty(model.online ? "Reading the ledger…" : "The host is away"))
            return
        }
        switch currentTab {
        case .tasks:
            if model.tasks.isEmpty {
                stack.addArrangedSubview(empty(model.online ? "No open tasks" : "The host is away"))
            } else {
                for task in model.tasks {
                    stack.addArrangedSubview(taskRow(task))
                    for thread in model.threads(for: task) {
                        stack.addArrangedSubview(threadRow(thread, indent: true))
                    }
                }
            }
        case .threads:
            if model.openThreads.isEmpty {
                stack.addArrangedSubview(empty(model.online ? "No running threads" : "The host is away"))
            } else {
                for thread in model.openThreads {
                    stack.addArrangedSubview(threadRow(thread, indent: false))
                }
            }
        }
    }

    // MARK: Rows

    private func taskRow(_ task: TaskSummary) -> UIView {
        let status = BotActivityStatus(task: task.status)
        let stage = task.stage.flatMap { $0.isEmpty ? nil : $0 }
        let detail = [stage, Self.taskAge(task, status: status)].compactMap { $0 }.joined(separator: " · ")
        let title = Self.title(task.title, fallback: "Task")
        let row = row(
            glyph: status.glyph,
            title: title,
            detail: detail,
            detailTone: status == .waiting ? Palette.warning : status.tone,
            identifier: "bot-tray-task-\(task.taskId)",
            a11y: [status.word, title, stage].compactMap { $0 }.joined(separator: ", ")
        ) { [weak self] in
            self?.onOpenTask?(task)
        }
        return row
    }

    private func threadRow(_ thread: BotThreadSummary, indent: Bool) -> UIView {
        let status = BotActivityStatus(thread: thread.status)
        let title = Self.title(thread.title, fallback: "Thread")
        let detail = "\(status.word) · \(BotActivityTime.since(thread.createdAtMs))"
        return row(
            glyph: status.glyph,
            title: title,
            detail: detail,
            detailTone: status == .working || status == .waiting || status == .failed ? status.tone : Palette.tertiary,
            indent: indent,
            small: indent,
            identifier: indent ? "bot-tray-task-thread-\(thread.threadId)" : "bot-tray-thread-\(thread.threadId)",
            a11y: "Thread: \(title), \(status.word)"
        ) { [weak self] in
            self?.onOpenThread?(thread)
        }
    }

    private func row(
        glyph: StatusGlyph.Kind,
        title: String,
        detail: String?,
        detailTone: UIColor,
        indent: Bool = false,
        small: Bool = false,
        identifier: String,
        a11y: String,
        action: @escaping () -> Void
    ) -> UIView {
        let control = UIControl()
        let icon = StatusGlyph(glyph)
        icon.translatesAutoresizingMaskIntoConstraints = false
        icon.widthAnchor.constraint(equalToConstant: 12).isActive = true
        icon.heightAnchor.constraint(equalToConstant: 12).isActive = true
        let titleLabel = UILabel()
        titleLabel.text = title
        titleLabel.font = Fonts.ui(.sansMedium, small ? 13.5 : 15)
        titleLabel.textColor = small ? Palette.secondary : Palette.text
        titleLabel.numberOfLines = 2
        let lines = UIStackView(arrangedSubviews: [titleLabel])
        lines.axis = .vertical
        lines.spacing = 3
        if let detail, !detail.isEmpty {
            let detailLabel = UILabel()
            detailLabel.text = detail
            detailLabel.font = Fonts.ui(.sans, small ? 12 : 12.5)
            detailLabel.textColor = detailTone
            detailLabel.numberOfLines = 0
            lines.addArrangedSubview(detailLabel)
        }
        let chevron = UIImageView(image: UIImage(systemName: "chevron.right", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .semibold)))
        chevron.tintColor = Palette.tertiary
        chevron.setContentHuggingPriority(.required, for: .horizontal)
        chevron.contentMode = .center
        let row = UIStackView(arrangedSubviews: [icon, lines, chevron])
        row.axis = .horizontal
        row.alignment = .center
        row.spacing = 12
        row.isUserInteractionEnabled = false
        row.translatesAutoresizingMaskIntoConstraints = false
        control.addSubview(row)
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: control.topAnchor, constant: small ? 8 : 12),
            row.bottomAnchor.constraint(equalTo: control.bottomAnchor, constant: small ? -8 : -12),
            row.leadingAnchor.constraint(equalTo: control.leadingAnchor, constant: indent ? 24 : 0),
            row.trailingAnchor.constraint(equalTo: control.trailingAnchor),
        ])
        control.addAction(UIAction { _ in
            UISelectionFeedbackGenerator().selectionChanged()
            action()
        }, for: .touchUpInside)
        control.accessibilityIdentifier = identifier
        control.accessibilityLabel = a11y
        control.accessibilityTraits = .button
        control.isAccessibilityElement = true
        return control
    }

    private func notice(_ text: String) -> UIView {
        let glyph = StatusGlyph(.dot(Palette.warning))
        glyph.translatesAutoresizingMaskIntoConstraints = false
        glyph.widthAnchor.constraint(equalToConstant: 12).isActive = true
        glyph.heightAnchor.constraint(equalToConstant: 12).isActive = true
        let label = UILabel()
        label.text = text
        label.font = Fonts.ui(.sansMedium, 13)
        label.textColor = Palette.warning
        label.numberOfLines = 0
        let row = UIStackView(arrangedSubviews: [glyph, label])
        row.axis = .horizontal
        row.alignment = .center
        row.spacing = 8
        row.isLayoutMarginsRelativeArrangement = true
        row.layoutMargins = UIEdgeInsets(top: 12, left: 0, bottom: 8, right: 0)
        return row
    }

    private func empty(_ text: String) -> UIView {
        let label = UILabel()
        label.text = text
        label.font = Fonts.ui(.sans, 14)
        label.textColor = Palette.tertiary
        label.numberOfLines = 0
        let wrapper = UIView()
        label.translatesAutoresizingMaskIntoConstraints = false
        wrapper.addSubview(label)
        NSLayoutConstraint.activate([
            label.topAnchor.constraint(equalTo: wrapper.topAnchor, constant: 18),
            label.bottomAnchor.constraint(equalTo: wrapper.bottomAnchor, constant: -18),
            label.leadingAnchor.constraint(equalTo: wrapper.leadingAnchor),
            label.trailingAnchor.constraint(equalTo: wrapper.trailingAnchor),
        ])
        return wrapper
    }

    private static func taskAge(_ task: TaskSummary, status: BotActivityStatus) -> String {
        status == .working || status == .owed
            ? BotActivityTime.since(task.createdAtMs)
            : BotActivityTime.since(task.updatedAtMs)
    }

    private static func title(_ title: String, fallback: String) -> String {
        let text = title.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? fallback : text
    }
}
