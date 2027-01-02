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

    // IMK callbacks and the retirement timer run on the main queue.
    private static let active = NSHashTable<KaeruInputController>.weakObjects()
    private enum Retirement { case running, draining, failed }
    private static var retirement = Retirement.running
    static let pending = NSHomeDirectory() + "/Library/Input Methods/.kaeru-install/pending"
    private static var closed: Bool {
        retirement != .running || FileManager.default.fileExists(atPath: pending)
    }

    static func retireIfIdle() {
        guard retirement != .draining else { return }
        guard FileManager.default.fileExists(atPath: pending) else {
            if retirement == .failed {
                retirement = .running
                KaeruBridge.shared.warmUpAsync()
            }
            return
        }
        guard retirement == .running, LiveConversionSetting.isIdle else { return }
        let controllers = active.allObjects
        guard !controllers.contains(where: { $0.inputDepth > 0 }) else { return }
        for controller in controllers where controller.isGhostAnchor {
            if let client = controller.lastClient, controller.permitsInput(client) {
                controller.clearGhostAnchor(on: client)
            }
        }
        guard !controllers.contains(where: { $0.hasMarkedText }) else { return }
        retirement = .draining
        for controller in controllers { controller.closeInput() }
        KaeruBridge.shared.retire { clean in
            if !FileManager.default.fileExists(atPath: pending) {
                retirement = .running
                KaeruBridge.shared.warmUpAsync()
            } else if clean {
                exit(0)
            } else {
                NSLog("[KaeruIME] Engine did not exit cleanly. Holding update lease until cancellation. Restart Kaeru before retrying.")
                retirement = .failed
            }
        }
    }

    private var inputDepth = 0
    private var acceptsEvent: Bool {
        (hasMarkedText && !isGhostAnchor) || !Self.closed
    }

    private lazy var contextId: String = "mac-\(ObjectIdentifier(self).hashValue)"
    private var hasMarkedText = false
    private var isGhostAnchor = false
    private var isRomanMode = false
    private var needsRomanContextSync = true
    private var pollWorkItem: DispatchWorkItem?
    private var inputGeneration: UInt64 = 0
    private weak var lastClient: AnyObject?

    private var inputSession: UUID?
    private var blockHostText = false

    private func closeInput() {
        inputGeneration &+= 1
        cancelPoll()
        hideCandidates()
        KaeruGhostOverlay.shared.hide()
        hasMarkedText = false
        isGhostAnchor = false
        if let session = inputSession {
            inputSession = nil
            _ = KaeruBridge.shared.sendSimple(["type":"focus_out", "context_id":contextId], session: session)
        }
    }

    private func permitsInput(_ sender: Any?) -> Bool {
        if IsSecureEventInputEnabled() {
            blockHostText = true
            closeInput()
            return false
        }
        return lastClient != nil && lastClient === (sender as AnyObject?)
    }

    private func syncModeToCore(roman: Bool) {
        guard let session = inputSession, permitsInput(lastClient) else { return }
        _ = KaeruBridge.shared.sendAction([
            "type": "ime_key_event", "context_id": contextId,
            "key": ["kind": roman ? "switch_direct_mode" : "switch_kana_mode"],
        ], session: session)
    }

    private func beginInput(_ sender: Any?) -> Bool {
        guard permitsInput(sender), let input = sender as? IMKTextInput else { return false }
        if inputSession == nil || inputSession != KaeruBridge.shared.currentSession {
            closeInput()
            guard let session = KaeruBridge.shared.sendAction([
                "type": "focus_in", "context_id": contextId,
                "app_id": input.bundleIdentifier() ?? "",
            ])?.session else { return false }
            inputSession = session
            syncModeToCore(roman: isRomanMode)
        }
        return inputSession != nil && permitsInput(sender)
    }

    private func canReadHost(_ sender: Any?) -> Bool {
        guard permitsInput(sender), !blockHostText, let session = inputSession,
              let view = KaeruBridge.shared.sendAction([
                "type": "set_content_type", "context_id": contextId, "purpose": 0,
              ], session: session) else { return false }
        if view.allow_host_text != true { blockHostText = true }
        return !blockHostText && permitsInput(sender)
    }

    override func setValue(_ value: Any!, forTag tag: Int, client sender: Any!) {
        if permitsInput(sender), let modeId = value as? String {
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
        Self.active.add(self)
        closeInput()
        lastClient = sender as AnyObject?
        guard permitsInput(sender) else { return }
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
        if !Self.closed { KaeruBridge.shared.warmUpAsync() }
    }

    override func deactivateServer(_ sender: Any!) {
        if permitsInput(sender) { clearGhostAnchor(on: sender) }
        closeInput()
        lastClient = nil
        super.deactivateServer(sender)
    }

    override func commitComposition(_ sender: Any!) {
        guard permitsInput(sender), let session = inputSession else { return }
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
            ], session: session) {
                applyAction(action, client: sender)
            }
        }
        // Only applyAction can confirm the client finished its marked text.
        hideCandidates()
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
        KaeruCandidateWindow.shared.hide()
    }

    private func showCandidates(action: KaeruAction, client: IMKTextInput) {
        let lookup = action.lookup
        guard lookup.visible, !lookup.candidates.isEmpty, let session = action.session else {
            hideCandidates()
            return
        }
        KaeruCandidateWindow.shared.onSelect = { [weak self] idx in
            guard let self = self else { return }
            var request: [String: Any] = [
                "type": "candidate_clicked",
                "context_id": self.contextId,
                "index": idx,
            ]
            request["candidate_id"] = lookup.candidate_id
            self.dispatchPopup(request, session: session)
        }
        KaeruCandidateWindow.shared.onPage = { [weak self] delta in
            guard let self = self else { return }
            self.dispatchPopup([
                "type": delta > 0 ? "page_down" : "page_up",
                "context_id": self.contextId,
            ], session: session)
        }
        KaeruCandidateWindow.shared.onTabSelect = { [weak self] tabIdx in
            guard let self = self else { return }
            var request: [String: Any] = [
                "type": "tab_selected",
                "context_id": self.contextId,
                "tab_index": tabIdx,
            ]
            request["candidate_id"] = lookup.candidate_id
            self.dispatchPopup(request, session: session)
        }
        KaeruCandidateWindow.shared.update(lookup: lookup, for: client)
    }

    private func dispatchPopup(_ request: [String: Any], session: UUID) {
        guard acceptsEvent, let cl = lastClient, session == inputSession, permitsInput(cl),
              let resp = KaeruBridge.shared.sendAction(request, session: session),
              resp.handled else { return }
        inputGeneration &+= 1
        cancelPoll()
        applyAction(resp, client: cl)
    }

    // MARK: - Key Event Dispatch

    override func handle(_ event: NSEvent!, client sender: Any!) -> Bool {
        guard let event = event, event.type == .keyDown else {
            return false
        }
        guard acceptsEvent else {
            if isGhostAnchor && permitsInput(sender) { clearGhostAnchor(on: sender) }
            return false
        }
        inputDepth += 1
        defer { inputDepth -= 1 }
        guard beginInput(sender), let session = inputSession else { return false }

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
        // Rust accepts surrounding text only while idle. Avoid synchronous host reads during conversion.
        if !isRomanMode {
            if (!hasMarkedText || isGhostAnchor)
                && ["char", "digit_select", "space", "convert"].contains(keyKind)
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
        guard permitsInput(sender), let action = KaeruBridge.shared.sendAction([
            "type": "ime_key_event",
            "context_id": contextId,
            "key": keyObj,
            "mods": modsObj,
        ], session: session) else { return false }

        if !action.handled && action.state?.mode?.kind == "composing" && !action.preedit.visible
            && !action.lookup.visible && action.commit_text == nil && action.dismiss_ui != true {
            schedulePoll(action, generation: inputGeneration)
        } else {
            applyAction(action, client: sender)
        }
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

    private lazy var liveConversionItem: NSMenuItem = {
        let item = NSMenuItem(
            title: "ライブ変換",
            action: #selector(toggleLiveConversion(_:)),
            keyEquivalent: ""
        )
        item.target = self
        item.isEnabled = false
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
        updateLiveConversion()
        return inputMenu
    }

    @objc func toggleLiveConversion(_ sender: Any?) {
        guard liveConversionItem.isEnabled else { return }
        updateLiveConversion(liveConversionItem.state != .on)
    }

    private func updateLiveConversion(_ target: Bool? = nil) {
        let helper = "Kaeru Settings.app/Contents/MacOS/kaeru-settings"
        guard !Self.closed, let executable = Bundle.main.resourceURL?.appendingPathComponent(helper),
              let enabled = LiveConversionSetting.request(target, executable: executable) else {
            liveConversionItem.isEnabled = false
            liveConversionItem.state = .off
            liveConversionItem.title = "ライブ変換（設定を確認してください）"
            if target != nil { NSSound.beep() }
            return
        }
        liveConversionItem.title = "ライブ変換"
        liveConversionItem.state = enabled ? .on : .off
        liveConversionItem.isEnabled = true
    }

    @objc func openSettings(_ sender: Any?) {
        guard !Self.closed else { return }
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
        guard !Self.closed else { return }
        inputGeneration &+= 1
        cancelPoll()
        hideCandidates()
        KaeruBridge.shared.reload()
    }

    // MARK: - Apply Core `KaeruAction` to macOS Client

    private func applyAction(_ action: KaeruAction, client sender: Any!) {
        guard let session = inputSession, session == action.session,
              action.context_id == contextId, session == KaeruBridge.shared.currentSession,
              permitsInput(sender), let textInput = sender as? IMKTextInput else { return }
        inputDepth += 1
        defer { inputDepth -= 1 }
        var applied = false
        var replacementVerified = false
        defer {
            if let id = action.commit_id {
                _ = KaeruBridge.shared.sendSimple([
                    "type":"applied", "context_id":contextId, "commit_id":id, "applied":applied, "replacement_verified":replacementVerified,
                ], session: session)
            }
        }

        if (action.delete_surrounding_chars ?? 0) != 0 || action.delete_expected_text != nil {
            clearGhostAnchor(on: textInput)
            guard canReadHost(sender) else { return }
            let selection = textInput.selectedRange()
            if let range = action.replacementRange(at: selection),
               let expected = action.delete_expected_text,
               let replacement = action.commit_text,
               let existing = safeReadSubstring(from: textInput, range: range),
               existing.utf16.elementsEqual(expected.utf16),
               textInput.selectedRange() == selection, permitsInput(sender) {
                textInput.insertText(replacement, replacementRange: range)
                applied = true
                let written = NSRange(location: range.location, length: replacement.utf16.count)
                if canReadHost(sender), let observed = safeReadSubstring(from: textInput, range: written) {
                    replacementVerified = observed.utf16.elementsEqual(replacement.utf16)
                }
                hasMarkedText = false
                isGhostAnchor = false
            }
        } else if let commit = action.commit_text, !commit.isEmpty {
            textInput.insertText(commit, replacementRange: NSRange(location: NSNotFound, length: NSNotFound))
            applied = true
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
                    guard let self = self, !Self.closed, self.inputGeneration == gen, self.permitsInput(textInput) else { return }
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
            showCandidates(action: action, client: textInput)
        }

        schedulePoll(action, generation: inputGeneration)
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
                attrs[.underlineStyle] = 0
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
        guard permitsInput(textInput) else { return nil }
        if let attrStr = textInput.attributedSubstring(from: range)?.string {
            return attrStr
        }
        var actual = NSRange(location: NSNotFound, length: 0)
        return textInput.string(from: range, actualRange: &actual)
    }

    private func syncSurroundingText(client sender: Any!) {
        guard canReadHost(sender), let session = inputSession else { return }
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
        let cursorChars = leftStr.unicodeScalars.count
        _ = KaeruBridge.shared.sendSimple([
            "type": "set_surrounding_text",
            "context_id": contextId,
            "text": combined,
            "cursor_pos": cursorChars,
        ], session: session)
    }

    // MARK: - Off-Main-Thread Debounced Poll (Auto-Show Candidates When Typing Pauses!)

    private func cancelPoll() {
        pollWorkItem?.cancel()
        pollWorkItem = nil
    }

    private func schedulePoll(_ action: KaeruAction, generation: UInt64) {
        guard let afterMs = action.poll_after_ms, let session = action.session else { return }
        let pollId = action.poll_id
        cancelPoll()
        let item = DispatchWorkItem { [weak self] in
            guard let self = self,
                  self.acceptsEvent, self.inputGeneration == generation,
                  self.inputSession == session, self.permitsInput(self.lastClient),
                  let timer = self.pollWorkItem else { return }
            var request: [String: Any] = ["type": "poll", "context_id": self.contextId]
            request["poll_id"] = pollId
            KaeruBridge.shared.sendActionAsync(request, session: session, timer: timer) { [weak self] action in
                guard let self = self,
                      self.acceptsEvent, self.inputGeneration == generation, !timer.isCancelled,
                      let client = self.lastClient, self.permitsInput(client),
                      let action = action else {
                    return
                }
                self.pollWorkItem = nil
                // Update candidate popup/preedit when poll produced candidates, live conversion,
                // neural English/ZeroQuery predictions, or timeout dismissal.
                if action.lookup.visible || action.preedit.visible || action.dismiss_ui == true {
                    self.applyAction(action, client: client)
                } else {
                    self.schedulePoll(action, generation: generation)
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
