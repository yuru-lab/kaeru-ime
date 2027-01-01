#ifndef KAERU_ENGINE_FFI_H
#define KAERU_ENGINE_FFI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/** Opaque thread-safe handle to a resident Kaeru IME Pure Rust v2 engine. */
typedef struct KaeruEngineHandle KaeruEngineHandle;

/** Resident engine lifecycle state matching `kaeru_engine::ResidentState`. */
typedef enum KaeruEngineState {
    KAERU_STATE_DISABLED = 0,
    KAERU_STATE_DORMANT  = 1,
    KAERU_STATE_LOADED   = 2,
    KAERU_STATE_FAILED   = 3,
} KaeruEngineState;

/**
 * Open a resident Kaeru IME engine from read-only mmap lexicon assets and optional neural model.
 *
 * - `lexicon_dir`: UTF-8 directory containing `vocab_trie.klex` and `kanji_readings.klex` (required).
 * - `model_dir`: optional UTF-8 directory containing `explorer.k3` and `charlm.kclm`.
 *   Pass NULL or empty string for lexical-only mode (`KAERU_STATE_DISABLED`).
 * - `cpu_threads`: `0` = auto (`1` in low_memory mode, else `(cores/2).clamp(1, 4)`), or `1..=4`.
 * - `low_memory`: when true (recommended for iOS Keyboard Extension <= 48 MB Jetsam limit),
 *   skips heavy supplementary `.klex` files, opens neural weights lazily (`KAERU_STATE_DORMANT`),
 *   and defaults `cpu_threads = 0` to `1` (zero worker threads).
 * - `out_error`: optional pointer receiving a heap-allocated UTF-8 error message on failure
 *   (caller must release via `kaeru_string_free`).
 *
 * Returns NULL on error; otherwise returns an owned handle to release via `kaeru_engine_destroy`.
 */
KaeruEngineHandle *kaeru_engine_open(
    const char *lexicon_dir,
    const char *model_dir,
    uint32_t cpu_threads,
    bool low_memory,
    char **out_error
);

/**
 * Convert a reading to ranked candidates.
 *
 * `req_json` is a UTF-8 JSON object:
 *   `{"reading":"きょうはいいてんき","left_context":"","raw_ascii":"","private":false,"max_candidates":8,"budget_ms":250,"allow_typos":true}`
 *
 * Returns a newly allocated UTF-8 JSON response string (always non-NULL unless allocation fails;
 * caller must release with `kaeru_string_free`):
 *   `{"ok":true,"candidates":[{"text":"今日はいい天気","source":"neural_beam","score":-12.3,"reading_verified":true}],"elapsed_us":14200,"cancelled":false,"error":null}`
 */
char *kaeru_engine_convert_json(KaeruEngineHandle *handle, const char *req_json);

/**
 * Predict completions for a prefix reading.
 *
 * `req_json` is a UTF-8 JSON object:
 *   `{"prefix_reading":"よろし","left_context":"","private":false,"limit":6,"budget_ms":120}`
 *
 * Returns a newly allocated UTF-8 JSON response string (release with `kaeru_string_free`).
 */
char *kaeru_engine_predict_json(KaeruEngineHandle *handle, const char *req_json);

/**
 * Convert ASCII romaji keystrokes to hiragana (pure stateless helper).
 * Caller must release the returned UTF-8 string with `kaeru_string_free`.
 */
char *kaeru_romaji_to_kana(const char *ascii, bool flush_trailing_n);

/**
 * Record an accepted conversion into in-memory personal learning history (no-op when `is_private`).
 * Returns true if recorded.
 */
bool kaeru_engine_commit(
    KaeruEngineHandle *handle,
    const char *reading,
    const char *surface,
    bool is_private
);

/**
 * Non-blocking cooperative cancellation of any in-flight conversion/prediction (< 1 ms abort;
 * never waits for inference to finish). Safe to invoke from the UI thread while a background
 * thread executes `kaeru_engine_convert_json`.
 */
void kaeru_engine_cancel(const KaeruEngineHandle *handle);

/**
 * Cancel in-flight work and immediately unload neural weights + worker threads (~18-22 MiB freed),
 * transitioning `LOADED -> DORMANT` while keeping read-only mmap lexicons mapped.
 * Call from iOS `didReceiveMemoryWarning()`, `viewWillDisappear()`, or a 60s idle timer.
 */
void kaeru_engine_unload(KaeruEngineHandle *handle);

/** Toggle neural inference live without recreating the handle. */
void kaeru_engine_set_disabled(KaeruEngineHandle *handle, bool disabled);

/** Update worker thread count (`0` = auto, `1..=4`) live without reloading model weights. */
void kaeru_engine_set_cpu_threads(KaeruEngineHandle *handle, uint32_t cpu_threads);

/** Inspect current lifecycle state (`KAERU_STATE_*`). */
uint8_t kaeru_engine_state(const KaeruEngineHandle *handle);

/** Destroy the handle, cancelling in-flight work and joining any internal worker threads. */
void kaeru_engine_destroy(KaeruEngineHandle *handle);

/** Release any UTF-8 string returned by `kaeru_*` functions (NULL-safe). */
void kaeru_string_free(char *ptr);

#ifdef __cplusplus
}
#endif

#endif /* KAERU_ENGINE_FFI_H */
