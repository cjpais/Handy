import SwiftUI

struct MenuBarRecents: View {
    @Bindable var menu: MenuBarModel
    let client: ControlApiClient
    let snapshotDate: Date?
    @FocusState private var focused: Bool
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @Environment(\.accessibilityReduceTransparency) private var opaque
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Button {
                Task { await menu.copyLast(client: client) }
            } label: {
                HStack {
                    if menu.pending == .copyLast {
                        ProgressView().controlSize(.mini)
                    } else {
                        Image(systemName: menu.copiedLast ? "checkmark" : "doc.on.doc")
                    }
                    Text(t(menu.copiedLast ? "Copied" : "Copy Last Dictation")).fontWeight(.medium)
                    Spacer(minLength: 0)
                    Text("⇧⌘C").foregroundStyle(.secondary)
                }
            }
            .keyboardShortcut("c", modifiers: [.shift, .command])
            .accessibilityLabel(t(menu.copiedLast ? "Copied" : "Copy Last Dictation"))
            .buttonStyle(MenuBarHoverButtonStyle())
            .disabled(!menu.window.hud.connected || menu.pending != nil)

            HStack(spacing: 5) {
                Button {
                    if menu.recentsExpanded { collapse() } else { menu.recentsExpanded = true }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: menu.recentsExpanded ? "chevron.down" : "chevron.right")
                        Text(t("Recent Dictations")).textCase(.uppercase).tracking(0.8)
                    }
                    .font(.caption2.weight(.semibold))
                }
                .accessibilityValue(t(menu.recentsExpanded ? "Expanded" : "Collapsed"))
                .buttonStyle(MenuBarHoverButtonStyle())
                Spacer(minLength: 0)
                if menu.refreshingHistory {
                    ProgressView().controlSize(.mini).accessibilityLabel(t("Loading…"))
                }
                Button {
                    menu.recentsExpanded = true
                    focused = true
                } label: {
                    HStack(spacing: 4) { Image(systemName: "magnifyingglass"); Text("⌘F") }
                }
                .keyboardShortcut("f")
                .buttonStyle(MenuBarHoverButtonStyle())
                .accessibilityLabel(t("Search recent dictations"))
                .help(t("Search recent dictations") + "  ⌘F")
            }
            .foregroundStyle(.secondary)

            if menu.recentsExpanded {
                searchField
                let matches = menu.matchingRecents
                if matches.isEmpty {
                    emptyLabel
                } else {
                    ScrollView {
                        VStack(spacing: 4) { ForEach(matches) { entry in row(entry) } }
                    }
                    .frame(height: CGFloat(min(5, matches.count) * 28 - 4))
                    .scrollBounceBehavior(.basedOnSize)
                }
            } else if menu.history.isEmpty {
                emptyLabel
            } else {
                ForEach(menu.history.prefix(3)) { entry in row(entry) }
            }
        }
        .onDisappear { collapse() }
    }

    private func collapse() {
        focused = false
        menu.recentQuery = ""
        menu.recentsExpanded = false
    }

    private var searchField: some View {
        HStack {
            TextField(t("Search recent dictations"), text: $menu.recentQuery)
                .focused($focused)
                .onAppear { focused = true }
                .onSubmit { if let first = menu.matchingRecents.first { menu.copy(first) } }
                .onExitCommand {
                    if menu.recentQuery.isEmpty { collapse() } else { menu.recentQuery = "" }
                }
            if !menu.recentQuery.isEmpty {
                Button(t("Clear search"), systemImage: "xmark.circle.fill") {
                    menu.recentQuery = ""
                    focused = true
                }
                .labelStyle(.iconOnly)
                .buttonStyle(.plain)
            }
        }
        .modifier(RoseTextFieldStyle())
        .overlay {
            if focused {
                RoundedRectangle(cornerRadius: 7).strokeBorder(RoseGlass.deepRose, lineWidth: 2)
                    .allowsHitTesting(false)
            }
        }
    }

    @ViewBuilder private var emptyLabel: some View {
        if !menu.refreshingHistory && menu.historyError == nil {
            Text(t(menu.history.isEmpty ? "No recent dictations" : "No matching dictations"))
                .font(.caption).foregroundStyle(.secondary)
        }
    }

    private func row(_ entry: HistoryEntry) -> some View {
        let copied = menu.copiedHistoryId == entry.id
        let timestamp = entry.timestamp > 0
            ? CompactRelativeTime.format(Date(timeIntervalSince1970: Double(entry.timestamp)),
                                         relativeTo: snapshotDate ?? Date(), language: t.language)
            : ""
        let palette = RosePalette(colorScheme: scheme, reduceTransparency: opaque)
        let fill = opaque ? palette.cardFill
            : (palette.dark ? Color.white.opacity(0.04) : Color.black.opacity(0.035))
        return Button { menu.copy(entry) } label: {
            HStack(spacing: 6) {
                Text(entry.displayText).lineLimit(1)
                Spacer(minLength: 4)
                Text(copied ? t("Copied") : timestamp)
                    .font(.caption2)
                    .foregroundStyle(copied ? RoseGlass.moss : Color.secondary)
                    .lineLimit(1)
                    .fixedSize()
                    .contentTransition(motion.enabled ? .opacity : .identity)
            }
            .animation(motion.snappy, value: copied)
        }
        .buttonStyle(MenuBarHoverButtonStyle())
        .background(fill, in: RoundedRectangle(cornerRadius: 8))
        .help(t("Copy dictation"))
        .accessibilityLabel(t("Copy dictation") + ", " + entry.displayText)
        .accessibilityValue(copied ? t("Copied") : timestamp)
    }
}
