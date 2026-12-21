import AppKit
import SwiftUI

/// Borderless floating panel that never becomes key or main, so dictation
/// never steals focus from the app the user is typing into.
final class NonActivatingPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    convenience init(contentRect: NSRect) {
        self.init(
            contentRect: contentRect,
            styleMask: [.borderless, .nonactivatingPanel, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        isFloatingPanel = true
        becomesKeyOnlyIfNeeded = true
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        titleVisibility = .hidden
        titlebarAppearsTransparent = true
        isMovableByWindowBackground = false
        level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1)
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        animationBehavior = .utilityWindow
        isReleasedWhenClosed = false
    }
}

@MainActor
@Observable
final class NotchChrome {
    var hasNotch = false
    var notchInset: CGFloat = 0
}

@MainActor
enum NotchLayout {
    static let compactSize = NSSize(width: 196, height: 40)
    static let liveWidth: CGFloat = 400
    static let liveMaxHeight: CGFloat = 160
    static let liveMinHeight: CGFloat = 76
    static let externalTopGap: CGFloat = 10
    static let externalBottomGap: CGFloat = 12
    static let fadeDuration: TimeInterval = 0.22
    static let controlRowHeight: CGFloat = 40
    static let previewLineHeight: CGFloat = 20
    static let translationLineHeight: CGFloat = 17

    static func hasHardwareNotch(_ screen: NSScreen) -> Bool {
        if screen.safeAreaInsets.top > 0 { return true }
        return screen.auxiliaryTopLeftArea != nil || screen.auxiliaryTopRightArea != nil
    }

    /// Height of the camera housing. Content must sit below this inset.
    static func notchInset(for screen: NSScreen) -> CGFloat {
        let top = screen.safeAreaInsets.top
        if top > 0 { return top }
        if let left = screen.auxiliaryTopLeftArea {
            return max(0, screen.frame.maxY - left.maxY)
        }
        if let right = screen.auxiliaryTopRightArea {
            return max(0, screen.frame.maxY - right.maxY)
        }
        return 0
    }

    static func activeScreen() -> NSScreen? {
        let mouse = NSEvent.mouseLocation
        if let match = NSScreen.screens.first(where: { NSMouseInRect(mouse, $0.frame, false) }) {
            return match
        }
        return NSScreen.main ?? NSScreen.screens.first
    }

    static func estimatedLineCount(_ text: String, charsPerLine: Int) -> Int {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return 0 }
        let width = max(charsPerLine, 1)
        return trimmed.split(separator: "\n", omittingEmptySubsequences: false).reduce(0) { total, line in
            total + max(1, Int(ceil(Double(line.count) / Double(width))))
        }
    }

    /// Compact for one line of live text; grows with content up to `liveMaxHeight`.
    static func livePanelHeight(
        preview: String,
        translated: String,
        noticeDetail: String?,
        hasBadges: Bool
    ) -> CGFloat {
        let previewLines = estimatedLineCount(preview, charsPerLine: 44)
        let translationLines = estimatedLineCount(translated, charsPerLine: 48)
        var textHeight: CGFloat = 20
        if previewLines > 0 {
            textHeight += CGFloat(previewLines) * previewLineHeight
        }
        if translationLines > 0 {
            textHeight += 4 + CGFloat(translationLines) * translationLineHeight
        }
        if let noticeDetail, !noticeDetail.isEmpty {
            textHeight += 4 + 16
        }
        if hasBadges {
            textHeight += 16
        }
        let height = controlRowHeight + textHeight
        return min(liveMaxHeight, max(liveMinHeight, height))
    }

    static func livePanelOverflows(height: CGFloat) -> Bool {
        height >= liveMaxHeight - 0.5
    }

    static func hudSize(for state: HudState) -> NSSize {
        let t = state.appearance.strings
        func width(_ text: String, size: CGFloat = 12, weight: NSFont.Weight = .medium) -> CGFloat {
            ceil((text as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: size, weight: weight)]).width)
        }
        func pill(_ width: CGFloat, height: CGFloat = controlRowHeight) -> NSSize {
            NSSize(width: min(liveWidth, width), height: height)
        }
        switch state.hudContent {
        case .hidden:
            return compactSize
        case .completed:
            return pill(64)
        case .voice:
            let title = width(state.voiceStatusLabel, weight: .semibold)
            let mode = width(t.mode(state.snapshot.voiceMode), size: 11, weight: .regular)
            let count = state.snapshot.hermesPendingCount
            let approval = count > 0 ? width(String(count), size: 10, weight: .bold) + 35 : 0
            return pill(160 + max(title, mode) + approval, height: 48)
        case .secure:
            return pill(50 + width(t("Secure Input")))
        case .notice:
            return pill(50 + width(state.noticeTitle))
        case .working:
            let local = state.showLocalBadge ? width(t("Local"), size: 10, weight: .semibold) + 20 : 0
            return pill(96 + width(state.workingLabel) + local)
        case .live:
            let height = livePanelHeight(
                preview: state.previewText,
                translated: state.translatedText,
                noticeDetail: state.snapshot.noticeDetail,
                hasBadges: !state.modeBadgeLabels.isEmpty
            )
            return NSSize(width: liveWidth, height: height)
        case .recording:
            var total: CGFloat = 133 // Insets, dot, bars, two gaps and cancel.
            for (index, label) in state.modeBadgeLabels.enumerated() {
                total += index == 0 ? 8 : 4
                if index == 0 && label == state.snapshot.profile {
                    total += min(96, width(label, size: 11) + 14)
                } else {
                    total += width(label, size: 10, weight: .semibold) + 12
                }
            }
            return pill(total)
        }
    }

    static func panelOriginY(
        height: CGFloat,
        screenFrame: NSRect,
        visibleFrame: NSRect,
        hasNotch: Bool,
        overlayPosition: OverlayPlacement
    ) -> CGFloat {
        if hasNotch {
            return screenFrame.maxY - height
        }
        if overlayPosition == .bottom {
            return visibleFrame.minY + externalBottomGap
        }
        return visibleFrame.maxY - height - externalTopGap
    }

    static func panelFrame(
        size: NSSize,
        screen: NSScreen,
        hasNotch: Bool,
        overlayPosition: OverlayPlacement
    ) -> NSRect {
        let inset = hasNotch ? notchInset(for: screen) : 0
        let width = size.width
        let height = size.height + inset
        let x = screen.frame.midX - width / 2
        let y = panelOriginY(
            height: height,
            screenFrame: screen.frame,
            visibleFrame: screen.visibleFrame,
            hasNotch: hasNotch,
            overlayPosition: overlayPosition
        )
        return NSRect(x: x, y: y, width: width, height: height)
    }
}

/// Owns the overlay `NSPanel` and keeps it pinned to the active screen.
@MainActor
final class NotchPanelController {
    private let panel: NonActivatingPanel
    private let hosting: NSHostingView<NotchHudView>
    private let chrome: NotchChrome
    private var fadeWork: DispatchWorkItem?
    private var hiding = false
    private var screenObserver: NSObjectProtocol?
    private var motionObserver: NSObjectProtocol?
    private let state: HudState
    private var mouseMonitor: Any?
    private var lastScreenFrame: NSRect?
    private var lastPanelFrame: NSRect?
    private(set) var visible = false

    init(
        state: HudState,
        client: ControlApiClient,
        onOpenWindow: (@MainActor (String) -> Void)? = nil
    ) {
        self.state = state
        let chrome = NotchChrome()
        self.chrome = chrome
        let size = NotchLayout.compactSize
        panel = NonActivatingPanel(contentRect: NSRect(origin: .zero, size: size))
        hosting = NSHostingView(
            rootView: NotchHudView(
                state: state,
                client: client,
                chrome: chrome,
                onOpenWindow: onOpenWindow
            )
        )
        hosting.frame = NSRect(origin: .zero, size: size)
        hosting.sizingOptions = []
        hosting.wantsLayer = true
        hosting.layer?.backgroundColor = NSColor.clear.cgColor
        panel.contentView = hosting
        panel.alphaValue = 0
        panel.orderOut(nil)

        state.motionEnabled = false
        motionObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification,
            object: nil, queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self, self.visible, !self.hiding else { return }
                self.state.motionEnabled = !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
                self.relayout(state: self.state, animated: false)
            }
        }

        screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                self?.relayout(state: state, animated: false)
            }
        }
    }

    func teardownObservers() {
        if let motionObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(motionObserver)
            self.motionObserver = nil
        }
        if let screenObserver {
            NotificationCenter.default.removeObserver(screenObserver)
            self.screenObserver = nil
        }
        removeMouseMonitor()
    }

    func sync(state: HudState) {
        if state.shouldShowHud {
            show(state: state)
        } else {
            hide()
        }
    }

    func relayout(state: HudState, animated: Bool) {
        guard visible || state.shouldShowHud else { return }
        guard let screen = NotchLayout.activeScreen() else { return }
        let hasNotch = NotchLayout.hasHardwareNotch(screen)
        let inset = hasNotch ? NotchLayout.notchInset(for: screen) : 0
        if chrome.hasNotch != hasNotch {
            chrome.hasNotch = hasNotch
        }
        if chrome.notchInset != inset {
            chrome.notchInset = inset
        }
        panel.hasShadow = !hasNotch
        panel.animationBehavior = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
            ? .none
            : .utilityWindow
        let size = NotchLayout.hudSize(for: state)
        let frame = NotchLayout.panelFrame(
            size: size,
            screen: screen,
            hasNotch: hasNotch,
            overlayPosition: state.overlayPosition
        )
        lastScreenFrame = screen.frame
        guard lastPanelFrame != frame else { return }
        lastPanelFrame = frame
        if animated, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
            NSAnimationContext.runAnimationGroup { context in
                context.duration = NotchLayout.fadeDuration
                context.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
                panel.animator().setFrame(frame, display: true)
            }
        } else {
            panel.setFrame(frame, display: true)
        }
    }

    private func show(state: HudState) {
        fadeWork?.cancel()
        fadeWork = nil
        hiding = false
        state.motionEnabled = !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        relayout(state: state, animated: visible)
        installMouseMonitor(state: state)
        if !visible {
            panel.alphaValue = 0
            panel.orderFrontRegardless()
            fadePanel(to: 1)
            visible = true
        } else if panel.alphaValue < 1 {
            fadePanel(to: 1)
        }
    }

    private func hide() {
        guard visible else { return }
        if hiding { return }
        hiding = true
        state.motionEnabled = false
        fadePanel(to: 0)
        let work = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.panel.orderOut(nil)
            self.visible = false
            self.hiding = false
            self.fadeWork = nil
            self.removeMouseMonitor()
        }
        fadeWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + fadeDuration, execute: work)
    }

    private var fadeDuration: TimeInterval {
        NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? 0 : NotchLayout.fadeDuration
    }

    private func fadePanel(to alpha: CGFloat) {
        let duration = fadeDuration
        if duration == 0 {
            panel.alphaValue = alpha
            return
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = duration
            panel.animator().alphaValue = alpha
        }
    }

    func shutdown() {
        state.motionEnabled = false
        fadeWork?.cancel()
        fadeWork = nil
        hiding = false
        teardownObservers()
        panel.orderOut(nil)
        visible = false
    }

    private func installMouseMonitor(state: HudState) {
        guard mouseMonitor == nil else { return }
        mouseMonitor = NSEvent.addGlobalMonitorForEvents(matching: [.mouseMoved]) { [weak self] _ in
            Task { @MainActor in
                self?.followMouseIfNeeded(state: state)
            }
        }
    }

    private func removeMouseMonitor() {
        if let mouseMonitor {
            NSEvent.removeMonitor(mouseMonitor)
            self.mouseMonitor = nil
        }
    }

    private func followMouseIfNeeded(state: HudState) {
        guard visible, !hiding else { return }
        guard let screen = NotchLayout.activeScreen() else { return }
        if lastScreenFrame == screen.frame { return }
        relayout(state: state, animated: false)
    }
}
