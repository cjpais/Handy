import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct MermaidExpandButton: View {
    @MainActor private final class Presentation: ObservableObject {
        @Published var diagram: VoiceDiagramDto?
    }

    @Environment(\.strings) private var t
    @StateObject private var presentation = Presentation()
    let diagram: VoiceDiagramDto

    var body: some View {
        Button(t("Expand diagram"), systemImage: "arrow.up.left.and.arrow.down.right") {
            presentation.diagram = diagram
        }
        .labelStyle(.iconOnly)
        .buttonStyle(.borderless)
        .help(t("Expand diagram"))
        .keyboardShortcut("d", modifiers: [.command, .option])
        .sheet(item: $presentation.diagram) { item in
            MermaidViewer(title: item.title.isEmpty ? t("Diagram") : item.title,
                          document: MermaidDocument.cached(item.mermaid))
        }
    }
}

private struct MermaidViewer: View {
    @MainActor private final class Controls: ObservableObject {
        @Published var viewport = MermaidViewport()
        @Published var exportError: String?
    }

    @Environment(\.strings) private var t
    @Environment(\.dismiss) private var dismiss
    @StateObject private var controls = Controls()
    @GestureState private var drag = CGSize.zero
    @GestureState private var magnification: CGFloat = 1
    let title: String
    let document: MermaidDocument

    var body: some View {
        GeometryReader { proxy in
            let size = CGSize(width: proxy.size.width, height: proxy.size.height - 42)
            VStack(spacing: 12) {
                HStack(spacing: 10) {
                    Text(title).font(.headline).lineLimit(1)
                    Spacer()
                    Group {
                        zoomControls(in: size)
                        Button(t("Export PNG…"), systemImage: "square.and.arrow.up") { export() }
                            .keyboardShortcut("e")
                    }
                    .disabled(document.graph.nodes.isEmpty)
                    Button(t("Close diagram"), systemImage: "xmark") { dismiss() }
                        .labelStyle(.iconOnly)
                        .keyboardShortcut(.cancelAction)
                        .help(t("Close diagram"))
                }
                .frame(height: 30)
                MermaidCanvasView(document: document, viewport: adjusted(in: size))
                    .contentShape(Rectangle())
                    .gesture(DragGesture()
                        .updating($drag) { value, drag, _ in drag = value.translation }
                        .onEnded { controls.viewport.adjust(drag: $0.translation, in: size) })
                    .simultaneousGesture(MagnifyGesture()
                        .updating($magnification) { value, zoom, _ in zoom = value.magnification }
                        .onEnded { controls.viewport.adjust(factor: $0.magnification, in: size) })
                    .focusable()
                    .onMoveCommand { direction in
                        let delta: CGSize
                        switch direction {
                        case .up: delta = CGSize(width: 0, height: 36)
                        case .down: delta = CGSize(width: 0, height: -36)
                        case .left: delta = CGSize(width: 36, height: 0)
                        case .right: delta = CGSize(width: -36, height: 0)
                        @unknown default: return
                        }
                        controls.viewport.adjust(drag: delta, in: size)
                    }
                    .accessibilityHint(t("Drag or use the arrow keys to pan."))
                    .help(t("Drag or use the arrow keys to pan."))
            }
        }
        .frame(minWidth: 520, idealWidth: 760, minHeight: 320, idealHeight: 480)
        .padding(16)
        .alert(t("Could not export diagram"), isPresented: Binding(
            get: { controls.exportError != nil }, set: { if !$0 { controls.exportError = nil } }
        )) { } message: { Text(controls.exportError ?? "") }
    }

    private func adjusted(in size: CGSize) -> MermaidViewport {
        var result = controls.viewport
        result.adjust(factor: magnification, drag: drag, in: size)
        return result
    }

    private func zoomControls(in size: CGSize) -> some View {
        HStack(spacing: 4) {
            Button(t("Zoom out"), systemImage: "minus") { controls.viewport.adjust(factor: 0.8, in: size) }
                .keyboardShortcut("-").disabled(controls.viewport.zoom <= 1).help(t("Zoom out"))
            Button { controls.viewport = MermaidViewport() } label: {
                Text(adjusted(in: size).zoom, format: .percent.precision(.fractionLength(0)))
                    .monospacedDigit().frame(width: 46)
            }
            .keyboardShortcut("0").help(t("Fit diagram")).accessibilityLabel(t("Fit diagram"))
            Button(t("Zoom in"), systemImage: "plus") { controls.viewport.adjust(factor: 1.25, in: size) }
                .keyboardShortcut("=").disabled(controls.viewport.zoom >= 8).help(t("Zoom in"))
        }
        .labelStyle(.iconOnly)
    }

    private func export() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.png]
        panel.nameFieldStringValue = title.replacingOccurrences(of: "/", with: "-") + ".png"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let renderer = ImageRenderer(content: MermaidCanvasView(document: document)
            .frame(width: 1200, height: 800).background(.white).environment(\.colorScheme, .light))
        renderer.scale = 2
        do {
            guard let image = renderer.cgImage,
                  let data = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])
            else { throw CocoaError(.fileWriteUnknown) }
            try data.write(to: url, options: .atomic)
        } catch {
            controls.exportError = error.localizedDescription
        }
    }
}
