import SwiftUI

struct VoiceStartView: View {
    @Environment(\.strings) private var t
    let model: VoiceModeModel
    let client: ControlApiClient
    @ViewState private var selected: VoiceSessionRecordSummary?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                VStack(alignment: .leading, spacing: 8) {
                    Text(t("What would you like to discuss?"))
                        .font(.title2.weight(.semibold))
                    Text(t("Choose a prompt to start speaking. Edit it before sending."))
                        .foregroundStyle(.secondary)
                    ViewThatFits(in: .horizontal) {
                        HStack { prompts }.fixedSize()
                        VStack(alignment: .leading) { prompts }
                    }
                }
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    Text(t("Recent conversations")).font(.headline)
                    if model.sessions.isEmpty {
                        Text(t("No archived sessions yet.")).foregroundStyle(.secondary)
                    } else {
                        ForEach(model.sessions.prefix(3)) { session in
                            Button { selected = session } label: {
                                HStack(spacing: 10) {
                                    Image(systemName: "bubble.left.and.bubble.right")
                                        .foregroundStyle(RoseGlass.deepRose)
                                    Text(session.title.isEmpty ? t.mode(session.mode) : session.title)
                                        .lineLimit(1)
                                    Spacer()
                                    Text(session.date, format: .dateTime.day().month().hour().minute())
                                        .font(.caption).foregroundStyle(.secondary)
                                    Image(systemName: "chevron.right").font(.caption2)
                                }
                                .padding(.vertical, 6)
                                .contentShape(Rectangle())
                            }
                            .rosePlainButton()
                            .contextMenu {
                                Button(t("Open Conversation")) { selected = session }
                                Button(t("Copy Title")) {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.setString(session.title.isEmpty ? t.mode(session.mode) : session.title,
                                                                  forType: .string)
                                }
                            }
                        }
                    }
                }
                Text("↩  " + t("Start") + "     ⌘Y  " + t("Recent conversations"))
                    .font(.caption).foregroundStyle(.secondary)
            }
            .padding(16)
            .frame(maxWidth: 600, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .popover(item: $selected) { session in
            VoiceSessionReader(model: model, client: client, initialID: session.id)
        }
    }

    @ViewBuilder private var prompts: some View {
        prompt("Explore an idea", icon: "lightbulb", text: "Help me explore this idea: ")
        prompt("Make a plan", icon: "checklist", text: "Help me make a step-by-step plan for: ")
        prompt("Review code", icon: "chevron.left.forwardslash.chevron.right", text: "Review this code with me: ")
    }

    private func prompt(_ title: String, icon: String, text: String) -> some View {
        Button {
            model.draft = t(text)
            Task { await model.start(client: client) }
        } label: {
            Label(t(title), systemImage: icon)
        }
        .buttonStyle(RosePillButtonStyle())
        .disabled(model.busy || !model.draft.isEmpty)
    }
}
