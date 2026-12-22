import AppKit
import SwiftUI

// The State property wrapper is available in Command Line Tools without SwiftUIMacros.
typealias ViewState<Value> = State<Value>

struct RoseMotion {
    let reduceMotion: Bool

    var enabled: Bool { !reduceMotion }
    static let feedbackDuration: TimeInterval = 0.12
    var feedback: Animation? { enabled ? .easeOut(duration: Self.feedbackDuration) : nil }
    var snappy: Animation? { enabled ? .snappy(duration: 0.22, extraBounce: 0.03) : nil }
    var glide: Animation? { enabled ? .smooth(duration: 0.20) : nil }
    var reveal: Animation? { enabled ? .spring(duration: 0.30, bounce: 0.06) : nil }
    var gentle: Animation? { enabled ? .easeInOut(duration: 0.65) : nil }
    var progress: Animation? { enabled ? .smooth(duration: 0.25) : nil }
    var meter: Animation? { enabled ? .interpolatingSpring(stiffness: 260, damping: 22) : nil }

    @MainActor var interaction: Animation? {
        switch NSApp?.currentEvent?.type {
        case .keyDown, .keyUp: nil
        default: glide
        }
    }

    var cardTransition: AnyTransition {
        enabled ? .asymmetric(insertion: .move(edge: .top).combined(with: .opacity), removal: .opacity) : .identity
    }
}

enum HudGlass {
    static let liveCornerRadius = RoseGlass.outer
    static let menuButtonRadius: CGFloat = 8
    static let idleControlOpacity = 0.62
    static let symbolOpacity = 0.78
}

extension View {
    func hudGlass<S: InsettableShape>(in shape: S, reduceTransparency: Bool) -> some View {
        background {
            if !reduceTransparency {
                shape.fill(.ultraThinMaterial)
            }
            shape.fill(RosePalette.color(0x08070D).opacity(reduceTransparency ? 1 : 0.86))
            shape.strokeBorder(.white.opacity(0.11))
        }
    }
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
    @Environment(\.roseMotion) private var motion

    var body: some View {
        Button(action: action) {
            Image(systemName: systemName)
                .contentTransition(motion.enabled ? .symbolEffect(.replace) : .identity)
                .animation(motion.snappy, value: systemName)
                .font(.system(size: symbolSize, weight: .bold))
                .foregroundStyle(Color.white.opacity(HudGlass.symbolOpacity))
                .frame(width: size, height: size)
                .contentShape(Circle())
                .hudGlass(in: Circle(), reduceTransparency: reduceTransparency)
                .overlay {
                    HoverFillOverlay(kind: .circle, color: NSColor.white.withAlphaComponent(0.10), activeAlways: true)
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
    @Environment(\.roseMotion) private var motion
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        configuration.label
            .font(.caption)
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .frame(minHeight: 24)
            .background {
                RoundedRectangle(cornerRadius: HudGlass.menuButtonRadius, style: .continuous)
                    .fill(isEnabled && configuration.isPressed ? Color.primary.opacity(0.16) : Color.clear)
                if isEnabled && !configuration.isPressed {
                    HoverFillOverlay(
                        kind: .roundedRect(HudGlass.menuButtonRadius),
                        color: NSColor.labelColor.withAlphaComponent(fillOpacity), activeAlways: true
                    )
                }
            }
            .contentShape(RoundedRectangle(cornerRadius: HudGlass.menuButtonRadius, style: .continuous))
            .animation(configuration.isPressed ? nil : motion.feedback, value: configuration.isPressed)
    }
}

enum HoverFillKind {
    case circle
    case roundedRect(CGFloat)
}

/// AppKit hover fill so Command Line Tools builds do not need SwiftUI `@State` macros.
struct HoverFillOverlay: NSViewRepresentable {
    var kind: HoverFillKind
    var color: NSColor
    var border: NSColor? = nil
    var activeAlways = false
    @Environment(\.roseMotion) private var motion

    func makeNSView(context: Context) -> HoverFillView {
        let view = HoverFillView()
        view.activeAlways = activeAlways
        view.alphaValue = 0
        return view
    }

    func updateNSView(_ nsView: HoverFillView, context: Context) {
        nsView.kind = kind
        nsView.fillColor = color
        nsView.borderColor = border
        nsView.animatesHover = motion.enabled
        if nsView.alphaValue > 0 { nsView.needsDisplay = true }
    }
}

final class HoverFillView: NSView {
    var kind: HoverFillKind = .circle
    var fillColor: NSColor = .clear
    var borderColor: NSColor?
    var activeAlways = false
    var animatesHover = false
    private var tracking: NSTrackingArea?

    override var isOpaque: Bool { false }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        super.viewWillMove(toWindow: newWindow)
        NotificationCenter.default.removeObserver(self, name: NSWindow.didResignKeyNotification, object: window)
        clearHover()
        if let newWindow, !activeAlways {
            NotificationCenter.default.addObserver(self, selector: #selector(clearHover),
                                                   name: NSWindow.didResignKeyNotification, object: newWindow)
        }
    }

    @objc private func clearHover() {
        alphaValue = 0
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        guard tracking == nil else { return }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, activeAlways ? .activeAlways : .activeInKeyWindow, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        tracking = area
    }

    override func mouseEntered(with event: NSEvent) {
        needsDisplay = true
        showHover(true)
    }

    override func mouseExited(with event: NSEvent) {
        showHover(false)
    }

    private func showHover(_ visible: Bool) {
        let alpha: CGFloat = visible ? 1 : 0
        guard animatesHover else {
            alphaValue = alpha
            return
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = RoseMotion.feedbackDuration
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            animator().alphaValue = alpha
        }
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }

    override func draw(_ dirtyRect: NSRect) {
        fillColor.setFill()
        let path: NSBezierPath
        switch kind {
        case .circle:
            path = NSBezierPath(ovalIn: bounds.insetBy(dx: 0.5, dy: 0.5))
        case .roundedRect(let radius):
            path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: radius, yRadius: radius)
        }
        path.fill()
        if let borderColor {
            borderColor.setStroke()
            path.lineWidth = 1
            path.stroke()
        }
    }
}

/// Drags the hosting NSWindow when clicked in empty custom titlebar/toolbar space.
struct WindowDragArea: NSViewRepresentable {
    func makeNSView(context: Context) -> WindowDragView {
        WindowDragView()
    }

    func updateNSView(_ nsView: WindowDragView, context: Context) {}
}

final class WindowDragView: NSView {
    override var mouseDownCanMoveWindow: Bool { true }

    override func mouseDown(with event: NSEvent) {
        window?.performDrag(with: event)
    }
}

extension EnvironmentValues {
    var rosePalette: RosePalette {
        RosePalette(colorScheme: colorScheme, reduceTransparency: accessibilityReduceTransparency,
                    increasedContrast: colorSchemeContrast == .increased)
    }
}

struct RosePalette {
    enum Accent { case rose, roseDeep, switchTrack, moss, cyan, amber }

    let colorScheme: ColorScheme
    let reduceTransparency: Bool
    var increasedContrast = false
    var opaque: Bool { reduceTransparency || increasedContrast }
    var dark: Bool { colorScheme == .dark }

    func rgb(_ accent: Accent) -> UInt32 {
        switch (accent, dark) {
        case (.rose, true): 0xF28CBB
        case (.roseDeep, true): 0xEA7CAE
        case (.switchTrack, true): 0xB83772
        case (.moss, true): 0x86C9A4
        case (.cyan, true): 0x69C9FF
        case (.amber, true): 0xFBBF24
        case (.rose, false): 0xC93B7D
        case (.roseDeep, false), (.switchTrack, false): 0xB82E6F
        case (.moss, false): 0x22704D
        case (.cyan, false): 0x0B6EA8
        case (.amber, false): 0x854D00
        }
    }

    static func color(_ rgb: UInt32) -> Color {
        Color(red: Double((rgb >> 16) & 255) / 255,
              green: Double((rgb >> 8) & 255) / 255,
              blue: Double(rgb & 255) / 255)
    }

    var backdropStart: Color { Self.color(dark ? 0x1C1C21 : 0xFAF7F9) }
    var backdropEnd: Color { Self.color(dark ? 0x17171D : 0xF4EEF3) }
    var blush: Color { Self.color(dark ? 0xF28CBB : 0xFAA2CA).opacity(dark ? 0.09 : 0.18) }
    var lavender: Color { Self.color(dark ? 0x69A5FF : 0xC7B9EF).opacity(dark ? 0.12 : 0.16) }
    var label: Color { dark ? .white : Self.color(0x1A1619) }
    var sidebarFill: Color {
        if opaque { return Self.color(dark ? 0x201D26 : 0xFCF8FB) }
        return .white.opacity(dark ? 0.035 : 0.45)
    }
    var hairline: Color {
        (dark ? Color.white : .black).opacity(increasedContrast ? 0.48 : (dark ? 0.08 : 0.07))
    }
    var activeFill: Color { Self.color(dark ? 0xF28CBB : 0xDA5893).opacity(dark ? 0.16 : 0.13) }
    var activeBorder: Color { Self.color(dark ? 0xF28CBB : 0xDA5893).opacity(increasedContrast ? 0.85 : 0.28) }
    var activeIcon: Color { Self.color(dark ? 0xF28CBB : 0xC23878) }
    var cardFill: Color {
        if opaque { return Self.color(dark ? 0x28242F : 0xFFFFFF) }
        return .white.opacity(dark ? 0.055 : 0.76)
    }
    var cardBorder: Color {
        (dark ? Color.white : .black).opacity(increasedContrast ? 0.55 : (dark ? 0.10 : 0.08))
    }

    static func adaptive(_ accent: Accent) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let dark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            let value = Self(colorScheme: dark ? .dark : .light, reduceTransparency: false).rgb(accent)
            return NSColor(srgbRed: CGFloat((value >> 16) & 255) / 255,
                           green: CGFloat((value >> 8) & 255) / 255,
                           blue: CGFloat(value & 255) / 255, alpha: 1)
        })
    }
}

enum RoseGlass {
    static let rose = RosePalette.adaptive(.rose)
    static let switchTrack = RosePalette.adaptive(.switchTrack)
    static let deepRose = RosePalette.adaptive(.roseDeep)
    static let moss = RosePalette.adaptive(.moss)
    static let cyan = RosePalette.adaptive(.cyan)
    static let amber = RosePalette.adaptive(.amber)
    static let outer: CGFloat = 20
    static let inner: CGFloat = 12
    static let keycap: CGFloat = 5
}

struct RoseWindowBackdrop: View {
    var frosted = true
    var activeEnergy = false
    @Environment(\.roseMotion) private var motion
    @Environment(\.rosePalette) private var palette

    var body: some View {
        GeometryReader { geometry in
            ZStack {
                if frosted && !palette.opaque { RoseWindowFrost() }
                LinearGradient(colors: [palette.backdropStart, palette.backdropEnd],
                               startPoint: .topLeading, endPoint: .bottomTrailing)
                    .opacity(frosted && !palette.opaque ? 0.92 : 1)
                RadialGradient(colors: [palette.blush, .clear],
                               center: UnitPoint(x: 0.90, y: 0.06), startRadius: 0,
                               endRadius: geometry.size.width * 0.57)
                RadialGradient(colors: [palette.lavender, .clear],
                               center: .bottomLeading, startRadius: 0,
                               endRadius: geometry.size.width * 0.55)
                RadialGradient(colors: [RoseGlass.rose.opacity(0.07), .clear],
                               center: .topTrailing, startRadius: 0,
                               endRadius: geometry.size.width * 0.68)
                    .opacity(activeEnergy ? 1 : 0)
                    .animation(motion.gentle, value: activeEnergy)
            }
        }
        .allowsHitTesting(false)
    }
}

private struct RoseWindowFrost: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = .underWindowBackground
        view.blendingMode = .behindWindow
        view.state = .followsWindowActiveState
        return view
    }

    func updateNSView(_ view: NSVisualEffectView, context: Context) {}
}

struct RoseGlassCard: ViewModifier {
    var tint: Color = .clear
    var strength: Double = 0.04
    var endTint: Color? = nil
    var highlighted = false
    @Environment(\.rosePalette) private var palette

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: RoseGlass.inner)
        content.background {
            shape.fill(palette.cardFill)
                .shadow(color: .black.opacity(palette.dark ? 0 : 0.04), radius: 8, y: 2)
            shape.fill(LinearGradient(colors: [tint.opacity(strength), (endTint ?? tint).opacity(strength)],
                                      startPoint: .topLeading, endPoint: .bottomTrailing))
            shape.strokeBorder(LinearGradient(
                colors: [highlighted ? palette.activeBorder : palette.cardBorder, palette.hairline],
                startPoint: .topLeading, endPoint: .bottomTrailing
            ))
        }
    }
}

struct RoseHoverCard: ViewModifier {
    var tint = RoseGlass.rose
    var cornerRadius: CGFloat = RoseGlass.inner
    @Environment(\.isEnabled) private var enabled

    func body(content: Content) -> some View {
        content.overlay {
            if enabled {
                let color = NSColor(tint)
                HoverFillOverlay(kind: .roundedRect(cornerRadius),
                                 color: color.withAlphaComponent(0.045),
                                 border: color.withAlphaComponent(0.32))
                    .accessibilityHidden(true)
            }
        }
    }
}

struct RoseStatusDot: View {
    let color: Color
    let active: Bool
    var size: CGFloat = 8
    var glow = false
    @Environment(\.roseMotion) private var motion

    var body: some View {
        Circle().fill(color)
            .frame(width: size, height: size)
            .shadow(color: glow ? color.opacity(0.65) : .clear, radius: 3)
            .background {
                if active && motion.enabled {
                    TimelineView(.animation(minimumInterval: 1.0 / 24)) { timeline in
                        let pulse = (1 + sin(timeline.date.timeIntervalSinceReferenceDate * 3)) / 2
                        Circle().fill(color.opacity(0.15 + pulse * 0.15))
                            .scaleEffect(1.3 + pulse * 0.45)
                    }
                }
            }
            .accessibilityHidden(true)
    }
}

private struct RoseFocusRing: View {
    @Environment(\.isFocused) private var focused

    var body: some View {
        if focused {
            RoundedRectangle(cornerRadius: 7)
                .strokeBorder(RoseGlass.deepRose, lineWidth: 2)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }
}

extension View {
    func rosePlainButton() -> some View {
        buttonStyle(RosePlainButtonStyle()).focusEffectDisabled()
    }
}

private struct RosePlainButtonStyle: ButtonStyle {
    @Environment(\.roseMotion) private var motion
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(enabled ? (configuration.isPressed ? 0.7 : 1) : 0.45)
            .animation(configuration.isPressed ? nil : motion.feedback, value: configuration.isPressed)
            .overlay { RoseFocusRing().padding(-2) }
    }
}

struct RoseCardButtonStyle: ButtonStyle {
    @Environment(\.roseMotion) private var motion

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .contentShape(.rect(cornerRadius: RoseGlass.inner))
            .scaleEffect(motion.enabled && configuration.isPressed ? 0.97 : 1)
            .animation(configuration.isPressed ? nil : motion.feedback, value: configuration.isPressed)
    }
}

struct RoseSettingsPage<Content: View>: View {
    @ViewBuilder var content: () -> Content

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14, content: content)
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(RosePillButtonStyle())
    }
}

struct RoseSectionCard<Content: View, Header: View, Footer: View>: View {
    @ViewBuilder var content: () -> Content
    @Environment(\.rosePalette) private var palette
    @ViewBuilder var header: () -> Header
    @ViewBuilder var footer: () -> Footer

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            header()
                .font(.caption2.weight(.semibold))
                .textCase(.uppercase)
                .tracking(1)
                .foregroundStyle(.secondary)
                .accessibilityAddTraits(.isHeader)
            VStack(alignment: .leading, spacing: 0) {
                Group(subviews: content()) { rows in
                    ForEach(rows) { row in
                        if row.id != rows.first?.id {
                            Rectangle().fill(palette.hairline).frame(height: 1)
                        }
                        row
                            .padding(.vertical, 7)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 3)
            .modifier(RoseGlassCard())
            footer().foregroundStyle(.secondary).font(.caption)
        }
    }
}

extension RoseSectionCard where Header == Text, Footer == EmptyView {
    init(_ title: String, @ViewBuilder content: @escaping () -> Content) {
        self.init(content: content, header: { Text(title) }, footer: { EmptyView() })
    }
}

struct RoseSettingRow<Control: View>: View {
    let title: String
    @ViewBuilder var control: () -> Control

    var body: some View {
        HStack(spacing: 12) {
            Text(title)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            control()
        }
    }
}

struct RoseMenuPickerRow<SelectionValue: Hashable, Content: View>: View {
    let title: String
    @Binding var selection: SelectionValue
    @ViewBuilder var content: () -> Content

    init(_ title: String, selection: Binding<SelectionValue>, @ViewBuilder content: @escaping () -> Content) {
        self.title = title
        self._selection = selection
        self.content = content
    }

    var body: some View {
        RoseSettingRow(title: title) {
            Picker(title, selection: $selection, content: content)
                .labelsHidden()
                .pickerStyle(.menu)
                .lineLimit(1)
                .truncationMode(.middle)
                .frame(maxWidth: 250, alignment: .trailing)
        }
    }
}

struct RoseSettingSwitch: View {
    let title: String
    @Binding var isOn: Bool

    var body: some View {
        Toggle(title, isOn: $isOn)
            .controlSize(.small)
            .toggleStyle(RoseSwitchStyle(showsLabel: false))
    }
}

struct RoseToggleRow<Accessory: View>: View {
    let title: String
    @Binding var isOn: Bool
    @ViewBuilder var accessory: () -> Accessory

    var body: some View {
        RoseSettingRow(title: title) {
            HStack(spacing: 8) {
                accessory()
                RoseSettingSwitch(title: title, isOn: $isOn)
            }
        }
    }
}

extension RoseToggleRow where Accessory == EmptyView {
    init(title: String, isOn: Binding<Bool>) {
        self.init(title: title, isOn: isOn) { EmptyView() }
    }
}

struct RoseTextFieldStyle: ViewModifier {
    @Environment(\.rosePalette) private var palette

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 7)
        content
            .textFieldStyle(.plain)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background {
                if palette.opaque { shape.fill(palette.cardFill) }
                shape.fill(.primary.opacity(0.05))
                shape.strokeBorder(palette.cardBorder)
            }
    }
}

struct RosePillButtonStyle: ButtonStyle {
    enum Tone { case neutral, rose, moss, amber, destructive }

    var tone: Tone = .neutral
    var glass = false
    @Environment(\.isEnabled) private var enabled
    @Environment(\.rosePalette) private var palette
    @Environment(\.roseMotion) private var motion

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: 7)
        let color: Color = switch tone {
        case .neutral: .primary
        case .rose: palette.dark ? RoseGlass.rose : RoseGlass.deepRose
        case .moss: RoseGlass.moss
        case .amber: RoseGlass.amber
        case .destructive: RosePalette.color(palette.dark ? 0xF87171 : 0xB52543)
        }
        return surface(configuration.label
            .font(.caption.weight(.semibold))
            .foregroundStyle(color)
            .lineLimit(1)
            .minimumScaleFactor(0.85)
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background {
                if palette.opaque {
                    shape.fill(palette.cardFill)
                }
                shape.fill(color.opacity(configuration.isPressed ? 0.20 : 0.07))
                shape.strokeBorder(color.opacity(0.18))
                if enabled {
                    HoverFillOverlay(kind: .roundedRect(7),
                                     color: NSColor(color).withAlphaComponent(0.08),
                                     border: NSColor(color).withAlphaComponent(0.20))
                }
            }, in: shape)
            .contentShape(shape)
            .opacity(enabled ? 1 : 0.45)
            .scaleEffect(motion.enabled && configuration.isPressed ? 0.965 : 1)
            .animation(configuration.isPressed ? nil : motion.feedback, value: configuration.isPressed)
    }

    @ViewBuilder
    private func surface<Label: View>(_ label: Label, in shape: RoundedRectangle) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *), glass && !palette.opaque {
            label.glassEffect(.regular.interactive(enabled && motion.enabled), in: shape)
        } else {
            label
        }
        #else
        label
        #endif
    }
}

struct RoseSwitchStyle: ToggleStyle {
    @Environment(\.roseMotion) private var motion
    var showsLabel = true

    func makeBody(configuration: Configuration) -> some View {
        HStack {
            if showsLabel {
                configuration.label
                Spacer(minLength: 8)
            }
            Button {
                configuration.isOn.toggle()
            } label: {
                Capsule()
                    .fill(configuration.isOn ? RoseGlass.switchTrack : Color.primary.opacity(0.14))
                    .frame(width: 28, height: 16)
                    .overlay {
                        Circle().fill(.white).frame(width: 12, height: 12)
                            .offset(x: configuration.isOn ? 6 : -6)
                    }
                    .animation(motion.glide, value: configuration.isOn)
                    .contentShape(Capsule())
            }
            .rosePlainButton()
        }
        .accessibilityRepresentation {
            Toggle(isOn: configuration.$isOn) { configuration.label }
                .toggleStyle(.switch)
        }
    }
}

struct RoseSegmentedPill<Value: Hashable>: View {
    let title: String
    @Binding var selection: Value
    let options: [Value]
    let label: (Value) -> String
    @Namespace private var selectionGeometry
    @Environment(\.roseMotion) private var motion
    @Environment(\.rosePalette) private var palette

    var body: some View {
        HStack(spacing: 2) {
            ForEach(options, id: \.self) { value in
                Button { selection = value } label: {
                    Text(label(value))
                        .font(.caption.weight(.medium))
                        .lineLimit(1)
                        .minimumScaleFactor(0.85)
                        .padding(.horizontal, 9)
                        .padding(.vertical, 5)
                        .foregroundStyle(selection == value ? palette.label : Color.secondary)
                        .background {
                            if selection == value {
                                Capsule().fill(palette.activeFill)
                                    .overlay(Capsule().strokeBorder(palette.activeBorder))
                                    .matchedGeometryEffect(id: "selection", in: selectionGeometry)
                                    .transition(.identity)
                            } else {
                                HoverFillOverlay(kind: .roundedRect(20),
                                                 color: NSColor.labelColor.withAlphaComponent(0.07))
                                    .accessibilityHidden(true)
                            }
                        }
                        .contentShape(Capsule())
                }
                .rosePlainButton()
                .accessibilityAddTraits(selection == value ? .isSelected : [])
            }
        }
        .padding(3)
        .background(palette.cardFill, in: Capsule())
        .overlay(Capsule().strokeBorder(palette.cardBorder))
        .animation(motion.glide, value: selection)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
    }
}

struct RoseWaveformMeter: View {
    let level: Float
    let title: String
    @Environment(\.roseMotion) private var motion

    var body: some View {
        let fraction = Double(min(1, max(0, level * 3.4)))
        let contour = [0.25, 0.45, 0.65, 0.85, 1, 0.78, 0.60, 0.42, 0.24]
        HStack(spacing: 3) {
            ForEach(contour.indices, id: \.self) { index in
                Capsule().fill(.linearGradient(colors: [RoseGlass.rose, RoseGlass.deepRose],
                                               startPoint: .top, endPoint: .bottom))
                    .frame(width: 3, height: 3 + 15 * fraction * contour[index])
                    .opacity(fraction > 0 ? 0.9 : 0.35)
                    .shadow(color: RoseGlass.rose.opacity(fraction > 0.17 ? 0.40 : 0), radius: 3)
                    .animation(motion.meter, value: fraction)
            }
        }
        .frame(height: 18)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(fraction.formatted(.percent))
    }
}

enum CompactRelativeTime {
    static func format(_ date: Date, relativeTo now: Date, language: AppLanguage) -> String {
        let elapsed = max(0, now.timeIntervalSince(date))
        let russian = language == .ru
        if elapsed < 60 { return russian ? "сейчас" : "now" }
        if elapsed < 3600 { return "\(Int(elapsed / 60))" + (russian ? "м" : "m") }
        if elapsed < 86400 { return "\(Int(elapsed / 3600))" + (russian ? "ч" : "h") }
        return "\(Int(elapsed / 86400))" + (russian ? "д" : "d")
    }
}

private enum RoseSuspendedKey: EnvironmentKey {
    static let defaultValue = false
}

struct RecordingElapsed: View {
    let start: Date
    @Environment(\.roseSuspended) private var suspended

    var body: some View {
        if suspended {
            Text(Self.label(seconds: Date.now.timeIntervalSince(start)))
        } else {
            TimelineView(.periodic(from: start, by: 1)) { tick in
                Text(Self.label(seconds: tick.date.timeIntervalSince(start)))
            }
        }
    }

    static func label(seconds: TimeInterval) -> String {
        let elapsed = max(0, Int(seconds))
        return String(format: "%ld:%02ld", elapsed / 60, elapsed % 60)
    }
}

struct RosePillChip: View {
    let text: String
    var color: Color? = nil
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        let color = color ?? (scheme == .dark ? RoseGlass.rose : RoseGlass.deepRose)
        Text(text)
            .font(.caption.weight(.medium))
            .foregroundStyle(color)
            .lineLimit(1)
            .minimumScaleFactor(0.85)
            .help(text)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(color.opacity(0.09), in: Capsule())
            .overlay(Capsule().strokeBorder(color.opacity(0.4)))
    }
}

struct KeycapBadge: View {
    let binding: String
    @Environment(\.strings) private var t
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceTransparency) private var opaque

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: RoseGlass.keycap)
        let dark = scheme == .dark
        let fill = dark ? Color.white.opacity(0.10) : Color.white.opacity(0.72)
        let border = dark ? Color.white.opacity(0.16) : Color.black.opacity(0.16)
        Text(ShortcutKeyFormatter.displayName(for: binding, language: t.language))
            .font(.system(.caption, design: .rounded, weight: .semibold))
            .lineLimit(1).minimumScaleFactor(0.75)
            .padding(.horizontal, 7).padding(.vertical, 3)
            .background {
                shape.fill(opaque ? RosePalette.color(dark ? 0x38333F : 0xFCF9FC) : fill)
                shape.strokeBorder(border)
                shape.strokeBorder(.linearGradient(colors: [.white.opacity(dark ? 0.16 : 0.9), .clear],
                                                   startPoint: .top, endPoint: .center), lineWidth: 0.5)
            }
    }
}

struct MetricBar: View {
    let title: String
    let value: Float
    var color: Color = RoseGlass.deepRose
    @Environment(\.roseMotion) private var motion

    var body: some View {
        let fraction = Double(min(1, max(0, value > 1 ? value / 100 : value)))
        HStack(spacing: 5) {
            Text(title).font(.caption2)
            GeometryReader { geometry in
                Capsule().fill(Color.secondary.opacity(0.16))
                    .overlay(alignment: .leading) {
                        Capsule().fill(.linearGradient(colors: [color.opacity(0.60), color],
                                                       startPoint: .leading, endPoint: .trailing))
                            .frame(width: geometry.size.width * fraction)
                            .animation(motion.progress, value: fraction)
                    }
            }
            .frame(width: 54, height: 5)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(fraction.formatted(.percent))
    }
}
extension EnvironmentValues {
    var roseSuspended: Bool {
        get { self[RoseSuspendedKey.self] }
        set { self[RoseSuspendedKey.self] = newValue }
    }

    var roseMotion: RoseMotion {
        RoseMotion(reduceMotion: accessibilityReduceMotion || roseSuspended)
    }
}
