use super::*;
use crate::update_index::Channel::{self, WindowsSetup, WindowsZip};
use std::cell::{Cell, RefCell};
use zip::{write::SimpleFileOptions, ZipWriter};

fn wire(plan: &Plan, stage: &Path) -> io::Cursor<Vec<u8>> {
    let mut bytes = Vec::new();
    send(plan, stage, &mut bytes).unwrap();
    io::Cursor::new(bytes)
}

fn fixture(stage: &Path, channel: Channel, bad: Option<&str>) -> Plan {
    let plan = Plan {
        channel,
        id: "machine".into(),
        token: "test".into(),
        installed: "0.3.0".into(),
        target: "0.3.1".into(),
    };
    for (name, version) in [("prior", &plan.installed), ("target", &plan.target)] {
        let dir = stage.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("update-index.json"), version).unwrap();
        fs::write(dir.join("update-index.sig"), "test").unwrap();
        let path = dir.join(installer::package(channel, version).unwrap());
        if channel == WindowsSetup {
            fs::write(path, version).unwrap();
            continue;
        }
        let mut zip = ZipWriter::new(File::create_new(path).unwrap());
        for file in installer::REQUIRED
            .iter()
            .copied()
            .chain(["ggml.dll"])
            .chain(bad)
        {
            zip.start_file(
                format!("kaeru-ime-windows-x64/{file}"),
                SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(version.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    plan
}

#[test]
fn both_modes_recheck_private_bytes_and_restore_after_a_late_failure() {
    for channel in [WindowsSetup, WindowsZip] {
        for fail in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let private = d.path().join("machine");
            let plan = fixture(d.path(), channel, None);
            let calls = RefCell::new(Vec::new());
            let phases = RefCell::new(Vec::new());
            let checks = Cell::new(0);
            let restarts = Cell::new(0);
            let lease = Lease {
                private: &private,
                healthy: &|version| !fail || version == plan.installed,
                restart: &|| {
                    restarts.set(restarts.get() + 1);
                    Ok(())
                },
            };
            let result = run(
                &plan,
                &mut wire(&plan, d.path()),
                &lease,
                &|p| phases.borrow_mut().push(p.to_owned()),
                |_, dir| {
                    assert_eq!(dir, private);
                    checks.set(checks.get() + 1);
                    assert_eq!(
                        fs::read_to_string(dir.join("prior/update-index.json")).unwrap(),
                        plan.installed
                    );
                    Ok(())
                },
                |cmd, restoring| {
                    assert_eq!(restoring, !calls.borrow().is_empty());
                    assert!(private.join("applying").exists());
                    let args: Vec<_> = cmd.get_args().collect();
                    if channel == WindowsSetup {
                        for arg in ["/NORESTART", "/VERYSILENT", "/KAERUUPDATE=1"] {
                            assert!(args.iter().any(|a| *a == arg));
                        }
                    } else {
                        assert!(args.iter().any(|a| *a == "-UpdateOnly"));
                        if calls.borrow().is_empty() {
                            let staged = private.join("prior/checked");
                            fs::write(staged.join("install-tsf.ps1"), "changed after preflight")?;
                        } else {
                            let script = args
                                .iter()
                                .find(|a| Path::new(a).ends_with("install-tsf.ps1"))
                                .unwrap();
                            assert_eq!(
                                fs::read_to_string(script)?,
                                plan.installed,
                                "rollback must use the freshly verified ZIP"
                            );
                        }
                        assert!(cmd
                            .get_current_dir()
                            .unwrap()
                            .join("unpacked/kaeru-ime.exe")
                            .exists());
                    }
                    calls
                        .borrow_mut()
                        .push(cmd.get_current_dir().unwrap().to_owned());
                    Ok(true)
                },
            );
            assert_eq!(result.is_err(), fail);
            assert_eq!(checks.get(), if fail { 2 } else { 1 });
            assert_eq!(restarts.get(), 1);
            assert_eq!(calls.borrow()[0], private.join("target"));
            if fail {
                assert_eq!(calls.borrow()[1], private.join("prior"));
                assert_eq!(*phases.borrow(), ["applying", "restoring", "restarting"]);
                assert!(private.join("restored").exists());
            } else {
                assert_eq!(*phases.borrow(), ["applying", "restarting"]);
                assert!(private.join("updated").exists());
            }
            assert!(run(
                &plan,
                &mut wire(&plan, d.path()),
                &lease,
                &|_| panic!("replayed a terminal transaction"),
                |_, _| Ok(()),
                |_, _| unreachable!()
            )
            .is_err());
        }
    }
}

#[test]
fn uncertain_exit_and_changed_recovery_never_launch_a_second_installer() {
    for interrupted in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let private = d.path().join("sealed");
        let plan = fixture(d.path(), WindowsSetup, None);
        let lease = Lease {
            private: &private,
            healthy: &|_| true,
            restart: &|| panic!("unsafe restart"),
        };
        let mut calls = 0;
        let phases = RefCell::new(Vec::new());
        let result = run(
            &plan,
            &mut wire(&plan, d.path()),
            &lease,
            &|p| phases.borrow_mut().push(p.to_owned()),
            |_, _| Ok(()),
            |_, _| {
                calls += 1;
                if interrupted {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                fs::write(private.join("prior/update-index.json"), "substitution")?;
                Ok(false)
            },
        );
        assert_eq!(result.unwrap_err(), REPAIR);
        assert_eq!(calls, 1);
        assert_eq!(phases.borrow().last().unwrap(), "repair");
    }
}

#[test]
fn rejects_escaping_reserved_and_aliased_windows_paths_before_applying() {
    for bad in [
        "../escaped.exe",
        "nested\\..\\bad",
        "CON.dat",
        "dir:stream",
        "KAERU-IME.EXE",
        "alias.",
    ] {
        let d = tempfile::tempdir().unwrap();
        let plan = fixture(d.path(), WindowsZip, Some(bad));
        let private = d.path().join("machine");
        let lease = Lease {
            private: &private,
            healthy: &|_| true,
            restart: &|| unreachable!(),
        };
        let result = run(
            &plan,
            &mut wire(&plan, d.path()),
            &lease,
            &|_| panic!("started unsafe ZIP {bad}"),
            |_, _| Ok(()),
            |_, _| unreachable!(),
        );
        assert!(result.is_err(), "ZIP accepted unsafe entry {bad}");
        assert!(!private.join("applying").exists());
    }
}

#[test]
fn denied_verification_and_missing_probes_never_install() {
    let d = tempfile::tempdir().unwrap();
    let plan = fixture(d.path(), WindowsSetup, None);
    let private = d.path().join("machine");
    let lease = Lease {
        private: &private,
        healthy: &|_| panic!("unverified code must not run"),
        restart: &|| unreachable!(),
    };
    let result = run(
        &plan,
        &mut wire(&plan, d.path()),
        &lease,
        &|_| unreachable!(),
        |_, _| Err("bad signature".into()),
        |_, _| unreachable!(),
    );
    assert_eq!(result.unwrap_err(), "bad signature");
    assert!(installer::probe(d.path(), &plan.installed).is_err());
}

#[test]
fn late_settings_failure_reinstalls_prior_files_and_restarts_once() {
    let d = tempfile::tempdir().unwrap();
    let plan = fixture(d.path(), WindowsSetup, None);
    let root = d.path().join("KaeruIME");
    fs::create_dir(&root).unwrap();
    let files = ["kaeru-ime.exe", "kaeru-settings.exe", "kaeru_tsf.dll"];
    // Use real child processes and redirected handles on Windows as well as Linux.
    let stub = d.path().join("stub.exe");
    let source = d.path().join("stub.rs");
    fs::write(&source, r#"
        use std::{env,fs,io::Write};
        fn main() {
            let exe = env::current_exe().unwrap();
            let root = exe.parent().unwrap();
            let version = fs::read_to_string(root.join("kaeru_tsf.dll")).unwrap();
            match env::args().nth(1).as_deref() {
                None => fs::OpenOptions::new().create(true).append(true).open(root.join("starts")).unwrap().write_all(b"started\n").unwrap(),
                Some("--kaeru-probe") if version == "0.3.1" => println!("invalid"),
                Some("--kaeru-probe" | "--kaeru-version") => println!("{}", version),
                _ => panic!("Unexpected probe"),
            }
        }
    "#).unwrap();
    assert!(
        Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&stub)
            .status()
            .unwrap()
            .success(),
        "Cannot build the isolated Windows probe fixture. Check the Rust toolchain."
    );
    let install = |version: &str| {
        let hashes = files.map(|file| {
            let path = root.join(file);
            if file == files[2] {
                fs::write(&path, version).unwrap();
            } else {
                fs::copy(&stub, &path).unwrap();
            }
            super::super::fingerprint(&path).unwrap()
        });
        let receipt = serde_json::json!({"channel":WindowsSetup,"version":version,"root":root,"hashes":hashes});
        fs::write(root.join("receipt"), receipt.to_string()).unwrap();
    };
    install(&plan.installed);
    fs::write(root.join("personal"), "untouched").unwrap();
    let private = d.path().join("machine");
    let lease = Lease {
        private: &private,
        healthy: &|version| {
            let record = fs::read_to_string(root.join("receipt")).unwrap();
            let setup = Some((root.display().to_string(), version.into()));
            super::super::match_record(
                version,
                &record,
                &root,
                root.join(files[2]).to_str().unwrap(),
                setup,
            ) == Some(WindowsSetup)
                && installer::probe(&root, version).is_ok()
        },
        restart: &|| {
            assert!(private.join("restored").exists());
            for file in &files[..2] {
                assert!(Command::new(root.join(file))
                    .current_dir(&root)
                    .status()
                    .unwrap()
                    .success());
            }
            Ok(())
        },
    };
    let outcome = run(
        &plan,
        &mut wire(&plan, d.path()),
        &lease,
        &|_| {},
        |_, _| Ok(()),
        |cmd, _| {
            install(&fs::read_to_string(cmd.get_program())?);
            Ok(true)
        },
    );
    assert!(outcome.unwrap_err().contains("以前の版"));
    assert_eq!(
        fs::read_to_string(root.join("starts")).unwrap(),
        "started\nstarted\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("personal")).unwrap(),
        "untouched"
    );
}

#[test]
fn bounded_wire_pair_never_accepts_truncation_or_caller_selected_paths() {
    let d = tempfile::tempdir().unwrap();
    let plan = fixture(d.path(), WindowsZip, None);
    let mut bytes = vec![];
    send(&plan, d.path(), &mut bytes).unwrap();
    let mut malformed = bytes.clone();
    malformed[..8].copy_from_slice(&16385u64.to_le_bytes());
    let folder = d.path().join("test");
    for (i, mut input) in [&bytes[..bytes.len() - 1], &malformed, &[]]
        .into_iter()
        .enumerate()
    {
        assert!(
            receive(&plan, &folder.with_extension(i.to_string()), &mut input).is_err(),
            "bad frame {i} passed, check receiver bounds"
        );
    }
    receive(&plan, &folder, &mut bytes.as_slice()).unwrap();
    assert_eq!(seal(&folder).unwrap(), seal(d.path()).unwrap());
}

#[test]
fn recovery_rejects_substituted_index_plan_or_terminal_record() {
    let d = tempfile::tempdir().unwrap();
    let mut plan = fixture(d.path(), WindowsSetup, None);
    let path = d.path();
    let journal = serde_json::to_vec(&(&plan, seal(path).unwrap())).unwrap();
    mark(path, "applying", &journal).unwrap();
    assert_eq!(decision(path, &plan).unwrap(), None);
    mark(path, "updated", &journal).unwrap();
    assert_eq!(decision(path, &plan).unwrap(), Some(true));
    plan.id = "another machine".into();
    assert!(decision(path, &plan).is_err());
    plan.id = "machine".into();
    fs::write(path.join("prior/update-index.json"), "changed").unwrap();
    assert!(decision(path, &plan).is_err());
    fs::write(path.join("prior/update-index.json"), &plan.installed).unwrap();
    mark(path, "restored", &journal).unwrap();
    assert!(decision(path, &plan).is_err());
}
