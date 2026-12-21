import SwiftUI

/// Restore the last settled offset after a section or its window is recreated.
@MainActor
final class SectionScrollOffsets {
    var positions: [MainWindowSection: CGFloat] = [:]
}

private struct RememberSectionScroll: ViewModifier {
    let offsets: SectionScrollOffsets
    let section: MainWindowSection
    @ViewState private var position = ScrollPosition(edge: .top)

    func body(content: Content) -> some View {
        content
            .scrollPosition($position)
            .onAppear {
                if let y = offsets.positions[section] { position.scrollTo(y: y) }
            }
            .onScrollPhaseChange { _, phase, context in
                if phase == .idle { offsets.positions[section] = max(0, context.geometry.contentOffset.y) }
            }
    }
}

extension View {
    func rememberScroll(_ offsets: SectionScrollOffsets, for section: MainWindowSection) -> some View {
        modifier(RememberSectionScroll(offsets: offsets, section: section))
    }
}
