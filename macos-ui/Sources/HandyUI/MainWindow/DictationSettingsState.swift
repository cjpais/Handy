import Darwin
import Foundation

struct HTTPSTTDraft: Equatable {
    enum Credential: Equatable {
        case retain, clear, replace(String)
    }

    var enabled: Bool
    var endpoint: String
    var model: String
    var credential: Credential = .retain

    init(_ settings: ExtendedSettings) {
        enabled = settings.sttHttpEnabled
        endpoint = settings.sttHttpEndpoint
        model = settings.sttHttpModel
    }

    var destination: URLComponents? {
        let value = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard var url = URLComponents(string: value),
              let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = url.host, !host.isEmpty,
              url.user == nil, url.password == nil, url.fragment == nil,
              url.port.map({ (0...65535).contains($0) }) ?? true,
              url.url != nil else { return nil }
        let path = String(url.percentEncodedPath.reversed().drop(while: { $0 == "/" }).reversed())
        if path.isEmpty {
            url.percentEncodedPath = "/v1/audio/transcriptions"
        } else if path.hasSuffix("/v1") {
            url.percentEncodedPath = path + "/audio/transcriptions"
        }
        return url
    }

    var unencryptedRemoteDestination: String? {
        guard let destination, destination.scheme?.lowercased() == "http",
              let host = destination.host, !Self.isLoopback(host) else { return nil }
        return destination.string
    }

    func retainsKey(from saved: ExtendedSettings) -> Bool {
        if endpoint.trimmingCharacters(in: .whitespacesAndNewlines) ==
            saved.sttHttpEndpoint.trimmingCharacters(in: .whitespacesAndNewlines) { return true }
        guard let destination else { return false }
        return Self.sameOrigin(destination, HTTPSTTDraft(saved).destination)
    }

    private static func sameOrigin(_ lhs: URLComponents, _ rhs: URLComponents?) -> Bool {
        guard let rhs else { return false }
        func port(_ url: URLComponents) -> Int {
            url.port ?? (url.scheme?.lowercased() == "https" ? 443 : 80)
        }
        return lhs.scheme?.lowercased() == rhs.scheme?.lowercased() &&
            lhs.url?.host()?.lowercased() == rhs.url?.host()?.lowercased() &&
            port(lhs) == port(rhs)
    }

    private static func isLoopback(_ host: String) -> Bool {
        let host = host.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        if host == "localhost" || host.hasSuffix(".localhost") { return true }
        var v4 = in_addr()
        if inet_pton(AF_INET, host, &v4) == 1 { return UInt32(bigEndian: v4.s_addr) >> 24 == 127 }
        var v6 = in6_addr()
        guard inet_pton(AF_INET6, host, &v6) == 1 else { return false }
        return withUnsafeBytes(of: &v6) { bytes in
            bytes.prefix(15).allSatisfy { $0 == 0 } && bytes[15] == 1 ||
                bytes.prefix(10).allSatisfy { $0 == 0 } &&
                bytes[10] == 255 && bytes[11] == 255 && bytes[12] == 127
        }
    }
}

struct HTTPSTTEdit {
    enum SaveError: Error, Equatable {
        case configurationChanged, invalidEndpoint, insecureCredential, redactedCredential
        case confirmationRequired(String)
    }

    let original: HTTPSTTDraft
    var draft: HTTPSTTDraft

    init(_ settings: ExtendedSettings) {
        original = HTTPSTTDraft(settings)
        draft = original
    }

    func conflicts(with current: ExtendedSettings) -> Bool {
        original.enabled != current.sttHttpEnabled || original.endpoint != current.sttHttpEndpoint
    }

    func patch(current: ExtendedSettings, confirmedDestination: String? = nil) throws(SaveError) -> [String: JSONValue] {
        guard !conflicts(with: current) else { throw .configurationChanged }
        let endpoint = draft.endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        let model = draft.model.trimmingCharacters(in: .whitespacesAndNewlines)
        let endpointChanged = endpoint != original.endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        let modelChanged = model != original.model.trimmingCharacters(in: .whitespacesAndNewlines)
        let enabledChanged = draft.enabled != original.enabled
        var fields: [String: JSONValue] = [:]
        if endpointChanged { fields["stt_http_endpoint"] = .string(endpoint) }
        if modelChanged { fields["stt_http_model"] = .string(model) }
        if enabledChanged { fields["stt_http_enabled"] = .bool(draft.enabled) }

        let hasKey: Bool
        switch draft.credential {
        case .retain:
            hasKey = current.hasSttHttpApiKey && draft.retainsKey(from: current)
        case .clear:
            fields["stt_http_api_key"] = .string("")
            hasKey = false
        case .replace(let replacement):
            let key = replacement.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !key.isEmpty, key != "[REDACTED]" else { throw .redactedCredential }
            fields["stt_http_api_key"] = .string(key)
            hasKey = true
        }
        guard !fields.isEmpty else { return [:] }
        fields["if_stt_http"] = .object([
            "enabled": .bool(original.enabled),
            "endpoint": .string(original.endpoint),
        ])

        let cleanupOnly = !endpointChanged && !modelChanged && !(enabledChanged && draft.enabled) &&
            (draft.credential == .clear || (enabledChanged && draft.credential == .retain))
        if !cleanupOnly, draft.destination == nil, draft.enabled || !endpoint.isEmpty || hasKey {
            throw .invalidEndpoint
        }
        if let destination = draft.unencryptedRemoteDestination, !cleanupOnly || draft.enabled {
            if hasKey { throw .insecureCredential }
            if destination != confirmedDestination { throw .confirmationRequired(destination) }
        }
        return fields
    }
}

@MainActor
@Observable
final class DictationSettingsState {
    private(set) var settings: ExtendedSettings?
    private(set) var saving = false
    private(set) var error: String?
    private var sequence = 0

    var duckingPercent: String?
    var pauseMs: String?
    var fillerWords: String?
    var editPrompt: String?
    private(set) var http: HTTPSTTEdit?
    private(set) var httpConflict = false
    var unencryptedHTTPDestination: String?

    func refresh(client: ControlApiClient) async {
        guard !saving else { return }
        sequence += 1
        let request = sequence
        do {
            let loaded = try await client.getExtendedSettings()
            guard request == sequence, !Task.isCancelled else { return }
            acceptSettings(loaded)
            error = nil
        } catch {
            guard request == sequence, !Task.isCancelled else { return }
            self.error = "Could not load dictation settings."
        }
    }

    @discardableResult
    func save(_ fields: [String: JSONValue], client: ControlApiClient) async -> Bool {
        guard settings != nil, !saving else { return false }
        sequence += 1
        saving = true
        defer { saving = false }
        do {
            acceptSettings(try await client.patchExtendedSettings(JSONSettingsPatch(fields)))
            error = nil
            return true
        } catch {
            self.error = "Could not save dictation settings. Try again."
            return false
        }
    }

    func updateHTTP(_ update: (inout HTTPSTTDraft) -> Void) {
        guard let settings, !saving, !httpConflict else { return }
        var edit = http ?? HTTPSTTEdit(settings)
        update(&edit.draft)
        http = edit.draft == edit.original ? nil : edit
        unencryptedHTTPDestination = nil
    }

    func discardHTTP() {
        http = nil
        httpConflict = false
        unencryptedHTTPDestination = nil
        error = nil
    }

    func saveHTTP(client: ControlApiClient, confirmedDestination: String? = nil) async {
        guard let http, !saving, !httpConflict else { return }
        sequence += 1
        saving = true
        defer { saving = false }
        let current: ExtendedSettings
        do {
            current = try await client.getExtendedSettings()
            acceptSettings(current)
            error = nil
        } catch {
            self.error = "Could not load dictation settings."
            return
        }

        let fields: [String: JSONValue]
        do {
            fields = try http.patch(current: current, confirmedDestination: confirmedDestination)
        } catch {
            switch error {
            case .configurationChanged: httpConflict = true
            case .confirmationRequired(let destination): unencryptedHTTPDestination = destination
            case .invalidEndpoint: self.error = "Enter an HTTP or HTTPS endpoint without URL credentials or a fragment."
            case .insecureCredential: self.error = "API keys require HTTPS or a loopback HTTP endpoint."
            case .redactedCredential: self.error = "Enter a new API key or choose Clear."
            }
            return
        }
        if fields.isEmpty {
            discardHTTP()
            return
        }
        do {
            let updated = try await client.patchExtendedSettings(JSONSettingsPatch(fields))
            discardHTTP()
            acceptSettings(updated)
        } catch ControlApiError.httpStatus(412, _) {
            httpConflict = true
            if let latest = try? await client.getExtendedSettings() { acceptSettings(latest) }
        } catch {
            self.error = "Could not save dictation settings. Try again."
        }
    }

    private func acceptSettings(_ settings: ExtendedSettings) {
        self.settings = settings
        if http?.conflicts(with: settings) == true { httpConflict = true }
    }

    nonisolated static func fillerPatch(_ text: String?) -> [String: JSONValue] {
        let words = text?.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        return ["custom_filler_words": words.map { .array($0.map(JSONValue.string)) } ?? .null]
    }

    nonisolated static func contextPatch(_ enabled: Bool) -> [String: JSONValue] {
        ["context_aware_post_processing": .bool(enabled), "include_recent_history_context": .bool(false)]
    }
}
