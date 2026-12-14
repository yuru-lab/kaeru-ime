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

// Pre-warm the local Rust conversion engine in the background so the first keystroke is instant.
DispatchQueue.global(qos: .userInitiated).async {
    _ = KaeruBridge.shared.ensureStarted()
}

signal(SIGTERM) { _ in
    KaeruBridge.shared.shutdown()
    exit(0)
}
signal(SIGINT) { _ in
    KaeruBridge.shared.shutdown()
    exit(0)
}

app.run()
