import AppKit

@MainActor
final class MainMenu: NSObject, NSMenuItemValidation {
    let window: MainWindowController
    private var model: MainWindowModel { window.model }
    private var language: AppLanguage?

    init(window: MainWindowController) {
        self.window = window
    }

    func install() {
        let t = model.appearance.strings
        guard language != t.language else { return }
        language = t.language
        let bar = NSMenu()
        func menu(_ title: String, in parent: NSMenu) -> NSMenu {
            let menu = NSMenu(title: t(title))
            parent.addItem(withTitle: menu.title, action: nil, keyEquivalent: "").submenu = menu
            return menu
        }

        func section(_ section: MainWindowSection, in menu: NSMenu, title: String? = nil, key: String = "") {
            let item = menu.addItem(withTitle: title ?? t(section.title), action: #selector(navigate), keyEquivalent: key)
            item.representedObject = section
            item.target = self
        }

        let app = menu("Handy", in: bar)
        section(.about, in: app, title: t("About Handy"))
        app.addItem(.separator())
        section(.general, in: app, title: t("Settings") + "…", key: ",")
        app.addItem(.separator())
        app.addItem(withTitle: t("Quit Handy"), action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")

        let file = menu("File", in: bar)
        let open = file.addItem(withTitle: t("Import…"), action: #selector(historyAction), keyEquivalent: "o")
        open.representedObject = HistoryCommand.importFiles
        open.target = self
        let export = menu("Export", in: file)
        for format in HistoryExportFormat.allCases {
            let item = export.addItem(withTitle: format.title + "…", action: #selector(historyAction), keyEquivalent: "")
            item.representedObject = HistoryCommand.export(format)
            item.target = self
        }
        file.addItem(.separator())
        file.addItem(withTitle: t("Close Window"), action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")

        let edit = menu("Edit", in: bar)
        edit.addItem(withTitle: t("Undo"), action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: t("Redo"), action: Selector(("redo:")), keyEquivalent: "Z")
        edit.addItem(.separator())
        edit.addItem(withTitle: t("Cut"), action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: t("Copy"), action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: t("Paste"), action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: t("Select All"), action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")

        let view = menu("View", in: bar)
        let sidebar = view.addItem(withTitle: t("Hide Sidebar"), action: #selector(toggleSidebar), keyEquivalent: "s")
        sidebar.keyEquivalentModifierMask = [.control, .command]
        sidebar.target = self
        view.addItem(.separator())
        let sections = SidebarGroup.allCases.flatMap { $0.sections(debugMode: false) }.filter { $0 != .about }
        for (index, page) in sections.enumerated() {
            section(page, in: view, key: String(index + 1))
        }
        view.addItem(.separator())
        let debug = view.addItem(withTitle: t("Debug Mode"), action: #selector(toggleDebug), keyEquivalent: "d")
        debug.keyEquivalentModifierMask = [.command, .shift]
        debug.target = self

        let windows = menu("Window", in: bar)
        windows.addItem(withTitle: t("Minimize"), action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        windows.addItem(withTitle: t("Zoom"), action: #selector(NSWindow.performZoom(_:)), keyEquivalent: "")
        windows.addItem(.separator())
        windows.addItem(withTitle: t("Bring All to Front"), action: #selector(NSApplication.arrangeInFront(_:)),
                        keyEquivalent: "")

        let help = menu("Help", in: bar)
        help.addItem(withTitle: t("Handy Help"), action: #selector(showHelp), keyEquivalent: "?").target = self
        NSApp.mainMenu = bar
        NSApp.windowsMenu = windows
        NSApp.helpMenu = help
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        if let section = item.representedObject as? MainWindowSection {
            item.state = window.isOpen && section == model.selectedSection ? .on : .off
            return !model.navigationLocked && (section != .meetings || model.connected)
        }
        if let command = item.representedObject as? HistoryCommand {
            guard model.connected, !model.navigationLocked, !model.showPermissionsOnboarding else { return false }
            return command != .importFiles || model.settings?.privacyModeRamOnly == false
        }
        if item.action == #selector(toggleSidebar) {
            item.title = model.appearance.strings(model.sidebarCollapsed ? "Show Sidebar" : "Hide Sidebar")
            return window.isOpen
        }
        if item.action == #selector(toggleDebug) {
            item.state = model.debugMode ? .on : .off
            return model.connected && model.settings != nil
        }
        return true
    }

    @objc private func navigate(_ sender: NSMenuItem) {
        guard let section = sender.representedObject as? MainWindowSection else { return }
        window.open(section: section)
    }

    @objc private func historyAction(_ sender: NSMenuItem) {
        guard let command = sender.representedObject as? HistoryCommand, validateMenuItem(sender) else { return }
        window.open(section: .history)
        model.historyCommand = command
    }

    @objc private func toggleSidebar() {
        model.sidebarCollapsed.toggle()
    }

    @objc private func toggleDebug() {
        Task {
            await model.updateSettings(SettingsPatch(["debug_mode": .bool(!model.debugMode)]), client: window.client)
        }
    }

    @objc private func showHelp() {
        if let url = URL(string: "https://github.com/dadg-tech/Handy#readme") {
            NSWorkspace.shared.open(url)
        }
    }
}
