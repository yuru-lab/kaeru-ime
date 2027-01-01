use super::super::transfer::{allowed_redirect, download};
use super::*;
use flate2::{write::GzEncoder, Compression};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use std::os::unix::fs::{symlink, PermissionsExt};
use tar::{Builder, EntryType, Header};

const BOOTSTRAP: Purpose = Purpose::Bootstrap {
    installed: "0.2.10",
    now: 1,
};

fn key() -> Ed25519KeyPair {
    let bytes = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap()
}

pub(crate) fn fixture(dir: &Path, version: &str, key: &Ed25519KeyPair) {
    let tree = dir.join("tree");
    if !tree.exists() {
        fs::create_dir_all(tree.join("bin")).unwrap();
        for path in [
            "bin/kaeru-ime",
            "bin/kaeru-settings",
            "kaeru-ibus.sh",
            "install.sh",
        ] {
            fs::write(tree.join(path), version).unwrap();
            fs::set_permissions(tree.join(path), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::create_dir(tree.join("lib")).unwrap();
        fs::write(tree.join("lib/libkaeru_helper.so.1.0"), "library").unwrap();
        symlink("libkaeru_helper.so.1.0", tree.join("lib/libkaeru_helper.so.1")).unwrap();
        symlink("libkaeru_helper.so.1", tree.join("lib/libkaeru_helper.so")).unwrap();
    }
    let mut archive = Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    archive.follow_symlinks(false);
    archive.append_dir_all("kaeru-ime-linux-x64", tree).unwrap();
    let payload = archive.into_inner().unwrap().finish().unwrap();
    let mut index: Value = serde_json::from_str(
        &include_str!("../../../../../../tests/fixtures/update-index.json")
            .replace("0.2.10", version),
    )
    .unwrap();
    index["expires_unix"] = json!(u64::MAX);
    index["artifacts"][0]["size"] = json!(payload.len());
    index["artifacts"][0]["sha256"] = json!(hex::encode(digest::digest(&digest::SHA256, &payload)));
    let bytes = serde_json::to_vec(&index).unwrap();
    fs::write(dir.join("update-index.json"), &bytes).unwrap();
    fs::write(dir.join("update-index.sig"), key.sign(&bytes).as_ref()).unwrap();
    fs::write(dir.join("kaeru-ime-linux-x64.tar.gz"), payload).unwrap();
}

#[test]
fn signed_staging_and_recovery_verify_every_member_and_cached_byte() {
    let origin = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let key = key();
    let public = key.public_key().as_ref();
    fixture(origin.path(), "0.2.10", &key);
    let dir = dir.path();
    let copy = |name: &str, _| {
        fs::copy(origin.path().join(name), dir.join(name)).unwrap();
        Ok(())
    };
    copy("update-index.json", 0).unwrap();
    copy("update-index.sig", 0).unwrap();
    let prior = prepare(dir, public, "id", BOOTSTRAP, None, copy).unwrap();
    let recover = || recheck(dir, public, "id", Purpose::Recovery { prior: &prior });
    assert_eq!(recover().unwrap(), prior);
    let tree = dir.join("tree");
    compare(&origin.path().join("tree"), &tree).unwrap();
    fs::write(tree.join("extra"), "").unwrap();
    assert!(
        recover().is_err(),
        "unexpected file escaped the recovery check"
    );
    fs::remove_file(tree.join("extra")).unwrap();
    let lib = tree.join("lib/libkaeru_helper.so");
    fs::remove_file(&lib).unwrap();
    symlink("libkaeru_helper.so.1.0", &lib).unwrap();
    assert!(
        recover().is_err(),
        "library symlink substitution went undetected"
    );
    fs::remove_file(&lib).unwrap();
    symlink("libkaeru_helper.so.1", &lib).unwrap();
    let exe = tree.join("bin/kaeru-ime");
    fs::write(&exe, "0.2.11").unwrap();
    assert!(
        recover().is_err(),
        "same-sized binary substitution went undetected"
    );
    fs::write(&exe, "0.2.10").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        recover().is_err(),
        "a disabled executable cannot start after recovery"
    );
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(recover().unwrap(), prior);
    for name in [
        "update-index.json",
        "update-index.sig",
        "kaeru-ime-linux-x64.tar.gz",
    ] {
        fs::write(dir.join(name), "truncated").unwrap();
        assert!(recover().is_err(), "accepted truncated {name}");
        fs::remove_file(dir.join(name)).unwrap();
        symlink(origin.path().join(name), dir.join(name)).unwrap();
        assert!(recover().is_err(), "accepted symlink to external {name}");
        fs::remove_file(dir.join(name)).unwrap();
        copy(name, 0).unwrap();
    }
}

#[test]
fn offer_must_match_before_requesting_the_package() {
    let dir = tempfile::tempdir().unwrap();
    let key = key();
    let public = key.public_key().as_ref();
    fixture(dir.path(), "0.2.10", &key);
    let offer = Purpose::Offer {
        installed: "0.2.9",
        expected_tag: "v0.2.10",
        now: 1,
    };
    assert!(
        prepare(dir.path(), public, "id", offer, Some(1), |_, _| panic!(
            "requested a package with a different signed size"
        ))
        .is_err()
    );
    fs::write(dir.path().join("update-index.sig"), [0; 64]).unwrap();
    assert!(
        prepare(dir.path(), public, "id", BOOTSTRAP, None, |_, _| panic!(
            "requested an unauthenticated package"
        ))
        .is_err()
    );
}

#[test]
fn only_https_release_asset_hosts_can_receive_redirects() {
    for location in [
        "http://release-assets.githubusercontent.com/p",
        "https://release-assets.githubusercontent.com@evil.invalid/p",
        "https://user@objects.githubusercontent.com/p",
        "https://objects.githubusercontent.com:123/p",
        "https://objects.githubusercontent.com.invalid/p",
        "https://github.com/yuru-lab/kaeru-ime/releases/latest",
        "/p",
    ] {
        assert!(
            !allowed_redirect(location),
            "allowed unexpected redirect to {location}"
        );
    }
    assert!(allowed_redirect(
        "https://release-assets.githubusercontent.com/p?asset=1"
    ));
}

#[test]
fn malformed_members_never_reach_the_filesystem() {
    for (path, kind, link) in [
        ("../outside", EntryType::Regular, ""),
        ("/absolute", EntryType::Regular, ""),
        ("bin/kaeru-ime", EntryType::Regular, ""),
        ("fifo", EntryType::Fifo, ""),
        ("device", EntryType::Char, ""),
        ("hard", EntryType::Link, "install.sh"),
        ("lib/libkaeru.so", EntryType::Symlink, "../install.sh"),
        ("lib/libkaeru.so", EntryType::Symlink, "libkaeru.so.1"),
        ("lib/libkaeru.so", EntryType::Symlink, "libkaeru.so"),
        ("bin/link", EntryType::Symlink, "kaeru-settings"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = tempfile::tempfile().unwrap();
        let mut tar = Builder::new(GzEncoder::new(file, Compression::fast()));
        for (name, kind, link) in [
            ("", EntryType::Directory, ""),
            ("bin", EntryType::Directory, ""),
            ("lib", EntryType::Directory, ""),
            ("bin/kaeru-ime", EntryType::Regular, ""),
            ("bin/kaeru-settings", EntryType::Regular, ""),
            ("install.sh", EntryType::Regular, ""),
            ("kaeru-ibus.sh", EntryType::Regular, ""),
            (path, kind, link),
        ] {
            let mut header = Header::new_gnu();
            let name = if name.starts_with('/') {
                name.to_owned()
            } else {
                format!("kaeru-ime-linux-x64/{name}")
            };
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_mode(0o755);
            header.set_size(0);
            header.set_entry_type(kind);
            if !link.is_empty() {
                header.set_link_name(link).unwrap();
            }
            header.set_cksum();
            tar.append(&header, io::empty()).unwrap();
        }
        let mut file = tar.into_inner().unwrap().finish().unwrap();
        file.rewind().unwrap();
        let tree = dir.path().join("tree");
        assert!(
            extract(&mut file, &tree).is_err(),
            "accepted {path} as {kind:?} targeting {link}"
        );
        assert!(!tree.exists(), "extraction began before validating {path}");
    }
}

#[test]
fn download_requires_exact_signed_size_after_redirect() {
    use std::cell::RefCell;
    for body in ["short", "signed", "oversized"] {
        let dir = tempfile::tempdir().unwrap();
        let progress = RefCell::new(Vec::new());
        let location = "https://release-assets.githubusercontent.com/asset";
        let result = download(
            dir.path(),
            "v0.2.10",
            PACKAGE,
            6,
            &|n, total| progress.borrow_mut().push((n, total)),
            |url| {
                let response = ureq::http::Response::builder();
                if url == location {
                    Ok(response
                        .status(200)
                        .body(ureq::Body::builder().data(body.as_bytes()))
                        .unwrap())
                } else {
                    assert_eq!(url,"https://github.com/yuru-lab/kaeru-ime/releases/download/v0.2.10/kaeru-ime-linux-x64.tar.gz");
                    Ok(response
                        .status(302)
                        .header("Location", location)
                        .body(ureq::Body::builder().data([]))
                        .unwrap())
                }
            },
        );
        assert_eq!(
            result.is_ok(),
            body == "signed",
            "download accepted incorrect body {body}"
        );
        if body == "signed" {
            assert_eq!(progress.into_inner(), [(0, 6), (6, 6)]);
            assert_eq!(fs::read(dir.path().join(PACKAGE)).unwrap(), body.as_bytes());
        }
    }
}

#[test]
fn accepts_pure_rust_archive_and_rejects_legacy_native_libraries() {
    let dir = tempfile::tempdir().unwrap();
    let core = [
        "bin/kaeru-ime",
        "bin/kaeru-settings",
        "kaeru-ibus.sh",
        "install.sh",
    ];
    let build = |skip: Option<&str>| {
        let mut tar = Builder::new(GzEncoder::new(
            tempfile::tempfile().unwrap(),
            Compression::fast(),
        ));
        for (name, kind) in [
            ("", EntryType::Directory),
            ("bin", EntryType::Directory),
            ("bin/kaeru-ime", EntryType::Regular),
            ("bin/kaeru-settings", EntryType::Regular),
            ("kaeru-ibus.sh", EntryType::Regular),
            ("install.sh", EntryType::Regular),
        ] {
            if skip == Some(name) {
                continue;
            }
            let mut header = Header::new_gnu();
            let full = format!("kaeru-ime-linux-x64/{name}");
            header.as_mut_bytes()[..full.len()].copy_from_slice(full.as_bytes());
            header.set_mode(0o755);
            header.set_size(0);
            header.set_entry_type(kind);
            header.set_cksum();
            tar.append(&header, io::empty()).unwrap();
        }
        let mut file = tar.into_inner().unwrap().finish().unwrap();
        file.rewind().unwrap();
        file
    };
    let mut valid = build(None);
    let tree = dir.path().join("pure-rust");
    extract(&mut valid, &tree).expect("Pure Rust archive must extract");
    assert!(tree.join("bin/kaeru-ime").is_file());
    for missing in core {
        let mut incomplete = build(Some(missing));
        let bad = dir.path().join(missing.replace('/', "_"));
        assert!(
            extract(&mut incomplete, &bad).is_err(),
            "archive missing {missing} must be rejected"
        );
    }

    // Legacy C++ shared libraries are forbidden in Pure Rust v2 archives.
    for forbidden in ["lib/libllama.so", "lib/libggml.so.0"] {
        let mut tar = Builder::new(GzEncoder::new(
            tempfile::tempfile().unwrap(),
            Compression::fast(),
        ));
        for (name, kind) in [
            ("", EntryType::Directory),
            ("bin", EntryType::Directory),
            ("lib", EntryType::Directory),
            ("bin/kaeru-ime", EntryType::Regular),
            ("bin/kaeru-settings", EntryType::Regular),
            ("kaeru-ibus.sh", EntryType::Regular),
            ("install.sh", EntryType::Regular),
            (forbidden, EntryType::Regular),
        ] {
            let mut header = Header::new_gnu();
            let full = format!("kaeru-ime-linux-x64/{name}");
            header.as_mut_bytes()[..full.len()].copy_from_slice(full.as_bytes());
            header.set_mode(0o755);
            header.set_size(0);
            header.set_entry_type(kind);
            header.set_cksum();
            tar.append(&header, io::empty()).unwrap();
        }
        let mut legacy = tar.into_inner().unwrap().finish().unwrap();
        legacy.rewind().unwrap();
        assert!(
            extract(&mut legacy, &dir.path().join(forbidden.replace('/', "_"))).is_err(),
            "archive shipping {forbidden} must be rejected"
        );
    }
}

#[test]
fn expansion_budget_is_cumulative_and_checked_before_reading() {
    let mut budget = 5;
    fingerprint(&b"abc"[..], 3, 0, &mut budget).unwrap();
    assert_eq!(budget, 2);
    assert!(
        matches!(fingerprint(io::empty(),3,0,&mut budget), Err(e) if e.kind()==io::ErrorKind::InvalidData),
        "rejected oversized file only after reading past the expansion budget"
    );
}
