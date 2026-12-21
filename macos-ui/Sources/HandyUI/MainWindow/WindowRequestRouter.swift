import Foundation

/// Routes durable backend window requests to the native main window and
/// immediately acknowledges them via `POST /v1/ui/window-ack`.
@MainActor
final class WindowRequestRouter {
    private let open: @MainActor (String) -> Void
    private let ack: @MainActor (UInt64) async -> Void

    init(
        open: @escaping @MainActor (String) -> Void,
        ack: @escaping @MainActor (UInt64) async -> Void
    ) {
        self.open = open
        self.ack = ack
    }

    /// Open/focus the native window for `request.target`, then ack `request.id`.
    /// The returned task runs the ack; callers normally discard it.
    @discardableResult
    func handle(_ request: WindowRequest) -> Task<Void, Never> {
        open(request.target)
        let ack = self.ack
        let id = request.id
        return Task { @MainActor in
            await ack(id)
        }
    }

    /// Handle a durable `pending_window_request` carried on a snapshot. Returns
    /// `nil` when the snapshot has no pending request.
    @discardableResult
    func handlePending(in snapshot: UiSnapshot) -> Task<Void, Never>? {
        guard let pending = snapshot.pendingWindowRequest else { return nil }
        return handle(pending)
    }

    /// Translate an `open_window` event into the same durable request path.
    @discardableResult
    func handle(event: UiEvent) -> Task<Void, Never>? {
        if case .openWindow(let id, let target) = event {
            return handle(WindowRequest(id: id, target: target))
        }
        return nil
    }
}
