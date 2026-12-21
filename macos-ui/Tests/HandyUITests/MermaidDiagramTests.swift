import SwiftUI
import Testing
@testable import HandyUI

@MainActor
struct MermaidDiagramTests {
    @Test func sourceAndSizeInvalidateIndependently() throws {
        let source = "flowchart LR\nA[Mic] --> B[Model]\nB --> C[Text]"
        let document = MermaidDocument.cached(source)
        let compact = CGSize(width: 290, height: 118)
        let layout = document.layout(in: compact)
        let expanded = document.layout(in: CGSize(width: 690, height: 480))
        #expect(MermaidDocument.cached(source).layout(in: compact) === layout)
        #expect(expanded.frames["A"] != layout.frames["A"])
        #expect(document.roles == ["A": .input, "B": .process, "C": .output])
        let edited = MermaidDocument.cached(source + "\nB -->|failure| D[Retry]")
        #expect(edited.roles["B"] == .branch)
        #expect(edited.description.contains("Model (failure) → Retry"))
        let frames = edited.layout(in: compact).frames
        let c = try #require(frames["C"])
        let d = try #require(frames["D"])
        #expect(!c.intersects(d))
        #expect(CGRect(origin: .zero, size: compact).contains(d))
    }

    @Test func cyclesAndReverseDirectionsKeepRanksVisible() throws {
        for direction in ["BT", "RL"] {
            let document = MermaidDocument.cached("graph \(direction)\nA --> B\nB --> A\nC")
            let layout = document.layout(in: CGSize(width: 340, height: 200))
            let a = try #require(layout.frames["A"])
            let b = try #require(layout.frames["B"])
            #expect(direction == "BT" ? a.minY > b.maxY : a.minX > b.maxX)
            #expect(document.roles["C"] == .isolated)
            #expect(layout.scale > 1)
        }
    }

    @Test func zoomKeepsCenterAndPanCannotLoseDiagram() {
        var viewport = MermaidViewport()
        let size = CGSize(width: 600, height: 400)
        viewport.adjust(factor: 2, drag: CGSize(width: 70, height: -900), in: size)
        #expect(viewport.offset == CGSize(width: 70, height: -200))
        viewport.adjust(factor: 20, in: size)
        #expect(viewport.zoom == 8)
        #expect(viewport.offset == CGSize(width: 280, height: -800))
        viewport.adjust(factor: 0.01, in: size)
        #expect(viewport == MermaidViewport())
    }
}
