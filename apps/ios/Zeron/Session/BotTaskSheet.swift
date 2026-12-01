import UIKit

/// One task of a bot, as the host's ledger holds it: its state, the workflow
/// stage it walks with the criteria that stage is judged by, and the child
/// threads it attached. Read-only — the phone is a viewer; a thread row opens
/// that thread's transcript.
final class BotTaskSheetViewController: UIViewController {
    /// Open a thread's child chat, by chat id.
    var onOpenThread: ((String) -> Void)?

    private let task: TaskSummary
    private let run: WorkflowRunSummary?
    private let threads: [BotThreadSummary]

    init(task: TaskSummary, run: WorkflowRunSummary?, threads: [BotThreadSummary]) {
        self.task = task
        self.run = run
        self.threads = threads
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        view.accessibilityIdentifier = "task-detail"
        navigationItem.title = "Task"
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })

        let scroll = UIScrollView()
        scroll.alwaysBounceVertical = true
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        let stack = UIStackView(arrangedSubviews: [header()])
        stack.axis = .vertical
        stack.spacing = 22
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 18),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -32),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -20),
            stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -40),
        ])

        if let workflow = workflowSection() {
            stack.addArrangedSubview(workflow)
        }
        if let criteria = criteriaSection() {
            stack.addArrangedSubview(criteria)
        }
        stack.addArrangedSubview(threadsSection())
        if task.parentTurnId != nil {
            stack.addArrangedSubview(originSection())
        }
    }

    // MARK: Sections

    private func header() -> UIView {
        let status = BotActivityStatus(task: task.status)
        let glyph = StatusGlyph(status.glyph)
        glyph.translatesAutoresizingMaskIntoConstraints = false
        glyph.widthAnchor.constraint(equalToConstant: 12).isActive = true
        glyph.heightAnchor.constraint(equalToConstant: 12).isActive = true
        let word = UILabel()
        word.text = status.word
        word.font = Fonts.ui(.sansMedium, 12.5)
        word.textColor = status.tone
        let statusRow = UIStackView(arrangedSubviews: [glyph, word, UIView()])
        statusRow.axis = .horizontal
        statusRow.alignment = .center
        statusRow.spacing = 6

        let title = UILabel()
        title.text = task.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Task" : task.title
        title.font = Fonts.ui(.sansSemibold, 21)
        title.textColor = Palette.text
        title.numberOfLines = 0

        let ages = UILabel()
        ages.text = "Created \(BotActivityTime.ago(task.createdAtMs)) · updated \(BotActivityTime.ago(task.updatedAtMs))"
        ages.font = Fonts.ui(.sans, 13)
        ages.textColor = Palette.tertiary
        ages.numberOfLines = 0

        let stack = UIStackView(arrangedSubviews: [statusRow, title, ages])
        stack.axis = .vertical
        stack.spacing = 8
        stack.setCustomSpacing(12, after: statusRow)
        return stack
    }

    /// The bundled workflow the task walks, and where it is in it.
    private func workflowSection() -> UIView? {
        let stage = [run?.workflow ?? task.workflow, run?.stage ?? task.stage]
            .compactMap { $0 }
            .filter { !$0.isEmpty }
        guard !stage.isEmpty || !(run?.loops.isEmpty ?? true) else { return nil }
        var rows: [UIView] = []
        if !stage.isEmpty {
            rows.append(Self.row(title: stage.joined(separator: " · "), detail: run?.summary))
        }
        if let loops = run?.loops, !loops.isEmpty {
            let text = loops.sorted { $0.key < $1.key }.map { "\($0.key) ×\($0.value)" }.joined(separator: " · ")
            rows.append(Self.row(title: "Loops", detail: text))
        }
        if run?.finished == true {
            rows.append(Self.row(title: "Finished", detail: "This stage ends the workflow"))
        }
        return Self.section("Workflow", rows: rows)
    }

    /// What the run's stage is judged by (the host's own criteria list).
    private func criteriaSection() -> UIView? {
        guard let criteria = run?.criteria, !criteria.isEmpty else { return nil }
        let rows = criteria.map { Self.row(title: $0) }
        return Self.section("Acceptance criteria", rows: rows)
    }

    /// The child threads the task attached: each opens its own transcript.
    private func threadsSection() -> UIView {
        guard !threads.isEmpty else {
            return Self.section("Threads", rows: [Self.row(title: "No threads attached")])
        }
        let rows: [UIView] = threads.map { thread in
            let row = TaskThreadRow(thread: thread)
            row.onTap = { [weak self] in self?.onOpenThread?(thread.childChatId) }
            return Self.hairline(row)
        }
        return Self.section("Threads", rows: rows)
    }

    /// The chat whose turn asked for it, and that turn (the host's own ids:
    /// the transcript that opened this task is one tap back in the app).
    private func originSection() -> UIView {
        Self.section("Asked in", rows: [Self.row(title: task.parentChatId, detail: task.parentTurnId)])
    }

    // MARK: Pieces

    private static func section(_ title: String, rows: [UIView]) -> UIView {
        let label = UILabel()
        label.text = title.uppercased()
        label.font = Fonts.ui(.sansMedium, 11.5)
        label.textColor = Palette.tertiary
        label.setContentHuggingPriority(.required, for: .horizontal)
        let stack = UIStackView(arrangedSubviews: [label])
        stack.axis = .vertical
        stack.spacing = 2
        for row in rows {
            stack.addArrangedSubview(row)
        }
        return stack
    }

    private static func row(title: String, detail: String? = nil) -> UIView {
        let titleLabel = UILabel()
        titleLabel.text = title
        titleLabel.font = Fonts.ui(.sans, 15)
        titleLabel.textColor = Palette.text
        titleLabel.numberOfLines = 0
        let stack = UIStackView(arrangedSubviews: [titleLabel])
        stack.axis = .vertical
        stack.spacing = 3
        stack.isLayoutMarginsRelativeArrangement = true
        stack.layoutMargins = UIEdgeInsets(top: 12, left: 0, bottom: 12, right: 0)
        if let detail, !detail.isEmpty {
            let detailLabel = UILabel()
            detailLabel.text = detail
            detailLabel.font = Fonts.ui(.sans, 13)
            detailLabel.textColor = Palette.secondary
            detailLabel.numberOfLines = 0
            stack.addArrangedSubview(detailLabel)
        }
        return hairline(stack)
    }

    private static func hairline(_ view: UIView) -> UIView {
        let line = UIView()
        line.backgroundColor = Palette.hairline
        line.translatesAutoresizingMaskIntoConstraints = false
        let box = UIView()
        box.addSubview(view)
        box.addSubview(line)
        view.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            view.topAnchor.constraint(equalTo: box.topAnchor),
            view.bottomAnchor.constraint(equalTo: box.bottomAnchor),
            view.leadingAnchor.constraint(equalTo: box.leadingAnchor),
            view.trailingAnchor.constraint(equalTo: box.trailingAnchor),
            line.topAnchor.constraint(equalTo: box.bottomAnchor, constant: -0.5),
            line.leadingAnchor.constraint(equalTo: box.leadingAnchor),
            line.trailingAnchor.constraint(equalTo: box.trailingAnchor),
            line.heightAnchor.constraint(equalToConstant: 0.5),
        ])
        return box
    }
}

/// One attached thread as a tappable row: state glyph, title, state and age,
/// a chevron — the same reading as the bar's strip, with room to say when.
private final class TaskThreadRow: UIControl {
    var onTap: (() -> Void)?

    init(thread: BotThreadSummary) {
        super.init(frame: .zero)
        let status = BotActivityStatus(thread: thread.status)
        let glyph = StatusGlyph(status.glyph)
        glyph.translatesAutoresizingMaskIntoConstraints = false
        glyph.widthAnchor.constraint(equalToConstant: 12).isActive = true
        glyph.heightAnchor.constraint(equalToConstant: 12).isActive = true
        let title = UILabel()
        title.text = thread.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Thread" : thread.title
        title.font = Fonts.ui(.sansMedium, 15)
        title.textColor = Palette.text
        title.numberOfLines = 2
        let detail = UILabel()
        detail.text = "\(status.word) · \(BotActivityTime.since(thread.createdAtMs))"
        detail.font = Fonts.ui(.sans, 12.5)
        detail.textColor = status.tone
        let text = UIStackView(arrangedSubviews: [title, detail])
        text.axis = .vertical
        text.spacing = 3
        let chevron = UIImageView(image: UIImage(systemName: "chevron.right", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .semibold)))
        chevron.tintColor = Palette.tertiary
        chevron.setContentHuggingPriority(.required, for: .horizontal)
        let row = UIStackView(arrangedSubviews: [glyph, text, chevron])
        row.axis = .horizontal
        row.alignment = .center
        row.spacing = 12
        row.isUserInteractionEnabled = false
        row.isLayoutMarginsRelativeArrangement = true
        row.layoutMargins = UIEdgeInsets(top: 12, left: 0, bottom: 12, right: 0)
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: topAnchor),
            row.bottomAnchor.constraint(equalTo: bottomAnchor),
            row.leadingAnchor.constraint(equalTo: leadingAnchor),
            row.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        addAction(UIAction { [weak self] _ in self?.onTap?() }, for: .touchUpInside)
        accessibilityIdentifier = "task-detail-thread"
        accessibilityLabel = "Open thread: \(title.text ?? "Thread"), \(status.word)"
        accessibilityTraits = .button
        isAccessibilityElement = true
    }

    required init?(coder: NSCoder) { fatalError() }

    override var isHighlighted: Bool {
        didSet { alpha = isHighlighted ? 0.6 : 1 }
    }
}
