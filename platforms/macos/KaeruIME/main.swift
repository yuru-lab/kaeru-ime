import Cocoa
import InputMethodKit

// A running host retains its shared lease through exit, including active composition.
let methods = NSHomeDirectory() + "/Library/Input Methods/"
let clients = methods + ".kaeru-clients"
if FileManager.default.fileExists(atPath: clients) || FileManager.default.fileExists(atPath: clients + ".id") {
    let fd = open(clients, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
    var info = stat()
    guard fd >= 0, flock(fd, LOCK_SH | LOCK_NB) == 0, fstat(fd, &info) == 0,
          let pinned = try? String(contentsOfFile: clients + ".id", encoding: .utf8),
          pinned == "\(info.st_dev):\(info.st_ino)\n" else { exit(1) }
}
if FileManager.default.fileExists(atPath: KaeruInputController.pending) {
    exit(1)
}

let app = NSApplication.shared
let bundleId = Bundle.main.bundleIdentifier ?? "dev.kaeru.inputmethod.KaeruIME"
let kConnectionName =
    (Bundle.main.object(forInfoDictionaryKey: "InputMethodConnectionName") as? String)
    ?? "\(bundleId)_Connection"

// Keep the InputMethodKit server permanently resident in the background so macOS
// Automatic/Sudden Termination never evicts KaeruIME when no windows are open.
ProcessInfo.processInfo.disableAutomaticTermination("KaeruIME input method server")
ProcessInfo.processInfo.disableSuddenTermination()

let server = IMKServer(name: kConnectionName, bundleIdentifier: bundleId)

if server == nil {
    NSLog("[KaeruIME] FATAL: failed to initialize IMKServer (%@)", bundleId)
    exit(1)
}

// Pre-warm the local Rust conversion engine asynchronously so input-source switching never stalls.
KaeruBridge.shared.warmUpAsync()

// Async-signal-safe termination via GCD signal sources (NEVER acquire NSLock inside a POSIX signal handler!).
// Exiting closes the engine stdin pipe, causing `kaeru-ime ibus-stdio` to exit cleanly on EOF.
signal(SIGTERM, SIG_IGN)
signal(SIGINT, SIG_IGN)
let sigTermSource = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .global(qos: .utility))
sigTermSource.setEventHandler { _exit(0) }
sigTermSource.resume()
let sigIntSource = DispatchSource.makeSignalSource(signal: SIGINT, queue: .global(qos: .utility))
sigIntSource.setEventHandler { _exit(0) }
sigIntSource.resume()

let retirementTimer = DispatchSource.makeTimerSource(queue: .main)
retirementTimer.schedule(deadline: .now(), repeating: .milliseconds(250), leeway: .milliseconds(50))
retirementTimer.setEventHandler {
    KaeruInputController.retireIfIdle()
    let request = methods + ".kaeru-recovery/start"
    guard KaeruBridge.shared.isReady, FileManager.default.fileExists(atPath: request),
          let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
          let challenge = try? String(contentsOfFile: request, encoding: .utf8),
          UUID(uuidString: challenge) != nil else { return }
    try? "\(challenge) \(version)".write(toFile: request + ".reply", atomically: true, encoding: .utf8)
}
retirementTimer.resume()

app.run()
