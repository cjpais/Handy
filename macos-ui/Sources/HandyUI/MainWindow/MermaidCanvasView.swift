import SwiftUI

struct MermaidCanvasView: View {
    @Environment(\.strings) private var t
    let document: MermaidDocument
    var viewport = MermaidViewport()

    var body: some View {
        GeometryReader { proxy in
            if document.graph.nodes.isEmpty {
                Text(t("Diagram preview unavailable"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                let layout = document.layout(in: proxy.size)
                Canvas { context, size in
                    context.translateBy(x: viewport.offset.width + size.width * (1 - viewport.zoom) / 2,
                                        y: viewport.offset.height + size.height * (1 - viewport.zoom) / 2)
                    context.scaleBy(x: viewport.zoom, y: viewport.zoom)
                    draw(in: &context, layout: layout)
                }
                .accessibilityLabel(document.description)
            }
        }
        .background(Color.primary.opacity(0.04))
        .clipShape(RoundedRectangle(cornerRadius: 10))
    }

    private func draw(in context: inout GraphicsContext, layout: MermaidDocument.Layout) {
        let scale = layout.scale
        let horizontal = document.horizontal
        for edge in document.graph.edges {
            guard let from = layout.frames[edge.from], let to = layout.frames[edge.to] else { continue }
            let forward = horizontal ? from.midX < to.midX : from.midY < to.midY
            let start = horizontal
                ? CGPoint(x: forward ? from.maxX : from.minX, y: from.midY)
                : CGPoint(x: from.midX, y: forward ? from.maxY : from.minY)
            let end = horizontal
                ? CGPoint(x: forward ? to.minX : to.maxX, y: to.midY)
                : CGPoint(x: to.midX, y: forward ? to.minY : to.maxY)
            var path = Path()
            path.move(to: start)
            let mid = CGPoint(x: (start.x + end.x) / 2, y: (start.y + end.y) / 2)
            let direction: CGFloat = forward ? 1 : -1
            let dx = horizontal ? direction * 5 * scale : 0
            let dy = horizontal ? 0 : direction * 5 * scale
            if edge.from == edge.to {
                let bend = horizontal ? from.minY - 8 * scale : from.minX - 10 * scale
                path.addLine(to: CGPoint(x: start.x + dx, y: start.y + dy))
                path.addLine(to: horizontal ? CGPoint(x: start.x + dx, y: bend) : CGPoint(x: bend, y: start.y + dy))
                path.addLine(to: horizontal ? CGPoint(x: end.x - dx, y: bend) : CGPoint(x: bend, y: end.y - dy))
                path.addLine(to: CGPoint(x: end.x - dx, y: end.y - dy))
                path.addLine(to: end)
            } else {
                let c1 = horizontal ? CGPoint(x: mid.x, y: start.y) : CGPoint(x: start.x, y: mid.y)
                let c2 = horizontal ? CGPoint(x: mid.x, y: end.y) : CGPoint(x: end.x, y: mid.y)
                path.addCurve(to: end, control1: c1, control2: c2)
            }
            path.move(to: CGPoint(x: end.x - dx - dy / 2, y: end.y - dy + dx / 2))
            path.addLine(to: end)
            path.addLine(to: CGPoint(x: end.x - dx + dy / 2, y: end.y - dy - dx / 2))
            context.stroke(path, with: .color(.secondary), lineWidth: 1.2 * scale)
            if let label = edge.label, !label.isEmpty {
                let position = CGPoint(x: mid.x, y: horizontal ? mid.y - 10 * scale : mid.y)
                context.draw(Text(verbatim: label).font(.system(size: 10 * scale)), at: position)
            }
        }
        for node in document.graph.nodes {
            guard let rect = layout.frames[node.id], let role = document.roles[node.id] else { continue }
            let tint: Color = switch role {
            case .input: RoseGlass.cyan
            case .branch: RoseGlass.amber
            case .output: RoseGlass.moss
            case .process: RoseGlass.deepRose
            case .isolated: .secondary
            }
            let shape = Path(roundedRect: rect, cornerRadius: 8 * scale)
            context.fill(shape, with: .color(tint.opacity(0.14)))
            context.stroke(shape, with: .color(tint.opacity(0.65)), lineWidth: scale)
            let text = context.resolve(Text(verbatim: node.label).font(.system(size: 12 * scale, weight: .medium)))
            let bounds = rect.insetBy(dx: 4 * scale, dy: 2 * scale)
            let size = text.measure(in: bounds.size)
            context.draw(text, in: CGRect(x: rect.midX - size.width / 2, y: rect.midY - size.height / 2,
                                          width: size.width, height: size.height))
        }
    }
}
