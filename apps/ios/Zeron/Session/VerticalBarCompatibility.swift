import UIKit

/// The iOS 27.1 vertical-bar APIs, reached by name at runtime.
///
/// The old shim declared the missing types under
/// `#if compiler(>=6.4) && !compiler(>=6.5)`, on the assumption that a
/// compiler below 6.5 ships with an SDK that lacks the APIs. Xcode 27.3 RC
/// broke that: it still reports a `< 6.5` compiler while its iOS 27.3 SDK
/// declares the real `UIBarButtonItem.AxisBehavior`, so the shim's own
/// `AxisBehavior` became ambiguous and the archive failed (#792).
///
/// Swift has no compile-time check for "does this SDK declare X", so nothing
/// here references the APIs directly. Each helper looks the selector up at
/// runtime, does nothing when it is absent (an older OS, or an older SDK
/// than the OS — the feature is simply off, as it was before iOS 27.1), and
/// never invents a type that could collide with UIKit's own. The raw values
/// are the iOS 27.1 header values: `UIBarButtonItemAxisBehaviorVerticalPreferred
/// = 2` (Automatic 0, HorizontalOnly 1) and `UIVerticalBarEdgeUnspecified = 0`
/// (Leading, Trailing non-zero).
enum VerticalBarCompatibility {
    /// `item.axisBehavior = .verticalPreferred` where the API exists.
    static func preferVerticalBar(_ item: UIBarButtonItem) {
        guard #available(iOS 27.1, *),
              item.responds(to: NSSelectorFromString("setAxisBehavior:"))
        else { return }
        item.setValue(NSNumber(value: 2), forKey: "axisBehavior")
    }

    /// `UITraitCollection.systemTraitsAffectingVerticalBarEdge`, or nil where
    /// the API does not exist. Callers must not pass an empty/nil list to
    /// `registerForTraitChanges` (that crashed with the old shim, #851).
    static var systemTraitsAffectingVerticalBarEdge: [UITrait]? {
        guard #available(iOS 27.1, *),
              UITraitCollection.responds(to: NSSelectorFromString("systemTraitsAffectingVerticalBarEdge")),
              let result = UITraitCollection.perform(
                  NSSelectorFromString("systemTraitsAffectingVerticalBarEdge")
              )?.takeUnretainedValue() as? [UITrait]
        else { return nil }
        return result
    }

    /// Whether the system places the vertical bar on an edge for these
    /// traits (`traitCollection.verticalBarEdge != .unspecified`).
    static func isOnVerticalBar(_ traits: UITraitCollection) -> Bool {
        guard #available(iOS 27.1, *),
              traits.responds(to: NSSelectorFromString("verticalBarEdge")),
              let edge = traits.value(forKey: "verticalBarEdge") as? NSNumber
        else { return false }
        return edge.intValue != 0
    }
}
