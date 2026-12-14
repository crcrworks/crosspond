import XCTest
@testable import Zeron

/// What a send while a turn runs becomes (ADR 0075, issues #482 and #494):
/// Steer is the default, and the queue is where a steer cannot mean "now".
@MainActor
final class ComposerDeliveryTests: XCTestCase {
    func testABusySendSteersWhenTheAgentTakesItAndQueuesOtherwise() {
        XCTAssertEqual(DeliveryMode.steer.whileBusy(canSteer: true), .steer)
        // Files, a turn-boundary harness, or a capability not yet read: the
        // safe path, never a button claiming to steer.
        XCTAssertEqual(DeliveryMode.steer.whileBusy(canSteer: false), .queue)
        // An explicit Queue stays honoured.
        XCTAssertEqual(DeliveryMode.queue.whileBusy(canSteer: true), .queue)
        XCTAssertEqual(DeliveryMode.queue.whileBusy(canSteer: false), .queue)
        // Stop-and-send is its own choice, not a mid-turn delivery.
        XCTAssertEqual(DeliveryMode.interrupt.whileBusy(canSteer: true), .interrupt)
    }

    func testTheComposerDefaultsToSteer() {
        XCTAssertEqual(ComposerBar(frame: .zero).preferredDelivery, .steer)
    }
}
