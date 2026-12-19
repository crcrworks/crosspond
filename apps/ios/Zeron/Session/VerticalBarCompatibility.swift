#if compiler(>=6.4) && !compiler(>=6.5)
import UIKit

/// Xcode 27.0 ships the Swift 6.4 compiler with the iOS 27.0 SDK, which
/// predates the vertical-bar APIs SessionViewController uses on iOS 27.1.
/// The calls are already runtime-guarded with `#available(iOS 27.1, *)`, but
/// the compiler still needs the names. This shim keeps the pre-existing
/// session code buildable on that SDK; a 6.5+ compiler (and its 27.1 SDK)
/// compiles the real APIs instead.
///
/// This is not a feature change: on an SDK without the API there is nothing
/// to call, and `onVerticalBar` stays false exactly as it did before the API
/// existed.
@available(iOS 27.1, *)
extension UIBarButtonItem {
    enum AxisBehavior {
        case automatic
        case verticalPreferred
    }

    var axisBehavior: AxisBehavior {
        get { .automatic }
        set {}
    }
}

@available(iOS 27.1, *)
extension UITraitCollection {
    enum VerticalBarEdge {
        case unspecified
        case leading
        case trailing
    }

    var verticalBarEdge: VerticalBarEdge { .unspecified }

    /// No traits exist without the API; callers must skip registration rather
    /// than pass an empty list (UIKit asserts on a zero-token registration).
    static var systemTraitsAffectingVerticalBarEdge: [UITrait] { [] }
}
#endif
