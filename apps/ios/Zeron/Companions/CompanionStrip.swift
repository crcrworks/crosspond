import UIKit

/// Glass chips above the composer for what's working alongside the session
/// — the bot's open tasks and child threads, "2 working" while subagents
/// run, side chats, live terminals — each a tap from its tray / sheet
/// (issue #674). Nothing shows when there's nothing alongside.
final class CompanionStrip: UIView {
    struct State: Equatable {
        /// A bot conversation's open tasks (the desktop's Tasks tray).
        var tasks = 0
        var waitingTasks = 0
        /// A bot conversation's open child threads (the desktop's Threads tray).
        var threads = 0
        var runningThreads = 0
        /// Threads waiting on the person (`awaitingInput`).
        var askingThreads = 0
        var agents = 0
        var runningAgents = 0
        /// Delegated subagents asking the person something.
        var askingAgents = 0
        var sideChats = 0
        var terminals = 0
        var liveTerminals = 0
        /// The bot ledger's host is away: say so instead of reading as "all
        /// done" when there is nothing else to show (issue #139, #674).
        var hostOffline = false

        var isEmpty: Bool {
            tasks == 0 && threads == 0 && agents == 0 && sideChats == 0 && terminals == 0 && !hostOffline
        }
    }

    var onTasks: (() -> Void)?
    var onThreads: (() -> Void)?
    var onOffline: (() -> Void)?
    var onTap: ((CompanionsViewController.Section) -> Void)?
    private(set) var state = State()
    private let stack = UIStackView()
    private let offline = CompanionChip()
    private let tasks = CompanionChip()
    private let threads = CompanionChip()
    private let agents = CompanionChip()
    private let sides = CompanionChip()
    private let terminals = CompanionChip()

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
        for (chip, id) in [(offline, "chip-host-offline"), (tasks, "chip-tasks"), (threads, "chip-threads"), (agents, "chip-agents"), (sides, "chip-side-chats"), (terminals, "chip-terminals")] {
            chip.accessibilityIdentifier = id
            chip.isHidden = true
            stack.addArrangedSubview(chip)
        }
        offline.addAction(UIAction { [weak self] _ in
            UISelectionFeedbackGenerator().selectionChanged()
            self?.onOffline?()
        }, for: .touchUpInside)
        tasks.addAction(UIAction { [weak self] _ in
            UISelectionFeedbackGenerator().selectionChanged()
            self?.onTasks?()
        }, for: .touchUpInside)
        threads.addAction(UIAction { [weak self] _ in
            UISelectionFeedbackGenerator().selectionChanged()
            self?.onThreads?()
        }, for: .touchUpInside)
        for (chip, section) in [(agents, CompanionsViewController.Section.agents), (sides, .sideChats), (terminals, .terminals)] {
            chip.addAction(UIAction { [weak self] _ in
                UISelectionFeedbackGenerator().selectionChanged()
                self?.onTap?(section)
            }, for: .touchUpInside)
        }
        setContentHuggingPriority(.required, for: .horizontal)
    }

    required init?(coder: NSCoder) { fatalError() }

    func apply(_ s: State) {
        guard s != state else { return }
        state = s
        offline.isHidden = !s.hostOffline
        offline.configure(
            glyph: .dot(Palette.warning),
            symbol: nil,
            text: "Host offline",
            label: "Host offline — showing what was last read",
            tint: Palette.warning
        )
        tasks.isHidden = s.tasks == 0
        tasks.configure(
            glyph: s.waitingTasks > 0 ? .dot(Palette.warning) : nil,
            symbol: "tool-checklist",
            text: "Tasks \(s.tasks)",
            label: "\(s.tasks) task\(s.tasks == 1 ? "" : "s")" + (s.waitingTasks > 0 ? ", \(s.waitingTasks) waiting on you" : ""),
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
        agents.isHidden = s.agents == 0
        if s.askingAgents > 0 {
            agents.configure(glyph: .dot(Palette.warning), symbol: "tool-bot", text: "\(s.askingAgents) need\(s.askingAgents == 1 ? "s" : "") you", label: "\(s.askingAgents) subagent\(s.askingAgents == 1 ? "" : "s") need\(s.askingAgents == 1 ? "s" : "") you", tint: Palette.warning)
        } else if s.runningAgents > 0 {
            agents.configure(glyph: .spinner, symbol: nil, text: "\(s.runningAgents) working", label: "\(s.runningAgents) subagents working")
        } else {
            agents.configure(glyph: nil, symbol: "tool-bot", text: "\(s.agents)", label: "\(s.agents) subagents")
        }
        sides.isHidden = s.sideChats == 0
        sides.configure(glyph: nil, symbol: "bubble.left.and.bubble.right", text: "\(s.sideChats)", label: "\(s.sideChats) side chats")
        terminals.isHidden = s.terminals == 0
        terminals.configure(
            glyph: s.liveTerminals > 0 ? .dot(StatusTone.done) : nil,
            symbol: "apple.terminal",
            text: "\(s.terminals)",
            label: "\(s.terminals) terminals"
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
