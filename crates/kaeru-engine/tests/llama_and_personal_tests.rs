use kaeru_engine::llama_ffi::{log_sum_exp, top_k_log_probs, LlamaConfig, LlamaRuntime};
use kaeru_engine::PersonalIndex;
use std::path::Path;

#[test]
fn log_sum_exp_and_top_k_are_numerically_stable() {
    let logits = [1000.0f32, 1002.0, 999.0, 1001.0];
    let lse = log_sum_exp(&logits);
    assert!(lse.is_finite());
    assert!(lse > 1002.0 && lse < 1003.0);

    let top = top_k_log_probs(&logits, 2);
    assert_eq!(top.len(), 2);
    assert_eq!(top[0].0, 1);
    assert_eq!(top[1].0, 3);
    assert!(top[0].1 < 0.0 && top[0].1 > top[1].1);

    let all = top_k_log_probs(&logits, 10);
    assert_eq!(all.len(), 4);
    let prob_sum: f32 = all.iter().map(|&(_, lp)| lp.exp()).sum();
    assert!((prob_sum - 1.0).abs() < 1e-4);
}

#[test]
fn missing_dylib_returns_clean_error_without_panicking() {
    let res = LlamaRuntime::load(
        Path::new("/nonexistent/path/to/libllama_missing.so"),
        Path::new("/nonexistent/model.gguf"),
        LlamaConfig::default(),
    );
    assert!(res.is_err());
}

#[test]
fn secret_filtering_and_instant_prediction() {
    let mut idx = PersonalIndex::new(500);
    assert!(!idx.record_commit("ぱす", "P@ssw0rd!", false));
    assert!(!idx.record_commit("ぴん", "1234", false));
    assert!(!idx.record_commit("とーくん", "sk-abc12345", false));
    assert!(!idx.record_commit("はし", "箸", true));

    idx.add_user_entry("かえる", "Kaeru IME");
    assert!(idx.record_commit("よろしくおねがいします", "よろしくお願いします", false));

    assert!(idx.is_authorized_pair("かえる", "Kaeru IME"));
    let preds = idx.prefix_predictions("よろし", 5);
    assert_eq!(preds.len(), 1);
    assert_eq!(preds[0].surface, "よろしくお願いします");

    assert!(idx.record_commit_with_prev(
        Some("お疲れ様です"),
        "かくにんします",
        "確認します",
        false
    ));
    assert!(idx.record_commit_with_prev(
        Some("P@ssw0rd!"),
        "かくにんします",
        "確認します",
        false
    ));
    let bg = idx.bigram_predictions("いつもお疲れ様です", "か", 4);
    assert_eq!(bg.len(), 1);
    assert_eq!(bg[0].surface, "確認します");
    assert_eq!(bg[0].source, "personal_bigram");
    assert!(idx.bigram_predictions("P@ssw0rd!", "か", 4).is_empty());

    assert!(idx.record_commit("せいりゅう", "聖竜の伝説", false));
    let hint_ud = idx.build_context_hint_prefix("かえるのさいしんばん", "");
    assert!(hint_ud.contains("Kaeru IME"), "got {hint_ud:?}");
    assert!(hint_ud.contains("聖竜"), "got {hint_ud:?}");
}

#[test]
fn zenz_prefill_rescore_real_model_probe() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dylib_candidates: &[&str] = if cfg!(windows) {
        &[
            ".experiments/llama-build-v2/bin/Release/llama.dll",
            ".experiments/llama-build-v2/bin/llama.dll",
        ]
    } else if cfg!(target_os = "macos") {
        &[".experiments/llama-build-v2/bin/libllama.dylib"]
    } else {
        &[".experiments/llama-build-v2/bin/libllama.so"]
    };
    let Some(dylib) = dylib_candidates
        .iter()
        .map(|rel| root.join(rel))
        .find(|p| p.is_file())
    else {
        return;
    };
    let model = root.join(".experiments/v2-assets/models/zenz-v3.2-small-gguf/ggml-model-Q5_K_M.gguf");
    if !model.is_file() {
        return;
    }
    let mut rt = LlamaRuntime::load(
        &dylib,
        &model,
        LlamaConfig {
            n_ctx: 512,
            n_batch: 256,
            n_seq_max: 7,
            n_threads: 1,
            n_gpu_layers: 0,
            gpt2_pretokenizer_compat: true,
        },
    )
    .expect("load zenz small");
    let prompt = "\u{ee02}ご飯を食べるために\u{ee00}ハシヲツカウ\u{ee01}";
    let p_true = rt.tokenize(prompt, true, true).expect("tok true");
    assert_eq!(rt.n_vocab(), 6000);

    let sufs = vec![
        rt.tokenize("箸を使う", false, false).unwrap(),
        rt.tokenize("橋を使う", false, false).unwrap(),
        rt.tokenize("端を使う", false, false).unwrap(),
    ];
    let t0 = std::time::Instant::now();
    let res = rt.score_suffixes_against_prefix(&p_true, &sufs, true);
    let dt = t0.elapsed().as_secs_f64() * 1000.0;
    eprintln!("prefill rescore 3 cands ({dt:.1}ms): {res:?}");
    let scores = res.expect("score_suffixes_against_prefix must succeed");
    assert!(
        scores[0] > scores[1] && scores[0] > scores[2],
        "箸を使う must beat 橋/端: {scores:?}"
    );
}

#[test]
fn personal_index_remove_history_entry_erases_history_and_bigrams() {
    let mut idx = kaeru_engine::PersonalIndex::new(200);
    idx.record_commit_with_prev(Some("私は"), "かえる", "カエル", false);
    assert!(idx.exact_matches("かえる").iter().any(|h| h.surface == "カエル"));
    assert!(!idx.bigram_predictions("私は", "かえる", 4).is_empty());

    assert!(idx.remove_history_entry("カエル", "カエル"));
    assert!(!idx.exact_matches("かえる").iter().any(|h| h.surface == "カエル"));
    assert!(idx.bigram_predictions("私は", "かえる", 4).is_empty());
    assert!(!idx.remove_history_entry("かえる", "カエル"));
}
