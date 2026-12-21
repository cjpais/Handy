import SwiftUI

struct LibrarySearchBar: View {
    @Environment(\.strings) private var t
    @FocusState private var focused: Bool
    let title: String
    @Binding var query: String
    let count: Int
    let loading: Bool
    let hasError: Bool
    let refreshTitle: String
    let refresh: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                Button(title, systemImage: "magnifyingglass") { focused = true }
                    .labelStyle(.iconOnly)
                    .keyboardShortcut("f")
                    .help("\(title) (⌘F)")
                TextField(title, text: $query)
                    .focused($focused)
                    .accessibilityLabel(title)
                    .onExitCommand {
                        if query.isEmpty { focused = false } else { query = "" }
                    }
                if !query.isEmpty {
                    Button(t("Clear search"), systemImage: "xmark.circle.fill") {
                        query = ""
                        focused = true
                    }
                    .labelStyle(.iconOnly)
                    .help(t("Clear search"))
                }
            }
            .buttonStyle(.plain)
            .frame(minHeight: 22)
            .modifier(RoseTextFieldStyle())
            .overlay {
                if focused {
                    RoundedRectangle(cornerRadius: 7).strokeBorder(RoseGlass.deepRose, lineWidth: 2)
                        .allowsHitTesting(false)
                }
            }
            if loading {
                ProgressView().controlSize(.small).accessibilityLabel(refreshTitle)
            } else if !hasError || count > 0 {
                RosePillChip(text: count.formatted())
            }
            Button(action: refresh) {
                HStack(spacing: 4) {
                    Image(systemName: "arrow.clockwise")
                    if hasError { Text(t("Retry")) }
                }
            }
            .buttonStyle(RosePillButtonStyle(tone: hasError ? .rose : .neutral))
            .keyboardShortcut("r")
            .accessibilityLabel(hasError ? t("Retry") : t("Refresh"))
            .accessibilityHint(refreshTitle)
            .help("\(refreshTitle) (⌘R)")
            .disabled(loading)
            .fixedSize()
        }
    }
}
