import MaktabKit
import UIKit
import UIKit.UIGestureRecognizerSubclass

/// Follows one finger or the pencil from paper to air. A second finger means that the page is
/// to be moved, so what was begun is dropped.
final class PenRecognizer: UIGestureRecognizer {
    enum Phase { case began, moved, ended, cancelled }

    var report: (Phase, [PenPoint]) -> Void = { _, _ in }
    private var touch: UITouch?

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        guard touch == nil, touches.count == 1, let first = touches.first else { return stop() }
        touch = first
        state = .began
        report(.began, points(of: first, event))
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        guard let touch, touches.contains(touch) else { return }
        state = .changed
        report(.moved, points(of: touch, event))
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        guard let touch, touches.contains(touch) else { return }
        self.touch = nil
        report(.ended, points(of: touch, event))
        state = .ended
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) { stop() }

    override func reset() {
        super.reset()
        touch = nil
    }

    private func stop() {
        guard touch != nil else {
            if state == .possible { state = .failed }
            return
        }
        touch = nil
        report(.cancelled, [])
        state = .cancelled
    }

    /// Every place between two frames, the oldest first. Without them fast letters get corners.
    private func points(of touch: UITouch, _ event: UIEvent) -> [PenPoint] {
        (event.coalescedTouches(for: touch) ?? [touch]).map { touch in
            let at = touch.preciseLocation(in: view)
            let pencil = touch.type == .pencil && touch.maximumPossibleForce > 0
            return PenPoint(
                x: at.x,
                y: at.y,
                pressure: pencil ? Double(touch.force / touch.maximumPossibleForce) : nil,
                altitude: touch.altitudeAngle,
                time: touch.timestamp
            )
        }
    }
}
