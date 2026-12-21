import Foundation

/// Concurrent consumers share a read. Invalidations fence off older responses,
/// including requests whose transport doesn't cooperate with cancellation.
@MainActor
final class RefreshGate<Value: Sendable> {
    private var pending: Task<Void, Error>?
    private var updated: ContinuousClock.Instant?

    func invalidate() {
        pending?.cancel()
        pending = nil
        updated = nil
    }

    func refresh(maxAge: Duration = .seconds(5),
                 fetch: @escaping @Sendable () async throws -> Value,
                 apply: @escaping @MainActor (Value) -> Void) async throws {
        if let pending { return try await pending.value }
        if let updated, updated.duration(to: .now) < maxAge { return }
        let task = Task {
            defer { if !Task.isCancelled { pending = nil } }
            let value: Value
            do {
                value = try await fetch()
            } catch {
                try Task.checkCancellation()
                throw error
            }
            try Task.checkCancellation()
            updated = .now
            apply(value)
        }
        pending = task
        try await task.value
    }
}
