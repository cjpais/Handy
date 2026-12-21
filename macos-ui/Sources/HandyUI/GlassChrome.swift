import AppKit
import SwiftUI

/// Shared Liquid Glass chrome for the HUD and menu-bar popover.
/// Native `.glassEffect` on macOS 26+, with a specular material fallback on macOS 15.
enum HudGlass {
    static let tint = Color.black.opacity(0.28)
    static let fallbackWash = Color.black.opacity(0.38)
    static let reducedFill = Color.black
    static let liveCornerRadius = RoseGlass.outer
    static let popoverCornerRadius = RoseGlass.outer
    static let menuButtonRadius: CGFloat = 8
}

extension View {
    /// Dark-tinted Liquid Glass so white HUD labels stay WCAG AA on any wallpaper.
    @ViewBuilder
    func hudGlass<S: InsettableShape>(
        in shape: S,
        interactive: Bool = false,
        reduceTransparency: Bool
    ) -> some View {
        if reduceTransparency {
            background(shape.fill(HudGlass.reducedFill))
                .overlay(shape.strokeBorder(Color.white.opacity(0.28), lineWidth: 1))
        } else {
            #if compiler(>=6.2)
            if #available(macOS 26.0, *) {
                modifier(NativeHudGlassModifier(shape: shape, interactive: interactive))
            } else {
                background {
                    shape.fill(.ultraThinMaterial)
                    shape.fill(HudGlass.fallbackWash)
                }
                .overlay {
                    shape.strokeBorder(specularRim, lineWidth: 1)
                }
            }
            #else
            background {
                shape.fill(.ultraThinMaterial)
                shape.fill(HudGlass.fallbackWash)
            }
            .overlay {
                shape.strokeBorder(specularRim, lineWidth: 1)
            }
            #endif
        }
    }

    /// Menu-bar popover surface: Liquid Glass on macOS 26+, `.regularMaterial` otherwise.
    @ViewBuilder
    func menuBarGlass(reduceTransparency: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: HudGlass.popoverCornerRadius, style: .continuous)
        if reduceTransparency {
            background(shape.fill(Color(nsColor: .windowBackgroundColor)))
        } else {
            #if compiler(>=6.2)
            if #available(macOS 26.0, *) {
                modifier(NativeMenuBarGlassModifier(shape: shape))
            } else {
                background(shape.fill(.regularMaterial))
                    .overlay {
                        shape.strokeBorder(specularRim, lineWidth: 1)
                    }
            }
            #else
            background(shape.fill(.regularMaterial))
                .overlay {
                    shape.strokeBorder(specularRim, lineWidth: 1)
                }
            #endif
        }
    }
}

/// Groups nearby glass shapes so they share one sampling region on macOS 26+.
struct HudGlassContainer<Content: View>: View {
    var enabled: Bool
    @ViewBuilder var content: () -> Content

    var body: some View {
        #if compiler(>=6.2)
        if enabled, #available(macOS 26.0, *) {
            GlassEffectContainer(spacing: 10) {
                content()
            }
        } else {
            content()
        }
        #else
        content()
        #endif
    }
}

#if compiler(>=6.2)
@available(macOS 26.0, *)
private struct NativeHudGlassModifier<S: Shape>: ViewModifier {
    let shape: S
    let interactive: Bool

    func body(content: Content) -> some View {
        let glass = interactive
            ? Glass.regular.tint(HudGlass.tint).interactive()
            : Glass.regular.tint(HudGlass.tint)
        content.glassEffect(glass, in: shape)
    }
}

@available(macOS 26.0, *)
private struct NativeMenuBarGlassModifier<S: Shape>: ViewModifier {
    let shape: S

    func body(content: Content) -> some View {
        content.glassEffect(.regular, in: shape)
    }
}
#endif

private var specularRim: LinearGradient {
    LinearGradient(
        colors: [
            Color.white.opacity(0.50),
            Color.white.opacity(0.14),
            Color.white.opacity(0.05),
        ],
        startPoint: .top,
        endPoint: .bottom
    )
}

/// Circular HUD control with a 26–28 pt hit target, hover fill, and glass polish.
struct HudGlassIconButton: View {
    let systemName: String
    let accessibilityLabel: String
    var helpText: String? = nil
    var size: CGFloat = 26
    var symbolSize: CGFloat = 10
    var reduceTransparency: Bool
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: systemName)
                .font(.system(size: symbolSize, weight: .bold))
                .foregroundStyle(Color.white.opacity(0.78))
                .frame(width: size, height: size)
                .contentShape(Circle())
                .hudGlass(in: Circle(), interactive: true, reduceTransparency: reduceTransparency)
                .overlay {
                    HoverFillOverlay(kind: .circle, color: NSColor.white.withAlphaComponent(0.10))
                }
        }
        .buttonStyle(.plain)
        .help(helpText ?? accessibilityLabel)
        .accessibilityLabel(accessibilityLabel)
    }
}

/// Concentric rounded menu-bar action with hover and press fills.
struct MenuBarHoverButtonStyle: ButtonStyle {
    var fillOpacity: CGFloat = 0.08

    func makeBody(configuration: Configuration) -> some View {
        MenuBarHoverButtonBody(configuration: configuration, fillOpacity: fillOpacity)
    }
}

private struct MenuBarHoverButtonBody: View {
    let configuration: ButtonStyle.Configuration
    let fillOpacity: CGFloat
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        configuration.label
            .font(.subheadline)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .frame(minHeight: 26)
            .background {
                RoundedRectangle(cornerRadius: HudGlass.menuButtonRadius, style: .continuous)
                    .fill(isEnabled && configuration.isPressed ? Color.primary.opacity(0.16) : Color.clear)
                if isEnabled && !configuration.isPressed {
                    HoverFillOverlay(
                        kind: .roundedRect(HudGlass.menuButtonRadius),
                        color: NSColor.labelColor.withAlphaComponent(fillOpacity)
                    )
                }
            }
            .contentShape(RoundedRectangle(cornerRadius: HudGlass.menuButtonRadius, style: .continuous))
    }
}

private enum HoverFillKind {
    case circle
    case roundedRect(CGFloat)
}

/// AppKit hover fill so Command Line Tools builds do not need SwiftUI `@State` macros.
private struct HoverFillOverlay: NSViewRepresentable {
    var kind: HoverFillKind
    var color: NSColor

    func makeNSView(context: Context) -> HoverFillView {
        let view = HoverFillView()
        view.kind = kind
        view.fillColor = color
        return view
    }

    func updateNSView(_ nsView: HoverFillView, context: Context) {
        nsView.kind = kind
        nsView.fillColor = color
        nsView.needsDisplay = true
    }
}

private final class HoverFillView: NSView {
    var kind: HoverFillKind = .circle
    var fillColor: NSColor = .clear
    private var hovering = false
    private var tracking: NSTrackingArea?

    override var isOpaque: Bool { false }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking {
            removeTrackingArea(tracking)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        tracking = area
    }

    override func mouseEntered(with event: NSEvent) {
        hovering = true
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        hovering = false
        needsDisplay = true
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }

    override func draw(_ dirtyRect: NSRect) {
        guard hovering else { return }
        fillColor.setFill()
        switch kind {
        case .circle:
            NSBezierPath(ovalIn: bounds).fill()
        case .roundedRect(let radius):
            NSBezierPath(roundedRect: bounds, xRadius: radius, yRadius: radius).fill()
        }
    }
}

enum RoseGlass {
    // Resolve against the surface appearance, including the always-dark HUD.
    private static func ink(light: Int, dark: Int) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let rgb = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? dark : light
            return NSColor(
                srgbRed: CGFloat((rgb >> 16) & 255) / 255,
                green: CGFloat((rgb >> 8) & 255) / 255,
                blue: CGFloat(rgb & 255) / 255, alpha: 1
            )
        })
    }

    static let rose = ink(light: 0x981F57, dark: 0xF28CBB)
    static let deepRose = ink(light: 0x981F57, dark: 0xDA5893)
    static let moss = ink(light: 0x155937, dark: 0x86C9A4)
    static let cyan = ink(light: 0x035682, dark: 0x69C9FF)
    static let amber = ink(light: 0x804800, dark: 0xFBBF24)
    static let outer: CGFloat = 20
    static let inner: CGFloat = 12
    static let keycap: CGFloat = 6
}

struct RoseGlassCard: ViewModifier {
    var tint: Color = .primary
    var strength: Double = 0.04
    @Environment(\.accessibilityReduceTransparency) private var opaque

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: RoseGlass.inner, style: .continuous)
        content.background {
            if opaque {
                shape.fill(Color(nsColor: .controlBackgroundColor))
            } else {
                shape.fill(.regularMaterial)
            }
            shape.fill(tint.opacity(strength))
            shape.strokeBorder(opaque ? AnyShapeStyle(Color.secondary) : AnyShapeStyle(specularRim))
        }
    }
}

struct RosePillChip: View {
    let text: String
    var color: Color = RoseGlass.rose

    var body: some View {
        Text(text)
            .font(.caption.weight(.medium))
            .foregroundStyle(color)
            .lineLimit(1)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(color.opacity(0.09), in: Capsule())
            .overlay(Capsule().strokeBorder(color.opacity(0.4)))
    }
}

struct KeycapBadge: View {
    let binding: String
    @Environment(\.strings) private var t

    var body: some View {
        Text(ShortcutKeyFormatter.displayName(for: binding, language: t.language))
            .font(.system(.caption, design: .rounded, weight: .semibold))
            .lineLimit(1).minimumScaleFactor(0.75)
            .padding(.horizontal, 7).padding(.vertical, 3)
            .background(.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: RoseGlass.keycap))
            .overlay(RoundedRectangle(cornerRadius: RoseGlass.keycap).strokeBorder(.primary.opacity(0.14)))
    }
}

struct MetricBar: View {
    let title: String
    let value: Float
    var color: Color = RoseGlass.deepRose

    var body: some View {
        let fraction = Double(min(1, max(0, value > 1 ? value / 100 : value)))
        HStack(spacing: 5) {
            Text(title).font(.caption2)
            GeometryReader { geometry in
                Capsule().fill(Color.secondary.opacity(0.16))
                    .overlay(alignment: .leading) {
                        Capsule().fill(color).frame(width: geometry.size.width * fraction)
                    }
            }
            .frame(width: 54, height: 5)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(fraction.formatted(.percent))
    }
}
