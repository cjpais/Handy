import Darwin
import Foundation

enum ControlApiError: Error, Equatable, Sendable {
    case discoveryMissing
    case invalidDiscovery
    case unauthorized
    case forbidden
    case httpStatus(Int, String)
    case invalidResponse
    case cancelled
}

/// Reads `control_api.json`, streams `GET /v1/events`, and issues REST calls.
actor ControlApiClient {
    struct Handlers: Sendable {
        var onConnected: @Sendable () -> Void
        var onDisconnected: @Sendable () -> Void
        var onEnvelope: @Sendable (UiEventEnvelope) -> Void
        var onMicLevel: @Sendable (MicLevel) -> Void
        var onSettingsChanged: @Sendable () -> Void
    }

    private let session: URLSession
    private var discovery: ControlDiscovery?
    private var streamTask: Task<Void, Never>?
    private var running = false
    private var handlers: Handlers?
    private var didSignalReady = false
    private var reconnectDelay: TimeInterval = 0.25
    private let readyFile: String?
    private let readyFd: Int32?
    private let discoveryOverride: String?

    init(
        readyFile: String? = nil,
        readyFd: Int32? = nil,
        discoveryOverride: String? = nil,
        session: URLSession? = nil
    ) {
        self.readyFile = readyFile
        self.readyFd = readyFd
        self.discoveryOverride = discoveryOverride
        if let session {
            self.session = session
        } else {
            let config = URLSessionConfiguration.ephemeral
            config.timeoutIntervalForRequest = 30
            config.timeoutIntervalForResource = 60 * 60 * 24
            config.waitsForConnectivity = false
            config.httpCookieAcceptPolicy = .never
            config.httpShouldSetCookies = false
            self.session = URLSession(configuration: config)
        }
    }

    func start(handlers: Handlers) {
        self.handlers = handlers
        guard !running else { return }
        running = true
        streamTask = Task { [weak self] in
            await self?.runLoop()
        }
    }

    func stop() {
        running = false
        streamTask?.cancel()
        streamTask = nil
        let disconnected = handlers?.onDisconnected
        handlers = nil
        disconnected?()
    }

    // MARK: - Discovery

    /// Ordered discovery file candidates:
    /// 1. `--ui-discovery <path>` CLI override (authoritative).
    /// 2. `HANDY_UI_IPC_DISCOVERY` environment override (authoritative).
    /// 3. `~/Library/Application Support/com.pais.handy/ui_ipc.json`.
    /// 4. `~/Library/Application Support/com.pais.handy/control_api.json`
    ///    (or `HANDY_CONTROL_API_DISCOVERY` when that legacy override is set).
    static func discoveryCandidates(
        cliPath: String? = nil,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        home: String = NSHomeDirectory()
    ) -> [String] {
        if let cliPath, !cliPath.isEmpty {
            return [cliPath]
        }
        if let override = environment["HANDY_UI_IPC_DISCOVERY"], !override.isEmpty {
            return [override]
        }
        let directory = (home as NSString)
            .appendingPathComponent("Library/Application Support/com.pais.handy")
        var candidates = [(directory as NSString).appendingPathComponent("ui_ipc.json")]
        if let legacy = environment["HANDY_CONTROL_API_DISCOVERY"], !legacy.isEmpty {
            candidates.append(legacy)
        } else {
            candidates.append((directory as NSString).appendingPathComponent("control_api.json"))
        }
        return candidates
    }

    static func discoveryPath(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        home: String = NSHomeDirectory()
    ) -> String {
        discoveryCandidates(environment: environment, home: home).first ?? ""
    }

    func loadDiscovery() throws -> ControlDiscovery {
        let candidates = Self.discoveryCandidates(cliPath: discoveryOverride)
        var sawExistingFile = false
        for path in candidates {
            let url = URL(fileURLWithPath: path)
            guard let data = try? Data(contentsOf: url) else { continue }
            sawExistingFile = true
            guard let decoded = try? HandyJSON.decoder.decode(ControlDiscovery.self, from: data),
                  !decoded.url.isEmpty,
                  URL(string: decoded.url) != nil,
                  decoded.token.count == 64,
                  decoded.token.unicodeScalars.allSatisfy({
                      CharacterSet(charactersIn: "0123456789abcdefABCDEF").contains($0)
                  })
            else {
                continue
            }
            discovery = decoded
            return decoded
        }
        throw sawExistingFile ? ControlApiError.invalidDiscovery : ControlApiError.discoveryMissing
    }

    // MARK: - REST

    func getStatus() async throws -> StatusResponse {
        try await get("/v1/status")
    }

    func getModels() async throws -> [ModelInfo] {
        try await get("/v1/models")
    }

    func getProfiles() async throws -> [AppProfile] {
        try await get("/v1/profiles")
    }

    func getHistory(limit: Int = 8, query: String? = nil) async throws -> HistoryPage {
        var path = "/v1/history?limit=\(limit)"
        if let query, !query.isEmpty,
           let encoded = query.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed)
        {
            path += "&q=\(encoded)"
        }
        return try await get(path)
    }

    func getSettings() async throws -> SettingsPayload {
        try await get("/v1/settings")
    }

    func getActiveApp() async throws -> ActiveAppResponse {
        try await get("/v1/active-app")
    }

    func selectModel(_ modelId: String) async throws -> SelectModelResponse {
        try await post("/v1/models/select", body: SelectModelRequest(modelId: modelId))
    }

    func setPostProcessPaused(_ paused: Bool) async throws -> OkResponse {
        try await post("/v1/ui/post-process-pause", body: ["paused": paused])
    }

    func lastDictation() async throws -> HistoryEntry? {
        try await get("/v1/ui/last-dictation")
    }

    func patchSettings(_ settingsPatch: SettingsPatch) async throws -> SettingsPayload {
        try await patch("/v1/settings", body: settingsPatch)
    }

    // MARK: - Native main window endpoints

    func getAudioDevices() async throws -> AudioDevicesResponse {
        try await get("/v1/audio/devices")
    }

    func playTestSound(kind: String = "start") async throws -> OkResponse {
        try await post("/v1/audio/test-sound", body: TestSoundRequest(kind: kind))
    }

    func saveHistoryEntry(id: Int64, saved: Bool) async throws -> HistorySaveResponse {
        try await post("/v1/history/\(id)/save", body: HistorySaveRequest(saved: saved))
    }

    func deleteHistoryEntry(id: Int64) async throws -> OkResponse {
        try await delete("/v1/history/\(id)")
    }

    func retryHistoryEntry(id: Int64) async throws -> OkResponse {
        try await postEmpty("/v1/history/\(id)/retry")
    }

    func cancelHistoryRetry(id: Int64) async throws -> OkResponse {
        try await postEmpty("/v1/history/\(id)/cancel-retry")
    }

    func historyAudioPath(id: Int64) async throws -> HistoryAudioPathResponse {
        try await get("/v1/history/\(id)/audio-path")
    }

    func downloadModel(_ modelId: String) async throws -> DownloadModelResponse {
        try await post("/v1/models/download", body: SelectModelRequest(modelId: modelId))
    }

    func deleteModel(id: String) async throws -> OkResponse {
        try await delete("/v1/models/\(Self.pathComponent(id))")
    }

    func cancelModelDownload(id: String) async throws -> OkResponse {
        try await postEmpty("/v1/models/\(Self.pathComponent(id))/cancel-download")
    }

    func rescanModels() async throws -> OkResponse {
        try await postEmpty("/v1/models/rescan")
    }

    func unloadModel() async throws -> OkResponse {
        try await postEmpty("/v1/models/unload")
    }

    func changeShortcut(id: String, binding: String) async throws -> BindingResponse {
        try await post("/v1/ui/shortcuts/change", body: ShortcutChangeRequest(id: id, binding: binding))
    }

    func resetShortcut(id: String) async throws -> BindingResponse {
        try await post("/v1/ui/shortcuts/reset", body: ShortcutIdRequest(id: id))
    }

    func suspendShortcuts(id: String, timeoutSecs: UInt64? = nil) async throws -> OkResponse {
        try await post(
            "/v1/ui/shortcuts/suspend",
            body: ShortcutSuspendRequest(id: id, timeoutSecs: timeoutSecs)
        )
    }

    func resumeShortcuts(id: String) async throws -> OkResponse {
        try await post("/v1/ui/shortcuts/resume", body: ShortcutIdRequest(id: id))
    }

    func ackWindow(id: UInt64) async throws -> WindowAckResponse {
        try await post("/v1/ui/window-ack", body: WindowAckRequest(id: id))
    }

    func quit() async throws -> OkResponse {
        try await postEmpty("/v1/ui/quit")
    }

    func transcribeFile(path: String) async throws -> HistoryEntry {
        try await post("/v1/transcribe/file", body: TranscribeFileRequest(path: path))
    }

    static func pathComponent(_ raw: String) -> String {
        raw.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? raw
    }

    func openWindow(target: String) async throws -> OpenWindowResponse {
        try await post("/v1/control/open-window", body: OpenWindowRequest(target: target))
    }

    func toggleDictation(binding: String) async throws -> ToggleResponse {
        let postProcess = binding == "transcribe_with_post_process"
        return try await post(
            "/v1/control/toggle",
            body: ToggleRequest(mode: postProcess ? "post_process" : binding, postProcess: postProcess)
        )
    }

    func cancel() async throws -> OkResponse {
        try await post("/v1/control/cancel", body: Optional<ToggleRequest>.none)
    }

    func startConversation() async throws -> ConversationStatus {
        try await post("/v1/voice/convo/start", body: Optional<ToggleRequest>.none)
    }

    func pauseConversation() async throws -> ConversationStatus {
        try await post("/v1/voice/convo/pause", body: Optional<ToggleRequest>.none)
    }

    func resumeConversation() async throws -> ConversationStatus {
        try await post("/v1/voice/convo/resume", body: Optional<ToggleRequest>.none)
    }

    func stopConversation() async throws -> ConversationStatus {
        try await post("/v1/voice/convo/stop", body: Optional<ToggleRequest>.none)
    }

    // MARK: - Stream loop

    private func runLoop() async {
        reconnectDelay = 0.25
        while running && !Task.isCancelled {
            do {
                let info = try loadDiscovery()
                try await consumeEvents(discovery: info)
                reconnectDelay = 0.25
            } catch is CancellationError {
                break
            } catch ControlApiError.cancelled {
                break
            } catch {
                handlers?.onDisconnected()
                if shouldRediscover(error) {
                    discovery = nil
                }
                let nanos = UInt64(reconnectDelay * 1_000_000_000)
                try? await Task.sleep(nanoseconds: nanos)
                reconnectDelay = min(reconnectDelay * 2, 5.0)
            }
        }
        handlers?.onDisconnected()
    }

    private func shouldRediscover(_ error: Error) -> Bool {
        switch error {
        case ControlApiError.unauthorized, ControlApiError.forbidden,
             ControlApiError.discoveryMissing, ControlApiError.invalidDiscovery:
            return true
        default:
            return true
        }
    }

    private func consumeEvents(discovery: ControlDiscovery) async throws {
        let request = try makeRequest(discovery: discovery, method: "GET", path: "/v1/events")
        let (bytes, response) = try await session.bytes(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw ControlApiError.invalidResponse
        }
        if http.statusCode == 401 { throw ControlApiError.unauthorized }
        if http.statusCode == 403 { throw ControlApiError.forbidden }
        guard http.statusCode == 200 else {
            throw ControlApiError.httpStatus(http.statusCode, "SSE failed")
        }

        handlers?.onConnected()

        var parser = SseParser()
        var reader = SseLineReader()
        var sawSnapshot = false
        for try await byte in bytes {
            if Task.isCancelled || !running { throw ControlApiError.cancelled }
            guard let line = reader.push(byte) else { continue }
            guard let payload = parser.push(line: line) else { continue }
            if !sawSnapshot, payload.isSnapshot {
                sawSnapshot = true
                reconnectDelay = 0.25
                signalReadyIfNeeded()
            }
            dispatch(payload)
        }
        throw ControlApiError.invalidResponse
    }

    private func dispatch(_ payload: SsePayload) {
        switch payload {
        case .envelope(let envelope):
            handlers?.onEnvelope(envelope)
            if case .settingsChanged = envelope.event {
                handlers?.onSettingsChanged()
            }
        case .micLevel(let level):
            handlers?.onMicLevel(level)
        }
    }

    private func signalReadyIfNeeded() {
        guard !didSignalReady else { return }
        let payload = Data("ready\n".utf8)
        if let readyFile {
            guard Self.writeReadyFileAtomically(payload, to: readyFile) else { return }
        }
        if let readyFd {
            payload.withUnsafeBytes { buffer in
                guard let base = buffer.baseAddress else { return }
                _ = write(readyFd, base, payload.count)
            }
        }
        didSignalReady = true
    }

    /// Writes `ready\n` to a sibling temp file, then `rename`s onto `path`.
    static func writeReadyFileAtomically(_ payload: Data, to path: String) -> Bool {
        let tempPath = path + ".tmp"
        let tempURL = URL(fileURLWithPath: tempPath)
        do {
            try payload.write(to: tempURL, options: [])
        } catch {
            try? FileManager.default.removeItem(at: tempURL)
            return false
        }
        if rename(tempPath, path) == 0 {
            return FileManager.default.fileExists(atPath: path)
        }
        try? FileManager.default.removeItem(atPath: path)
        let renamed = rename(tempPath, path) == 0
        if !renamed {
            try? FileManager.default.removeItem(at: tempURL)
        }
        return renamed && FileManager.default.fileExists(atPath: path)
    }

    // MARK: - HTTP helpers

    private func currentDiscovery() throws -> ControlDiscovery {
        if let discovery { return discovery }
        return try loadDiscovery()
    }

    private func makeRequest(
        discovery: ControlDiscovery,
        method: String,
        path: String,
        body: Data? = nil
    ) throws -> URLRequest {
        guard let base = URL(string: discovery.url) else {
            throw ControlApiError.invalidDiscovery
        }
        guard let url = URL(string: path, relativeTo: base)?.absoluteURL else {
            throw ControlApiError.invalidDiscovery
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.setValue("Bearer \(discovery.token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        if path == "/v1/events" || method == "GET" && path.hasPrefix("/v1/events") {
            request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
            request.timeoutInterval = 60 * 60 * 24
        }
        return request
    }

    private func get<T: Decodable>(_ path: String) async throws -> T {
        try await send(method: "GET", path: path, body: nil)
    }

    private func post<Body: Encodable, T: Decodable>(_ path: String, body: Body?) async throws -> T {
        let data: Data?
        if let body {
            data = try HandyJSON.encoder.encode(body)
        } else {
            data = Data("{}".utf8)
        }
        return try await send(method: "POST", path: path, body: data)
    }

    private func patch<Body: Encodable, T: Decodable>(_ path: String, body: Body) async throws -> T {
        let data = try HandyJSON.encoder.encode(body)
        return try await send(method: "PATCH", path: path, body: data)
    }

    private func delete<T: Decodable>(_ path: String) async throws -> T {
        try await send(method: "DELETE", path: path, body: nil)
    }

    private func postEmpty<T: Decodable>(_ path: String) async throws -> T {
        try await send(method: "POST", path: path, body: Data("{}".utf8))
    }

    private func send<T: Decodable>(method: String, path: String, body: Data?) async throws -> T {
        do {
            return try await perform(method: method, path: path, body: body)
        } catch ControlApiError.unauthorized, ControlApiError.forbidden {
            discovery = nil
            return try await perform(method: method, path: path, body: body)
        } catch {
            discovery = nil
            throw error
        }
    }

    private func perform<T: Decodable>(method: String, path: String, body: Data?) async throws -> T {
        let info = try currentDiscovery()
        let request = try makeRequest(discovery: info, method: method, path: path, body: body)
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw ControlApiError.invalidResponse
        }
        if http.statusCode == 401 { throw ControlApiError.unauthorized }
        if http.statusCode == 403 { throw ControlApiError.forbidden }
        guard (200..<300).contains(http.statusCode) else {
            let message = (try? HandyJSON.decoder.decode(ApiErrorBody.self, from: data))?.error
                ?? String(data: data, encoding: .utf8)
                ?? "HTTP \(http.statusCode)"
            throw ControlApiError.httpStatus(http.statusCode, message)
        }
        if T.self == OkResponse.self, data.isEmpty {
            return OkResponse(ok: true) as! T
        }
        do {
            return try HandyJSON.decoder.decode(T.self, from: data)
        } catch {
            throw ControlApiError.invalidResponse
        }
    }
}

// MARK: - SSE framing

/// Accumulates raw SSE bytes into lines, preserving the empty lines that
/// `AsyncBytes.lines` drops. `\n` ends a line; a trailing `\r` is stripped.
struct SseLineReader: Sendable {
    private var buffer: [UInt8] = []

    mutating func push(_ byte: UInt8) -> String? {
        if byte == 0x0A {
            var lineBytes = buffer
            buffer.removeAll(keepingCapacity: true)
            if lineBytes.last == 0x0D {
                lineBytes.removeLast()
            }
            return String(decoding: lineBytes, as: UTF8.self)
        }
        buffer.append(byte)
        return nil
    }
}

enum SseFraming {
    /// Decode a complete UTF-8 SSE body the way the live byte reader does.
    static func payloads(from data: Data) -> [SsePayload] {
        var reader = SseLineReader()
        var parser = SseParser()
        var payloads: [SsePayload] = []
        for byte in data {
            guard let line = reader.push(byte) else { continue }
            if let payload = parser.push(line: line) {
                payloads.append(payload)
            }
        }
        return payloads
    }

    static func payloads(from text: String) -> [SsePayload] {
        payloads(from: Data(text.utf8))
    }
}

extension SsePayload {
    var isSnapshot: Bool {
        if case .envelope(let envelope) = self, case .snapshot = envelope.event {
            return true
        }
        return false
    }
}

// MARK: - SSE parser

struct SseParser: Sendable {
    private var eventName: String = "message"
    private var dataLines: [String] = []

    mutating func push(line: String) -> SsePayload? {
        if line.isEmpty {
            defer {
                eventName = "message"
                dataLines.removeAll(keepingCapacity: true)
            }
            return decodeFrame()
        }
        if line.hasPrefix(":") {
            return nil
        }
        if line.hasPrefix("event:") {
            eventName = String(line.dropFirst(6)).trimmingCharacters(in: .whitespaces)
            return nil
        }
        if line.hasPrefix("data:") {
            var value = String(line.dropFirst(5))
            if value.hasPrefix(" ") { value.removeFirst() }
            dataLines.append(value)
            return nil
        }
        return nil
    }

    private func decodeFrame() -> SsePayload? {
        guard !dataLines.isEmpty else { return nil }
        let data = Data(dataLines.joined(separator: "\n").utf8)
        if eventName == "mic_level" {
            if let level = try? HandyJSON.decoder.decode(MicLevel.self, from: data) {
                return .micLevel(level)
            }
        }
        if let envelope = try? HandyJSON.decoder.decode(UiEventEnvelope.self, from: data) {
            return .envelope(envelope)
        }
        if let level = try? HandyJSON.decoder.decode(MicLevel.self, from: data) {
            return .micLevel(level)
        }
        return nil
    }
}
