import UIKit

/// A task, read-only (issue #140): what it is, what state it is in, the
/// workflow run it walks (stage, frozen acceptance criteria, loop traversals),
/// and the threads it holds. Opening a thread goes back to the transcript.
///
/// Like the sheet it is pushed from, this is a viewer: the task's status and
/// criteria are the host's, and nothing here changes them.
final class TaskDetailViewController: UIViewController {
    private let app: AppModel
    private let task: TaskSummary
    var openChat: ((String) -> Void)?

    private let scroll = UIScrollView()
    private let stack = UIStackView()
    private var run: WorkflowRunSummary?
    private var loaded = false

    init(app: AppModel, task: TaskSummary) {
        self.app = app
        self.task = task
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.title = "Task"

        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.alwaysBounceVertical = true
        view.addSubview(scroll)
        stack.axis = .vertical
        stack.spacing = 0
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 18),
            stack.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor, constant: -20),
            stack.bottomAnchor.constraint(lessThanOrEqualTo: scroll.contentLayoutGuide.bottomAnchor, constant: -28),
        ])
        render()
        loadRun()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        // The run may have moved a stage while a transcript was open on top.
        loadRun()
    }

    /// The run is one call; a task without a workflow (or a host that cannot
    /// answer) simply has none to show. `active` is not filtered: a settled
    /// task's finished run is still the record of how it got there.
    private func loadRun() {
        guard let client = app.client, !task.taskId.isEmpty else { return }
        let device = app.client?.botLedgerScope(botId: task.botId)?.deviceId ?? app.row(task.parentChatId)?.deviceId
        guard let device else { return }
        Task { @MainActor in
            let runs = try? await client.listWorkflowRuns(deviceId: device, chatId: task.parentChatId, active: nil)
            self.run = runs?.first { $0.taskId == self.task.taskId }
            self.loaded = true
            self.render()
        }
    }

    // MARK: Building the page

    private func render() {
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }

        let title = label(task.title, .sansSemibold, 20, Palette.text)
        title.numberOfLines = 0
        stack.addArrangedSubview(title)
        stack.setCustomSpacing(10, after: title)

        stack.addArrangedSubview(statusRow())
        stack.setCustomSpacing(6, after: stack.arrangedSubviews.last!)

        var meta: [String] = []
        if let workflow = task.workflow, !workflow.isEmpty {
            meta.append(task.stage.map { "\(workflow) · \($0)" } ?? workflow)
        }
        meta.append("updated \(BotInfoFormat.ago(task.updatedAtMs))")
        let metaLabel = label(meta.joined(separator: " · "), .sans, 13, Palette.tertiary)
        stack.addArrangedSubview(metaLabel)
        stack.setCustomSpacing(22, after: metaLabel)

        if let run, !run.criteria.isEmpty {
            stack.addArrangedSubview(sectionTitle("Acceptance criteria"))
            stack.setCustomSpacing(8, after: stack.arrangedSubviews.last!)
            for criterion in run.criteria {
                stack.addArrangedSubview(bullet(criterion))
            }
            stack.setCustomSpacing(22, after: stack.arrangedSubviews.last!)
        } else if !loaded, task.workflow != nil {
            stack.addArrangedSubview(sectionTitle("Acceptance criteria"))
            stack.setCustomSpacing(8, after: stack.arrangedSubviews.last!)
            stack.addArrangedSubview(label("Reading this task's run…", .sans, 13, Palette.tertiary))
            stack.setCustomSpacing(22, after: stack.arrangedSubviews.last!)
        }

        if let run, !run.loops.isEmpty {
            stack.addArrangedSubview(sectionTitle("Loops"))
            stack.setCustomSpacing(8, after: stack.arrangedSubviews.last!)
            for entry in run.loops.sorted(by: { $0.key < $1.key }) {
                stack.addArrangedSubview(bullet("\(entry.key) · \(entry.value)"))
            }
            stack.setCustomSpacing(22, after: stack.arrangedSubviews.last!)
        }

        if !task.threads.isEmpty {
            stack.addArrangedSubview(sectionTitle("Threads"))
            stack.setCustomSpacing(8, after: stack.arrangedSubviews.last!)
            for thread in task.threads {
                stack.addArrangedSubview(threadRow(thread))
            }
        }
    }

    private func statusRow() -> UIView {
        let row = UIStackView()
        row.axis = .horizontal
        row.alignment = .center
        row.spacing = 8
        let glyph = StatusGlyph()
        glyph.kind = BotInfoFormat.taskGlyph(task)
        glyph.translatesAutoresizingMaskIntoConstraints = false
        glyph.widthAnchor.constraint(equalToConstant: 12).isActive = true
        glyph.heightAnchor.constraint(equalToConstant: 12).isActive = true
        row.addArrangedSubview(glyph)
        let color = task.status == "waitingUser" ? Palette.warning : Palette.secondary
        row.addArrangedSubview(label(BotInfoFormat.taskWord(task.status), .sansMedium, 14, color))
        return row
    }

    private func threadRow(_ thread: TaskThread) -> UIView {
        let title = app.session(thread.chatId)?.title ?? "Thread"
        var config = UIButton.Configuration.plain()
        config.title = title
        config.baseForegroundColor = Palette.text
        config.contentInsets = NSDirectionalEdgeInsets(top: 10, leading: 0, bottom: 10, trailing: 0)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { incoming in
            var out = incoming
            out.font = Fonts.ui(.sansMedium, TypeScale.size(14))
            return out
        }
        config.image = UIImage(systemName: "arrow.turn.down.right")
        config.imagePadding = 10
        config.imagePlacement = .leading
        let button = UIButton(configuration: config)
        button.contentHorizontalAlignment = .leading
        button.addAction(UIAction { [weak self] _ in
            self?.dismiss(animated: true) { self?.openChat?(thread.chatId) }
        }, for: .touchUpInside)
        return button
    }

    private func sectionTitle(_ text: String) -> UILabel {
        let label = label(text, .sansSemibold, 13, Palette.secondary)
        label.setContentHuggingPriority(.required, for: .vertical)
        return label
    }

    private func bullet(_ text: String) -> UIView {
        let row = UIStackView()
        row.axis = .horizontal
        row.alignment = .firstBaseline
        row.spacing = 8
        let dot = label("•", .sansMedium, 13, Palette.tertiary)
        dot.setContentHuggingPriority(.required, for: .horizontal)
        row.addArrangedSubview(dot)
        let body = label(text, .sans, 13.5, Palette.text)
        body.numberOfLines = 0
        row.addArrangedSubview(body)
        let wrap = UIStackView(arrangedSubviews: [row])
        wrap.isLayoutMarginsRelativeArrangement = true
        wrap.layoutMargins = UIEdgeInsets(top: 3, left: 0, bottom: 3, right: 0)
        return wrap
    }

    private func label(_ text: String, _ face: FaceRole, _ size: CGFloat, _ color: UIColor) -> UILabel {
        let label = UILabel()
        label.text = text
        label.textColor = color
        label.font = Fonts.ui(face, TypeScale.size(size))
        return label
    }
}
