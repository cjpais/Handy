import AVFoundation
import AudioToolbox
import CoreAudio
import Foundation

enum MeetingCaptureError: LocalizedError {
    case microphonePermission
    case screenPermission
    case noDisplay
    case noMicrophoneAudio
    case invalidAudio

    var errorDescription: String? {
        switch self {
        case .microphonePermission: "Allow microphone access in System Settings to record a meeting."
        case .screenPermission: "Allow System Audio Recording in System Settings, then reopen Handy."
        case .noDisplay: "A display is required to capture system audio."
        case .noMicrophoneAudio: "No microphone audio was captured."
        case .invalidAudio: "Handy could not read the meeting audio."
        }
    }
}

struct MeetingAudioTrack: Sendable {
    static let sampleRate = 16_000
    static let maximumSeconds = 3_600
    static let maximumFrames = maximumSeconds * sampleRate

    private(set) var firstFrame: Int64?
    private(set) var samples: [Int16] = []

    mutating func append(_ chunk: [Int16], at frame: Int64) {
        guard !chunk.isEmpty else { return }
        let origin = firstFrame ?? frame
        firstFrame = origin
        let offset = frame - origin
        guard offset > -Int64(chunk.count), offset < Int64(Self.maximumFrames) else { return }
        let alreadyRecorded = max(0, samples.count - Int(offset))
        let start = Int(offset) + alreadyRecorded
        guard alreadyRecorded < chunk.count, start < Self.maximumFrames else { return }
        if start > samples.count {
            samples.append(contentsOf: repeatElement(0, count: start - samples.count))
        }
        samples.append(contentsOf: chunk.dropFirst(alreadyRecorded).prefix(Self.maximumFrames - start))
    }
}

struct MeetingRecording: Sendable {
    var microphone: MeetingAudioTrack
    var systemAudio: MeetingAudioTrack

    private var origin: Int64 {
        min(microphone.firstFrame ?? .max, systemAudio.firstFrame ?? .max)
    }

    var frameCount: Int {
        guard origin != .max else { return 0 }
        let micEnd = (microphone.firstFrame ?? origin) - origin + Int64(microphone.samples.count)
        let systemEnd = (systemAudio.firstFrame ?? origin) - origin + Int64(systemAudio.samples.count)
        return Int(min(Int64(MeetingAudioTrack.maximumFrames), max(micEnd, systemEnd)))
    }

    func mixedPCM(in range: Range<Int>) -> [Int16] {
        let micStart = Int((microphone.firstFrame ?? origin) - origin)
        let systemStart = Int((systemAudio.firstFrame ?? origin) - origin)
        return range.map { frame in
            let micIndex = frame - micStart
            let systemIndex = frame - systemStart
            let mic = microphone.samples.indices.contains(micIndex) ? Int(microphone.samples[micIndex]) : 0
            let system = systemAudio.samples.indices.contains(systemIndex) ? Int(systemAudio.samples[systemIndex]) : 0
            return Int16(clamping: mic + system)
        }
    }

    func writeWAV(id: UUID) throws -> URL {
        guard frameCount > 0 else { throw MeetingCaptureError.invalidAudio }
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("HandyMeeting-\(id.uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        do {
            let path = directory.appendingPathComponent("Meeting-\(id.uuidString).wav")
            guard FileManager.default.createFile(atPath: path.path, contents: nil,
                                                 attributes: [.posixPermissions: 0o600]) else {
                throw CocoaError(.fileWriteUnknown)
            }
            let handle = try FileHandle(forWritingTo: path)
            defer { try? handle.close() }
            let count = UInt32(frameCount) * 2
            var header = Data("RIFF".utf8)
            header.appendLittleEndian(count + 36)
            header.append(contentsOf: "WAVEfmt ".utf8)
            header.appendLittleEndian(UInt32(16))
            header.appendLittleEndian(UInt16(1))
            header.appendLittleEndian(UInt16(1))
            header.appendLittleEndian(UInt32(MeetingAudioTrack.sampleRate))
            header.appendLittleEndian(UInt32(MeetingAudioTrack.sampleRate * 2))
            header.appendLittleEndian(UInt16(2))
            header.appendLittleEndian(UInt16(16))
            header.append(contentsOf: "data".utf8)
            header.appendLittleEndian(count)
            try handle.write(contentsOf: header)

            for first in stride(from: 0, to: frameCount, by: MeetingAudioTrack.sampleRate) {
                try Task.checkCancellation()
                let last = min(first + MeetingAudioTrack.sampleRate, frameCount)
                let pcm = mixedPCM(in: first..<last).map(\.littleEndian)
                try pcm.withUnsafeBytes { try handle.write(contentsOf: Data($0)) }
            }
            return path
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
    }
}

private extension Data {
    mutating func appendLittleEndian<T: FixedWidthInteger>(_ value: T) {
        Swift.withUnsafeBytes(of: value.littleEndian) { append(contentsOf: $0) }
    }
}

/// Captures meeting audio with Core Audio process taps (system audio) plus
/// AVAudioEngine (microphone), mixing both to 16 kHz mono PCM.
@MainActor
final class MeetingCapture {
    private let output: MeetingCaptureOutput
    private var tapID: AudioObjectID = kAudioObjectUnknown
    private var aggregateDeviceID: AudioDeviceID = kAudioObjectUnknown
    private var ioProcID: AudioDeviceIOProcID?
    private var engine: AVAudioEngine?
    private var configurationObserver: NSObjectProtocol?

    init(onInterruption: @escaping @Sendable () -> Void) {
        output = MeetingCaptureOutput(onInterruption: onInterruption)
    }

    func start() async throws {
        guard await AVCaptureDevice.requestAccess(for: .audio) else {
            throw MeetingCaptureError.microphonePermission
        }
        do {
            try startSystemAudioCapture()
            try startMicrophoneCapture()
        } catch {
            stopHardware()
            output.finishDiscarding()
            throw error
        }
    }

    func stop(discard: Bool) async throws -> MeetingRecording? {
        stopHardware()
        if discard {
            output.finishDiscarding()
            return nil
        }
        return try output.finish()
    }

    private func stopHardware() {
        if let observer = configurationObserver {
            NotificationCenter.default.removeObserver(observer)
            configurationObserver = nil
        }
        if let engine {
            engine.inputNode.removeTap(onBus: 0)
            engine.stop()
            self.engine = nil
        }
        if aggregateDeviceID != kAudioObjectUnknown {
            if let ioProcID {
                AudioDeviceStop(aggregateDeviceID, ioProcID)
                AudioDeviceDestroyIOProcID(aggregateDeviceID, ioProcID)
                self.ioProcID = nil
            }
            AudioHardwareDestroyAggregateDevice(aggregateDeviceID)
            aggregateDeviceID = kAudioObjectUnknown
        }
        if tapID != kAudioObjectUnknown {
            AudioHardwareDestroyProcessTap(tapID)
            tapID = kAudioObjectUnknown
        }
    }

    private func startSystemAudioCapture() throws {
        var excluded: [AudioObjectID] = []
        if let ownProcess = Self.processObjectID(forPID: getpid()) {
            excluded.append(ownProcess)
        }
        let description = CATapDescription(stereoGlobalTapButExcludeProcesses: excluded)
        description.name = "Handy Meeting System Audio"
        description.uuid = UUID()
        description.isPrivate = true
        description.muteBehavior = .unmuted

        var tapID: AudioObjectID = kAudioObjectUnknown
        let tapStatus = AudioHardwareCreateProcessTap(description, &tapID)
        guard tapStatus == noErr else {
            throw MeetingCaptureError.screenPermission
        }
        self.tapID = tapID

        var tapFormat = AudioStreamBasicDescription()
        var formatSize = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
        var formatAddress = AudioObjectPropertyAddress(
            mSelector: kAudioTapPropertyFormat,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let formatStatus = AudioObjectGetPropertyData(
            tapID, &formatAddress, 0, nil, &formatSize, &tapFormat
        )
        guard formatStatus == noErr,
              let inputFormat = AVAudioFormat(streamDescription: &tapFormat) else {
            throw MeetingCaptureError.invalidAudio
        }
        output.prepareSystemFormat(inputFormat)

        let tapList: [[String: Any]] = [[
            kAudioSubTapUIDKey as String: description.uuid.uuidString,
            kAudioSubTapDriftCompensationKey as String: true,
        ]]
        let aggregateDescription: [String: Any] = [
            kAudioAggregateDeviceNameKey as String: "Handy Meeting Capture",
            kAudioAggregateDeviceUIDKey as String: UUID().uuidString,
            kAudioAggregateDeviceIsPrivateKey as String: true,
            kAudioAggregateDeviceIsStackedKey as String: false,
            kAudioAggregateDeviceTapAutoStartKey as String: true,
            kAudioAggregateDeviceTapListKey as String: tapList,
        ]
        var aggregateID: AudioObjectID = kAudioObjectUnknown
        let aggregateStatus = AudioHardwareCreateAggregateDevice(
            aggregateDescription as CFDictionary, &aggregateID
        )
        guard aggregateStatus == noErr else {
            throw MeetingCaptureError.invalidAudio
        }
        aggregateDeviceID = aggregateID

        var ioProcID: AudioDeviceIOProcID?
        let output = self.output
        let ioStatus = AudioDeviceCreateIOProcIDWithBlock(
            &ioProcID, aggregateID, output.queue, Self.systemIOProcBlock(output)
        )
        guard ioStatus == noErr, let ioProcID else {
            throw MeetingCaptureError.invalidAudio
        }
        self.ioProcID = ioProcID
        let startStatus = AudioDeviceStart(aggregateID, ioProcID)
        guard startStatus == noErr else {
            throw MeetingCaptureError.invalidAudio
        }
    }

    private func startMicrophoneCapture() throws {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else {
            throw MeetingCaptureError.noMicrophoneAudio
        }
        output.prepareMicrophoneFormat(format)
        let output = self.output
        input.installTap(onBus: 0, bufferSize: 1024, format: format, block: Self.microphoneTapBlock(output))
        engine.prepare()
        do {
            try engine.start()
        } catch {
            input.removeTap(onBus: 0)
            throw MeetingCaptureError.invalidAudio
        }
        configurationObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: engine,
            queue: nil
        ) { _ in
            output.interrupt()
        }
        self.engine = engine
    }

    /// Creates the aggregate-device IO block outside @MainActor so the audio
    /// thread never inherits main-actor isolation.
    private nonisolated static func systemIOProcBlock(_ output: MeetingCaptureOutput) -> AudioDeviceIOBlock {
        { inNow, inputData, _, _, _ in
            output.processSystemInput(inputData, hostTime: inNow.pointee.mHostTime)
        }
    }

    /// Creates the microphone tap block outside @MainActor so the audio
    /// thread never inherits main-actor isolation.
    private nonisolated static func microphoneTapBlock(_ output: MeetingCaptureOutput) -> AVAudioNodeTapBlock {
        { buffer, when in
            let hostTime = when.isHostTimeValid ? when.hostTime : AudioGetCurrentHostTime()
            output.enqueueMicrophone(buffer, hostTime: hostTime)
        }
    }

    private static func processObjectID(forPID pid: Int32) -> AudioObjectID? {
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyTranslatePIDToProcessObject,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var pid = pid
        var processID: AudioObjectID = kAudioObjectUnknown
        var size = UInt32(MemoryLayout<AudioObjectID>.size)
        let status = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &address,
            UInt32(MemoryLayout<Int32>.size),
            &pid,
            &size,
            &processID
        )
        guard status == noErr, processID != kAudioObjectUnknown else { return nil }
        return processID
    }
}

private final class MeetingCaptureOutput: @unchecked Sendable {
    let queue = DispatchQueue(label: "handy.meeting.capture")
    private let onInterruption: @Sendable () -> Void
    private var tracks = MeetingRecording(microphone: MeetingAudioTrack(), systemAudio: MeetingAudioTrack())
    private var microphoneConverter: MeetingPCMConverter?
    private var systemConverter: MeetingPCMConverter?
    private var microphoneFormat: AVAudioFormat?
    private var systemFormat: AVAudioFormat?
    private var accepting = true
    private var interrupted = false

    init(onInterruption: @escaping @Sendable () -> Void) {
        self.onInterruption = onInterruption
    }

    func prepareMicrophoneFormat(_ format: AVAudioFormat) {
        queue.sync { microphoneFormat = format }
    }

    func prepareSystemFormat(_ format: AVAudioFormat) {
        queue.sync { systemFormat = format }
    }

    func enqueueMicrophone(_ buffer: AVAudioPCMBuffer, hostTime: UInt64) {
        guard let copy = Self.copy(buffer) else { return }
        let captured = CapturedBuffer(format: buffer.format, buffer: copy, hostTime: hostTime)
        queue.async { [weak self] in
            self?.processMicrophone(captured)
        }
    }

    /// Runs on queue from the aggregate device IOProc.
    func processSystemInput(_ inputData: UnsafePointer<AudioBufferList>?, hostTime: UInt64) {
        guard accepting, !interrupted, let inputData, let systemFormat else { return }
        do {
            let source = UnsafeMutableAudioBufferListPointer(
                UnsafeMutablePointer(mutating: inputData)
            )
            guard let first = source.first, first.mData != nil else { return }
            let bytesPerSample = max(1, Int(systemFormat.streamDescription.pointee.mBitsPerChannel / 8))
            let channels = max(1, Int(systemFormat.channelCount))
            let frames = systemFormat.isInterleaved
                ? Int(first.mDataByteSize) / (bytesPerSample * channels)
                : Int(first.mDataByteSize) / bytesPerSample
            guard frames > 0,
                  let input = AVAudioPCMBuffer(pcmFormat: systemFormat, frameCapacity: AVAudioFrameCount(frames)) else {
                return
            }
            input.frameLength = AVAudioFrameCount(frames)
            let destination = UnsafeMutableAudioBufferListPointer(input.mutableAudioBufferList)
            for index in 0..<min(source.count, destination.count) {
                guard let sourceData = source[index].mData,
                      let destinationData = destination[index].mData else { continue }
                let bytes = min(Int(source[index].mDataByteSize), Int(destination[index].mDataByteSize))
                memcpy(destinationData, sourceData, bytes)
            }
            if systemConverter?.inputFormat != systemFormat {
                systemConverter = try MeetingPCMConverter(input: systemFormat)
            }
            guard let converter = systemConverter else { return }
            let pcm = try converter.convert(input)
            tracks.systemAudio.append(pcm, at: Self.sampleFrame(forHostTime: hostTime))
        } catch {
            fail()
        }
    }

    func finish() throws -> MeetingRecording {
        try queue.sync {
            accepting = false
            guard !tracks.microphone.samples.isEmpty else { throw MeetingCaptureError.noMicrophoneAudio }
            let result = tracks
            reset()
            return result
        }
    }

    func finishDiscarding() {
        queue.sync {
            accepting = false
            reset()
        }
    }

    /// Stops accepting audio from the capture queue, then reports the
    /// interruption on the callback. Safe to call from any thread.
    func interrupt() {
        queue.async { [weak self] in
            self?.fail()
        }
    }

    private func reset() {
        tracks = MeetingRecording(microphone: MeetingAudioTrack(), systemAudio: MeetingAudioTrack())
        microphoneConverter = nil
        systemConverter = nil
        microphoneFormat = nil
        systemFormat = nil
        interrupted = false
    }

    private func fail() {
        guard accepting, !interrupted else { return }
        interrupted = true
        accepting = false
        onInterruption()
    }

    private func processMicrophone(_ captured: CapturedBuffer) {
        guard accepting, !interrupted else { return }
        do {
            if microphoneConverter?.inputFormat != captured.format {
                microphoneConverter = try MeetingPCMConverter(input: captured.format)
            }
            guard let converter = microphoneConverter else { return }
            let pcm = try converter.convert(captured.buffer)
            tracks.microphone.append(pcm, at: Self.sampleFrame(forHostTime: captured.hostTime))
        } catch {
            fail()
        }
    }

    private struct CapturedBuffer: @unchecked Sendable {
        let format: AVAudioFormat
        let buffer: AVAudioPCMBuffer
        let hostTime: UInt64
    }

    private static func sampleFrame(forHostTime hostTime: UInt64) -> Int64 {
        let nanos = AudioConvertHostTimeToNanos(hostTime)
        return Int64((Double(nanos) * Double(MeetingAudioTrack.sampleRate)) / 1_000_000_000.0)
    }

    private static func copy(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        guard buffer.frameLength > 0,
              let copy = AVAudioPCMBuffer(pcmFormat: buffer.format, frameCapacity: buffer.frameLength) else {
            return nil
        }
        copy.frameLength = buffer.frameLength
        let source = UnsafeMutableAudioBufferListPointer(buffer.mutableAudioBufferList)
        let destination = UnsafeMutableAudioBufferListPointer(copy.mutableAudioBufferList)
        for index in 0..<min(source.count, destination.count) {
            guard let sourceData = source[index].mData,
                  let destinationData = destination[index].mData else { continue }
            let bytes = min(Int(source[index].mDataByteSize), Int(destination[index].mDataByteSize))
            memcpy(destinationData, sourceData, bytes)
        }
        return copy
    }
}

private final class MeetingPCMConverter {
    let inputFormat: AVAudioFormat
    private let converter: AVAudioConverter

    init(input: AVAudioFormat) throws {
        inputFormat = input
        guard let output = AVAudioFormat(commonFormat: .pcmFormatFloat32,
                                         sampleRate: Double(MeetingAudioTrack.sampleRate),
                                         channels: 1, interleaved: false),
              let converter = AVAudioConverter(from: input, to: output) else {
            throw MeetingCaptureError.invalidAudio
        }
        self.converter = converter
        converter.sampleRateConverterQuality = AVAudioQuality.high.rawValue
    }

    func convert(_ input: AVAudioPCMBuffer) throws -> [Int16] {
        let frameCount = input.frameLength
        guard frameCount > 0, inputFormat.sampleRate > 0 else { return [] }
        let outputCapacity = AVAudioFrameCount(
            ceil(Double(frameCount) * converter.outputFormat.sampleRate / inputFormat.sampleRate)
        ) + 64
        guard let output = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: outputCapacity) else {
            throw MeetingCaptureError.invalidAudio
        }
        var provided = false
        var error: NSError?
        let status = converter.convert(to: output, error: &error) { _, status in
            guard !provided else { status.pointee = .noDataNow; return nil }
            provided = true
            status.pointee = .haveData
            return input
        }
        guard status != .error, let samples = output.floatChannelData?[0] else {
            throw error ?? MeetingCaptureError.invalidAudio
        }
        return UnsafeBufferPointer(start: samples, count: Int(output.frameLength)).map {
            guard $0.isFinite else { return 0 }
            return Int16((min(1, max(-1, $0)) * Float(Int16.max)).rounded())
        }
    }
}
