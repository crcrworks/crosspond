import UIKit

/// Glass chips above the composer for this chat's work alongside it: the
/// conversation's open Tasks and child Threads, each a tap from its tray
/// (issue #674, issue #711). Only what belongs to this chat shows; nothing
/// shows when there is nothing alongside.
final class CompanionStrip: UIView {
    struct State: Equatable {
        /// A bot conversation's open tasks (the desktop's Tasks tray).
        var tasks = 0
        var waitingTasks = 0
        var inProgress = 0
        /// A bot conversation's open child threads (the desktop's Threads tray).
        var threads = 0
        var runningThreads = 0
        /// Threads waiting on the person (`awaitingInput`).
        var askingThreads = 0

        var isEmpty: Bool { tasks == 0 && threads == 0 }
    }

    var onTasks: (() -> Void)?
    var onThreads: (() -> Void)?
    private(set) var state = State()
    private let stack = UIStackView()
    private let tasks = CompanionChip()
    private let threads = CompanionChip()

    override init(frame: CGRect) {
        super.init(frame: frame)
        stack.axis = .horizontal
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        for (chip, id) in [(tasks, "chip-tasks"), (threads, "chip-threads")] {
            chip.accessibilityIdentifier = id
            chip.isHidden = true
            stack.addArrangedSubview(chip)
        }
        tasks.addAction(UIAction { [weak self] _ in
            UISelectionFeedbackGenerator().selectionChanged()
            self?.onTasks?()
        }, for: .touchUpInside)
        threads.addAction(UIAction { [weak self] _ in
            UISelectionFeedbackGenerator().selectionChanged()
            self?.onThreads?()
        }, for: .touchUpInside)
        setContentHuggingPriority(.required, for: .horizontal)
    }

    required init?(coder: NSCoder) { fatalError() }

    func apply(_ s: State) {
        guard s != state else { return }
        state = s
        tasks.isHidden = s.tasks == 0
        let taskGlyph: StatusGlyph.Kind? = s.waitingTasks > 0
            ? .dot(Palette.warning)
            : (s.inProgress > 0 ? .spinner : nil)
        tasks.configure(
            glyph: taskGlyph,
            symbol: "tool-checklist",
            text: "Tasks \(s.tasks)",
            label: "\(s.tasks) task\(s.tasks == 1 ? "" : "s")" + (s.waitingTasks > 0 ? ", \(s.waitingTasks) waiting on you" : (s.inProgress > 0 ? ", \(s.inProgress) in progress" : "")),
            tint: s.waitingTasks > 0 ? Palette.warning : nil
        )
        threads.isHidden = s.threads == 0
        let threadGlyph: StatusGlyph.Kind? = s.askingThreads > 0
            ? .dot(Palette.warning)
            : (s.runningThreads > 0 ? .spinner : nil)
        threads.configure(
            glyph: threadGlyph,
            symbol: "tool-chat-round-line",
            text: "Threads \(s.threads)",
            label: "\(s.threads) thread\(s.threads == 1 ? "" : "s")" + (s.askingThreads > 0 ? ", \(s.askingThreads) waiting on you" : (s.runningThreads > 0 ? ", \(s.runningThreads) working" : "")),
            tint: s.askingThreads > 0 ? Palette.warning : nil
        )
    }
}

/// One chip: a glass capsule, an icon (or live glyph) and a short count.
final class CompanionChip: UIControl {
    private let glass = Glass.surface(interactive: true)
    private let glyph = StatusGlyph()
    private let icon = UIImageView()
    private let label = UILabel()
    private let dot = StatusGlyph()

    override init(frame: CGRect) {
        super.init(frame: frame)
        glass.isUserInteractionEnabled = false
        glass.translatesAutoresizingMaskIntoConstraints = false
        addSubview(glass)
        icon.contentMode = .center
        icon.tintColor = Palette.secondary
        label.font = Fonts.ui(.sansMedium, 13)
        label.textColor = Palette.secondary
        let row = UIStackView(arrangedSubviews: [glyph, icon, label, dot])
        row.spacing = 6
        row.alignment = .center
        row.translatesAutoresizingMaskIntoConstraints = false
        glass.contentView.addSubview(row)
        NSLayoutConstraint.activate([
            glass.topAnchor.constraint(equalTo: topAnchor),
            glass.bottomAnchor.constraint(equalTo: bottomAnchor),
            glass.leadingAnchor.constraint(equalTo: leadingAnchor),
            glass.trailingAnchor.constraint(equalTo: trailingAnchor),
            heightAnchor.constraint(equalToConstant: 30),
            glyph.widthAnchor.constraint(equalToConstant: 12),
            glyph.heightAnchor.constraint(equalToConstant: 12),
            icon.widthAnchor.constraint(equalToConstant: 15),
            dot.widthAnchor.constraint(equalToConstant: 7),
            dot.heightAnchor.constraint(equalToConstant: 7),
            row.leadingAnchor.constraint(equalTo: glass.contentView.leadingAnchor, constant: 11),
            row.trailingAnchor.constraint(equalTo: glass.contentView.trailingAnchor, constant: -11),
            row.centerYAnchor.constraint(equalTo: glass.contentView.centerYAnchor),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .button
    }

    required init?(coder: NSCoder) { fatalError() }

    /// `symbol`: a `tool-*` asset or an SF symbol.
    func configure(glyph kind: StatusGlyph.Kind?, symbol: String?, text: String, label a11y: String, tint: UIColor? = nil) {
        let spinning = kind == .spinner
        glyph.isHidden = !spinning
        if spinning { glyph.kind = .spinner }
        icon.isHidden = spinning || symbol == nil
        if let symbol {
            icon.image = Self.asset(symbol)
                ?? UIImage(systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .semibold))
        }
        if case let .dot(color)? = kind {
            dot.isHidden = false
            dot.kind = .dot(color)
        } else {
            dot.isHidden = true
        }
        label.text = text
        label.textColor = tint ?? (spinning ? Palette.text : Palette.secondary)
        icon.tintColor = tint ?? Palette.secondary
        accessibilityLabel = a11y
    }

    override var isHighlighted: Bool {
        didSet { alpha = isHighlighted ? 0.7 : 1 }
    }

    /// A `tool-*` asset at the icon's size. The SVGs declare `1em` and load
    /// at about a point square, which a centered image view drew as a speck.
    private static var assets: [String: UIImage] = [:]
    private static func asset(_ name: String) -> UIImage? {
        if let cached = assets[name] { return cached }
        guard let image = UIImage(named: name) else { return nil }
        let side: CGFloat = 15
        let sized = UIGraphicsImageRenderer(size: CGSize(width: side, height: side)).image { _ in
            image.draw(in: CGRect(x: 0, y: 0, width: side, height: side))
        }.withRenderingMode(.alwaysTemplate)
        assets[name] = sized
        return sized
    }
}
