import SwiftUI

struct VoiceTranscriptView: View {
    let model: VoiceModeModel
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @ViewState private var following = true
    @ViewState private var scrolling = false
    @ViewState private var position = ScrollPosition(edge: .bottom)

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 8) {
                if model.uiState.transcript.isEmpty {
                    Text(t("The conversation transcript appears here."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity)
                }
                ForEach(model.uiState.transcript) { item in
                    TranscriptBubble(item: item)
                }
                VoiceDraftBubble(model: model)
            }
            .padding(.vertical, 6)
        }
        .scrollPosition($position)
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.bottom, for: .alignment)
        .onScrollPhaseChange { _, phase, context in
            scrolling = phase == .interacting || phase == .decelerating || phase == .tracking
            if scrolling || phase == .idle { following = Self.atBottom(context.geometry) }
        }
        .onScrollGeometryChange(for: Bool.self, of: Self.atBottom) { _, bottom in
            if scrolling || bottom { following = bottom }
        }
        .onScrollGeometryChange(for: CGFloat.self, of: { $0.contentSize.height }) { _, _ in
            if following && !scrolling { position.scrollTo(edge: .bottom) }
        }
        .onChange(of: model.uiState.transcript.last?.id) { _, _ in
            if following && !scrolling { position.scrollTo(edge: .bottom) }
        }
        .onChange(of: model.uiState.startedAtMs) { _, _ in
            following = true
            position.scrollTo(edge: .bottom)
        }
        .overlay(alignment: .bottom) {
            ZStack {
                if !following {
                    Button {
                        following = true
                        withAnimation(motion.snappy) { position.scrollTo(edge: .bottom) }
                    } label: {
                        Label(t("Jump to latest"), systemImage: "arrow.down")
                    }
                    .buttonStyle(RosePillButtonStyle(glass: true))
                    .keyboardShortcut(.downArrow, modifiers: .command)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 7))
                    .padding(.bottom, 6)
                    .transition(motion.enabled ? .opacity.combined(with: .scale(scale: 0.96)) : .identity)
                }
            }
            .animation(motion.feedback, value: following)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    nonisolated private static func atBottom(_ geometry: ScrollGeometry) -> Bool {
        geometry.contentSize.height + geometry.contentInsets.bottom - geometry.visibleRect.maxY < 16
    }
}

private struct VoiceDraftBubble: View {
    let model: VoiceModeModel

    var body: some View {
        if let reply = model.reply, let last = model.uiState.transcript.last,
           last.isUser, last.id &+ 1 == reply.id, model.uiState.active {
            TranscriptBubble(item: reply)
        }
    }
}

private struct TranscriptBubble: View {
    let item: VoiceTranscriptItemDto
    @Environment(\.strings) private var t
    @Environment(\.rosePalette) private var palette

    var body: some View {
        let shape = UnevenRoundedRectangle(topLeadingRadius: 11, bottomLeadingRadius: item.isUser ? 11 : 3,
                                           bottomTrailingRadius: item.isUser ? 3 : 11, topTrailingRadius: 11)
        HStack {
            if item.isUser { Spacer(minLength: 40) }
            VStack(alignment: item.isUser ? .trailing : .leading, spacing: 4) {
                Text(item.content)
                    .font(.callout)
                    .textSelection(.enabled)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background {
                        if palette.opaque && item.isUser { shape.fill(palette.cardFill) }
                        shape.fill(item.isUser ? palette.activeFill : palette.cardFill)
                        shape.strokeBorder(item.isUser ? palette.activeBorder : palette.cardBorder)
                    }
                    .accessibilityLabel((item.isUser ? t("You") : "Handy") + ", " + item.content)
                if item.interrupted {
                    Text(t("Interrupted")).font(.caption2).foregroundStyle(RoseGlass.amber)
                }
            }
            if !item.isUser { Spacer(minLength: 40) }
        }
    }
}
