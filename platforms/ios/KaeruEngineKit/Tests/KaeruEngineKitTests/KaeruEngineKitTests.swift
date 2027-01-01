import Foundation
import XCTest
@testable import KaeruEngineKit

final class KaeruEngineKitTests: XCTestCase {
    func testRomajiToKana() {
        XCTAssertEqual(KaeruEngine.romajiToKana("nihon", flushTrailingN: false), "にほn")
        XCTAssertEqual(KaeruEngine.romajiToKana("nihon", flushTrailingN: true), "にほん")
        XCTAssertEqual(KaeruEngine.romajiToKana("kyouhaiitenki", flushTrailingN: true), "きょうはいいてんき")
    }

    func testInvalidDirectoryThrowsCleanError() {
        let bogus = URL(fileURLWithPath: "/nonexistent/kaeru-mobile-pack")
        XCTAssertThrowsError(try KaeruEngine(lexiconDir: bogus, modelDir: nil, lowMemory: true)) { error in
            XCTAssertTrue(error.localizedDescription.contains("kanji_readings.klex"))
        }
    }

    func testLiveMobilePackConversionAndUnloadIfConfigured() throws {
        guard let packPath = ProcessInfo.processInfo.environment["KAERU_MOBILE_PACK_DIR"],
              !packPath.isEmpty
        else {
            throw XCTSkip("Set KAERU_MOBILE_PACK_DIR to run live mobile pack FFI verification")
        }
        let packURL = URL(fileURLWithPath: packPath)
        let engine = try KaeruEngine(
            lexiconDir: packURL,
            modelDir: packURL,
            cpuThreads: 1,
            lowMemory: true
        )
        XCTAssertEqual(engine.state, .dormant)

        let resp = try engine.convert(
            KaeruConvertRequest(reading: "きょうはいいてんき", maxCandidates: 6, budgetMs: 1000)
        )
        XCTAssertTrue(resp.ok)
        XCTAssertFalse(resp.cancelled)
        XCTAssertEqual(engine.state, .loaded)
        XCTAssertEqual(resp.candidates.first?.text, "今日はいい天気")

        // Verify memory warning / idle unload drops back to dormant and reloads cleanly
        engine.handleMemoryWarning()
        XCTAssertEqual(engine.state, .dormant)

        let reloadResp = try engine.convert(
            KaeruConvertRequest(reading: "あしたのかいぎ", maxCandidates: 6, budgetMs: 1000)
        )
        XCTAssertTrue(reloadResp.ok)
        XCTAssertEqual(engine.state, .loaded)
        XCTAssertEqual(reloadResp.candidates.first?.text, "明日の会議")
    }
}
