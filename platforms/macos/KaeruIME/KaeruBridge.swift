import Foundation
import Carbon

enum LiveConversionSetting {
    // A timed-out write can still finish. Keep its slot until Settings exits.
    private static let slot = DispatchSemaphore(value: 1)

    static var isIdle: Bool {
        guard slot.wait(timeout: .now()) == .success else { return false }
        slot.signal()
        return true
    }

    static func request(_ target: Bool? = nil, executable: URL) -> Bool? {
        guard slot.wait(timeout: .now()) == .success else { return nil }
        let deadline = DispatchTime.now() + .milliseconds(500)
        var result: Bool?
        let work = DispatchWorkItem {
            defer { LiveConversionSetting.slot.signal() }
            guard DispatchTime.now() < deadline else { return }
            let process = Process()
            process.executableURL = executable
            let operation = target.map { $0 ? "on" : "off" } ?? "read"
            process.arguments = ["--live-conversion-\(operation)"]
            process.standardInput = FileHandle.nullDevice
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
            do {
                try process.run()
            } catch {
                return
            }
            process.waitUntilExit()
            guard process.terminationReason == .exit,
                  [10, 11].contains(process.terminationStatus) else { return }
            let enabled = process.terminationStatus == 11
            if target == nil || target == enabled { result = enabled }
        }
        DispatchQueue.global(qos: .userInitiated).async(execute: work)
        guard work.wait(timeout: deadline) == .success else { return nil }
        return result
    }
}

// MARK: - Rust `ibus-stdio` Wire Types (100% parity with `src/ibus/protocol.rs` & `kaeru_engine::input_fsm`)

struct KaeruPreeditSpan: Decodable {
    let text: String
    let focused: Bool
    let ghost: Bool?
    let no_underline: Bool?
}

struct KaeruPreeditView: Decodable {
    let visible: Bool
    let text: String
    let cursor_chars: UInt32
    let spans: [KaeruPreeditSpan]
    let ghost_display: String?
}

struct KaeruLookupView: Decodable {
    let candidate_id: UInt64?
    let visible: Bool
    let page_size: UInt32
    let cursor_pos: UInt32
    let cursor_visible: Bool?
    let compact_chip: Bool?
    let candidates: [String]
    let annotations: [String]?
    let tabs: [String]?
    let active_tab: Int?
    let phase: String
    let detail: String
}

struct KaeruModeKind: Decodable {
    let kind: String
    let has_predictions: Bool?
    let temp_ascii: Bool?
    let expanded: Bool?
}

struct KaeruStateSync: Decodable {
    let mode: KaeruModeKind?
    let direct_mode: Bool?
}

struct KaeruAction: Decodable {
    let context_id: String?
    let composition_id: UInt64?
    let handled: Bool
    let dismiss_ui: Bool?
    let delete_surrounding_chars: Int?
    let delete_expected_text: String?
    let commit_id: UInt64?
    let allow_host_text: Bool?
    let commit_text: String?
    let preedit: KaeruPreeditView
    let lookup: KaeruLookupView
    let poll_after_ms: UInt32?
    let poll_id: UInt64?
    var session: UUID? // Local process identity, assigned under the bridge lock.
    let state: KaeruStateSync?

    // The daemon counts Unicode scalars. IMK ranges count UTF-16 code units.
    func replacementRange(at selection: NSRange) -> NSRange? {
        guard let count = delete_surrounding_chars, (1...256).contains(count),
              let expected = delete_expected_text, expected.unicodeScalars.count == count,
              let text = commit_text, !text.isEmpty,
              selection.location != NSNotFound, selection.length == 0 else { return nil }
        let length = expected.utf16.count
        guard selection.location >= length else { return nil }
        return NSRange(location: selection.location - length, length: length)
    }
}

// MARK: - Persistent Child-Process Bridge to `kaeru-ime ibus-stdio --user-config`

final class KaeruBridge {
    static let shared = KaeruBridge()

    private let lock = NSLock()
    private let bgQueue = DispatchQueue(label: "dev.kaeru.ime.bridge.bg", qos: .userInteractive)
    private let replies = DispatchGroup()
    private var process: Process?
    private var stdinHandle: FileHandle?
    private var stdoutHandle: FileHandle?
    private var readBuffer = Data()
    private var session: UUID?
    private let readyLock = NSLock()
    private let launcherPathOverride: String?
    private let launcherArgsOverride: [String]?

    var isReady: Bool { currentSession != nil }

    var currentSession: UUID? {
        readyLock.lock()
        defer { readyLock.unlock() }
        return session
    }

    private func setReady(_ val: Bool) {
        readyLock.lock()
        session = val ? UUID() : nil
        readyLock.unlock()
    }

    init(launcherPath: String? = nil, launcherArgs: [String]? = nil) {
        self.launcherPathOverride = launcherPath
        self.launcherArgsOverride = launcherArgs
    }

    deinit {
        shutdown()
    }

    func warmUpAsync() {
        bgQueue.async { [weak self] in
            _ = self?.ensureStarted()
        }
    }

    func ensureStarted() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return ensureStartedLocked()
    }

    func reload() {
        bgQueue.async { [weak self] in
            guard let self = self else { return }
            self.lock.lock()
            self.stopLocked()
            _ = self.ensureStartedLocked()
            self.lock.unlock()
        }
    }

    // Admission is already closed. Wait for polls to reach the client before retiring their session.
    func retire(completion: @escaping (Bool) -> Void) {
        replies.notify(queue: bgQueue) {
            let clean = self.shutdown()
            DispatchQueue.main.async { completion(clean) }
        }
    }

    @discardableResult
    func shutdown() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard let child = process else { return true }
        // ibus-stdio exits on EOF. Keep stdout open until the engine finishes its writes.
        do {
            try stdinHandle?.close()
        } catch {
            return false
        }
        stdinHandle = nil
        child.waitUntilExit()
        stopLocked()
        return child.terminationReason == .exit && child.terminationStatus == 0
    }

    /// Off-main-thread async action (used for debounced typing-pause AI candidate lookup).
    func sendActionAsync(_ payload: [String: Any], session: UUID, timer: DispatchWorkItem,
                         completion: @escaping (KaeruAction?) -> Void) {
        replies.enter()
        bgQueue.async { [self] in
            let act = self.sendAction(payload, session: session, timer: timer)
            DispatchQueue.main.async {
                completion(self.currentSession == session ? act : nil)
                self.replies.leave()
            }
        }
    }

    /// Sends a JSON command dictionary synchronously and returns the decoded `KaeruAction`.
    func sendAction(_ payload: [String: Any], session expected: UUID? = nil,
                    timer: DispatchWorkItem? = nil) -> KaeruAction? {
        lock.lock()
        defer { lock.unlock() }
        // A key can cancel an already queued poll before the poll acquires the lock.
        if timer?.isCancelled == true { return nil }
        if let expected = expected, expected != session { return nil }
        guard let line = sendRawLocked(payload, reconnect: expected == nil),
              var action = try? JSONDecoder().decode(KaeruAction.self, from: line) else { return nil }
        action.session = session
        return action
    }

    /// Sends a JSON command whose response is a simple ack (e.g. `set_surrounding_text`).
    func sendSimple(_ payload: [String: Any], session expected: UUID? = nil) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if let expected = expected, expected != session { return false }
        return sendRawLocked(payload, reconnect: expected == nil) != nil
    }

    private func resolveLauncher() -> (String, [String])? {
        if let p = launcherPathOverride {
            return (p, launcherArgsOverride ?? [])
        }
        let fm = FileManager.default
        if let bundleExec = Bundle.main.executableURL?.deletingLastPathComponent() {
            let bundledScript = bundleExec.appendingPathComponent("kaeru-macos-engine.sh").path
            if fm.isExecutableFile(atPath: bundledScript) {
                return (bundledScript, [])
            }
        }
        let appSupport = NSHomeDirectory() + "/Library/Application Support/kaeru-ime/kaeru-macos-engine.sh"
        if fm.isExecutableFile(atPath: appSupport) {
            return (appSupport, [])
        }
        let localShare = NSHomeDirectory() + "/.local/share/kaeru-ime/kaeru-macos-engine.sh"
        if fm.isExecutableFile(atPath: localShare) {
            return (localShare, [])
        }
        return nil
    }

    private func ensureStartedLocked() -> Bool {
        if let proc = process, proc.isRunning {
            return true
        }
        stopLocked()

        guard let (execPath, args) = resolveLauncher() else {
            NSLog("[KaeruIME] kaeru-macos-engine.sh launcher not found")
            return false
        }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: execPath)
        proc.arguments = args

        let inPipe = Pipe()
        let outPipe = Pipe()
        proc.standardInput = inPipe
        proc.standardOutput = outPipe
        proc.standardError = FileHandle.nullDevice

        do {
            try proc.run()
        } catch {
            NSLog("[KaeruIME] Failed to start engine %@: %@", execPath, error.localizedDescription)
            return false
        }

        self.process = proc
        self.stdinHandle = inPipe.fileHandleForWriting
        self.stdoutHandle = outPipe.fileHandleForReading
        self.readBuffer.removeAll(keepingCapacity: true)

        guard let readyLine = readLineLocked(),
              let ready = try? JSONSerialization.jsonObject(with: readyLine) as? [String: Any],
              ready["protocol"] as? String == "kaeru-ibus-stdio-v1" else {
            NSLog("[KaeruIME] Engine exited before ready handshake")
            stopLocked()
            return false
        }
        setReady(true)
        return true
    }

    private func stopLocked() {
        setReady(false)
        if let stdin = stdinHandle {
            try? stdin.close()
        }
        if let stdout = stdoutHandle {
            try? stdout.close()
        }
        if let proc = process, proc.isRunning {
            proc.terminate()
            proc.waitUntilExit()
        }
        process = nil
        stdinHandle = nil
        stdoutHandle = nil
        readBuffer.removeAll(keepingCapacity: true)
    }

    private func sendRawLocked(_ payload: [String: Any], reconnect: Bool = true) -> Data? {
        if reconnect {
            guard ensureStartedLocked() else { return nil }
        } else if process?.isRunning != true {
            stopLocked()
            return nil
        }
        guard let stdin = stdinHandle,
              var data = try? JSONSerialization.data(withJSONObject: payload) else { return nil }
        if IsSecureEventInputEnabled(), payload["type"] as? String != "focus_out" {
            return nil
        }
        data.append(0x0A)
        do {
            try stdin.write(contentsOf: data)
            if let line = readLineLocked() { return line }
        } catch {
            NSLog("[KaeruIME] Engine write failed. Reconnect on the next input.")
        }
        // The child may already have accepted this event.
        stopLocked()
        return nil
    }

    private func readLineLocked() -> Data? {
        guard let stdout = stdoutHandle else { return nil }
        while true {
            if let nlIndex = readBuffer.firstIndex(of: 0x0A) {
                let line = readBuffer.subdata(in: 0..<nlIndex)
                readBuffer.removeSubrange(0...nlIndex)
                if !line.isEmpty {
                    return line
                }
                continue
            }
            let chunk = stdout.availableData
            if chunk.isEmpty {
                return nil
            }
            readBuffer.append(chunk)
        }
    }
}
