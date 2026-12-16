import Foundation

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
    let visible: Bool
    let page_size: UInt32
    let cursor_pos: UInt32
    let cursor_visible: Bool?
    let compact_chip: Bool?
    let candidates: [String]
    let annotations: [String]?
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
    let commit_text: String?
    let preedit: KaeruPreeditView
    let lookup: KaeruLookupView
    let poll_after_ms: UInt32?
    let state: KaeruStateSync?
}

// MARK: - Persistent Child-Process Bridge to `kaeru-ime ibus-stdio --user-config`

final class KaeruBridge {
    static let shared = KaeruBridge()

    private let lock = NSLock()
    private let bgQueue = DispatchQueue(label: "dev.kaeru.ime.bridge.bg", qos: .userInteractive)
    private var process: Process?
    private var stdinHandle: FileHandle?
    private var stdoutHandle: FileHandle?
    private var readBuffer = Data()
    private var _ready = false
    /// Counts engine starts (guarded by `readyLock`), so a late exit of an old engine does not
    /// mark a newer one as not ready.
    private var startGeneration = 0
    private let readyLock = NSLock()
    private let launcherPathOverride: String?
    private let launcherArgsOverride: [String]?

    var isReady: Bool {
        readyLock.lock()
        defer { readyLock.unlock() }
        return _ready
    }

    private func setReady(_ val: Bool) {
        readyLock.lock()
        _ready = val
        readyLock.unlock()
    }

    private func nextStartGeneration() -> Int {
        readyLock.lock()
        defer { readyLock.unlock() }
        startGeneration += 1
        return startGeneration
    }

    /// The engine of start `generation` exited (crash or stop): `isReady` turns false only if no
    /// newer engine has started since.
    private func engineExited(generation: Int) {
        readyLock.lock()
        if generation == startGeneration {
            _ready = false
        }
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

    func shutdown() {
        lock.lock()
        defer { lock.unlock() }
        if let stdin = stdinHandle {
            if let data = "{\"type\":\"shutdown\"}\n".data(using: .utf8) {
                try? stdin.write(contentsOf: data)
            }
        }
        stopLocked()
    }

    /// Non-blocking fire-and-forget command (never stalls macOS main thread on focus/switch).
    func sendFireAndForget(_ payload: [String: Any]) {
        bgQueue.async { [weak self] in
            guard let self = self else { return }
            self.lock.lock()
            _ = self.sendRawLocked(payload)
            self.lock.unlock()
        }
    }

    /// Off-main-thread async action (used for debounced typing-pause AI candidate lookup).
    func sendActionAsync(_ payload: [String: Any], completion: @escaping (KaeruAction?) -> Void) {
        bgQueue.async { [weak self] in
            guard let self = self else {
                completion(nil)
                return
            }
            let act = self.sendAction(payload)
            DispatchQueue.main.async {
                completion(act)
            }
        }
    }

    /// Sends a JSON command dictionary synchronously and returns the decoded `KaeruAction`.
    func sendAction(_ payload: [String: Any]) -> KaeruAction? {
        lock.lock()
        defer { lock.unlock() }
        guard let line = sendRawLocked(payload) else { return nil }
        return try? JSONDecoder().decode(KaeruAction.self, from: line)
    }

    /// Sends a JSON command whose reply is not a `KaeruAction` (e.g. `get_live_conversion`) and returns the
    /// reply line as a JSON object, or nil when the engine gave no reply or not a JSON object.
    func sendRequest(_ payload: [String: Any]) -> [String: Any]? {
        lock.lock()
        defer { lock.unlock() }
        guard let line = sendRawLocked(payload) else { return nil }
        return (try? JSONSerialization.jsonObject(with: line, options: [])) as? [String: Any]
    }

    /// Sends a JSON command whose response is a simple ack (e.g. `set_surrounding_text`).
    func sendSimple(_ payload: [String: Any]) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return sendRawLocked(payload) != nil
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
        let errPipe = Pipe()
        proc.standardInput = inPipe
        proc.standardOutput = outPipe
        proc.standardError = errPipe
        let generation = nextStartGeneration()
        proc.terminationHandler = { [weak self] _ in
            self?.engineExited(generation: generation)
        }

        errPipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
                return
            }
            if let text = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
               !text.isEmpty {
                NSLog("[kaeru-engine] %@", text)
            }
        }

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

        guard let readyLine = readLineLocked() else {
            NSLog("[KaeruIME] Engine exited before ready handshake")
            stopLocked()
            return false
        }
        setReady(true)
        if let readyStr = String(data: readyLine, encoding: .utf8) {
            NSLog("[KaeruIME] Engine ready: %@", readyStr)
        }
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

    private func sendRawLocked(_ payload: [String: Any]) -> Data? {
        for attempt in 0..<2 {
            if !ensureStartedLocked() {
                return nil
            }
            guard let stdin = stdinHandle,
                  var jsonData = try? JSONSerialization.data(withJSONObject: payload, options: []) else {
                return nil
            }
            jsonData.append(0x0A)
            do {
                try stdin.write(contentsOf: jsonData)
            } catch {
                NSLog("[KaeruIME] Write error (attempt %d): %@", attempt, error.localizedDescription)
                stopLocked()
                continue
            }
            if let line = readLineLocked() {
                return line
            }
            NSLog("[KaeruIME] EOF reading engine response (attempt %d); restarting", attempt)
            stopLocked()
        }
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
