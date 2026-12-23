use crate::update_index::Channel;
use super::*;
use ring::{
    digest,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::cell::RefCell;

fn example(channel: Channel) -> Request {
    Request {
        plan: Plan {
            channel,
            id: "installation".into(),
            installed: "0.3.0".into(),
            target: "0.3.1".into(),
            token: token().unwrap(),
        },
        sizes: vec![5; if channel == Channel::Homebrew { 2 } else { 1 }],
    }
}

#[test]
fn recheck_retires_only_unused_offers_and_dismissed_success() {
    let mut offer = Session::Offered(example(Channel::LinuxDeb), Instant::now());
    reset_offer(&mut offer);
    assert!(
        matches!(offer, Session::Idle),
        "old offer blocked a recheck"
    );
    for phase in ["done", "error", "repair"] {
        let mut state = Session::Finished(json!({"phase":phase}));
        reset_offer(&mut state);
        assert_eq!(
            matches!(state, Session::Idle),
            phase == "done",
            "only dismissed success may release the {phase} result"
        );
    }
}

#[test]
fn offer_is_single_use_and_bound_to_one_session() {
    let req = example(Channel::LinuxDeb);
    let click = req.plan.token.clone();
    let mut state = Session::Offered(req, Instant::now() + Duration::from_secs(1));
    assert!(take_offer(&mut state, "another-view").is_err());
    let consumed = take_offer(&mut state, &click).expect("current token must start one update");
    assert!(
        take_offer(&mut state, &click).is_err(),
        "replay started a second update"
    );
    let mut state = Session::Offered(consumed, Instant::now());
    assert!(
        take_offer(&mut state, &click).is_err(),
        "expired token reached the worker"
    );
}

fn signed(dir: &Path, version: &str, key: &Ed25519KeyPair) {
    fs::create_dir(dir).unwrap();
    let mut index: Value = serde_json::from_str(
        &include_str!("../../../../../../tests/fixtures/update-index.json")
            .replace("0.2.10", version),
    )
    .unwrap();
    index["expires_unix"] = json!(u64::MAX);
    for artifact in index["artifacts"].as_array_mut().unwrap() {
        let file = artifact["name"].as_str().unwrap();
        fs::write(dir.join(file), version).unwrap();
        artifact["size"] = json!(version.len());
        artifact["sha256"] = json!(hex::encode(digest::digest(
            &digest::SHA256,
            version.as_bytes()
        )));
    }
    let bytes = serde_json::to_vec(&index).unwrap();
    fs::write(dir.join(INDEX), &bytes).unwrap();
    fs::write(dir.join(SIGNATURE), key.sign(&bytes).as_ref()).unwrap();
}

#[test]
fn signed_pair_and_offer_sizes_gate_every_handoff() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bytes = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap();
    let public = key.public_key().as_ref();
    signed(&root.join("v0.3.0"), "0.3.0", &key);
    signed(&root.join("v0.3.1"), "0.3.1", &key);
    let requests = RefCell::new(Vec::new());
    let events = RefCell::new(Vec::new());
    let get = |dir: &Path, tag: &str, name: &str, _: u64, progress: &dyn Fn(u64, u64)| {
        requests
            .borrow_mut()
            .push((tag.to_string(), name.to_string()));
        let count = fs::copy(root.join(tag).join(name), dir.join(name)).unwrap();
        progress(count, count);
        Ok(())
    };
    let notify = |event: Value| events.borrow_mut().push(event);
    for channel in [
        Channel::LinuxDeb,
        Channel::WindowsSetup,
        Channel::WindowsZip,
        Channel::MacArchive,
        Channel::Homebrew,
    ] {
        let mut req = example(channel);
        let package = channel.target(&req.plan.target).3;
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
                name: package.clone(),
                size: 5,
            },
        ];
        if channel == Channel::Homebrew {
            assets.push(Asset {
                name: Channel::MacArchive.target(&req.plan.target).3,
                size: 5,
            });
        }
        assert_eq!(
            sizes(channel, &req.plan.target, &assets),
            Some(req.sizes.clone())
        );
        assets.push(Asset {
            name: package.clone(),
            size: 5,
        });
        assert!(
            sizes(channel, &req.plan.target, &assets).is_none(),
            "duplicate offer accepted"
        );
        let stage = tempfile::tempdir().unwrap();
        fetch(None, get, &req, stage.path(), public, &notify).unwrap();
        verify_with(&req.plan, stage.path(), public, None).unwrap();
        assert!(events
            .borrow()
            .iter()
            .any(|e| e["phase"] == "download" && e["percent"] == 100));
        let prior = stage.path().join("prior");
        requests.borrow_mut().clear();
        let digest = hex::encode(digest::digest(
            &digest::SHA256,
            &fs::read(prior.join(INDEX)).unwrap(),
        ));
        let receipt =
            update_index::Receipt::retained(&req.plan.id, channel, &req.plan.installed, &digest);
        let other =
            update_index::Receipt::retained("wrong install", channel, &req.plan.installed, &digest);
        assert!(
            verify_with(&req.plan, stage.path(), public, Some(&other)).is_err(),
            "a signed cache from another installation was accepted"
        );
        let cached = tempfile::tempdir().unwrap();
        fetch(
            Some((&prior, &receipt)),
            get,
            &req,
            cached.path(),
            public,
            &notify,
        )
        .unwrap();
        assert!(
            requests.borrow().iter().all(|(tag, _)| tag == "v0.3.1"),
            "cached version was sent over the network"
        );
        fs::write(stage.path().join("target").join(&package), "other").unwrap();
        assert!(
            verify_with(&req.plan, stage.path(), public, None).is_err(),
            "modified target accepted"
        );
        req.sizes[0] += 1;
        requests.borrow_mut().clear();
        assert!(fetch(
            Some((&prior, &receipt)),
            get,
            &req,
            tempfile::tempdir().unwrap().path(),
            public,
            &notify
        )
        .is_err());
        assert_eq!(
            requests.borrow().len(),
            2,
            "payload was requested despite mismatched release size"
        );
        fs::write(prior.join(SIGNATURE), "broken").unwrap();
        requests.borrow_mut().clear();
        assert!(fetch(
            Some((&prior, &receipt)),
            get,
            &req,
            tempfile::tempdir().unwrap().path(),
            public,
            &notify
        )
        .is_err());
        assert!(
            requests.borrow().is_empty(),
            "broken rollback data triggered a fresh request"
        );
    }
}

#[cfg(unix)]
#[test]
fn replacing_the_view_drops_only_the_pre_activation_pipe() {
    let mut child = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut waiting = Session::Running {
        progress: json!({"phase":"waiting"}),
        ready: child.stdin.take(),
    };
    reset_offer(&mut waiting);
    assert!(
        matches!(waiting, Session::Running { ready: Some(_), .. }),
        "automatic opt-out dropped the active update handshake"
    );
    invalidate_view(&mut waiting);
    assert!(matches!(waiting,Session::Finished(ref value) if value["phase"]=="error"));
    assert!(
        child.wait_with_output().unwrap().stdout.is_empty(),
        "a fresh view acknowledged another view's update"
    );
    let mut applying = Session::Running {
        progress: json!({"phase":"applying"}),
        ready: None,
    };
    invalidate_view(&mut applying);
    assert!(
        matches!(applying, Session::Running { ready: None, .. }),
        "reloading after handoff canceled installation"
    );
}
