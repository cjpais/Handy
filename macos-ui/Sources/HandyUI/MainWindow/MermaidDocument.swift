import CoreGraphics
import Foundation

@MainActor
final class MermaidDocument {
    private static let cache: NSCache<NSString, MermaidDocument> = {
        let cache = NSCache<NSString, MermaidDocument>()
        cache.countLimit = 12
        return cache
    }()

    static func cached(_ source: String) -> MermaidDocument {
        let key = source as NSString
        if let hit = cache.object(forKey: key) { return hit }
        let document = MermaidDocument(graph: MermaidFlowchartParser.parse(source))
        cache.setObject(document, forKey: key)
        return document
    }

    enum Role { case input, process, branch, output, isolated }

    final class Layout {
        let size: CGSize
        let frames: [String: CGRect]
        let scale: CGFloat

        init(size: CGSize, frames: [String: CGRect], scale: CGFloat) {
            self.size = size
            self.frames = frames
            self.scale = scale
        }
    }

    let graph: MermaidGraph
    let roles: [String: Role]
    let horizontal: Bool
    let description: String
    private let levels: [[String]]
    private let breadth: Int
    private var layouts: [Layout] = []

    private init(graph: MermaidGraph) {
        self.graph = graph
        horizontal = graph.direction == "LR" || graph.direction == "RL"
        let outgoing = Dictionary(grouping: graph.edges, by: \.from)
        var incoming: [String: Int] = [:]
        for edge in graph.edges { incoming[edge.to, default: 0] += 1 }
        var roles: [String: Role] = [:]
        var roots: [String] = []
        let labels = Dictionary(uniqueKeysWithValues: graph.nodes.map { ($0.id, $0.label) })
        var descriptions: [String] = []
        for node in graph.nodes {
            let root = incoming[node.id] == nil
            if root { roots.append(node.id) }
            let children = outgoing[node.id] ?? []
            if children.isEmpty {
                roles[node.id] = root ? .isolated : .output
                if root { descriptions.append(node.label) }
            } else {
                roles[node.id] = children.count > 1 ? .branch : root ? .input : .process
                for edge in children {
                    let via = edge.label.map { " (\($0))" } ?? ""
                    descriptions.append("\(node.label)\(via) → \(labels[edge.to] ?? edge.to)")
                }
            }
        }
        self.roles = roles
        description = descriptions.joined(separator: "; ")

        // Longest-path ranks. Break cycles in source order when no root is left.
        var ranks: [String: Int] = [:]
        var cursor = 0
        var fallback = graph.nodes.makeIterator()
        while cursor < graph.nodes.count {
            if cursor == roots.count {
                while let node = fallback.next() {
                    if incoming[node.id, default: 0] > 0 {
                        incoming[node.id] = 0
                        roots.append(node.id)
                        break
                    }
                }
            }
            let id = roots[cursor]
            cursor += 1
            for edge in outgoing[id] ?? [] where incoming[edge.to, default: 0] > 0 {
                ranks[edge.to] = max(ranks[edge.to] ?? 0, (ranks[id] ?? 0) + 1)
                incoming[edge.to, default: 0] -= 1
                if incoming[edge.to] == 0 { roots.append(edge.to) }
            }
        }
        var levels = Array(repeating: [String](), count: (ranks.values.max() ?? 0) + 1)
        for node in graph.nodes { levels[ranks[node.id] ?? 0].append(node.id) }
        if graph.direction == "BT" || graph.direction == "RL" { levels.reverse() }
        self.levels = levels
        breadth = max(1, levels.map(\.count).max() ?? 1)
    }

    func layout(in size: CGSize) -> Layout {
        if let hit = layouts.first(where: { $0.size == size }) { return hit }
        let columns = CGFloat(horizontal ? levels.count : breadth)
        let rows = CGFloat(horizontal ? breadth : levels.count)
        let width = max(1, size.width - 12) / columns
        let height = max(1, size.height - 12) / rows
        let scale = min(1.5, width / 96, height / 48)
        let stepX = min(width, 164 * scale)
        let stepY = min(height, 88 * scale)
        let nodeWidth = stepX - 20 * scale
        let nodeHeight = min(42 * scale, stepY - 16 * scale)
        var frames: [String: CGRect] = [:]
        for (rank, ids) in levels.enumerated() {
            for (index, id) in ids.enumerated() {
                let major = CGFloat(rank) - CGFloat(levels.count - 1) / 2
                let minor = CGFloat(index) - CGFloat(ids.count - 1) / 2
                let x = size.width / 2 + (horizontal ? major : minor) * stepX
                let y = size.height / 2 + (horizontal ? minor : major) * stepY
                frames[id] = CGRect(x: x - nodeWidth / 2, y: y - nodeHeight / 2,
                                    width: nodeWidth, height: nodeHeight)
            }
        }
        let layout = Layout(size: size, frames: frames, scale: scale)
        if layouts.count == 2 { layouts.removeFirst() }
        layouts.append(layout)
        return layout
    }
}

struct MermaidViewport: Equatable {
    private(set) var zoom: CGFloat = 1
    private(set) var offset: CGSize = .zero

    mutating func adjust(factor: CGFloat = 1, drag: CGSize = .zero, in size: CGSize) {
        let previous = zoom
        zoom = min(8, max(1, zoom * factor))
        func clamp(_ length: CGFloat, _ value: CGFloat, _ delta: CGFloat) -> CGFloat {
            let limit = length * (zoom - 1) / 2
            return min(limit, max(-limit, value * zoom / previous + delta))
        }
        offset = CGSize(width: clamp(size.width, offset.width, drag.width),
                        height: clamp(size.height, offset.height, drag.height))
    }
}
