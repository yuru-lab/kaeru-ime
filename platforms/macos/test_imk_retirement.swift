import Foundation

// macOS: swiftc platforms/macos/KaeruIME/KaeruBridge.swift platforms/macos/test_imk_retirement.swift -o /tmp/imk-retirement && /tmp/imk-retirement
@main
struct TestIMKRetirement {
    static func main() {
        if CommandLine.arguments.count == 2 {
            // Simulate an engine that has to finish writing after EOF.
            print(#"{"protocol":"kaeru-ibus-stdio-v1"}"#)
            fflush(stdout)
            while readLine() != nil {
                print(#"{"handled":true,"preedit":{"visible":false,"text":"","cursor_chars":0,"spans":[]},"lookup":{"visible":false,"page_size":8,"cursor_pos":0,"candidates":[],"phase":"","detail":""}}"#)
                fflush(stdout)
            }
            Thread.sleep(forTimeInterval: 0.1)
            exit(CommandLine.arguments[1] == "clean" ? 0 : 1)
        }

        checkExit(clean: true)
        DispatchQueue.main.asyncAfter(deadline: .now() + 5) {
            fatalError("Engine still waiting after 5 seconds. Check stdin closure and retirement callbacks.")
        }
        dispatchMain()
    }

    static func checkExit(clean expected: Bool) {
        let bridge = KaeruBridge(launcherPath: Bundle.main.executableURL!.path, launcherArgs: [expected ? "clean" : "fail"])
        guard bridge.ensureStarted(), let session = bridge.currentSession else {
            fatalError("Expected a ready test engine. Check the fake child's protocol handshake.")
        }
        var replied = false
        bridge.sendActionAsync(["type": "poll"], session: session, timer: DispatchWorkItem {}) { action in
            replied = action?.handled == true
        }
        bridge.retire { clean in
            guard replied, clean == expected, !bridge.isReady else {
                fatalError("Expected poll reply, clean exit=\(expected) and stopped engine, got \(replied), \(clean), \(!bridge.isReady). Check retirement ordering.")
            }
            if expected { checkExit(clean: false) } else { exit(0) }
        }
    }
}
