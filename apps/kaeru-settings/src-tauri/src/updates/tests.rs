use super::*;
use ureq::http::Response;

fn response(status: u16, json: &str) -> Response<ureq::Body> {
    Response::builder()
        .status(status)
        .body(ureq::Body::builder().data(json.as_bytes()))
        .unwrap()
}

#[test]
fn startup_attempt_is_consumed_even_on_timeout() {
    for enabled in [true, false] {
        let checked = AtomicBool::new(false);
        let mut calls = 0;
        for _ in 0..2 {
            let result = check_once(&checked, enabled, || {
                calls += 1;
                Err(ureq::Error::Timeout(ureq::Timeout::Global))
            });
            assert!(
                !matches!(result, Ok(Some(_))),
                "Timeout must not announce a release"
            );
        }
        assert_eq!(
            calls,
            usize::from(enabled),
            "Unexpected network count with check_for_updates={enabled}"
        );
    }
}

#[test]
fn release_lookup_is_a_fixed_bodyless_get() {
    let req = release_request();
    assert_eq!(req.method_ref().unwrap(), "GET");
    assert_eq!(
        req.uri_ref().unwrap(),
        "https://api.github.com/repos/yuru-lab/kaeru-ime/releases/latest"
    );
    let headers = req.headers_ref().unwrap();
    assert_eq!(
        headers.len(),
        1,
        "Only a constant User-Agent may be supplied"
    );
    assert_eq!(headers["user-agent"], "kaeru-settings");
}

#[test]
fn redirects_and_oversized_payloads_cannot_announce_a_release() {
    let json = r#"{"tag_name":"v0.2.10","draft":false,"prerelease":false}"#;
    assert_eq!(newer_release("0.2.9", response(302, json)), None);
    let large = format!("{json}{}", " ".repeat(1024 * 1024));
    assert_eq!(newer_release("0.2.9", response(200, &large)), None);
}

#[test]
fn only_a_newer_stable_github_release_produces_a_notice() {
    for (tag, draft, prerelease, expected) in [
        ("v0.2.10", false, false, Some("0.2.10")),
        ("v0.2.9", false, false, None),
        ("v0.2.8", false, false, None),
        ("v0.2.10-rc.1", false, false, None),
        ("v0.2.10", false, true, None),
        ("v0.2.10", true, false, None),
        ("v0.2.9+build", false, false, None),
        ("v0.2.010", false, false, None),
        ("v0.2.10<script>", false, false, None),
    ] {
        let json = serde_json::json!({
            "tag_name": tag, "draft": draft, "prerelease": prerelease,
            "html_url": "https://example.invalid"
        });
        let result = newer_release("0.2.9", response(200, &json.to_string()));
        assert_eq!(result.as_deref(), expected, "Unexpected notice for {json}");
    }
    for invalid in [
        "",
        "null",
        r#"{"tag_name":"v0.2.10"}"#,
        r#"["v0.2.10",false,false]"#,
        r#"{"tag_name":"v0.2.10","draft":true,"draft":false,"prerelease":false}"#,
    ] {
        assert_eq!(
            newer_release("0.2.9", response(200, invalid)),
            None,
            "Invalid response {invalid:?}"
        );
    }
}
