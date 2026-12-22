use super::*;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{json, Value};

const INDEX: &[u8] = include_bytes!("../../../../../tests/fixtures/update-index.json");
const CASK: &[u8] = include_bytes!("../../../../../tests/fixtures/kaeru-ime.rb");
const ID: &str = "test-install";
const EXPIRY: u64 = 2_000_000_000;
const OFFER: Purpose = Purpose::Offer {
    installed: "0.2.9",
    expected_tag: "v0.2.10",
    now: EXPIRY - 1,
};

fn key() -> Ed25519KeyPair {
    let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap()
}

fn payload(name: &str) -> io::Result<io::Cursor<Vec<u8>>> {
    Ok(io::Cursor::new(
        if name == "kaeru-ime.rb" {
            CASK
        } else {
            name.as_bytes()
        }
        .to_vec(),
    ))
}

fn signed(
    key: &Ed25519KeyPair,
    bytes: &[u8],
    channel: Channel,
    purpose: Purpose,
) -> Result<VerifiedIndex, String> {
    verify(
        bytes,
        key.sign(bytes).as_ref(),
        key.public_key().as_ref(),
        ID,
        channel,
        purpose,
    )
}

#[test]
fn producer_fixture_verifies_every_channel_and_serialized_receipt() {
    let key = key();
    for channel in CHANNELS {
        let index = signed(&key, INDEX, channel, OFFER).unwrap();
        let names: Vec<_> = index.files().map(|(name, _)| name).collect();
        let expected: &[&str] = match channel {
            LinuxArchive => &["kaeru-ime-linux-x64.tar.gz"],
            LinuxDeb => &["kaeru-ime_0.2.10_amd64.deb"],
            MacArchive => &["kaeru-ime-macos-arm64.tar.gz"],
            Homebrew => &["kaeru-ime-macos-arm64.tar.gz", "kaeru-ime.rb"],
            WindowsSetup => &["KaeruIME-Setup-0.2.10-x64.exe"],
            WindowsZip => &["kaeru-ime-windows-x64.zip"],
        };
        assert_eq!(names, expected, "Unexpected targets for {channel:?}");
        let receipt = index.verify_staged(payload).unwrap();
        let prior: Receipt =
            serde_json::from_slice(&serde_json::to_vec(&receipt).unwrap()).unwrap();
        let recovered = signed(&key, INDEX, channel, Purpose::Recovery { prior: &prior }).unwrap();
        assert_eq!(recovered.verify_staged(payload).unwrap(), receipt);
    }
}

#[test]
fn authenticate_exact_bounded_bytes_before_parsing() {
    let issuer = key();
    let sig = issuer.sign(INDEX);
    let check = |bytes: &[u8], signature: &[u8], public: &[u8]| {
        verify(bytes, signature, public, ID, Channel::LinuxDeb, OFFER).unwrap_err()
    };
    let public = issuer.public_key().as_ref();
    let bad = check(b"not JSON", sig.as_ref(), public);
    assert!(
        bad.contains("signature"),
        "Expected signature failure first, got {bad}"
    );
    assert_eq!(check(&[INDEX, b" "].concat(), sig.as_ref(), public), bad);
    assert_eq!(check(INDEX, &[], public), bad);
    assert_eq!(check(INDEX, sig.as_ref(), key().public_key().as_ref()), bad);
    let oversized = [INDEX, &[b' '; 16 * 1024]].concat();
    assert!(signed(&issuer, &oversized, Channel::LinuxDeb, OFFER).is_err());
}

#[test]
fn even_signed_inputs_require_the_exact_repository_tag_and_all_six_artifacts() {
    let key = key();
    let reject = |bytes: &[u8]| {
        assert!(
            signed(&key, bytes, Channel::LinuxArchive, OFFER).is_err(),
            "Accepted invalid signed index: {}",
            String::from_utf8_lossy(bytes)
        );
    };
    let valid: Value = serde_json::from_slice(INDEX).unwrap();
    let text = valid.to_string();
    reject(text.replacen('{', r#"{"schema":1,"#, 1).as_bytes());
    reject(
        text.replacen(r#""os":"#, r#""os":"linux","os":"#, 1)
            .as_bytes(),
    );
    reject(
        json!([
            1,
            valid["repository"],
            valid["tag"],
            EXPIRY,
            valid["artifacts"]
        ])
        .to_string()
        .as_bytes(),
    );
    let artifact = &valid["artifacts"][0];
    for (path, value) in [
        ("/schema", json!(2)),
        ("/repository", json!("other/kaeru-ime")),
        ("/tag", json!("v0.2.10-rc.1")),
        ("/tag", json!("v0.2.10+build")),
        ("/artifacts/0/os", json!("other")),
        ("/artifacts/0/arch", json!("armv7")),
        ("/artifacts/0/channel", json!("release")),
        ("/artifacts/0/name", json!("../package")),
        ("/artifacts/0/size", json!(0)),
        ("/artifacts/5/size", json!(1_048_577)),
        ("/artifacts/0/size", json!(4_294_967_297_u64)),
        ("/artifacts/0/sha256", json!("A".repeat(64))),
        ("/artifacts/0", valid["artifacts"][1].clone()),
        (
            "/artifacts/0",
            json!([
                artifact["os"],
                artifact["arch"],
                artifact["channel"],
                artifact["name"],
                artifact["size"],
                artifact["sha256"]
            ]),
        ),
    ] {
        let mut altered = valid.clone();
        *altered.pointer_mut(path).unwrap() = value;
        reject(altered.to_string().as_bytes());
    }
    let mut altered = valid;
    altered["artifacts"].as_array_mut().unwrap().pop();
    reject(altered.to_string().as_bytes());
}

#[test]
fn new_offers_require_exact_fresh_advances_and_bootstrap_requires_current() {
    let key = key();
    let check = |purpose| signed(&key, INDEX, Channel::WindowsSetup, purpose);
    for (installed, expected_tag, now) in [
        ("0.2.10", "v0.2.10", 1),
        ("0.3.0", "v0.2.10", 1),
        ("0.2.9", "v0.2.11", 1),
        ("0.2.9", "v0.2.10", EXPIRY),
        ("0.2.10-rc.1", "v0.2.10", 1),
    ] {
        assert!(
            check(Purpose::Offer {
                installed,
                expected_tag,
                now
            })
            .is_err(),
            "Accepted {installed} to {expected_tag} at {now}"
        );
    }
    assert!(check(Purpose::Bootstrap {
        installed: "0.2.9",
        now: 1
    })
    .is_err());
    assert!(check(Purpose::Bootstrap {
        installed: "0.2.10",
        now: EXPIRY
    })
    .is_err());
}

#[test]
fn expired_recovery_requires_exact_prior_identity_channel_index_and_payloads() {
    let key = key();
    let channel = Channel::Homebrew;
    let bootstrap = Purpose::Bootstrap {
        installed: "0.2.10",
        now: 1,
    };
    let prior = signed(&key, INDEX, channel, bootstrap)
        .unwrap()
        .verify_staged(payload)
        .unwrap();
    let recover = || Purpose::Recovery { prior: &prior };
    assert!(verify(
        INDEX,
        key.sign(INDEX).as_ref(),
        key.public_key().as_ref(),
        "other",
        channel,
        recover()
    )
    .is_err());
    assert!(signed(&key, INDEX, Channel::MacArchive, recover()).is_err());
    let older = std::str::from_utf8(INDEX)
        .unwrap()
        .replace("0.2.10", "0.2.8");
    assert!(signed(&key, older.as_bytes(), channel, recover()).is_err());
    assert!(signed(&key, &[INDEX, b" "].concat(), channel, recover()).is_err());
    for target in ["kaeru-ime.rb", "kaeru-ime-macos-arm64.tar.gz"] {
        for change in ["missing", "short", "long", "corrupt"] {
            let index = signed(&key, INDEX, channel, recover()).unwrap();
            let result = index.verify_staged(|name| {
                let mut body = payload(name)?;
                if name == target {
                    let bytes = body.get_mut();
                    match change {
                        "missing" => return Err(io::ErrorKind::NotFound.into()),
                        "short" => {
                            bytes.pop();
                        }
                        "long" => bytes.push(0),
                        _ => bytes[0] ^= 1,
                    }
                }
                Ok(body)
            });
            assert!(
                result.is_err(),
                "Accepted {change} recovery payload {target}"
            );
        }
    }
}
