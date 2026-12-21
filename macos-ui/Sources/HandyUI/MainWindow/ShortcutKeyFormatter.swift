import AppKit

/// Formats native `NSEvent` key captures as Handy shortcut strings
/// (`option+space`, `command+shift+k`, `escape`, …).
enum ShortcutKeyFormatter {
    private static let modifierOrder: [(NSEvent.ModifierFlags, String)] = [
        (.control, "ctrl"),
        (.option, "option"),
        (.shift, "shift"),
        (.command, "command"),
    ]

    /// macOS virtual key codes mapped to Handy's compact key tokens.
    private static let keyCodeNames: [UInt16: String] = [
        0: "a", 1: "s", 2: "d", 3: "f", 4: "h", 5: "g", 6: "z", 7: "x",
        8: "c", 9: "v", 11: "b", 12: "q", 13: "w", 14: "e", 15: "r",
        16: "y", 17: "t", 18: "1", 19: "2", 20: "3", 21: "4", 22: "6",
        23: "5", 24: "=", 25: "9", 26: "7", 27: "-", 28: "8", 29: "0",
        30: "]", 31: "o", 32: "u", 33: "[", 34: "i", 35: "p", 36: "enter",
        37: "l", 38: "j", 39: "'", 40: "k", 41: ";", 42: "\\", 43: ",",
        44: "/", 45: "n", 46: "m", 47: ".", 48: "tab", 49: "space",
        50: "`", 51: "delete", 52: "numpadenter", 53: "escape",
        57: "capslock", 64: "f17", 65: "numpad.", 67: "numpad/",
        69: "numpad+", 71: "clear", 75: "numpad/", 76: "numpadenter",
        78: "numpad-", 79: "f18", 80: "f19", 81: "numpad=", 82: "numpad0",
        83: "numpad1", 84: "numpad2", 85: "numpad3", 86: "numpad4",
        87: "numpad5", 88: "numpad6", 89: "numpad7", 90: "f20",
        91: "numpad8", 92: "numpad9", 96: "f5", 97: "f6", 98: "f7",
        99: "f3", 100: "f8", 101: "f9", 103: "f11", 105: "f13",
        106: "f16", 107: "f14", 109: "f10", 111: "f12", 113: "f15",
        115: "home", 116: "pageup", 117: "forwarddelete", 118: "f4",
        119: "end", 120: "f2", 121: "pagedown", 122: "f1", 123: "left",
        124: "right", 125: "down", 126: "up",
    ]

    static func modifiers(for flags: NSEvent.ModifierFlags) -> [String] {
        modifierOrder
            .filter { flags.contains($0.0) }
            .map(\.1)
    }

    static func keyName(for keyCode: UInt16) -> String? {
        keyCodeNames[keyCode]
    }

    static func isFunctionKey(keyCode: UInt16) -> Bool {
        guard let name = keyName(for: keyCode), name.hasPrefix("f"),
              let number = Int(name.dropFirst())
        else {
            return false
        }
        return (1...20).contains(number)
    }

    /// Compact binding string for a keyDown, or `nil` when the combination is
    /// not a valid global shortcut (plain letter without a modifier).
    static func binding(modifiers flags: NSEvent.ModifierFlags, keyCode: UInt16) -> String? {
        guard let key = keyName(for: keyCode) else { return nil }
        let mods = modifiers(for: flags)
        if mods.isEmpty && !isFunctionKey(keyCode: keyCode) {
            return nil
        }
        return (mods + [key]).joined(separator: "+")
    }

    static func preview(modifiers flags: NSEvent.ModifierFlags) -> String? {
        let mods = modifiers(for: flags)
        guard !mods.isEmpty else { return nil }
        return mods.joined(separator: "+")
    }

    /// Keep captured tokens raw until render so a language switch updates the sheet.
    static func captureLabel(_ preview: String, language: AppLanguage) -> String {
        let t = L10n(language: language)
        if preview.isEmpty { return t("Press a key combination…") }
        return displayName(for: preview, language: language)
    }

    /// Human-readable labels for shortcut strings in the settings UI.
    static func displayName(for binding: String, language: AppLanguage = .en) -> String {
        let trimmed = binding.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return L10n(language: language)("Not Set") }
        let parts = trimmed.lowercased().split(separator: "+").map { part -> String in
            let token = String(part)
            switch token {
            case "ctrl", "control": return "⌃"
            case "option", "alt": return "⌥"
            case "shift": return "⇧"
            case "command", "cmd": return "⌘"
            case "space": return L10n(language: language)("Space")
            case "escape", "esc": return "Esc"
            case "enter", "return": return "↩"
            case "tab": return "⇥"
            case "delete", "backspace": return "⌫"
            default:
                if token.count == 1 { return token.uppercased() }
                if token.hasPrefix("f"), Int(token.dropFirst()) != nil { return token.uppercased() }
                return token.prefix(1).uppercased() + token.dropFirst()
            }
        }
        return parts.joined(separator: " ")
    }
}
