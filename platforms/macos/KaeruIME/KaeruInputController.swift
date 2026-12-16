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
    private var needsRomanContextSync = true
    private var currentCandidates: [String] = []
    private var pollWorkItem: DispatchWorkItem?
    private var inputGeneration: UInt64 = 0
    private weak var lastClient: AnyObject?

    // MARK: - IMK Lifecycle (Strictly Non-Blocking on Main Thread!)

    private func syncModeToCore(roman: Bool) {
        KaeruBridge.shared.sendFireAndForget([
            "type": "ime_key_event",
            "context_id": contextId,
            "key": ["kind": roman ? "switch_direct_mode" : "switch_kana_mode"],
            "mods": [
                "shift": false,
                "ctrl": false,
                "alt": false,
                "super_or_meta": false,
                "is_release": false,
            ],
        ])
    }

    override func setValue(_ value: Any!, forTag tag: Int, client sender: Any!) {
        if let modeId = value as? String {
            let wantRoman = modeId.hasSuffix(".Roman")
            let modeChanged = wantRoman != isRomanMode
            isRomanMode = wantRoman
            needsRomanContextSync = true
            if modeChanged {
                inputGeneration &+= 1
                cancelPoll()
                KaeruGhostOverlay.shared.hide()
                clearGhostAnchor(on: sender)
                if hasMarkedText {
                    commitComposition(sender)
                } else {
                    hideCandidates()
                }
            }
            // Always push authoritative mode to Rust core (idempotent) so JIS Eisu/Kana + macOS
            // Menu Bar can NEVER drift out of sync with Rust `direct_mode` (prevents `/` -> `・`).
            syncModeToCore(roman: wantRoman)
        }
        super.setValue(value, forTag: tag, client: sender)
    }

    override func activateServer(_ sender: Any!) {
        super.activateServer(sender)
        lastClient = sender as AnyObject?
        needsRomanContextSync = true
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

    // MARK: - Native Frosted-Glass Candidate Window (`KaeruCandidateWindow`)

    private func hideCandidates() {
        if !currentCandidates.isEmpty {
            currentCandidates.removeAll(keepingCapacity: true)
        }
        KaeruCandidateWindow.shared.hide()
    }

    private func showCandidates(lookup: KaeruLookupView, client: IMKTextInput) {
        guard lookup.visible, !lookup.candidates.isEmpty else {
            hideCandidates()
            return
        }
        currentCandidates = lookup.candidates
        KaeruCandidateWindow.shared.onSelect = { [weak self] idx in
            guard let self = self, let cl = self.lastClient else { return }
            self.inputGeneration &+= 1
            self.cancelPoll()
            if let resp = KaeruBridge.shared.sendAction([
                "type": "candidate_clicked",
                "context_id": self.contextId,
                "index": idx,
            ]) {
                self.applyAction(resp, client: cl)
            }
        }
        KaeruCandidateWindow.shared.onPage = { [weak self] delta in
            guard let self = self, let cl = self.lastClient else { return }
            self.inputGeneration &+= 1
            self.cancelPoll()
            if let resp = KaeruBridge.shared.sendAction([
                "type": delta > 0 ? "page_down" : "page_up",
                "context_id": self.contextId,
            ]) {
                self.applyAction(resp, client: cl)
            }
        }
        KaeruCandidateWindow.shared.update(lookup: lookup, for: client)
    }

    // MARK: - Key Event Dispatch

    override func handle(_ event: NSEvent!, client sender: Any!) -> Bool {
        guard let event = event, event.type == .keyDown else {
            return false
        }
        lastClient = sender as AnyObject?

        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if flags.contains(.command) {
            needsRomanContextSync = true
            KaeruGhostOverlay.shared.hide()
            if hasMarkedText && !isGhostAnchor {
                commitComposition(sender)
            } else {
                clearGhostAnchor(on: sender)
            }
            return false
        }

        // Swallow residual macOS Input Source switch hotkeys (`Ctrl+Space` / `Ctrl+Option+Space`)
        // so switching to Kaeru IME NEVER inserts a stray half-width space into the active app!
        if event.keyCode == 49 && flags.contains(.control) {
            return true
        }

        // Handle JIS Eisu (102) / Kana (104) input-mode switches cleanly with macOS Menu Bar + Rust sync
        if event.keyCode == 102 {
            inputGeneration &+= 1
            cancelPoll()
            KaeruGhostOverlay.shared.hide()
            clearGhostAnchor(on: sender)
            if hasMarkedText {
                commitComposition(sender)
            } else {
                hideCandidates()
            }
            if !isRomanMode {
                (sender as? IMKTextInput)?.selectMode(Self.kModeRoman)
                Self.selectTisInputSource(id: Self.kSourceIdRoman)
                isRomanMode = true
            }
            syncModeToCore(roman: true)
            return true
        }
        if event.keyCode == 104 {
            inputGeneration &+= 1
            cancelPoll()
            KaeruGhostOverlay.shared.hide()
            clearGhostAnchor(on: sender)
            if hasMarkedText {
                commitComposition(sender)
            } else {
                hideCandidates()
            }
            if isRomanMode {
                (sender as? IMKTextInput)?.selectMode(Self.kModeHiragana)
                Self.selectTisInputSource(id: Self.kSourceIdHiragana)
                isRomanMode = false
            }
            syncModeToCore(roman: false)
            return true
        }

        // Never inspect keystrokes in macOS Secure Event Input (password fields).
        if IsSecureEventInputEnabled() {
            KaeruGhostOverlay.shared.hide()
            if hasMarkedText && !isGhostAnchor {
                commitComposition(sender)
            } else {
                clearGhostAnchor(on: sender)
            }
            return false
        }

        // In Kaeru IME (English / Roman) input mode, pass Ctrl/Option shortcuts straight through at 0ms;
        // normal typing routes through the shared Rust core for <0.2ms inline English prediction & typo assist.
        if isRomanMode && (flags.contains(.control) || flags.contains(.option)) {
            KaeruGhostOverlay.shared.hide()
            if hasMarkedText && !isGhostAnchor {
                commitComposition(sender)
            } else {
                clearGhostAnchor(on: sender)
            }
            return false
        }

        guard let (keyObj, modsObj) = mapEventToImeKey(event, flags: flags) else {
            KaeruGhostOverlay.shared.hide()
            if hasMarkedText && !isGhostAnchor {
                commitComposition(sender)
            } else {
                clearGhostAnchor(on: sender)
            }
            return false
        }

        let keyKind = keyObj["kind"] as? String ?? ""
        // Sync bidirectional surrounding text when starting a new Japanese composition / conversion,
        // OR when starting a new English word after focus/paste/space/navigation so Kaeru model
        // always sees pre-existing committed text before the caret!
        if !isRomanMode {
            if ((!hasMarkedText || isGhostAnchor) && (keyKind == "char" || keyKind == "digit_select"))
                || keyKind == "space"
                || keyKind == "convert"
            {
                clearGhostAnchor(on: sender)
                syncSurroundingText(client: sender)
            }
        } else {
            if needsRomanContextSync && (keyKind == "char" || keyKind == "digit_select") {
                needsRomanContextSync = false
                clearGhostAnchor(on: sender)
                syncSurroundingText(client: sender)
            } else if keyKind == "space"
                || keyKind == "enter"
                || keyKind == "left"
                || keyKind == "right"
                || keyKind == "up"
                || keyKind == "down"
                || keyKind == "home"
                || keyKind == "end"
                || keyKind == "delete"
            {
                needsRomanContextSync = true
            }
        }

        inputGeneration &+= 1
        cancelPoll()
        // Delegate 100% of IME key handling & mode/prediction decisions to the shared Rust core (`src/ibus/controller.rs`).
        guard var action = KaeruBridge.shared.sendAction([
            "type": "ime_key_event",
            "context_id": contextId,
            "key": keyObj,
            "mods": modsObj,
        ]) else {
            return false
        }
        // Self-heal mode drift (e.g. after engine reload) so Roman mode NEVER turns `/` into `・`!
        if let coreDirect = action.state?.direct_mode, coreDirect != isRomanMode {
            _ = KaeruBridge.shared.sendAction([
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
            if let retry = KaeruBridge.shared.sendAction([
                "type": "ime_key_event",
                "context_id": contextId,
                "key": keyObj,
                "mods": modsObj,
            ]) {
                action = retry
            }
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

    // MARK: - Input Menu (Strongly retained so InputMethodKit's cached menu reference never deallocates!)

    /// `ライブ変換` checkmark, as in Apple's Japanese IME; its state mirrors `live_conversion_enabled`
    /// in config.json, so Kaeru Settings shows the same value. The engine is the one source of
    /// truth: a click asks it for the current value before flipping it, so a menu built by another
    /// controller instance cannot send a stale value.
    private lazy var liveConversionItem: NSMenuItem = {
        let item = NSMenuItem(
            title: "ライブ変換",
            action: #selector(toggleLiveConversion(_:)),
            keyEquivalent: ""
        )
        item.target = self
        item.isEnabled = true
        item.state = .off
        return item
    }()

    private lazy var inputMenu: NSMenu = {
        let menu = NSMenu(title: "Kaeru")
        menu.autoenablesItems = false

        menu.addItem(self.liveConversionItem)
        menu.addItem(NSMenuItem.separator())

        let settingsItem = NSMenuItem(
            title: "Kaeru IME 設定を開く...",
            action: #selector(openSettings(_:)),
            keyEquivalent: ""
        )
        settingsItem.target = self
        settingsItem.isEnabled = true
        menu.addItem(settingsItem)

        let reloadItem = NSMenuItem(
            title: "モデル・設定を再読み込み",
            action: #selector(reloadEngine(_:)),
            keyEquivalent: ""
        )
        reloadItem.target = self
        reloadItem.isEnabled = true
        menu.addItem(reloadItem)

        return menu
    }()

    override func menu() -> NSMenu! {
        if let enabled = requestLiveConversion(["type": "get_live_conversion"]) {
            liveConversionItem.state = enabled ? .on : .off
        }
        return inputMenu
    }

    @objc func toggleLiveConversion(_ sender: Any?) {
        guard let current = requestLiveConversion(["type": "get_live_conversion"]),
              let enabled = requestLiveConversion(["type": "set_live_conversion", "enabled": !current])
        else { return }
        liveConversionItem.state = enabled ? .on : .off
    }

    /// Sends a live-conversion command and returns `enabled` from its
    /// `{"type":"live_conversion","enabled":…}` reply. Returns nil, after logging why, when the
    /// engine is not running (never blocks the main thread on an engine start), gave no reply, or
    /// replied with an error; the checkmark is then left as it was.
    private func requestLiveConversion(_ payload: [String: Any]) -> Bool? {
        let request = payload["type"] as? String ?? "?"
        guard KaeruBridge.shared.isReady else {
            NSLog("[KaeruIME] %@ skipped: kaeru-ime engine is not running yet; ライブ変換 checkmark left as it was (open the menu again once typing works)", request)
            return nil
        }
        guard let reply = KaeruBridge.shared.sendRequest(payload) else {
            NSLog("[KaeruIME] %@ failed: no reply from kaeru-ime (see the [kaeru-engine] log lines); ライブ変換 checkmark left as it was. Try 「モデル・設定を再読み込み」", request)
            return nil
        }
        guard reply["type"] as? String == "live_conversion", let enabled = reply["enabled"] as? Bool else {
            // Only the error text or the reply type: never log the reply itself (it could carry typed text).
            let cause = reply["error"] as? String
                ?? "expected a live_conversion reply, got type \(reply["type"] as? String ?? "none")"
            NSLog("[KaeruIME] %@ failed: %@; ライブ変換 checkmark left as it was", request, cause)
            return nil
        }
        return enabled
    }

    @objc func openSettings(_ sender: Any?) {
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

    @objc func reloadEngine(_ sender: Any?) {
        KaeruBridge.shared.reload()
    }

    // MARK: - Apply Core `KaeruAction` to macOS Client

    private func applyAction(_ action: KaeruAction, client sender: Any!) {
        guard let textInput = sender as? IMKTextInput else { return }

        var committedViaReplace = false
        if let del = action.delete_surrounding_chars, del > 0 {
            clearGhostAnchor(on: textInput)
            let sel = textInput.selectedRange()
            if sel.location != NSNotFound,
               sel.length == 0,
               sel.location >= del
            {
                let replaceRange = NSRange(location: sel.location - del, length: del)
                let existing = safeReadSubstring(from: textInput, range: replaceRange)
                let matchesExpected: Bool
                if let expected = action.delete_expected_text, !expected.isEmpty {
                    matchesExpected = (existing == expected)
                } else {
                    matchesExpected = (existing != nil)
                }
                if matchesExpected {
                    let replacement = action.commit_text ?? ""
                    textInput.insertText(replacement, replacementRange: replaceRange)
                    hasMarkedText = false
                    isGhostAnchor = false
                }
            }
            // Never fall through to unguarded `insertText` when a surrounding-delete action was
            // aborted for safety (avoids duplicating text).
            committedViaReplace = true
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
            let ghostText = action.preedit.ghost_display ?? action.preedit.text
            if isGhostAnchor && action.handled && (action.commit_text ?? "").isEmpty {
                // In-place async poll upgrade (e.g. Kaeru neural `humans` -> `human`) while the
                // 0px `\u{200B}` anchor is already planted: update the pill immediately with 0ms flicker!
                KaeruGhostOverlay.shared.show(text: ghostText, for: textInput)
            } else {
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
            }
        } else if action.preedit.visible {
            isGhostAnchor = false
            let attr = buildPreeditAttributedString(action.preedit)
            let utf16Cursor = utf16Offset(in: action.preedit.text, charOffset: Int(action.preedit.cursor_chars))
            textInput.setMarkedText(
                attr,
                selectionRange: NSRange(location: utf16Cursor, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
            )
            hasMarkedText = true
            if let ghostPill = action.preedit.ghost_display, !ghostPill.isEmpty {
                KaeruGhostOverlay.shared.show(text: ghostPill, for: textInput)
            } else {
                KaeruGhostOverlay.shared.hide()
            }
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
            let hasGhostPill = isPureGhost
                || (action.preedit.visible && !(action.preedit.ghost_display ?? "").isEmpty)
            if action.dismiss_ui == true && !hasGhostPill {
                KaeruGhostOverlay.shared.hide()
            }
        } else {
            showCandidates(lookup: action.lookup, client: textInput)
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
            } else if span.no_underline == true {
                attrs[.underlineStyle] = 0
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

    /// Safely reads text at `range` from `IMKTextInput`. NEVER passes `actualRange: nil` to
    /// `string(from:actualRange:)` because Apple's `_IPMDServerClientWrapperLegacy` unconditionally
    /// dereferences `actualRange` and segfaults (`KERN_INVALID_ADDRESS at 0x0`) if `nil`!
    private func safeReadSubstring(from textInput: IMKTextInput, range: NSRange) -> String? {
        if let attrStr = textInput.attributedSubstring(from: range)?.string {
            return attrStr
        }
        var actual = NSRange(location: NSNotFound, length: 0)
        return textInput.string(from: range, actualRange: &actual)
    }

    private func syncSurroundingText(client sender: Any!) {
        guard !IsSecureEventInputEnabled() else { return }
        guard let textInput = sender as? IMKTextInput else { return }
        let sel = textInput.selectedRange()
        guard sel.location != NSNotFound else { return }

        let leftLen = min(sel.location, 64)
        let leftStr: String
        if leftLen == 0 {
            leftStr = ""
        } else {
            let leftRange = NSRange(location: sel.location - leftLen, length: leftLen)
            guard let fetched = safeReadSubstring(from: textInput, range: leftRange) else {
                // Host app does not implement surrounding-text retrieval: keep Rust core's
                // internally accumulated `left_context` instead of wiping it with "".
                return
            }
            leftStr = fetched
        }

        let rightRange = NSRange(location: sel.location + sel.length, length: 32)
        let rightStr = safeReadSubstring(from: textInput, range: rightRange) ?? ""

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
                  self.lastClient != nil else { return }
            KaeruBridge.shared.sendActionAsync([
                "type": "poll",
                "context_id": self.contextId,
            ]) { [weak self] action in
                guard let self = self,
                      self.inputGeneration == generation,
                      let client = self.lastClient,
                      let action = action else {
                    return
                }
                // Update candidate popup/preedit when poll produced candidates, live conversion,
                // neural English/ZeroQuery predictions, or timeout dismissal.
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
