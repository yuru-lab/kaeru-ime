use super::*;
use std::os::unix::fs::PermissionsExt;
fn guards(dir: &Path) {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["leases", "lock"] {
        let path = dir.join(name);
        let file = File::create(path).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .unwrap();
        let identity = dir.join(format!("{name}.inode"));
        fs::write(&identity, format!("{}\n", file.metadata().unwrap().ino())).unwrap();
        fs::set_permissions(identity, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn probe_args_selects_legacy_pure_rust_v2_or_lexical_bridge() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let ime = root.join("kaeru-ime");
    let lib = root.join("lib");
    let lex = root.join("lexicon");
    let models = root.join("models");
    let gguf = models.join("kaeru-large-Q5_K_M.gguf");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&lex).unwrap();
    fs::create_dir_all(&models).unwrap();

    // Missing or corrupt vocab_trie.klex fails closed on v0.4.0.
    assert!(probe_args(&ime, &lib, &lex, &gguf, "0.4.0").is_err());
    fs::write(lex.join("vocab_trie.klex"), "BADMAGIC").unwrap();
    assert!(probe_args(&ime, &lib, &lex, &gguf, "0.4.0").is_err());

    // Valid KRUVOC01 lexicon: legacy < 0.4.0 without libllama.so still fails closed.
    fs::write(lex.join("vocab_trie.klex"), b"KRUVOC01payload").unwrap();
    assert!(probe_args(&ime, &lib, &lex, &gguf, "0.3.7").is_err());

    // Orphan libggml without libllama.so fails closed even on 0.4.0.
    fs::write(lib.join("libggml.so.0"), "ggml").unwrap();
    assert!(probe_args(&ime, &lib, &lex, &gguf, "0.4.0").is_err());
    fs::remove_file(lib.join("libggml.so.0")).unwrap();

    // Pure Rust v0.4.0 before kaeru-v2-20m download (or with partial model) uses lexical bridge.
    let v2 = models.join("kaeru-v2-20m");
    fs::create_dir_all(&v2).unwrap();
    fs::write(v2.join("explorer.k3"), "e").unwrap();
    let lexical = probe_args(&ime, &lib, &lex, &gguf, "0.4.0").unwrap();
    assert!(lexical.iter().any(|a| a == "--lexical-only"));
    assert!(lexical.iter().any(|a| a == "--demo-rules"));
    assert!(!lexical.iter().any(|a| a == "--llama-dylib"));

    // Pure Rust v0.4.0 with both explorer.k3 + charlm.kclm runs --model-dir neural probe.
    fs::write(v2.join("charlm.kclm"), "c").unwrap();
    let neural = probe_args(&ime, &lib, &lex, &gguf, "0.4.0").unwrap();
    assert!(neural.iter().any(|a| a == "--model-dir"));
    assert!(neural.iter().any(|a| a == v2.as_os_str()));
    assert!(!neural.iter().any(|a| a == "--lexical-only"));

    // Dangling libllama.so symlink does not silently fall through to Pure Rust v2.
    std::os::unix::fs::symlink("missing.so", lib.join("libllama.so")).unwrap();
    let dangling = probe_args(&ime, &lib, &lex, &gguf, "0.4.0").unwrap();
    assert!(dangling.iter().any(|a| a == "--llama-dylib"));
    fs::remove_file(lib.join("libllama.so")).unwrap();

    // Legacy target with lib/libllama.so keeps the exact legacy llama.cpp probe.
    fs::write(lib.join("libllama.so"), "so").unwrap();
    let legacy = probe_args(&ime, &lib, &lex, &gguf, "0.3.6").unwrap();
    assert!(legacy.iter().any(|a| a == "--llama-dylib"));
    assert!(legacy.iter().any(|a| a == gguf.as_os_str()));
    assert!(!legacy.iter().any(|a| a == "--model-dir"));
}

#[test]
fn stale_click_cannot_consume_a_replacement_offer() {
    let mut offer = Some(Offer {
        token: "replacement".into(),
        version: "0.3.1".into(),
        id: "installation".into(),
        size: 100,
        expires: now() + 900,
    });
    assert!(
        take_offer(&mut offer, "stale").is_err(),
        "a stale click must be rejected"
    );
    take_offer(&mut offer, "replacement").expect("stale click consumed the replacement offer");
    assert!(
        take_offer(&mut offer, "replacement").is_err(),
        "a replay must be rejected"
    );
}

#[test]
fn only_unique_bounded_assets_enable_the_offer() {
    let mut assets = vec![
        Asset {
            name: INDEX.into(),
            size: 100,
        },
        Asset {
            name: SIGNATURE.into(),
            size: 64,
        },
        Asset {
            name: PACKAGE.into(),
            size: 901,
        },
    ];
    assert_eq!(size(&assets), Some(901));
    assets.push(Asset {
        name: PACKAGE.into(),
        size: 901,
    });
    assert_eq!(
        size(&assets),
        None,
        "duplicate packages must disable updates"
    );
    assets.pop();
    assets[1].size = 65;
    assert_eq!(size(&assets), None, "signature must be exactly 64 bytes");
    assets[1].size = 64;
    assets[0].size = super::super::transfer::INDEX_LIMIT + 1;
    assert_eq!(size(&assets), None, "oversized index must disable updates");
    assets[0].size = 100;
    assets.pop();
    assert_eq!(size(&assets), None, "missing package must disable updates");
}

#[test]
fn transaction_locks_are_exclusive_and_records_are_replaced() {
    let home = tempfile::tempdir().unwrap();
    guards(home.path());
    let lock = take_lock(home.path()).unwrap();
    assert!(
        take_lock(home.path()).is_err(),
        "duplicate activation acquired lock"
    );
    drop(lock);
    take_lock(home.path()).unwrap();
    let file = home.path().join("state");
    save(&file, &"first").unwrap();
    assert_eq!(load::<String>(&file).unwrap(), "first");
    save(&file, &"next").unwrap();
    assert_eq!(load::<String>(&file).unwrap(), "next");
}

use ring::signature::{Ed25519KeyPair, KeyPair};

fn fixture() -> (tempfile::TempDir, Pending, Vec<u8>) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let key = Ed25519KeyPair::from_pkcs8(
        Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    let public = key.public_key().as_ref().to_vec();
    let id = token().unwrap();
    let release = |version: &str| {
        let mut state = Installed {
            id: id.clone(),
            version: version.into(),
            generation: token().unwrap(),
            receipt: None,
        };
        let dir = state.path(root);
        fs::create_dir_all(&dir).unwrap();
        archive::tests::fixture(&dir, version, &key);
        state.receipt = Some(
            archive::recheck(
                &dir,
                &public,
                &id,
                Purpose::Bootstrap {
                    installed: version,
                    now: now(),
                },
            )
            .unwrap(),
        );
        state
    };
    let prior = release("0.2.9");
    let target = release("0.2.10");
    guards(&root.join(".update"));
    fs::write(root.join("dictionary"), "利用者の単語").unwrap();
    switch(root, &prior).unwrap();
    save(&root.join(".update/state"), &prior).unwrap();
    (
        tmp,
        Pending {
            prior,
            target,
            applying: false,
        },
        public,
    )
}

fn assert_generation(root: &Path, expected: &Installed) {
    let actual: Installed = load(&root.join(".update/state")).unwrap();
    assert_eq!(&actual, expected);
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        expected.relative()
    );
    assert_eq!(
        fs::read_to_string(root.join("current/bin/kaeru-ime")).unwrap(),
        expected.version
    );
    assert_eq!(
        fs::read_to_string(root.join("dictionary")).unwrap(),
        "利用者の単語"
    );
    assert!(!root.join(".update/pending").exists());
}

#[test]
fn verified_switch_or_verified_restoration_preserves_user_files() {
    for fail in [false, true] {
        let (tmp, pending, key) = fixture();
        let root = tmp.path();
        let result = activate(
            root,
            &key,
            &pending,
            |_, state| {
                assert!(root.join(".update/pending").exists());
                assert_eq!(
                    fs::read_link(root.join("current")).unwrap(),
                    state.relative()
                );
                if fail && state == &pending.target {
                    Err("probe failed".into())
                } else {
                    Ok(())
                }
            },
            Duration::ZERO,
        );
        assert_eq!(result.is_err(), fail, "{result:?}");
        assert_generation(
            root,
            if fail {
                &pending.prior
            } else {
                &pending.target
            },
        );
    }
}
#[test]
fn active_clients_and_substituted_payloads_prevent_mutation() {
    let (tmp, pending, key) = fixture();
    let root = tmp.path();
    let lease = File::open(root.join(".update/leases")).unwrap();
    lease.lock_shared().unwrap();
    let run = || {
        activate(
            root,
            &key,
            &pending,
            |_, _| panic!("unexpected switch"),
            Duration::ZERO,
        )
    };
    assert!(run().is_err());
    assert_generation(root, &pending.prior);
    drop(lease);
    fs::write(
        pending.target.path(root).join("tree/bin/kaeru-settings"),
        "bad",
    )
    .unwrap();
    assert!(run().is_err());
    assert_generation(root, &pending.prior);
}
#[test]
fn interruption_respects_durable_commit_and_blocks_if_recovery_is_corrupt() {
    for committed in [false, true] {
        let (tmp, pending, key) = fixture();
        let root = tmp.path();
        save(&root.join(".update/pending"), &pending).unwrap();
        switch(root, &pending.target).unwrap();
        if committed {
            save(&root.join(".update/state"), &pending.target).unwrap();
        }
        recover(root, &key, |_, _| Ok(())).unwrap();
        assert_generation(
            root,
            if committed {
                &pending.target
            } else {
                &pending.prior
            },
        );
        assert!(
            recover(root, &key, |_, _| Ok(())).is_err(),
            "spent authority was reused"
        );
    }
    let (tmp, pending, key) = fixture();
    let root = tmp.path();
    save(&root.join(".update/pending"), &pending).unwrap();
    switch(root, &pending.target).unwrap();
    fs::write(pending.prior.path(root).join(SIGNATURE), "bad").unwrap();
    assert!(recover(root, &key, |_, _| Ok(())).is_err());
    assert!(root.join(".update/pending").exists());
}

#[test]
fn interrupted_wait_does_not_deadlock_a_surviving_view() {
    let (tmp, pending, key) = fixture();
    let dir = tmp.path().join(".update");
    let lease = admission::guard(&dir, "leases").unwrap();
    lease.lock_shared().unwrap();
    save(&dir.join("pending"), &pending).unwrap();
    resume(tmp.path(), &key).unwrap();
    assert_generation(tmp.path(), &pending.prior);
}
#[test]
fn insufficient_probe_space_does_not_close_the_gate() {
    let (tmp, pending, _) = fixture();
    assert!(reserve(&tmp.path().join(".update"), &pending, |_, _| Err(
        io::Error::from_raw_os_error(libc::ENOSPC)
    ))
    .is_err());
    assert_generation(tmp.path(), &pending.prior);
}
#[test]
fn missing_receipts_must_not_bootstrap_a_subsequent_generation() {
    let mut record = json!({"id":"1".repeat(32),"version":"0.2.0","generation":"2".repeat(32)});
    assert!(serde_json::from_value::<Installed>(record.clone()).is_err());
    record["receipt"] = Value::Null;
    assert!(!serde_json::from_value::<Installed>(record.clone())
        .unwrap()
        .valid());
    record["generation"] = record["id"].clone();
    assert!(serde_json::from_value::<Installed>(record).unwrap().valid());
}

/// Exercise real signed trees in an isolated desktop with no user profile or network.
#[test]
#[ignore = "requires two archive builds, a local model, and a private display (see docs/models/ime-update.md)"]
fn signed_desktop_switch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = Ed25519KeyPair::from_pkcs8(
        Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    let public = key.public_key().as_ref();
    let id = token().unwrap();
    let tree = PathBuf::from(
        env::var_os("KAERU_TEST_TREE").expect("point KAERU_TEST_TREE at an unpacked archive"),
    );
    let next = PathBuf::from(
        env::var_os("KAERU_TEST_NEXT_BIN").expect("point KAERU_TEST_NEXT_BIN at the new binaries"),
    );
    let stage = |bin: &Path| {
        let version = Command::new(bin.join("kaeru-ime"))
            .arg("--kaeru-version")
            .output()
            .unwrap();
        assert!(version.status.success());
        let version = String::from_utf8(version.stdout).unwrap().trim().to_owned();
        let mut state = Installed {
            id: id.clone(),
            version,
            generation: token().unwrap(),
            receipt: None,
        };
        let dir = state.path(root);
        fs::create_dir_all(&dir).unwrap();
        assert!(Command::new("cp")
            .arg("-a")
            .arg(&tree)
            .arg(dir.join("tree"))
            .status()
            .unwrap()
            .success());
        for name in ["kaeru-ime", "kaeru-settings"] {
            fs::copy(bin.join(name), dir.join("tree/bin").join(name)).unwrap();
        }
        fs::write(
            dir.join("tree/archive-version"),
            format!("{}\n", state.version),
        )
        .unwrap();
        archive::tests::fixture(&dir, &state.version, &key);
        state.receipt = Some(
            archive::recheck(
                &dir,
                public,
                &id,
                Purpose::Bootstrap {
                    installed: &state.version,
                    now: now(),
                },
            )
            .unwrap(),
        );
        state
    };
    let prior = stage(&tree.join("bin"));
    let target = stage(&next);
    guards(&root.join(".update"));
    fs::create_dir(root.join("models")).unwrap();
    fs::copy(
        env::var_os("KAERU_TEST_MODEL").expect("set KAERU_TEST_MODEL"),
        root.join("models/kaeru-large-Q5_K_M.gguf"),
    )
    .unwrap();
    save(&root.join(".update/state"), &prior).unwrap();
    switch(root, &prior).unwrap();
    probe(root, &prior).unwrap();
    let pending = Pending {
        prior,
        target,
        applying: false,
    };
    activate(root, public, &pending, probe, Duration::from_secs(30)).unwrap();
    assert_eq!(
        load::<Installed>(&root.join(".update/state")).unwrap(),
        pending.target
    );
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        pending.target.relative()
    );
    assert!(!root.join(".update/pending").exists());
}
