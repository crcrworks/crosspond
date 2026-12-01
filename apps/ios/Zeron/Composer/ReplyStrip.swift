import UIKit

/// The composer's answer block: the message a draft answers, drawn above the
/// capsule — accent bar, who said it, one quoted line, and a close button.
/// Sized 0 and hidden while no reply is staged.
final class ReplyStrip: UIView {
    var onClose: (() -> Void)?
    private(set) var target: ReplyTarget?
    private let card = Glass.surface(radius: 14)
    private let bar = UIView()
    private let header = UILabel()
    private let quote = UILabel()
    private let close = UIButton(type: .system)

    override init(frame: CGRect) {
        super.init(frame: frame)
        card.translatesAutoresizingMaskIntoConstraints = false
        addSubview(card)
        let content = card.contentView

        bar.backgroundColor = Palette.accent
        bar.layer.cornerRadius = 1
        bar.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(bar)

        header.font = Fonts.ui(.sansMedium, 11)
        header.textColor = Palette.tertiary
        header.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(header)

        quote.font = Fonts.ui(.sans, 13)
        quote.textColor = Palette.secondary
        quote.numberOfLines = 1
        quote.lineBreakMode = .byTruncatingTail
        quote.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(quote)

        close.setImage(UIImage(systemName: "xmark", withConfiguration: UIImage.SymbolConfiguration(pointSize: 11, weight: .semibold)), for: .normal)
        close.tintColor = Palette.tertiary
        close.accessibilityLabel = "Cancel reply"
        close.accessibilityIdentifier = "reply-cancel"
        close.addAction(UIAction { [weak self] _ in self?.onClose?() }, for: .touchUpInside)
        close.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(close)

        // Compressible: the composer sets this view's height to 0 while no
        // reply is staged, and the content must not fight that.
        let cardBottom = card.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6)
        cardBottom.priority = .defaultHigh
        NSLayoutConstraint.activate([
            card.topAnchor.constraint(equalTo: topAnchor),
            card.leadingAnchor.constraint(equalTo: leadingAnchor),
            card.trailingAnchor.constraint(equalTo: trailingAnchor),
            cardBottom,

            bar.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 10),
            // Pinned by height, not top-to-bottom: while no reply is staged
            // the whole strip collapses to 0 and nothing fights that.
            bar.centerYAnchor.constraint(equalTo: content.centerYAnchor),
            bar.heightAnchor.constraint(equalToConstant: 26),
            bar.widthAnchor.constraint(equalToConstant: 2),

            header.leadingAnchor.constraint(equalTo: bar.trailingAnchor, constant: 9),
            header.topAnchor.constraint(equalTo: content.topAnchor, constant: 7),
            header.trailingAnchor.constraint(lessThanOrEqualTo: close.leadingAnchor, constant: -8),

            quote.leadingAnchor.constraint(equalTo: header.leadingAnchor),
            quote.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 1),
            quote.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -7),
            quote.trailingAnchor.constraint(equalTo: close.leadingAnchor, constant: -8),

            close.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -10),
            close.topAnchor.constraint(equalTo: content.topAnchor, constant: 6),
            close.widthAnchor.constraint(equalToConstant: 24),
            close.heightAnchor.constraint(equalToConstant: 24),
            heightAnchor.constraint(greaterThanOrEqualToConstant: 0),
        ])
        clipsToBounds = true
        isHidden = true
        alpha = 0
    }

    required init?(coder: NSCoder) { fatalError() }

    func show(_ target: ReplyTarget) {
        self.target = target
        let who: String
        if target.role == "user" {
            who = "You"
        } else if let name = target.name, !name.isEmpty {
            who = "@" + name.lowercased()
        } else {
            who = target.role == "system" ? "this chat" : "the agent"
        }
        header.text = "REPLYING TO " + who.uppercased()
        quote.text = target.excerpt
        setVisible(true)
    }

    func clear() {
        target = nil
        setVisible(false)
    }

    private func setVisible(_ visible: Bool) {
        guard visible == isHidden else { return }
        isHidden = !visible
        if visible {
            alpha = 0
            transform = CGAffineTransform(translationX: 0, y: 4)
        }
        UIView.animate(withDuration: 0.2, delay: 0, options: [.curveEaseOut, .beginFromCurrentState]) {
            self.alpha = visible ? 1 : 0
            self.transform = visible ? .identity : CGAffineTransform(translationX: 0, y: 4)
        } completion: { _ in
            if !visible { self.isHidden = true }
        }
    }
}
