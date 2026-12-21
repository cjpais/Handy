import SwiftUI

struct LibrarySkeleton: View {
    var body: some View {
        VStack(spacing: 8) {
            ForEach(0..<3) { index in
                VStack(alignment: .leading, spacing: 10) {
                    Capsule().fill(.secondary.opacity(0.18)).frame(width: 150, height: 12)
                    Capsule().fill(.secondary.opacity(0.11)).frame(height: 9)
                    Capsule().fill(.secondary.opacity(0.11)).frame(height: 9)
                        .padding(.trailing, index == 1 ? 64 : 120)
                }
                .padding(16)
                .modifier(RoseGlassCard())
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .clipped()
        .accessibilityHidden(true)
    }
}
