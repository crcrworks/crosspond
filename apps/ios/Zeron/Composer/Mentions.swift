import UIKit

/// One `@` candidate: a bot (addressed by its handle, textual in the prompt)
/// or a workspace file (encoded to a canonical `zeron-file:` link on send).
/// The two kinds never share a token — see `MentionIndex`.
enum MentionCandidate {
    case bot(id: String, handle: String, name: String, detail: String)
    case file(FileMatch)
}

/// What a live `@token` in the composer stands for. A file token encodes to a
/// link on send; a bot token stays `@handle`, so `MentionBots` resolves it.
enum MentionToken: Equatable {
    case file(FileMatch)
    case bot(handle: String)
}

/// `@` mentions: the composer shows `@name` tokens; file tokens become the
/// canonical `[name](zeron-file:path)` links the host resolves, bot tokens
/// stay textual so the send's `MentionBots` can find them.
struct MentionIndex {
    private(set) var tokens: [String: MentionToken] = [:]
    /// Handles the bot list offers. A file whose basename is one of them is
    /// disambiguated by its folder, so selecting a bot can never turn an
    /// earlier file mention (or the reverse) into the other kind.
    private var botHandles: Set<String> = []

    mutating func reserve(handles: [String]) {
        botHandles.formUnion(handles.map { $0.lowercased() })
    }

    /// Token for a file, disambiguated by parent folders on basename clashes
    /// (with another file, or with a bot handle).
    mutating func token(for file: FileMatch) -> String {
        let parts = file.path
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            .split(separator: "/")
            .map(String.init)
        var token = "@" + (parts.last ?? file.path)
        var depth = 1
        while isTaken(token, by: file) && depth < parts.count {
            depth += 1
            token = "@" + parts.suffix(depth).joined(separator: "/")
        }
        if isTaken(token, by: file) {
            // A checkout-root file whose basename is a bot handle (or another
            // root file) has no parent folder left to disambiguate with. Keep
            // the leading slash — no handle can contain `/` — so the two
            // kinds never share a key and one never encodes as the other.
            token = "@/" + parts.joined(separator: "/")
        }
        tokens[token] = .file(file)
        return token
    }

    /// Token for a bot: always its `@handle` (the handle is what the host
    /// resolves; it is never rewritten).
    mutating func token(for handle: String) -> String {
        let token = "@" + handle
        tokens[token] = .bot(handle: handle)
        return token
    }

    private func isTaken(_ token: String, by file: FileMatch) -> Bool {
        switch tokens[token] {
        case .file(let other)?: return other.path != file.path
        case .bot?: return true
        case nil: break
        }
        return botHandles.contains(String(token.dropFirst()).lowercased())
    }

    /// Replace live file tokens with canonical links; forget tokens no longer
    /// present. Bot tokens are left exactly as typed.
    func encode(_ text: String) -> String {
        var out = text
        for (token, mention) in tokens.sorted(by: { $0.key.count > $1.key.count }) {
            guard case .file(let file) = mention, out.contains(token) else { continue }
            out = out.replacingOccurrences(of: token, with: fileMentionLink(path: file.path, isDir: file.isDir))
        }
        return out
    }

    mutating func reset() {
        tokens.removeAll()
        botHandles.removeAll()
    }

    /// The `@query` being typed at `cursor`, if any (no whitespace inside).
    static func activeQuery(in text: String, cursor: Int) -> (range: NSRange, query: String)? {
        let ns = text as NSString
        guard cursor <= ns.length else { return nil }
        var i = cursor - 1
        while i >= 0 {
            let c = ns.character(at: i)
            if c == 64 /* @ */ {
                let before = i > 0 ? ns.character(at: i - 1) : 32
                guard before == 32 || before == 10 else { return nil }
                let range = NSRange(location: i, length: cursor - i)
                return (range, ns.substring(with: NSRange(location: i + 1, length: cursor - i - 1)))
            }
            if c == 32 || c == 10 { return nil }
            i -= 1
        }
        return nil
    }
}

/// A mention row's bot avatar: the bot's seed-drawn wash (the same face it
/// wears on desktop and in the rest of mobile), or the name monogram when no
/// bot id is known.
enum MentionAvatar {
    static func image(id: String, handle: String, name: String, side: CGFloat) -> UIImage {
        guard !id.isEmpty else {
            let colors = Palette.projectDots
            let tone = colors.isEmpty ? 0 : abs(handle.hashValue) % colors.count
            return ProjectTile.image(name: name, colorIndex: tone, side: side)
        }
        return BotWash.avatarImage(seed: id, side: side)
    }
}

/// Glass list of matching bots and files above the composer: one surface,
/// `BOTS` and `FILES` headings, washed bot avatars and file rows.
final class MentionSuggestions: UIView {
    var onPick: ((MentionCandidate) -> Void)?
    private let card = Glass.surface(radius: 18)
    private let stack = UIStackView()
    private(set) var candidates: [MentionCandidate] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        card.translatesAutoresizingMaskIntoConstraints = false
        addSubview(card)
        stack.axis = .vertical
        stack.translatesAutoresizingMaskIntoConstraints = false
        card.contentView.addSubview(stack)
        NSLayoutConstraint.activate([
            card.topAnchor.constraint(equalTo: topAnchor),
            card.leadingAnchor.constraint(equalTo: leadingAnchor),
            card.trailingAnchor.constraint(equalTo: trailingAnchor),
            card.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.topAnchor.constraint(equalTo: card.contentView.topAnchor, constant: 4),
            stack.leadingAnchor.constraint(equalTo: card.contentView.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: card.contentView.trailingAnchor),
            stack.bottomAnchor.constraint(equalTo: card.contentView.bottomAnchor, constant: -4),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func show(_ candidates: [MentionCandidate]) {
        self.candidates = Array(candidates.prefix(6))
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        var heading: String?
        for (i, candidate) in self.candidates.enumerated() {
            let kind: String
            switch candidate {
            case .bot: kind = "BOTS"
            case .file: kind = "FILES"
            }
            if kind != heading {
                heading = kind
                stack.addArrangedSubview(Self.heading(kind))
            }
            switch candidate {
            case let .bot(id, handle, name, detail):
                stack.addArrangedSubview(botRow(index: i, id: id, handle: handle, name: name, detail: detail))
            case let .file(file):
                stack.addArrangedSubview(fileRow(index: i, file: file))
            }
        }
    }

    private static func heading(_ text: String) -> UIView {
        let label = UILabel()
        let attrs = NSAttributedString(string: text, attributes: [
            .font: Fonts.ui(.sansMedium, 10.5),
            .foregroundColor: Palette.tertiary,
            .kern: 0.5,
        ])
        label.attributedText = attrs
        label.translatesAutoresizingMaskIntoConstraints = false
        let wrap = UIView()
        wrap.addSubview(label)
        NSLayoutConstraint.activate([
            label.topAnchor.constraint(equalTo: wrap.topAnchor, constant: 5),
            label.bottomAnchor.constraint(equalTo: wrap.bottomAnchor, constant: -3),
            label.leadingAnchor.constraint(equalTo: wrap.leadingAnchor, constant: 8),
            label.trailingAnchor.constraint(lessThanOrEqualTo: wrap.trailingAnchor, constant: -8),
        ])
        return wrap
    }

    private func botRow(index: Int, id: String, handle: String, name: String, detail: String) -> UIButton {
        var c = UIButton.Configuration.plain()
        c.image = MentionAvatar.image(id: id, handle: handle, name: name, side: 26)
        c.imagePadding = 9
        c.baseForegroundColor = Palette.text
        var title = AttributedString("@" + handle)
        title.font = Fonts.ui(.sansMedium, 13)
        c.attributedTitle = title
        if !detail.isEmpty {
            var sub = AttributedString(detail)
            sub.font = Fonts.ui(.mono, 11)
            sub.foregroundColor = Palette.tertiary
            c.attributedSubtitle = sub
        }
        c.titleAlignment = .leading
        c.contentInsets = NSDirectionalEdgeInsets(top: 6, leading: 8, bottom: 6, trailing: 8)
        let candidate = MentionCandidate.bot(id: id, handle: handle, name: name, detail: detail)
        let b = UIButton(configuration: c, primaryAction: UIAction { [weak self] _ in self?.onPick?(candidate) })
        b.contentHorizontalAlignment = .leading
        b.accessibilityIdentifier = "mention-\(index)"
        return b
    }

    private func fileRow(index: Int, file: FileMatch) -> UIButton {
        var c = UIButton.Configuration.plain()
        let name = file.path.split(separator: "/").last.map(String.init) ?? file.path
        let dir = file.path.components(separatedBy: "/").dropLast().joined(separator: "/")
        c.image = UIImage(systemName: file.isDir ? "folder" : "doc.text", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .medium))
        c.imagePadding = 10
        c.baseForegroundColor = Palette.text
        var title = AttributedString(name)
        title.font = Fonts.ui(.sansMedium, 15)
        c.attributedTitle = title
        if !dir.isEmpty {
            var sub = AttributedString(dir)
            sub.font = Fonts.ui(.mono, 11.5)
            sub.foregroundColor = Palette.tertiary
            c.attributedSubtitle = sub
        }
        c.titleAlignment = .leading
        c.contentInsets = NSDirectionalEdgeInsets(top: 8, leading: 14, bottom: 8, trailing: 14)
        let candidate = MentionCandidate.file(file)
        let b = UIButton(configuration: c, primaryAction: UIAction { [weak self] _ in self?.onPick?(candidate) })
        b.contentHorizontalAlignment = .leading
        b.accessibilityIdentifier = "mention-\(index)"
        return b
    }
}
