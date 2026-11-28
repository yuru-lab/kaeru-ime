use kaeru_engine::EnglishAssist;
use std::path::Path;

#[test]
fn english_assist_synthetic_spell_and_predict() {
    let uni = "the\t1000000\ndocumentation\t50000\nreceive\t40000\nemail\t60000\nvery\t200000\nmuch\t180000\nmusic\t190000\nrequest\t90000\nrequire\t95000\npull\t70000\n";
    let bi = "very much\t50000\npull request\t30000\n";
    let eng = EnglishAssist::from_tsv(uni, Some(bi)).unwrap();

    assert_eq!(
        eng.correct_text("Please check", "teh documnetation"),
        "the documentation"
    );
    assert_eq!(
        eng.correct_text("I did not", "recieve the email"),
        "receive the email"
    );
    assert_eq!(
        eng.predict_words("Thank you very", "mu", 3).first().map(String::as_str),
        Some("much")
    );
    assert_eq!(
        eng.predict_words("Open a pull", "req", 3).first().map(String::as_str),
        Some("request")
    );
}

#[test]
fn english_assist_real_lexicon_probe() {
    let lex = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.experiments/v2-assets/lexicon");
    if !lex.join("english_freq.tsv").is_file() {
        return;
    }
    let eng = EnglishAssist::load_from_dir(&lex).unwrap();
    assert_eq!(
        eng.correct_text("Optimize the", "perfomance on CPU"),
        "performance on CPU"
    );
    assert_eq!(
        eng.correct_text("Reduce the", "latnecy below 50ms"),
        "latency below 50ms"
    );
    assert_eq!(
        eng.predict_words("Please let me", "kn", 3).first().map(String::as_str),
        Some("know")
    );
}
