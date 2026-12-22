use super::*;

fn profile() -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("vault/learning");
    (root, path)
}

#[test]
fn encrypts_each_write_and_updates_the_committed_value() {
    let (_root, path) = profile();
    assert_eq!(read(&path).unwrap(), None);
    let data = b"synthetic personal entry";
    write(&path, data).unwrap();
    let first = std::fs::read(&path).unwrap();
    assert!(!first.windows(data.len()).any(|window| window == data));
    write(&path, data).unwrap();
    let second = std::fs::read(&path).unwrap();
    assert_ne!(&first[HEADER..], &second[HEADER..]);
    let previous = update(&path, |old| Ok((b"new".to_vec(), old.unwrap().len()))).unwrap();
    assert_eq!(previous, data.len());
    assert_eq!(read(&path).unwrap().unwrap(), b"new");
}

#[test]
fn altered_or_incomplete_files_are_never_overwritten() {
    let (_root, path) = profile();
    write(&path, b"original").unwrap();
    let original = std::fs::read(&path).unwrap();
    let reject = |bad: &[u8]| {
        std::fs::write(&path, bad).unwrap();
        assert!(read(&path).is_err());
        assert!(write(&path, b"replacement").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bad);
    };
    for index in 0..original.len() {
        let mut bad = original.clone();
        bad[index] ^= 1;
        reject(&bad);
        reject(&original[..index]);
    }
    reject(&[original.as_slice(), &[0]].concat());
    std::fs::remove_file(&path).unwrap();
    assert!(read(&path).is_err());
    assert!(write(&path, b"replacement").is_err());
}

#[test]
fn missing_or_wrong_key_never_reinitializes_an_existing_vault() {
    let (_root, path) = profile();
    write(&path, b"original").unwrap();
    let original = std::fs::read(&path).unwrap();
    let slot = slot(&path).unwrap();
    for key in [Some(vec![7; 32]), None] {
        let mut keys = KEYS.lock().unwrap();
        keys.remove(&slot);
        if let Some(key) = key {
            keys.insert(slot.clone(), key);
        }
        drop(keys);
        assert!(read(&path).is_err());
        assert!(write(&path, b"replacement").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
}

#[test]
fn conflicting_open_or_aborted_change_preserves_committed_data() {
    let (_root, path) = profile();
    write(&path, b"original").unwrap();
    let result: Result<(), String> = update(&path, |_| {
        assert!(read(&path).is_err());
        assert!(write(&path, b"concurrent").is_err());
        Err("cancel".into())
    });
    assert_eq!(result.unwrap_err(), "cancel");
    assert_eq!(read(&path).unwrap().unwrap(), b"original");
}

#[cfg(unix)]
#[test]
fn restricts_permissions_and_rejects_links() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let (_root, path) = profile();
    let dir = path.parent().unwrap();
    write(&path, b"original").unwrap();
    for (target, mode) in [(dir, 0o700), (path.as_path(), 0o600)] {
        assert_eq!(
            target.metadata().unwrap().permissions().mode() & 0o777,
            mode
        );
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(mode | 0o004)).unwrap();
        assert!(write(&path, b"replacement").is_err());
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let other = dir.join("other");
    std::fs::rename(&path, &other).unwrap();
    symlink(&other, &path).unwrap();
    assert!(read(&path).is_err());
    assert!(write(&path, b"replacement").is_err());
    std::fs::remove_file(&path).unwrap();
    std::fs::hard_link(&other, &path).unwrap();
    assert!(read(&path).is_err());
}

#[test]
fn revoked_key_stops_publication_and_cleans_up_staged_ciphertext() {
    let (_root, path) = profile();
    write(&path, b"old").unwrap();
    let original = std::fs::read(&path).unwrap();
    let result = update(&path, |_| {
        KEYS.lock().unwrap().remove(&slot(&path)?);
        Ok((b"new".to_vec(), ()))
    });
    assert_eq!(result.unwrap_err(), KEY_ERROR);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 2);
}

#[test]
fn another_process_cannot_read_during_update() {
    const CHILD: &str = "KAERU_VAULT_LOCK_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let file = File::options()
            .read(true)
            .write(true)
            .open("vault/learning.lock")
            .unwrap();
        assert!(matches!(
            file.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        return;
    }
    let (root, path) = profile();
    update(&path, |old| {
        assert!(old.is_none());
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(root.path())
            .env(CHILD, "1")
            .args([
                "--exact",
                "vault::tests::another_process_cannot_read_during_update",
            ])
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "Expected child lock contention, got {child:?}"
        );
        Ok((b"new".to_vec(), ()))
    })
    .unwrap();
    assert_eq!(read(&path).unwrap().unwrap(), b"new");
}

#[test]
fn committed_file_is_bound_to_profile_and_purpose() {
    let (_root, path) = profile();
    let (_other, other) = profile();
    let settings = path.with_file_name("settings");
    write(&path, b"old").unwrap();
    for target in [other, settings] {
        write(&target, b"new").unwrap();
        std::fs::copy(&path, &target).unwrap();
        std::fs::copy(path.with_extension("lock"), target.with_extension("lock")).unwrap();
        assert!(read(&target).is_err());
    }
}

#[test]
fn revoked_change_neither_enrolls_a_new_key_nor_replaces_a_commit() {
    let (_root, path) = profile();
    let reject = || {
        update_if(
            &path,
            b"empty",
            |_| Ok((b"cancelled".to_vec(), ())),
            || false,
        )
    };
    assert_eq!(reject().unwrap_err(), REVOKED);
    assert_eq!(read(&path).unwrap(), None);
    assert_eq!(path.with_extension("lock").metadata().unwrap().len(), 0);
    assert!(!KEYS.lock().unwrap().contains_key(&slot(&path).unwrap()));
    write(&path, b"original").unwrap();
    assert_eq!(reject().unwrap_err(), REVOKED);
    assert_eq!(read(&path).unwrap().unwrap(), b"original");
}

#[test]
fn short_lock_overlap_reads_the_next_commit() {
    let (_root, path) = profile();
    std::thread::scope(|scope| {
        let reader = update(&path, |_| {
            let reader = scope.spawn(|| read(&path).unwrap());
            std::thread::sleep(Duration::from_millis(25));
            Ok((b"new".to_vec(), reader))
        })
        .unwrap();
        assert_eq!(reader.join().unwrap().unwrap(), b"new");
    });
}

#[test]
fn orphaned_os_key_stops_writes_before_the_caller_sees_a_new_profile() {
    let (_root, path) = profile();
    assert_eq!(read(&path).unwrap(), None);
    let slot = slot(&path).unwrap();
    KEYS.lock().unwrap().insert(slot, vec![7; 32]);
    let err = update::<()>(&path, |_| {
        panic!("partial enrollment must stop before the update callback")
    })
    .unwrap_err();
    assert_eq!(err, INCOMPLETE);
    assert!(!path.exists());
    assert_eq!(path.with_extension("lock").metadata().unwrap().len(), 0);
}

#[test]
fn revocation_during_initial_key_enrollment_leaves_only_the_empty_baseline() {
    let (_root, path) = profile();
    let enrolled = || KEYS.lock().unwrap().contains_key(&slot(&path).unwrap());
    let err = update_if(
        &path,
        b"empty",
        |old| {
            assert!(old.is_none());
            Ok((b"revoked".to_vec(), ()))
        },
        || !enrolled(),
    )
    .unwrap_err();
    assert_eq!(err, REVOKED);
    assert!(enrolled());
    with_snapshot(&path, |old, generation| {
        assert_eq!(old.unwrap(), b"empty");
        assert_eq!(generation, 1);
        Ok(())
    })
    .unwrap();
    update_if(
        &path,
        b"empty",
        |old| {
            assert_eq!(old.unwrap(), b"empty");
            Ok((b"authorized".to_vec(), ()))
        },
        || true,
    )
    .unwrap();
    assert_eq!(read(&path).unwrap().unwrap(), b"authorized");
}

#[test]
fn snapshot_and_bootstrap_callbacks_hold_exclusive_lock_until_return() {
    let (_root, path) = profile();
    let assert_locked = || {
        let file = File::options()
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))
            .unwrap();
        assert!(matches!(
            file.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
    };
    with_snapshot(&path, |old, generation| {
        assert_locked();
        assert_eq!(old, None);
        assert_eq!(generation, 0);
        Ok(())
    })
    .unwrap();
    let err = update_then(
        &path,
        |_| Ok((b"committed".to_vec(), ())),
        || {
            assert_locked();
            assert!(path.exists());
            Err("bootstrap failed".into())
        },
    )
    .unwrap_err();
    assert_eq!(err, "bootstrap failed");
    with_snapshot(&path, |old, generation| {
        assert_locked();
        assert_eq!(old.unwrap(), b"committed");
        assert_eq!(generation, 1);
        Ok(())
    })
    .unwrap();
}

#[test]
fn first_authorized_update_replaces_the_baseline_under_the_same_lock() {
    let (_root, path) = profile();
    let result = update_if(
        &path,
        b"empty",
        |old| {
            assert_eq!(old, None);
            Ok((b"first".to_vec(), 42))
        },
        || true,
    );
    assert_eq!(result.unwrap(), 42);
    with_snapshot(&path, |old, generation| {
        assert_eq!(old.unwrap(), b"first");
        assert_eq!(generation, 2);
        Ok(())
    })
    .unwrap();
}

#[test]
fn recreates_only_a_vault_that_can_never_be_read_again() {
    let (_root, path) = profile();
    let lock = path.with_extension("lock");
    write(&path, b"original").unwrap();
    let id = slot(&path).unwrap();
    assert!(damage(&path).is_none(), "a readable vault must stay");
    assert_eq!(recreate(&path, Damage::Unreadable, b"new").unwrap_err(), READABLE);
    assert_eq!(read(&path).unwrap().unwrap(), b"original");
    {
        let _open = Snapshot::load(&path).unwrap();
        assert!(damage(&path).is_none(), "a busy vault may recover");
        assert!(recreate(&path, Damage::Unreadable, b"new").is_err());
    }
    // Each case is one loss, or a recreation interrupted after that step.
    let losses: [(&str, Damage, &dyn Fn()); 5] = [
        ("another version's key", Damage::Lost, &|| {
            KEYS.lock().unwrap().insert(id.clone(), b"foreign".to_vec());
        }),
        ("wrong key", Damage::Unreadable, &|| {
            KEYS.lock().unwrap().insert(id.clone(), vec![7; 32]);
        }),
        ("missing key", Damage::Unreadable, &|| {
            KEYS.lock().unwrap().remove(&id);
        }),
        ("missing key and file", Damage::Unreadable, &|| {
            KEYS.lock().unwrap().remove(&id);
            std::fs::remove_file(&path).unwrap();
        }),
        ("empty marker with an old key", Damage::Unreadable, &|| {
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&lock, []).unwrap();
        }),
    ];
    for (case, expected, lose) in losses {
        lose();
        assert!(write(&path, b"new").is_err(), "{case} must block writes");
        assert_eq!(damage(&path), Some(expected), "{case}");
        if expected == Damage::Unreadable {
            let error = recreate(&path, Damage::Lost, b"").unwrap_err();
            assert_eq!(error, CHANGED, "{case} needs a question first");
        }
        recreate(&path, expected, b"initial").unwrap();
        assert_eq!(read(&path).unwrap().unwrap(), b"initial", "{case}");
        write(&path, b"new").unwrap();
        assert_eq!(read(&path).unwrap().unwrap(), b"new");
    }
}

#[test]
fn a_locked_or_refusing_key_store_leaves_every_file_unchanged() {
    let (_root, path) = profile();
    write(&path, b"original").unwrap();
    let id = slot(&path).unwrap();
    let key = KEYS.lock().unwrap()[&id].clone();
    let files = || (std::fs::read(&path).unwrap(), std::fs::read(path.with_extension("lock")).unwrap());
    let before = files();
    for (state, expected) in [("locked", None), ("undeletable", Some(Damage::Unreadable))] {
        KEYS.lock().unwrap().insert(id.clone(), state.into());
        assert_eq!(damage(&path), expected, "{state}");
        for kind in [Damage::Lost, Damage::Unreadable] {
            assert!(recreate(&path, kind, b"new").is_err(), "{state}");
        }
        assert_eq!(files(), before, "{state} must not change any file");
    }
    KEYS.lock().unwrap().insert(id, key);
    assert_eq!(read(&path).unwrap().unwrap(), b"original");
}
