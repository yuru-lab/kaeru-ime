import Foundation

// Live end-to-end verification of Swift `KaeruBridge` <-> Rust `kaeru-ime ibus-stdio` on macOS.
// Usage:
//   swiftc -O platforms/macos/KaeruIME/KaeruBridge.swift platforms/macos/test_macos_bridge.swift -o /tmp/test_macos_bridge
//   KAERU_MODEL=models/kaeru-large-Q5_K_M.gguf /tmp/test_macos_bridge platforms/macos/kaeru-macos-engine.sh

@main
struct TestMacOSBridge {
    static func main() {
        let args = CommandLine.arguments
        guard args.count >= 2 else {
            fputs("Usage: test_macos_bridge <path-to-kaeru-macos-engine.sh>\n", stderr)
            exit(2)
        }

        let bridge = KaeruBridge(launcherPath: args[1])
        guard bridge.ensureStarted() else {
            fputs("FAIL: bridge failed to start\n", stderr)
            exit(1)
        }
        _ = bridge.sendSimple(["type": "history", "enabled": false])

        let defaultMods: [String: Any] = [
            "shift": false,
            "ctrl": false,
            "alt": false,
            "super_or_meta": false,
            "is_release": false,
        ]

        func runCase(id: String, before: String, after: String, romaji: String, expectedSub: String) -> String {
            _ = bridge.sendAction(["type": "focus_in", "context_id": id])
            _ = bridge.sendSimple([
                "type": "set_surrounding_text",
                "context_id": id,
                "text": before + after,
                "cursor_pos": before.count,
            ])
            for ch in romaji {
                _ = bridge.sendAction([
                    "type": "ime_key_event",
                    "context_id": id,
                    "key": ["kind": "char", "value": String(ch)],
                    "mods": defaultMods,
                ])
            }
            _ = bridge.sendAction([
                "type": "ime_key_event",
                "context_id": id,
                "key": ["kind": "space"],
                "mods": defaultMods,
            ])
            let commitAct = bridge.sendAction([
                "type": "ime_key_event",
                "context_id": id,
                "key": ["kind": "enter"],
                "mods": defaultMods,
            ])
            let committed = commitAct?.commit_text ?? ""
            if !committed.contains(expectedSub) {
                fputs("FAIL [\(id)]: expected *\(expectedSub)*, got \(committed)\n", stderr)
                bridge.shutdown()
                exit(1)
            }
            return committed
        }

        let results = [
            runCase(id: "m1", before: "", after: "を渡る", romaji: "hashi", expectedSub: "橋"),
            runCase(id: "m2", before: "ご飯を食べるときに", after: "", romaji: "ohashi", expectedSub: "箸"),
            runCase(id: "m3", before: "", after: "", romaji: "kazewohiku", expectedSub: "風邪"),
            runCase(id: "m4", before: "", after: "", romaji: "kyouhaiitenkidesune", expectedSub: "天気"),
            runCase(id: "m5", before: "", after: "", romaji: "kanjihennkannnoseidowoageru", expectedSub: "漢字変換"),
            runCase(id: "m6", before: "", after: "", romaji: "apiwoyobu", expectedSub: "API"),
        ]

        bridge.shutdown()
        print("[PASS] macOS Swift KaeruBridge E2E -> \(results)")
    }
}
