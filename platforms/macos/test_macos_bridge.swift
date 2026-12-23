import Foundation

// Live end-to-end verification of Swift `KaeruBridge` <-> Rust `kaeru-ime ibus-stdio` on macOS.
// Usage:
//   swiftc -O platforms/macos/KaeruIME/KaeruBridge.swift platforms/macos/test_macos_bridge.swift -o /tmp/test_macos_bridge
//   KAERU_MODEL=models/kaeru-large-Q5_K_M.gguf /tmp/test_macos_bridge platforms/macos/kaeru-macos-engine.sh

@main
struct TestMacOSBridge {
    static func main() {
        let args = CommandLine.arguments
        // Stand in for Settings without touching a real user vault.
        if args.count > 1, args[1].hasPrefix("--") {
            guard args.count == 2 else { exit(1) }
            switch args[1] {
            case "--live-conversion-read", "--live-conversion-off": exit(10)
            case "--live-conversion-on": exit(11)
            default: exit(1)
            }
        }
        guard let stub = Bundle.main.executableURL,
              LiveConversionSetting.request(executable: stub.appendingPathComponent("missing")) == nil,
              LiveConversionSetting.request(executable: stub) == false,
              LiveConversionSetting.request(true, executable: stub) == true,
              LiveConversionSetting.request(false, executable: stub) == false,
              LiveConversionSetting.request(executable: URL(fileURLWithPath: "/usr/bin/true")) == nil else {
            fputs("FAIL: expected Settings read/off=10, on=11 and unknown status rejected. Check the menu helper.\n", stderr)
            exit(1)
        }
        guard args.count >= 2 else {
            fputs("Usage: test_macos_bridge <path-to-kaeru-macos-engine.sh>\n", stderr)
            exit(2)
        }

        let bridge = KaeruBridge(launcherPath: args[1])
        guard bridge.ensureStarted() else {
            fputs("FAIL: bridge failed to start\n", stderr)
            exit(1)
        }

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
            if let commit = commitAct?.commit_id {
                _ = bridge.sendSimple(["type":"applied", "context_id":id, "commit_id":commit, "applied":false])
            }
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

        let probe = #"{"handled":false,"poll_id":18446744073709551615,"poll_after_ms":10,"preedit":{"visible":false,"text":"","cursor_chars":0,"spans":[]},"lookup":{"visible":false,"candidate_id":4294967297,"page_size":8,"cursor_pos":0,"candidates":[],"phase":"","detail":""}}"#
        guard let decoded = try? JSONDecoder().decode(KaeruAction.self, from: Data(probe.utf8)),
              decoded.poll_id == UInt64.max, decoded.lookup.candidate_id == 4_294_967_297 else {
            fputs("FAIL: missing or truncated 64-bit IDs, check KaeruAction and KaeruLookupView decoding\n", stderr)
            exit(1)
        }
        let replacement = probe.replacingOccurrences(
            of: #""handled":false"#,
            with: #""handled":true,"delete_surrounding_chars":2,"delete_expected_text":"𠮷野","commit_text":"吉野""#
        )
        guard let guarded = try? JSONDecoder().decode(KaeruAction.self, from: Data(replacement.utf8)),
              guarded.replacementRange(at: NSRange(location: 5, length: 0)) == NSRange(location: 2, length: 3),
              guarded.replacementRange(at: NSRange(location: 5, length: 1)) == nil,
              guarded.replacementRange(at: NSRange(location: 2, length: 0)) == nil,
              decoded.replacementRange(at: NSRange(location: 5, length: 0)) == nil else {
            fputs("FAIL: expected a 3-unit UTF-16 replacement only at an empty selection after 𠮷野. Check KaeruAction.replacementRange.\n", stderr)
            exit(1)
        }
        guard let session = bridge.sendAction(["type": "reset", "context_id": "m6"])?.session else {
            fputs("FAIL: reset reply lacks local session, check KaeruBridge.sendAction\n", stderr)
            exit(1)
        }
        bridge.shutdown()
        let stale = bridge.sendAction(["type": "poll", "context_id": "m6", "poll_id": 1], session: session)
        guard stale == nil, !bridge.isReady else {
            fputs("FAIL: stale poll restarted the engine, check the session guard before reconnect\n", stderr)
            exit(1)
        }
        print("[PASS] macOS Swift KaeruBridge E2E -> \(results)")
    }
}
