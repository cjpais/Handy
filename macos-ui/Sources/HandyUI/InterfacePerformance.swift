import os

/// Inspect alongside SwiftUI, Hitches and Time Profiler in Instruments. These
/// intervals measure CPU-side presentation, not scanout or engine response.
enum InterfacePerformance {
    static let signposter = OSSignposter(subsystem: "com.pais.handy", category: "Interface")
    static let feedbackBudget: Duration = .milliseconds(16)
    static let menuBudget: Duration = .milliseconds(50)
    static let mainThreadBudget: Duration = .milliseconds(4)

    @MainActor
    final class Navigation {
        private var current: (OSSignpostIntervalState, ContinuousClock.Instant)?

        func begin() {
            end()
            guard signposter.isEnabled else { return }
            current = (signposter.beginInterval("Section selection", id: signposter.makeSignpostID()), .now)
        }

        func end() {
            guard let (interval, start) = current else { return }
            current = nil
            signposter.endInterval("Section selection", interval)
            if start.duration(to: .now) > feedbackBudget { signposter.emitEvent("Slow section selection") }
        }
    }

    static func measure<T>(_ name: StaticString, budget: Duration, _ work: () -> T) -> T {
        guard signposter.isEnabled else { return work() }
        let interval = signposter.beginInterval(name, id: signposter.makeSignpostID())
        let start = ContinuousClock.now
        defer {
            signposter.endInterval(name, interval)
            if start.duration(to: .now) > budget { signposter.emitEvent("Over budget", "\(String(describing: name), privacy: .public)") }
        }
        return work()
    }
}
