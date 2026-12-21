import AVFoundation
import CoreGraphics
import ScreenCaptureKit

enum MeetingCaptureError: LocalizedError {
    case microphonePermission
    case screenPermission
    case noDisplay
    case noMicrophoneAudio
    case invalidAudio

    var errorDescription: String? {
        switch self {
        case .microphonePermission: "Allow microphone access in System Settings to record a meeting."
        case .screenPermission: "Allow Screen & System Audio Recording in System Settings, then reopen Handy."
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

@MainActor
final class MeetingCapture {
    private let output: MeetingCaptureOutput
    private var stream: SCStream?

    init(onInterruption: @escaping @Sendable () -> Void) {
        output = MeetingCaptureOutput(onInterruption: onInterruption)
    }

    func start() async throws {
        guard await AVCaptureDevice.requestAccess(for: .audio) else {
            throw MeetingCaptureError.microphonePermission
        }
        guard CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() else {
            throw MeetingCaptureError.screenPermission
        }
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let display = content.displays.first(where: { $0.displayID == CGMainDisplayID() })
                ?? content.displays.first else {
            throw MeetingCaptureError.noDisplay
        }

        let filter = SCContentFilter(display: display, excludingWindows: [])
        let config = SCStreamConfiguration()
        config.capturesAudio = true
        config.captureMicrophone = true
        config.excludesCurrentProcessAudio = true
        config.sampleRate = MeetingAudioTrack.sampleRate
        config.channelCount = 1
        let stream = SCStream(filter: filter, configuration: config, delegate: output)
        try stream.addStreamOutput(output, type: .audio, sampleHandlerQueue: output.queue)
        try stream.addStreamOutput(output, type: .microphone, sampleHandlerQueue: output.queue)
        try await stream.startCapture()
        self.stream = stream
    }

    func stop(discard: Bool) async throws -> MeetingRecording? {
        let stream = self.stream
        self.stream = nil
        if discard {
            output.finishDiscarding()
            try? await stream?.stopCapture()
            return nil
        }
        try await stream?.stopCapture()
        return try output.finish()
    }
}

private final class MeetingCaptureOutput: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    let queue = DispatchQueue(label: "handy.meeting.capture")
    private let onInterruption: @Sendable () -> Void
    private var tracks = MeetingRecording(microphone: MeetingAudioTrack(), systemAudio: MeetingAudioTrack())
    private var microphoneConverter: MeetingPCMConverter?
    private var systemConverter: MeetingPCMConverter?
    private var accepting = true

    init(onInterruption: @escaping @Sendable () -> Void) {
        self.onInterruption = onInterruption
    }

    func stream(_ stream: SCStream, didStopWithError error: any Error) {
        onInterruption()
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard accepting, buffer.isValid, buffer.numSamples > 0 else { return }
        let timestamp = buffer.presentationTimeStamp
        guard timestamp.isNumeric else { return }
        let frame = CMTimeConvertScale(timestamp, timescale: Int32(MeetingAudioTrack.sampleRate),
                                       method: .roundHalfAwayFromZero).value
        do {
            switch type {
            case .microphone:
                let converted = try convert(buffer, using: &microphoneConverter)
                tracks.microphone.append(converted, at: frame)
            case .audio:
                let converted = try convert(buffer, using: &systemConverter)
                tracks.systemAudio.append(converted, at: frame)
            default:
                break
            }
        } catch {
            accepting = false
            onInterruption()
        }
    }

    func finish() throws -> MeetingRecording {
        try queue.sync {
            accepting = false
            guard !tracks.microphone.samples.isEmpty else { throw MeetingCaptureError.noMicrophoneAudio }
            let result = tracks
            tracks = MeetingRecording(microphone: MeetingAudioTrack(), systemAudio: MeetingAudioTrack())
            return result
        }
    }

    func finishDiscarding() {
        queue.sync {
            accepting = false
            tracks = MeetingRecording(microphone: MeetingAudioTrack(), systemAudio: MeetingAudioTrack())
        }
    }

    private func convert(_ buffer: CMSampleBuffer, using converter: inout MeetingPCMConverter?) throws -> [Int16] {
        guard let description = buffer.formatDescription else { throw MeetingCaptureError.invalidAudio }
        let format = AVAudioFormat(cmAudioFormatDescription: description)
        if converter?.inputFormat != format {
            converter = try MeetingPCMConverter(input: format)
        }
        guard let converter else { throw MeetingCaptureError.invalidAudio }
        return try converter.convert(buffer)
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

    func convert(_ sample: CMSampleBuffer) throws -> [Int16] {
        let frameCount = AVAudioFrameCount(sample.numSamples)
        let outputCapacity = AVAudioFrameCount(ceil(Double(frameCount) * converter.outputFormat.sampleRate
                                                   / inputFormat.sampleRate)) + 64
        guard let input = AVAudioPCMBuffer(pcmFormat: inputFormat, frameCapacity: frameCount),
              let output = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: outputCapacity) else {
            throw MeetingCaptureError.invalidAudio
        }
        input.frameLength = frameCount
        let copy = CMSampleBufferCopyPCMDataIntoAudioBufferList(sample, at: 0, frameCount: Int32(frameCount),
                                                               into: input.mutableAudioBufferList)
        guard copy == noErr else { throw MeetingCaptureError.invalidAudio }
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
