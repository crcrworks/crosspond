import UIKit

/// The top of a bot's conversation: the tasks it owes as chips, and the child
/// threads it is running underneath (mock #134, screen 2). Read-only — a task
/// chip opens that task's sheet, a thread chip opens that thread's transcript
/// — and only as tall as what it has to say.
final class BotActivityBar: UIView {
    /// A task chip row (29) and a thread strip (26), 6 apart, 4 clear above
    /// and 6 below: 71pt, the mock's measured top area.
    static let chipsHeight: CGFloat = 29
    static let stripHeight: CGFloat = 26

    var onTask: ((TaskSummary) -> Void)?
    var onThread: ((BotThreadSummary) -> Void)?

    private let chips = FadingScrollView()
    private let strip = FadingScrollView()
    private let chipRow = UIStackView()
    private let stripRow = UIStackView()
    private let stripLabel = UILabel()
    private let column = UIStackView()
    private var tasks: [TaskSummary] = []
    private var threads: [BotThreadSummary] = []
    private var online = true
    private var loaded = false
    /// What the rows currently show, so a read that changed nothing (a turn
    /// streaming into the same state) rebuilds nothing.
    private var shownSignature = ""
    private var ticker: Timer?

    /// Room the bar needs at its current contents: the chips row folds away
    /// when there are no tasks, so an idle bot isn't padded with blank space.
    var wantedHeight: CGFloat {
        (chips.isHidden ? 0 : Self.chipsHeight + 6) + Self.stripHeight + 10
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = Palette.background
        accessibilityIdentifier = "bot-activity-bar"

        for (scroll, height, row, spacing) in [(chips, Self.chipsHeight, chipRow, CGFloat(7)), (strip, Self.stripHeight, stripRow, 7)] {
            scroll.showsHorizontalScrollIndicator = false
            scroll.contentInset = UIEdgeInsets(top: 0, left: 16, bottom: 0, right: 16)
            row.axis = .horizontal
            row.spacing = spacing
            row.alignment = .center
            row.translatesAutoresizingMaskIntoConstraints = false
            scroll.addSubview(row)
            scroll.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([
                row.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
                row.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
                row.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
                row.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
                row.heightAnchor.constraint(equalTo: scroll.frameLayoutGuide.heightAnchor),
                scroll.heightAnchor.constraint(equalToConstant: height),
            ])
        }
        stripLabel.font = Fonts.ui(.sans, 11.5)
        stripLabel.textColor = Palette.tertiary
        stripLabel.textAlignment = .center

        column.axis = .vertical
        column.spacing = 6
        column.alignment = .fill
        column.translatesAutoresizingMaskIntoConstraints = false
        column.addArrangedSubview(chips)
        column.addArrangedSubview(strip)
        addSubview(column)
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            column.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -6),
            column.leadingAnchor.constraint(equalTo: leadingAnchor),
            column.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        chips.isHidden = true
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Ages move on their own, so the rows are redrawn on a slow beat while
    /// the bar is on screen (no main-thread work between ticks).
    override func didMoveToWindow() {
        super.didMoveToWindow()
        ticker?.invalidate()
        ticker = nil
        guard window != nil else { return }
        ticker = Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { [weak self] _ in
            self?.rebuild(force: true)
        }
    }

    /// Show the host's last answer. The store reads; this only draws.
    func apply(tasks: [TaskSummary], threads: [BotThreadSummary], online: Bool, loaded: Bool) {
        self.tasks = tasks
        self.threads = threads
        self.online = online
        self.loaded = loaded
        rebuild(force: false)
    }

    private func rebuild(force: Bool) {
        // Ages are on the chips, so a minute bucket is part of the state.
        let bucket = Int(Date().timeIntervalSince1970 / 20)
        let signature = [
            "\(bucket)\(online)\(loaded)",
            tasks.map { "\($0.taskId):\($0.status):\($0.title):\($0.updatedAtMs)" }.joined(separator: "|"),
            threads.map { "\($0.threadId):\($0.status):\($0.childChatId):\($0.title)" }.joined(separator: "|"),
        ].joined(separator: "//")
        guard force || signature != shownSignature else { return }
        shownSignature = signature

        chips.isHidden = tasks.isEmpty
        chipRow.arrangedSubviews.forEach { $0.removeFromSuperview() }
        for task in tasks.prefix(3) {
            let status = BotActivityStatus(task: task.status)
            let stage = task.stage.flatMap { $0.isEmpty ? nil : $0 }
            let chip = BotChip(
                // Stage and age share the line: what it is walking, and how
                // long it has been there.
                title: Self.title(task.title, fallback: "Task"),
                detail: [stage, Self.age(for: task, status: status)].compactMap { $0 }.joined(separator: " · "),
                status: status,
                height: Self.chipsHeight,
                titleSize: 13.5
            )
            chip.accessibilityIdentifier = "bot-task-chip"
            chip.accessibilityLabel = [status.word, Self.title(task.title, fallback: "Task"), stage]
                .compactMap { $0 }
                .joined(separator: ", ")
            chip.addAction(UIAction { [weak self] _ in self?.onTask?(task) }, for: .touchUpInside)
            chipRow.addArrangedSubview(chip)
        }
        if tasks.count > 3 {
            chipRow.addArrangedSubview(overflowChip(tasks.dropFirst(3)))
        }

        stripRow.arrangedSubviews.forEach { $0.removeFromSuperview() }
        // The strip keeps its one line even when empty: it says the bot has
        // nothing running, and how to read the rows when it does.
        stripLabel.text = online ? (threads.isEmpty ? "No running threads" : "Threads \(threads.count)") : "Host offline"
        stripLabel.textColor = online ? Palette.tertiary : Palette.warning
        stripRow.addArrangedSubview(stripLabel)
        stripLabel.setContentHuggingPriority(.required, for: .horizontal)
        stripLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        for thread in threads {
            let status = BotActivityStatus(thread: thread.status)
            // A thread's state is its glyph's job; a word is only added where
            // the glyph alone could read as "still going".
            let word: String? = switch status {
            case .working: nil
            case .owed: "queued"
            default: status.word.lowercased()
            }
            let chip = BotChip(
                title: Self.title(thread.title, fallback: "Thread"),
                detail: word,
                status: status,
                height: Self.stripHeight,
                titleSize: 12.5
            )
            chip.alpha = online ? 1 : 0.55
            chip.accessibilityIdentifier = "bot-thread-chip"
            chip.accessibilityLabel = online
                ? "Thread: \(Self.title(thread.title, fallback: "Thread")), \(status.word)"
                : "Thread: \(Self.title(thread.title, fallback: "Thread")), host offline"
            chip.addAction(UIAction { [weak self] _ in self?.onThread?(thread) }, for: .touchUpInside)
            stripRow.addArrangedSubview(chip)
        }
        setNeedsLayout()
    }

    /// "＋2": the tasks past the third, each opening its own sheet.
    private func overflowChip(_ rest: ArraySlice<TaskSummary>) -> UIButton {
        var config = UIButton.Configuration.filled()
        config.title = "＋\(rest.count)"
        config.baseBackgroundColor = Palette.controlFill
        config.baseForegroundColor = Palette.tertiary
        config.cornerStyle = .capsule
        config.contentInsets = NSDirectionalEdgeInsets(top: 4, leading: 11, bottom: 4, trailing: 11)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attributes in
            var attributes = attributes
            attributes.font = Fonts.ui(.sansMedium, 13.5)
            return attributes
        }
        let button = UIButton(configuration: config, primaryAction: nil)
        button.showsMenuAsPrimaryAction = true
        button.accessibilityIdentifier = "bot-task-overflow"
        button.accessibilityLabel = "\(rest.count) more tasks"
        button.menu = UIMenu(children: rest.map { task in
            UIAction(title: Self.title(task.title, fallback: "Task"), subtitle: BotActivityStatus(task: task.status).word) { [weak self] _ in
                self?.onTask?(task)
            }
        })
        button.translatesAutoresizingMaskIntoConstraints = false
        button.heightAnchor.constraint(equalToConstant: Self.chipsHeight).isActive = true
        return button
    }

    /// A task's age is the time it has been at this stage: a running one
    /// counts from when it opened, a finished one from when it last moved.
    private static func age(for task: TaskSummary, status: BotActivityStatus) -> String {
        status == .working || status == .owed
            ? BotActivityTime.since(task.createdAtMs)
            : BotActivityTime.since(task.updatedAtMs)
    }

    /// The first line of a title, clamped: a chip is a memory aid, not the
    /// place to read a paragraph.
    private static func title(_ title: String, fallback: String) -> String {
        let text = title.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? fallback : text
    }
}

/// One capsule in the bar: a status glyph, a title and (sometimes) a short
/// detail, styled as the composer's chips are — a wash fill, mono-free sans,
/// fully rounded.
final class BotChip: UIControl {
    private let glyph: StatusGlyph
    private let titleLabel = UILabel()
    private let detailLabel = UILabel()

    init(title: String, detail: String?, status: BotActivityStatus, height: CGFloat, titleSize: CGFloat) {
        glyph = StatusGlyph(status.glyph)
        super.init(frame: .zero)
        backgroundColor = Palette.controlFill
        layer.cornerCurve = .continuous
        layer.cornerRadius = height / 2

        titleLabel.text = title
        titleLabel.font = Fonts.ui(.sansMedium, titleSize)
        titleLabel.textColor = Palette.text
        titleLabel.lineBreakMode = .byTruncatingTail
        titleLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        detailLabel.text = detail
        detailLabel.font = Fonts.ui(.sans, titleSize - 1.5)
        detailLabel.textColor = status == .working || status == .waiting || status == .failed ? status.tone : Palette.tertiary
        detailLabel.setContentHuggingPriority(.required, for: .horizontal)
        detailLabel.setContentCompressionResistancePriority(.required, for: .horizontal)

        let row = UIStackView(arrangedSubviews: [glyph, titleLabel, detailLabel])
        row.axis = .horizontal
        row.alignment = .center
        row.spacing = 6
        row.isUserInteractionEnabled = false
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            heightAnchor.constraint(equalToConstant: height),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 11),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -11),
            row.centerYAnchor.constraint(equalTo: centerYAnchor),
            glyph.widthAnchor.constraint(equalToConstant: 12),
            glyph.heightAnchor.constraint(equalToConstant: 12),
            titleLabel.widthAnchor.constraint(lessThanOrEqualToConstant: 190),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .button
    }

    required init?(coder: NSCoder) { fatalError() }

    override var isHighlighted: Bool {
        didSet { alpha = isHighlighted ? 0.55 : 1 }
    }
}
