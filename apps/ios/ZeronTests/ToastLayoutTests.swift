import UIKit
import XCTest
@testable import Zeron

/// The toast stays a single line so a short title like "Archived" never
/// breaks mid-word, while its action button stays beside it.
@MainActor
final class ToastLayoutTests: XCTestCase {
    private func mount(width: CGFloat) throws -> (UIWindow, Toast, UILabel, UIButton?) {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 800))
        Toast.show("Archived", action: "Undo", in: window)
        window.layoutIfNeeded()
        guard let toast = window.subviews.compactMap({ $0 as? Toast }).first else {
            XCTFail("toast was not mounted")
            throw UIError()
        }
        toast.layoutIfNeeded()
        guard let label = Self.label(in: toast) else {
            XCTFail("toast label missing")
            throw UIError()
        }
        let button = Self.button(in: toast)
        XCTAssertNotNil(button, "Undo button missing")
        return (window, toast, label, button)
    }

    private struct UIError: Error {}

    private static func label(in view: UIView) -> UILabel? {
        if let label = view as? UILabel, label.text == "Archived" { return label }
        for child in view.subviews {
            if let label = label(in: child) { return label }
        }
        return nil
    }

    private static func button(in view: UIView) -> UIButton? {
        if let button = view as? UIButton, button.accessibilityIdentifier == "toast-action" { return button }
        for child in view.subviews {
            if let button = button(in: child) { return button }
        }
        return nil
    }

    private func assertOneLine(_ label: UILabel, width: CGFloat) {
        XCTAssertEqual(label.numberOfLines, 1, "toast label must stay single-line")
        XCTAssertLessThan(label.bounds.height, label.font.lineHeight * 1.5, "label wrapped at width \(width): \(label.bounds)")
        let lines = Self.renderedLines(of: label)
        XCTAssertEqual(lines, ["Archived"], "unexpected lines at width \(width)")
    }

    private static func renderedLines(of label: UILabel) -> [String] {
        let style = NSMutableParagraphStyle()
        style.lineBreakMode = label.lineBreakMode
        let text = NSAttributedString(
            string: label.text ?? "",
            attributes: [.font: label.font as Any, .paragraphStyle: style]
        )
        let storage = NSTextStorage(attributedString: text)
        let manager = NSLayoutManager()
        let container = NSTextContainer(size: CGSize(width: label.bounds.width, height: .greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        container.maximumNumberOfLines = 1
        manager.addTextContainer(container)
        storage.addLayoutManager(manager)
        manager.ensureLayout(for: container)
        var lines: [String] = []
        manager.enumerateLineFragments(forGlyphRange: NSRange(location: 0, length: storage.length)) { _, _, _, range, _ in
            let chars = manager.characterRange(forGlyphRange: range, actualGlyphRange: nil)
            lines.append((storage.string as NSString).substring(with: chars))
        }
        return lines
    }

    func testArchivedToastStaysOneLineAtPhoneWidth() throws {
        let (_, toast, label, button) = try mount(width: 402)
        defer { toast.dismiss(animated: false) }
        assertOneLine(label, width: 402)
        if let button {
            let labelFrame = label.convert(label.bounds, to: toast)
            let buttonFrame = button.convert(button.bounds, to: toast)
            XCTAssertLessThanOrEqual(labelFrame.maxX, buttonFrame.minX, "text overlaps Undo")
            XCTAssertLessThanOrEqual(buttonFrame.maxX, toast.bounds.maxX, "Undo overflows the toast")
            XCTAssertGreaterThanOrEqual(buttonFrame.minX, toast.bounds.minX, "Undo overflows the toast")
        }
    }

    func testArchivedToastStaysOneLineAtNarrowWidth() throws {
        let (_, toast, label, button) = try mount(width: 220)
        defer { toast.dismiss(animated: false) }
        assertOneLine(label, width: 220)
        if let button {
            let labelFrame = label.convert(label.bounds, to: toast)
            let buttonFrame = button.convert(button.bounds, to: toast)
            XCTAssertLessThanOrEqual(labelFrame.maxX, buttonFrame.minX, "text overlaps Undo")
            XCTAssertLessThanOrEqual(buttonFrame.maxX, toast.bounds.maxX, "Undo overflows the toast")
        }
    }

    func testArchivedToastTruncatesOnOneLineWhenTooNarrowForTheWord() throws {
        let (_, toast, label, button) = try mount(width: 200)
        defer { toast.dismiss(animated: false) }
        XCTAssertEqual(label.numberOfLines, 1)
        XCTAssertLessThan(label.bounds.height, label.font.lineHeight * 1.5, "label wrapped instead of truncating")
        if let button {
            let labelFrame = label.convert(label.bounds, to: toast)
            let buttonFrame = button.convert(button.bounds, to: toast)
            XCTAssertLessThanOrEqual(labelFrame.maxX, buttonFrame.minX, "text overlaps Undo")
        }
    }
}
