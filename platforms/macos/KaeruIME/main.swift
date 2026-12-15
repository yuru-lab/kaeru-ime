import Cocoa
import InputMethodKit

let kConnectionName = "KaeruIME_Connection"

let app = NSApplication.shared
let bundleId = Bundle.main.bundleIdentifier ?? "dev.kaeru.inputmethod.KaeruIME"
let server = IMKServer(name: kConnectionName, bundleIdentifier: bundleId)

if server == nil {
    NSLog("[KaeruIME] FATAL: failed to initialize IMKServer (%@)", bundleId)
    exit(1)
}

// Use macOS's native InputMethodKit candidate window (identical look & feel to Apple Japanese IM,
// including Light/Dark Mode, Liquid Glass, fonts, shadows, and automatic caret placement).
let kaeruCandidates = IMKCandidates(
    server: server,
    panelType: kIMKSingleColumnScrollingCandidatePanel
)
kaeruCandidates?.setDismissesAutomatically(false)
kaeruCandidates?.setAttributes([IMKCandidatesSendServerKeyEventFirst: true])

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

app.run()
