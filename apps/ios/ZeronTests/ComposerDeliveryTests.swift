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

    func testAHostChangeResetsTheLatchAndStartsTheNewHostsRead() {
        var state = SendModeReadState()
        state.hostChanged("host-a")
        let old = state.beginRead()
        XCTAssertNotNil(old)

        // Host moves while A's read is still in flight: the latch clears and B's
        // read starts in the same refresh, not after an unrelated refresh.
        state.hostChanged("host-b")
        XCTAssertEqual(state.preferred, .steer)
        let fresh = state.beginRead()
        XCTAssertNotNil(fresh, "host B's read must start while A's is still in flight")

        // A's late answer neither lands nor clears B's in-flight latch.
        XCTAssertFalse(state.finishRead(.queue, token: old!, host: "host-a"))
        XCTAssertEqual(state.preferred, .steer)
        XCTAssertNil(state.beginRead(), "B's read is already in flight")

        XCTAssertTrue(state.finishRead(.queue, token: fresh!, host: "host-b"))
        XCTAssertEqual(state.preferred, .queue)
        XCTAssertNil(state.beginRead(), "one read per host")
    }

    func testAnOldHostsLateReadCannotClobberTheNewHostsAnswer() {
        var state = SendModeReadState()
        state.hostChanged("host-a")
        let old = state.beginRead()!
        state.hostChanged("host-b")
        let fresh = state.beginRead()!

        XCTAssertTrue(state.finishRead(.queue, token: fresh, host: "host-b"))
        XCTAssertEqual(state.preferred, .queue)
        XCTAssertFalse(state.finishRead(.steer, token: old, host: "host-a"))
        XCTAssertEqual(state.preferred, .queue)
    }

    func testChoosingAModePersistsAndStaleAnswersAreIgnored() {
        var state = SendModeReadState()
        state.hostChanged("host-a")
        let read = state.beginRead()!
        // The person chooses Queue while the host read is still in flight.
        let write = state.choose(.queue)
        XCTAssertEqual(state.preferred, .queue)
        XCTAssertFalse(state.finishRead(.steer, token: read, host: "host-a"))
        XCTAssertEqual(state.preferred, .queue)

        // The host answers with what the chat resolves to (a bot override can
        // still win over the device setting) for this same choice only.
        let other = state.choose(.steer)
        XCTAssertFalse(state.finishPersist(.steer, token: write, host: "host-a"))
        XCTAssertTrue(state.finishPersist(.queue, token: other, host: "host-a"))
        XCTAssertEqual(state.preferred, .queue)

        // A host change invalidates the write's answer too.
        let beforeChange = state.choose(.steer)
        state.hostChanged("host-b")
        XCTAssertEqual(state.preferred, .steer)
        XCTAssertFalse(state.finishPersist(.queue, token: beforeChange, host: "host-a"))
        XCTAssertEqual(state.preferred, .steer)
    }
}
