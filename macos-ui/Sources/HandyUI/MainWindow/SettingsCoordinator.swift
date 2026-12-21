import Observation

/// One ordered projection for the window, menu and HUD. Writes also run in
/// order on the server, so an SSE refresh cannot resurrect an older PATCH.
@MainActor
@Observable
final class SettingsCoordinator {
    var value: SettingsPayload? {
        didSet { if let value { onChange?(value) } }
    }
    var onChange: ((SettingsPayload) -> Void)?

    private var sequence = 0
    private var latestMutation = 0
    private var lastRead = 0
    private var writes: Task<Void, Error>?
    private var confirmed: SettingsPayload?

    @discardableResult
    func read(_ fetch: () async throws -> SettingsPayload) async throws -> Bool {
        sequence += 1
        let ticket = sequence
        // A change notification can arrive before its PATCH response.
        _ = await writes?.result
        guard ticket > latestMutation, ticket > lastRead else { return false }
        let response: SettingsPayload
        do {
            response = try await fetch()
        } catch {
            guard ticket > latestMutation, ticket > lastRead else { return false }
            throw error
        }
        guard ticket > latestMutation, ticket > lastRead else { return false }
        lastRead = ticket
        value = response
        return true
    }

    /// While a newer optimistic edit is visible, keep earlier results only
    /// as a rollback baseline. Never publish an intermediate snapshot.
    func write(
        optimistic patch: SettingsPatch = SettingsPatch(),
        _ send: @escaping @MainActor (SettingsPayload) async throws -> SettingsPayload
    ) async throws {
        sequence += 1
        let ticket = sequence
        latestMutation = ticket
        let previous = writes
        if previous == nil { confirmed = value }
        if let value, !patch.fields.isEmpty { self.value = patch.applying(to: value) }
        let request = Task { @MainActor in
            _ = await previous?.result
            defer {
                if ticket == latestMutation {
                    value = confirmed
                    writes = nil
                }
            }
            confirmed = try await send(confirmed ?? SettingsPayload())
        }
        writes = request
        try await request.value
    }
}
