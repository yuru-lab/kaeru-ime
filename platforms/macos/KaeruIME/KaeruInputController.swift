import Carbon
import Cocoa
import InputMethodKit

// MARK: - macOS Native InputMethodKit Controller (0ms switch, async typing-pause candidates, native IMKCandidates)

@objc(KaeruInputController)
final class KaeruInputController: IMKInputController {
    private static let kModeHiragana = "com.apple.inputmethod.Japanese"
    private static let kModeRoman = "com.apple.inputmethod.Roman"
    private static let kSourceIdHiragana = "dev.kaeru.inputmethod.KaeruIME.Hiragana"
    private static let kSourceIdRoman = "dev.kaeru.inputmethod.KaeruIME.Roman"

    private lazy var contextId: String = "mac-\(ObjectIdentifier(self).hashValue)"
    private var hasMarkedText = false
    private var isGhostAnchor = false
    private var isRomanMode = false
    private var currentCandidates: [String] = []
    private var pollWorkItem: DispatchWorkItem?
    private var inputGeneration: UInt64 = 0
    private weak var lastClient: AnyObject?

    // MARK: - IMK Lifecycle (Strictly Non-Blocking on Main Thread!)

    override func setValue(_ value: Any!, forTag tag: Int, client sender: Any!) {
        if let modeId = value as? String {
            let wantRoman = modeId.hasSuffix(".Roman")
            if wantRoman != isRomanMode {
                isRomanMode = wantRoman
                inputGeneration &+= 1
                cancelPoll()
                KaeruGhostOverlay.shared.hide()
                clearGhostAnchor(on: sender)
                if wantRoman {
                    if hasMarkedText {
                        commitComposition(sender)
                    } else {
                        hideCandidates()
                    }
                    KaeruBridge.shared.sendFireAndForget([
                        "type": "ime_key_event",
                        "context_id": contextId,
                        "key": ["kind": "switch_direct_mode"],
                        "mods": [
                            "shift": false,
                            "ctrl": false,
                            "alt": false,
                            "super_or_meta": false,
                            "is_release": false,
                        ],
                    ])
                } else {
                    KaeruBridge.shared.sendFireAndForget([
                        "type": "ime_key_event",
                        "context_id": contextId,
                        "key": ["kind": "switch_kana_mode"],
                        "mods": [
                            "shift": false,
                            "ctrl": false,
                            "alt": false,
                            "super_or_meta": false,
                            "is_release": false,
                        ],
                    ])
                }
            }
        }
        super.setValue(value, forTag: tag, client: sender)
    }

    override func activateServer(_ sender: Any!) {
        super.activateServer(sender)
        lastClient = sender as AnyObject?
        // Defensively sync Roman/English mode from TIS in case macOS activates directly into `.Roman`
        // without first sending `setValue(_:forTag:client:)`.
        if let cur = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
           let ptr = TISGetInputSourceProperty(cur, kTISPropertyInputSourceID)
        {
            let curId = Unmanaged<CFString>.fromOpaque(ptr).takeUnretainedValue() as String
            if curId.hasPrefix("dev.kaeru.inputmethod.KaeruIME.") {
                isRomanMode = curId.hasSuffix(".Roman")
            }
        }
        // Fire asynchronously so switching to Kaeru IME NEVER stalls macOS UI thread, even on cold start.
        let appId = (sender as? IMKTextInput)?.bundleIdentifier() ?? ""
        KaeruBridge.shared.sendFireAndForget([
            "type": "focus_in",
            "context_id": contextId,
            "app_id": appId,
        ])
        KaeruBridge.shared.sendFireAndForget([
            "type": "ime_key_event",
            "context_id": contextId,
            "key": ["kind": isRomanMode ? "switch_direct_mode" : "switch_kana_mode"],
            "mods": [
                "shift": false,
                "ctrl": false,
                "alt": false,
                "super_or_meta": false,
                "is_release": false,
            ],
        ])
    }

    override func deactivateServer(_ sender: Any!) {
        inputGeneration &+= 1
        cancelPoll()
        hideCandidates()
        KaeruGhostOverlay.shared.hide()
        clearGhostAnchor(on: sender)
        if hasMarkedText {
            if let action = KaeruBridge.shared.sendAction([
                "type": "focus_out",
                "context_id": contextId,
            ]) {
                applyAction(action, client: sender)
            }
            hasMarkedText = false
        } else {
            KaeruBridge.shared.sendFireAndForget([
                "type": "focus_out",
                "context_id": contextId,
            ])
        }
        super.deactivateServer(sender)
    }

    override func commitComposition(_ sender: Any!) {
        inputGeneration &+= 1
        cancelPoll()
        KaeruGhostOverlay.shared.hide()
        if isGhostAnchor {
            clearGhostAnchor(on: sender)
            hideCandidates()
            return
        }
        if hasMarkedText {
            if let action = KaeruBridge.shared.sendAction([
                "type": "ime_key_event",
                "context_id": contextId,
                "key": ["kind": "enter"],
                "mods": [
                    "shift": false,
                    "ctrl": false,
                    "alt": false,
                    "super_or_meta": false,
                    "is_release": false,
                ],
            ]) {
                applyAction(action, client: sender)
            }
        }
        hideCandidates()
        hasMarkedText = false
    }

    private func setGhostAnchor(on textInput: IMKTextInput) {
        // Keep a 0px invisible Zero-Width Space marked text while the muted-gray ghost overlay is
        // visible so macOS `NSTextInputContext` treats the inline session as active and ALWAYS
        // delivers `Tab` / `Esc` / `Down` / `Space` / `Backspace` to `handle(_:client:)`, and so
        // Chrome/Electron/WebKit report exact marked-text caret bounds.
        let anchor = NSAttributedString(
            string: "\u{200B}",
            attributes: [
                .underlineStyle: 0,
                .markedClauseSegment: 0,
            ]
        )
        textInput.setMarkedText(
            anchor,
            selectionRange: NSRange(location: 0, length: 0),
            replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
        )
        hasMarkedText = true
        isGhostAnchor = true
    }

    private func clearGhostAnchor(on sender: Any?) {
        guard isGhostAnchor else { return }
        if let textInput = sender as? IMKTextInput {
            textInput.setMarkedText(
                "",
                selectionRange: NSRange(location: 0, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
            )
        }
        hasMarkedText = false
        isGhostAnchor = false
    }

    override func recognizedEvents(_ sender: Any!) -> Int {
        return Int(NSEvent.EventTypeMask.keyDown.rawValue)
    }

    // MARK: - Native Apple IMKCandidates Data Source & Delegate

    override func candidates(_ sender: Any!) -> [Any]! {
        return currentCandidates
    }

    override func candidateSelected(_ candidateString: NSAttributedString!) {
        guard let text = candidateString?.string,
              let idx = currentCandidates.firstIndex(of: text),
              let client = lastClient else {
            return
        }
        inputGeneration &+= 1
        cancelPoll()
        if let resp = KaeruBridge.shared.sendAction([
            "type": "candidate_clicked",
            "context_id": contextId,
            "index": idx,
        ]) {
            applyAction(resp, client: client)
        }
    }

    private func hideCandidates() {
        if !currentCandidates.isEmpty {
            currentCandidates.removeAll(keepingCapacity: true)
        }
        if kaeruCandidates?.isVisible() == true {
            kaeruCandidates?.hide()
        }
    }

    private func applyCandidateSelection(
        panel: IMKCandidates,
        displayItems: [String],
        cursorPos: Int,
        cursorVisible: Bool
    ) {
        guard cursorVisible, !displayItems.isEmpty else {
            panel.clearSelection()
            return
        }
        let idx = min(max(0, cursorPos), displayItems.count - 1)
        let targetText = displayItems[idx]
        var cid = panel.candidateStringIdentifier(targetText)
        if cid == NSNotFound {
            cid = panel.candidateIdentifier(atLineNumber: idx)
        }
        if cid != NSNotFound {
            _ = panel.selectCandidate(withIdentifier: cid)
        }
    }

    private func showCandidates(lookup: KaeruLookupView) {
        guard lookup.visible, !lookup.candidates.isEmpty, let panel = kaeruCandidates else {
            hideCandidates()
            return
        }

        let displayItems = lookup.candidates
        let wasVisible = panel.isVisible()
        let dataChanged = (displayItems != currentCandidates)
        let cursorVisible = lookup.cursor_visible ?? true
        let cursorPos = Int(lookup.cursor_pos)

        if dataChanged || !wasVisible {
            currentCandidates = displayItems
            panel.setCandidateData(displayItems)
            panel.update()
            if !wasVisible {
                panel.show(kIMKLocateCandidatesBelowHint)
            }
            applyCandidateSelection(
                panel: panel,
                displayItems: displayItems,
                cursorPos: cursorPos,
                cursorVisible: cursorVisible
            )
            // Re-apply after IMKCandidates completes its async layout pass on initial open/data reload
            // so macOS never resets highlight back to row 0 (e.g. 2nd Space opening at index 1).
            let gen = inputGeneration
            DispatchQueue.main.async { [weak self] in
                guard let self = self,
                      self.inputGeneration == gen,
                      panel.isVisible(),
                      self.currentCandidates == displayItems else { return }
                self.applyCandidateSelection(
                    panel: panel,
                    displayItems: displayItems,
                    cursorPos: cursorPos,
                    cursorVisible: cursorVisible
                )
            }
        } else {
            // Candidate list unchanged (e.g. Space / Up / Down / Tab stepping): ONLY move selection!
            applyCandidateSelection(
                panel: panel,
                displayItems: displayItems,
                cursorPos: cursorPos,
                cursorVisible: cursorVisible
            )
        }
    }

    // MARK: - Key Event Dispatch

    override func handle(_ event: NSEvent!, client sender: Any!) -> Bool {
        guard let event = event, event.type == .keyDown else {
            return false
        }
        lastClient = sender as AnyObject?

        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if flags.contains(.command) {
            KaeruGhostOverlay.shared.hide()
            clearGhostAnchor(on: sender)
            return false
        }

        // Swallow residual macOS Input Source switch hotkeys (`Ctrl+Space` / `Ctrl+Option+Space`)
        // so switching to Kaeru IME NEVER inserts a stray half-width space into the active app!
        if event.keyCode == 49 && flags.contains(.control) {
            return true
        }

        // Handle JIS Eisu (102) / Kana (104) input-mode switches cleanly with macOS Menu Bar sync
        if event.keyCode == 102 {
            if !isRomanMode {
                if hasMarkedText {
                    commitComposition(sender)
                } else {
                    hideCandidates()
                }
                (sender as? IMKTextInput)?.selectMode(Self.kModeRoman)
                Self.selectTisInputSource(id: Self.kSourceIdRoman)
                isRomanMode = true
            }
            return true
        }
        if event.keyCode == 104 {
            if isRomanMode {
                (sender as? IMKTextInput)?.selectMode(Self.kModeHiragana)
                Self.selectTisInputSource(id: Self.kSourceIdHiragana)
                isRomanMode = false
            }
            return true
        }

        // Never inspect keystrokes in macOS Secure Event Input (password fields).
        if IsSecureEventInputEnabled() {
            KaeruGhostOverlay.shared.hide()
            clearGhostAnchor(on: sender)
            return false
        }

        // In Kaeru IME (English / Roman) input mode, pass Ctrl/Option shortcuts straight through at 0ms;
        // normal typing routes through the shared Rust core for <0.2ms inline English prediction & typo assist.
        if isRomanMode && (flags.contains(.control) || flags.contains(.option)) {
            KaeruGhostOverlay.shared.hide()
            clearGhostAnchor(on: sender)
            return false
        }

        guard let (keyObj, modsObj) = mapEventToImeKey(event, flags: flags) else {
            KaeruGhostOverlay.shared.hide()
            clearGhostAnchor(on: sender)
            return false
        }

        let keyKind = keyObj["kind"] as? String ?? ""
        // Sync bidirectional surrounding text ONLY when starting a new Japanese composition or triggering conversion.
        if !isRomanMode
            && (((!hasMarkedText || isGhostAnchor) && (keyKind == "char" || keyKind == "digit_select"))
                || keyKind == "space"
                || keyKind == "convert")
        {
            clearGhostAnchor(on: sender)
            syncSurroundingText(client: sender)
        }

        inputGeneration &+= 1
        cancelPoll()
        // Delegate 100% of IME key handling & mode/prediction decisions to the shared Rust core (`src/ibus.rs`).
        guard let action = KaeruBridge.shared.sendAction([
            "type": "ime_key_event",
            "context_id": contextId,
            "key": keyObj,
            "mods": modsObj,
        ]) else {
            return false
        }

        applyAction(action, client: sender)
        return action.handled
    }

    private static func selectTisInputSource(id targetId: String) {
        let filter = [kTISPropertyInputSourceID as String: targetId] as CFDictionary
        if let list = TISCreateInputSourceList(filter, false)?.takeRetainedValue() as? [TISInputSource],
           let src = list.first
        {
            _ = TISSelectInputSource(src)
        }
    }

    // MARK: - Input Menu

    override func menu() -> NSMenu! {
        let menu = NSMenu(title: "Kaeru IME")

        let settingsItem = NSMenuItem(
            title: "Kaeru IME 設定を開く...",
            action: #selector(openSettings(_:)),
            keyEquivalent: ""
        )
        settingsItem.target = self
        menu.addItem(settingsItem)

        let reloadItem = NSMenuItem(
            title: "モデル・設定を再読み込み",
            action: #selector(reloadEngine(_:)),
            keyEquivalent: ""
        )
        reloadItem.target = self
        menu.addItem(reloadItem)

        return menu
    }

    @objc private func openSettings(_ sender: Any?) {
        let fm = FileManager.default
        let bundleRes = Bundle.main.resourceURL?.appendingPathComponent("Kaeru Settings.app").path ?? ""
        let appCandidates = [
            NSHomeDirectory() + "/Applications/Kaeru Settings.app",
            "/Applications/Kaeru Settings.app",
            bundleRes,
            NSHomeDirectory() + "/Library/Application Support/kaeru-ime/Kaeru Settings.app",
        ]
        let cfg = NSWorkspace.OpenConfiguration()
        cfg.activates = true
        for path in appCandidates where !path.isEmpty && fm.fileExists(atPath: path) {
            NSWorkspace.shared.openApplication(at: URL(fileURLWithPath: path), configuration: cfg) { _, err in
                if let err = err {
                    NSLog("[KaeruIME] Failed to open %@: %@", path, err.localizedDescription)
                }
            }
            return
        }

        let binCandidates = [
            (Bundle.main.executableURL?.deletingLastPathComponent().appendingPathComponent("kaeru-settings").path) ?? "",
            NSHomeDirectory() + "/Library/Application Support/kaeru-ime/bin/kaeru-settings",
        ]
        for path in binCandidates where !path.isEmpty && fm.isExecutableFile(atPath: path) {
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: path)
            try? proc.run()
            return
        }
        NSLog("[KaeruIME] Kaeru Settings app not found")
    }

    @objc private func reloadEngine(_ sender: Any?) {
        KaeruBridge.shared.reload()
    }

    // MARK: - Apply Core `KaeruAction` to macOS Client

    private func applyAction(_ action: KaeruAction, client sender: Any!) {
        guard let textInput = sender as? IMKTextInput else { return }

        var committedViaReplace = false
        if let del = action.delete_surrounding_chars, del > 0 {
            clearGhostAnchor(on: textInput)
            let sel = textInput.selectedRange()
            if sel.location != NSNotFound && sel.location >= del {
                let replaceRange = NSRange(location: sel.location - del, length: del)
                let replacement = action.commit_text ?? ""
                textInput.insertText(replacement, replacementRange: replaceRange)
                hasMarkedText = false
                isGhostAnchor = false
                committedViaReplace = true
            }
        }

        if !committedViaReplace, let commit = action.commit_text, !commit.isEmpty {
            textInput.insertText(commit, replacementRange: NSRange(location: NSNotFound, length: NSNotFound))
            hasMarkedText = false
            isGhostAnchor = false
        }

        let isPureGhost = action.preedit.visible
            && !action.preedit.spans.isEmpty
            && action.preedit.spans.allSatisfy { $0.ghost == true }

        if isPureGhost {
            // Synchronously clear any existing marked text (including old `\u{200B}` ghost anchor)
            // BEFORE returning `false` on pass-through keys so `\u{200B}` NEVER leaks into the doc!
            if hasMarkedText {
                textInput.setMarkedText(
                    "",
                    selectionRange: NSRange(location: 0, length: 0),
                    replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
                )
                hasMarkedText = false
                isGhostAnchor = false
            }
            let ghostText = action.preedit.text
            let gen = inputGeneration
            // Wait 1 frame (~16ms) so Chrome/Electron/AppKit finishes inserting committed or
            // passed-through characters, then plant the invisible `\u{200B}` anchor (so macOS
            // ALWAYS delivers `Tab` / `Esc` / `Space` / `Backspace`) and show the muted-gray overlay!
            KaeruGhostOverlay.shared.hide()
            DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(16)) { [weak self] in
                guard let self = self, self.inputGeneration == gen else { return }
                self.setGhostAnchor(on: textInput)
                KaeruGhostOverlay.shared.show(text: ghostText, for: textInput)
            }
        } else if action.preedit.visible {
            KaeruGhostOverlay.shared.hide()
            isGhostAnchor = false
            let attr = buildPreeditAttributedString(action.preedit)
            let utf16Cursor = utf16Offset(in: action.preedit.text, charOffset: Int(action.preedit.cursor_chars))
            textInput.setMarkedText(
                attr,
                selectionRange: NSRange(location: utf16Cursor, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
            )
            hasMarkedText = true
        } else {
            KaeruGhostOverlay.shared.hide()
            if hasMarkedText {
                textInput.setMarkedText(
                    "",
                    selectionRange: NSRange(location: 0, length: 0),
                    replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
                )
                hasMarkedText = false
                isGhostAnchor = false
            }
        }

        if action.dismiss_ui == true || !action.lookup.visible {
            hideCandidates()
            if action.dismiss_ui == true && !isPureGhost {
                KaeruGhostOverlay.shared.hide()
            }
        } else {
            showCandidates(lookup: action.lookup)
        }

        if let delayMs = action.poll_after_ms, delayMs > 0 {
            schedulePoll(afterMs: delayMs, generation: inputGeneration)
        }
    }

    private func buildPreeditAttributedString(_ preedit: KaeruPreeditView) -> NSAttributedString {
        let result = NSMutableAttributedString()
        if preedit.spans.isEmpty {
            let attrs: [NSAttributedString.Key: Any] = [
                .underlineStyle: NSUnderlineStyle.single.rawValue,
                .markedClauseSegment: 0,
            ]
            result.append(NSAttributedString(string: preedit.text, attributes: attrs))
            return result
        }
        for (idx, span) in preedit.spans.enumerated() {
            var attrs: [NSAttributedString.Key: Any] = [
                .markedClauseSegment: idx,
            ]
            if span.ghost == true {
                attrs[.foregroundColor] = NSColor.placeholderTextColor
                attrs[.underlineStyle] = NSUnderlineStyle.patternDot.rawValue | NSUnderlineStyle.single.rawValue
            } else if span.focused {
                attrs[.underlineStyle] = NSUnderlineStyle.thick.rawValue
            } else {
                attrs[.underlineStyle] = NSUnderlineStyle.single.rawValue
            }
            result.append(NSAttributedString(string: span.text, attributes: attrs))
        }
        return result
    }

    private func utf16Offset(in text: String, charOffset: Int) -> Int {
        if charOffset <= 0 { return 0 }
        let idx = text.index(text.startIndex, offsetBy: min(charOffset, text.count))
        return text[..<idx].utf16.count
    }

    // MARK: - Bidirectional Surrounding Text Sync (Left + Right Context)

    private func syncSurroundingText(client sender: Any!) {
        guard let textInput = sender as? IMKTextInput else { return }
        let sel = textInput.selectedRange()
        guard sel.location != NSNotFound else { return }

        let leftLen = min(sel.location, 48)
        let leftRange = NSRange(location: sel.location - leftLen, length: leftLen)
        let leftStr = (textInput.attributedSubstring(from: leftRange)?.string) ?? ""

        let rightRange = NSRange(location: sel.location + sel.length, length: 24)
        let rightStr = (textInput.attributedSubstring(from: rightRange)?.string) ?? ""

        let combined = leftStr + rightStr
        let cursorChars = leftStr.count
        _ = KaeruBridge.shared.sendSimple([
            "type": "set_surrounding_text",
            "context_id": contextId,
            "text": combined,
            "cursor_pos": cursorChars,
        ])
    }

    // MARK: - Off-Main-Thread Debounced Poll (Auto-Show Candidates When Typing Pauses!)

    private func cancelPoll() {
        pollWorkItem?.cancel()
        pollWorkItem = nil
    }

    private func schedulePoll(afterMs: UInt32, generation: UInt64) {
        cancelPoll()
        let item = DispatchWorkItem { [weak self] in
            guard let self = self,
                  self.inputGeneration == generation,
                  (self.hasMarkedText || KaeruGhostOverlay.shared.isVisible) else { return }
            KaeruBridge.shared.sendActionAsync([
                "type": "poll",
                "context_id": self.contextId,
            ]) { [weak self] action in
                guard let self = self,
                      self.inputGeneration == generation,
                      (self.hasMarkedText || KaeruGhostOverlay.shared.isVisible),
                      let client = self.lastClient,
                      let action = action else {
                    return
                }
                // Update candidate popup/preedit when poll produced candidates, live conversion, or timeout dismissal.
                if action.lookup.visible || action.preedit.visible || action.dismiss_ui == true {
                    self.applyAction(action, client: client)
                }
            }
        }
        pollWorkItem = item
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(Int(afterMs)), execute: item)
    }

    // MARK: - macOS NSEvent -> OS-Agnostic `kaeru_engine::ImeKey`

    private func mapEventToImeKey(_ event: NSEvent, flags: NSEvent.ModifierFlags) -> ([String: Any], [String: Any])? {
        let shift = flags.contains(.shift)
        let ctrl = flags.contains(.control)
        let alt = flags.contains(.option)
        let mods: [String: Any] = [
            "shift": shift,
            "ctrl": ctrl,
            "alt": alt,
            "super_or_meta": false,
            "is_release": false,
        ]

        let keyObj: [String: Any]
        switch event.keyCode {
        case 102: // JIS Eisu (英数)
            keyObj = ["kind": "switch_direct_mode"]
        case 104: // JIS Kana (かな)
            keyObj = ["kind": "switch_kana_mode"]
        case 49: // Space
            keyObj = ["kind": "space"]
        case 36, 76: // Return / Keypad Enter
            keyObj = ["kind": "enter"]
        case 51: // Backspace / Delete
            keyObj = ["kind": "backspace"]
        case 117: // Forward Delete
            keyObj = ["kind": "delete"]
        case 53: // Escape
            keyObj = ["kind": "escape"]
        case 48: // Tab
            keyObj = ["kind": shift ? "back_tab" : "tab"]
        case 123: // Left Arrow
            keyObj = ["kind": "left"]
        case 124: // Right Arrow
            keyObj = ["kind": "right"]
        case 125: // Down Arrow
            keyObj = ["kind": "down"]
        case 126: // Up Arrow
            keyObj = ["kind": "up"]
        case 116: // Page Up
            keyObj = ["kind": "page_up"]
        case 121: // Page Down
            keyObj = ["kind": "page_down"]
        case 115: // Home
            keyObj = ["kind": "home"]
        case 119: // End
            keyObj = ["kind": "end"]
        case 97: // F6 -> Hiragana
            keyObj = ["kind": "fn_kana", "value": "hiragana"]
        case 98: // F7 -> Katakana
            keyObj = ["kind": "fn_kana", "value": "katakana"]
        case 100: // F8 -> Halfwidth Katakana
            keyObj = ["kind": "fn_kana", "value": "halfwidth_katakana"]
        case 101: // F9 -> Fullwidth ASCII
            keyObj = ["kind": "fn_kana", "value": "fullwidth_ascii"]
        case 109: // F10 -> Halfwidth ASCII
            keyObj = ["kind": "fn_kana", "value": "halfwidth_ascii"]
        default:
            let rawChars = (ctrl || alt) ? event.charactersIgnoringModifiers : event.characters
            guard let chars = rawChars, let scalar = chars.unicodeScalars.first, chars.count == 1 else {
                return nil
            }
            let v = scalar.value
            guard v >= 0x21 && v <= 0x7E else {
                return nil
            }
            let chStr = String(scalar)
            if !ctrl && !alt && !shift && v >= 0x31 && v <= 0x38 {
                let idx = Int(v - 0x31)
                keyObj = ["kind": "digit_select", "value": [idx, chStr]]
            } else {
                keyObj = ["kind": "char", "value": chStr]
            }
        }

        return (keyObj, mods)
    }
}
