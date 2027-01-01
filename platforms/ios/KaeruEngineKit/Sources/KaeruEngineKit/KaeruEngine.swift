import CKaeruEngine
import Foundation

/// Resident engine lifecycle state matching `KaeruEngineState` in `kaeru_engine_ffi.h`.
public enum KaeruEngineLifecycleState: UInt8, Sendable, Equatable {
    case disabled = 0
    case dormant = 1
    case loaded = 2
    case failed = 3
}

public struct KaeruCandidate: Codable, Equatable, Sendable {
    public let text: String
    public let source: String
    public let score: Float
    public let readingVerified: Bool

    enum CodingKeys: String, CodingKey {
        case text
        case source
        case score
        case readingVerified = "reading_verified"
    }
}

public struct KaeruEngineResponse: Codable, Equatable, Sendable {
    public let ok: Bool
    public let candidates: [KaeruCandidate]
    public let elapsedUs: UInt64
    public let cancelled: Bool
    public let error: String?

    enum CodingKeys: String, CodingKey {
        case ok
        case candidates
        case elapsedUs = "elapsed_us"
        case cancelled
        case error
    }
}

public struct KaeruConvertRequest: Encodable, Sendable {
    public var reading: String
    public var leftContext: String
    public var rawAscii: String
    public var isPrivate: Bool
    public var maxCandidates: Int
    public var budgetMs: UInt32
    public var allowTypos: Bool

    public init(
        reading: String,
        leftContext: String = "",
        rawAscii: String = "",
        isPrivate: Bool = false,
        maxCandidates: Int = 8,
        budgetMs: UInt32 = 250,
        allowTypos: Bool = true
    ) {
        self.reading = reading
        self.leftContext = leftContext
        self.rawAscii = rawAscii
        self.isPrivate = isPrivate
        self.maxCandidates = maxCandidates
        self.budgetMs = budgetMs
        self.allowTypos = allowTypos
    }

    enum CodingKeys: String, CodingKey {
        case reading
        case leftContext = "left_context"
        case rawAscii = "raw_ascii"
        case isPrivate = "private"
        case maxCandidates = "max_candidates"
        case budgetMs = "budget_ms"
        case allowTypos = "allow_typos"
    }
}

public struct KaeruPredictRequest: Encodable, Sendable {
    public var prefixReading: String
    public var leftContext: String
    public var isPrivate: Bool
    public var limit: Int
    public var budgetMs: UInt32

    public init(
        prefixReading: String,
        leftContext: String = "",
        isPrivate: Bool = false,
        limit: Int = 6,
        budgetMs: UInt32 = 120
    ) {
        self.prefixReading = prefixReading
        self.leftContext = leftContext
        self.isPrivate = isPrivate
        self.limit = limit
        self.budgetMs = budgetMs
    }

    enum CodingKeys: String, CodingKey {
        case prefixReading = "prefix_reading"
        case leftContext = "left_context"
        case isPrivate = "private"
        case limit
        case budgetMs = "budget_ms"
    }
}

public enum KaeruEngineError: Error, LocalizedError, Equatable {
    case openFailed(String)
    case encodingFailed(String)
    case decodingFailed(String)
    case nullResponse

    public var errorDescription: String? {
        switch self {
        case .openFailed(let msg): return "KaeruEngine open failed: \(msg)"
        case .encodingFailed(let msg): return "KaeruEngine request encoding failed: \(msg)"
        case .decodingFailed(let msg): return "KaeruEngine response decoding failed: \(msg)"
        case .nullResponse: return "KaeruEngine returned NULL response"
        }
    }
}

/// Thread-safe Swift wrapper around the Pure Rust v2 `kaeru-engine-ffi` C ABI.
///
/// Safe to hold across `@MainActor` UI callbacks (`cancel()`, `state`, `handleMemoryWarning()`)
/// and a serial background inference queue (`convert(_:)`, `predict(_:)`).
public final class KaeruEngine: @unchecked Sendable {
    private let handle: OpaquePointer
    private let encoder = JSONEncoder()
    private let decoder = JSONDecoder()

    public init(
        lexiconDir: URL,
        modelDir: URL? = nil,
        cpuThreads: UInt32 = 0,
        lowMemory: Bool = true
    ) throws {
        var errPtr: UnsafeMutablePointer<CChar>? = nil
        let rawHandle: OpaquePointer? = lexiconDir.path.withCString { lexCStr in
            if let modelPath = modelDir?.path {
                return modelPath.withCString { modCStr in
                    kaeru_engine_open(lexCStr, modCStr, cpuThreads, lowMemory, &errPtr)
                }
            } else {
                return kaeru_engine_open(lexCStr, nil, cpuThreads, lowMemory, &errPtr)
            }
        }
        guard let validHandle = rawHandle else {
            let message: String
            if let ptr = errPtr {
                message = String(cString: ptr)
                kaeru_string_free(ptr)
            } else {
                message = "unknown error"
            }
            throw KaeruEngineError.openFailed(message)
        }
        self.handle = validHandle
    }

    deinit {
        kaeru_engine_destroy(handle)
    }

    public var state: KaeruEngineLifecycleState {
        KaeruEngineLifecycleState(rawValue: kaeru_engine_state(handle)) ?? .failed
    }

    public func convert(_ request: KaeruConvertRequest) throws -> KaeruEngineResponse {
        try invokeJSON(request) { reqCStr in
            kaeru_engine_convert_json(handle, reqCStr)
        }
    }

    public func predict(_ request: KaeruPredictRequest) throws -> KaeruEngineResponse {
        try invokeJSON(request) { reqCStr in
            kaeru_engine_predict_json(handle, reqCStr)
        }
    }

    public static func romajiToKana(_ ascii: String, flushTrailingN: Bool = false) -> String {
        ascii.withCString { cStr in
            guard let outPtr = kaeru_romaji_to_kana(cStr, flushTrailingN) else {
                return ""
            }
            defer { kaeru_string_free(outPtr) }
            return String(cString: outPtr)
        }
    }

    @discardableResult
    public func commit(reading: String, surface: String, isPrivate: Bool = false) -> Bool {
        reading.withCString { rCStr in
            surface.withCString { sCStr in
                kaeru_engine_commit(handle, rCStr, sCStr, isPrivate)
            }
        }
    }

    /// Non-blocking cooperative cancellation (< 1 ms abort; safe from UI thread).
    public func cancel() {
        kaeru_engine_cancel(handle)
    }

    /// Immediately unload neural weights (`LOADED -> DORMANT`) while keeping mmap lexicons mapped.
    public func unload() {
        kaeru_engine_unload(handle)
    }

    /// Alias for iOS `UIInputViewController.didReceiveMemoryWarning()` and 60s idle cleanup.
    public func handleMemoryWarning() {
        kaeru_engine_unload(handle)
    }

    public func setDisabled(_ disabled: Bool) {
        kaeru_engine_set_disabled(handle, disabled)
    }

    public func setCpuThreads(_ threads: UInt32) {
        kaeru_engine_set_cpu_threads(handle, threads)
    }

    private func invokeJSON<T: Encodable>(
        _ request: T,
        call: (UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?
    ) throws -> KaeruEngineResponse {
        let reqData: Data
        do {
            reqData = try encoder.encode(request)
        } catch {
            throw KaeruEngineError.encodingFailed(error.localizedDescription)
        }
        guard let reqString = String(data: reqData, encoding: .utf8) else {
            throw KaeruEngineError.encodingFailed("non-UTF8 JSON output")
        }
        let rawResp: UnsafeMutablePointer<CChar>? = reqString.withCString { cStr in
            call(cStr)
        }
        guard let ptr = rawResp else {
            throw KaeruEngineError.nullResponse
        }
        defer { kaeru_string_free(ptr) }
        let respString = String(cString: ptr)
        guard let respData = respString.data(using: .utf8) else {
            throw KaeruEngineError.decodingFailed("non-UTF8 response string")
        }
        do {
            return try decoder.decode(KaeruEngineResponse.self, from: respData)
        } catch {
            throw KaeruEngineError.decodingFailed(error.localizedDescription)
        }
    }
}
