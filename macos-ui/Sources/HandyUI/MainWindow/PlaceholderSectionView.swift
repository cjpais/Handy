import SwiftUI

/// Placeholder for sidebar sections implemented in later phases
/// (Post-Processing, Automation, Voice Mode, Advanced, Debug, About).
struct PlaceholderSectionView: View {
    let section: MainWindowSection

    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: section.systemImage)
                .font(.system(size: 40, weight: .regular))
                .foregroundStyle(.tertiary)
            Text(section.title)
                .font(.title2.weight(.semibold))
            Text(message)
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 380)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding()
    }

    private var message: String {
        switch section {
        case .postProcessing:
            return "Post-processing providers, prompts, and per-app profiles arrive in a later phase."
        case .automation:
            return "Automation profiles, replacements, and snippets arrive in a later phase."
        case .voiceMode:
            return "Voice Mode conversation controls and the Voice Canvas arrive in a later phase."
        case .advanced:
            return "Advanced transcription, audio, and privacy controls arrive in a later phase."
        case .debug:
            return "Diagnostics, logs, and developer tools arrive in a later phase."
        case .about:
            return "Handy — native macOS HUD, menu bar, and settings built with SwiftUI."
        case .general, .history, .models:
            return ""
        }
    }
}
