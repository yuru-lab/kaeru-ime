use super::*;
use ureq::http::Response;
use Source::{Automatic, Manual};

fn response(status: u16, json: &str) -> Response<ureq::Body> {
    Response::builder()
        .status(status)
        .body(ureq::Body::builder().data(json.as_bytes()))
        .unwrap()
}

fn newer() -> Result<Response<ureq::Body>, ureq::Error> {
    Ok(response(
        200,
        r#"{"tag_name":"v99.0.0","draft":false,"prerelease":false}"#,
    ))
}

#[test]
fn manual_check_retries_after_startup_failure_or_opt_out() {
    for enabled in [true, false] {
        let state = Mutex::default();
        let result = check(
            &state,
            Automatic,
            || Ok(enabled),
            || {
                assert!(enabled, "disabled startup made a network request");
                Err(ureq::Error::Timeout(ureq::Timeout::Global))
            },
        );
        assert_eq!(
            result.is_err(),
            enabled,
            "only a timeout should report an error"
        );
        assert_eq!(
            check(
                &state,
                Automatic,
                || Ok(true),
                || panic!("startup ran twice")
            ),
            Ok(None)
        );

        for _ in 0..2 {
            let result = check(&state, Manual, || Ok(enabled), newer);
            assert_eq!(
                result,
                Ok(Some("99.0.0".into())),
                "manual check should retry with automatic={enabled}"
            );
            let mut current = state.lock().unwrap();
            current.opt_out();
            assert!(
                current.can_start(false),
                "saving with startup off retired a manual offer"
            );
        }
        let failure = check(
            &state,
            Manual,
            || Ok(enabled),
            || Err(ureq::Error::Timeout(ureq::Timeout::Global)),
        );
        assert!(
            failure.is_err(),
            "manual timeout looked like a verified current version"
        );
        assert!(
            !state.lock().unwrap().can_start(true),
            "failed recheck kept an old offer"
        );
    }
}

#[test]
fn unreadable_settings_forbid_both_requests() {
    for source in [Automatic, Manual] {
        let state = Mutex::default();
        let result = check(
            &state,
            source,
            || Err("locked".into()),
            || panic!("accessed GitHub while locked"),
        );
        assert_eq!(result, Err("locked".into()));
    }
}

#[test]
fn opt_out_invalidates_automatic_offers_only_and_never_allows_overlap() {
    for source in [Automatic, Manual] {
        let state = Mutex::default();
        let result = check(
            &state,
            source,
            || Ok(true),
            || {
                state.lock().unwrap().opt_out();
                let duplicate = check(
                    &state,
                    Manual,
                    || Ok(true),
                    || panic!("second request while the first was in flight"),
                );
                assert!(
                    duplicate.is_err(),
                    "duplicate check looked like a verified current version"
                );
                newer()
            },
        );
        assert_eq!(result, Ok((source == Manual).then(|| "99.0.0".into())));
        assert_eq!(
            state.lock().unwrap().can_start(true),
            source == Manual,
            "re-enabling revived a cancelled offer"
        );
    }

    let state = Mutex::default();
    check(&state, Automatic, || Ok(true), newer).unwrap();
    let mut current = state.lock().unwrap();
    assert!(current.can_start(true), "enabled automatic offer was lost");
    assert!(
        !current.can_start(false),
        "automatic offer survived saved opt-out"
    );
    assert!(
        !current.can_start(true),
        "re-enabling revived a discarded automatic offer"
    );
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
    assert!(
        newer_release("0.2.9", response(302, json)).is_err(),
        "redirect must be an error"
    );
    let large = format!("{json}{}", " ".repeat(1024 * 1024));
    assert!(
        newer_release("0.2.9", response(200, &large)).is_err(),
        "oversized reply must be an error"
    );
}

#[test]
fn only_a_newer_stable_github_release_produces_a_notice() {
    for (tag, draft, prerelease, expected) in [
        ("v0.2.10", false, false, Ok(Some("0.2.10"))),
        ("v0.2.9", false, false, Ok(None)),
        ("v0.2.8", false, false, Ok(None)),
        ("v0.2.10-rc.1", false, false, Err(INVALID_RELEASE)),
        ("v0.2.10", false, true, Err(INVALID_RELEASE)),
        ("v0.2.10", true, false, Err(INVALID_RELEASE)),
        ("v0.2.9+build", false, false, Ok(None)),
        ("v0.2.010", false, false, Err(INVALID_RELEASE)),
        ("v0.2.10<script>", false, false, Err(INVALID_RELEASE)),
    ] {
        let json = serde_json::json!({
            "tag_name": tag, "draft": draft, "prerelease": prerelease,
            "html_url": "https://example.invalid"
        });
        let result = newer_release("0.2.9", response(200, &json.to_string()));
        assert_eq!(
            result
                .as_ref()
                .map(|s| s.as_deref())
                .map_err(String::as_str),
            expected,
            "Unexpected notice for {json}"
        );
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
            Err(INVALID_RELEASE.into()),
            "Invalid response {invalid:?}"
        );
    }
}
