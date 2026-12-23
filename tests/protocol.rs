use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
fn jsonl_rejects_oversized_line() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .arg("jsonl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&vec![b'a'; 16385])
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("16 KiB"));
}

#[test]
fn ibus_stdio_and_xml_protocol() {
    let xml_out = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .args(["ibus-xml", "--exec", "/opt/kaeru/bin/kaeru-ime ibus"])
        .output()
        .unwrap();
    assert!(xml_out.status.success());
    let xml = String::from_utf8(xml_out.stdout).unwrap();
    assert!(xml.contains("<name>org.freedesktop.IBus.KaeruIme</name>"));
    assert!(xml.contains("<name>kaeru-ime</name>"));

    let mut child = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .args(["ibus-stdio", "--demo-rules"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["protocol"], "kaeru-ibus-stdio-v1");

    // 1. Legacy X11 keysym `key_event` path
    for b in b"hashi" {
        line.clear();
        writeln!(
            stdin,
            "{}",
            json!({"type":"key_event","context_id":"win-a","keyval":*b as u32})
        )
        .unwrap();
        reader.read_line(&mut line).unwrap();
    }
    let pre: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(pre["preedit"]["text"], "はし");
    assert_eq!(pre["state"]["mode"]["kind"], "composing");

    line.clear();
    writeln!(
        stdin,
        "{}",
        json!({"type":"key_event","context_id":"win-a","keyval":0x0020})
    )
    .unwrap();
    reader.read_line(&mut line).unwrap();
    let conv: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(conv["lookup"]["visible"], false);
    assert_eq!(conv["state"]["mode"]["kind"], "converting");
    assert_ne!(conv["preedit"]["text"], "はし");

    // 2nd Space opens the candidate popup and advances to candidate #2
    line.clear();
    writeln!(
        stdin,
        "{}",
        json!({"type":"key_event","context_id":"win-a","keyval":0x0020})
    )
    .unwrap();
    reader.read_line(&mut line).unwrap();
    let conv2: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(conv2["lookup"]["visible"], true);
    assert_eq!(conv2["lookup"]["cursor_pos"], 1);
    assert_eq!(conv2["state"]["mode"]["kind"], "converting");

    line.clear();
    writeln!(
        stdin,
        "{}",
        json!({"type":"key_event","context_id":"win-a","keyval":0xff0d})
    )
    .unwrap();
    reader.read_line(&mut line).unwrap();
    let committed: Value = serde_json::from_str(&line).unwrap();
    assert!(committed["commit_text"].as_str().is_some());
    assert_eq!(committed["state"]["mode"]["kind"], "idle");

    // Both native shortcuts share the cycle after Space, including leading punctuation.
    for (key, expected) in [
        (json!({"kind":"char","value":"3"}), "３"),
        (json!({"kind":"char","value":"-"}), "３ー"),
        (json!({"kind":"char","value":"j"}), "３ーj"),
        (json!({"kind":"char","value":"i"}), "３ーじ"),
        (json!({"kind":"space"}), ""),
        (
            json!({"kind":"fn_kana","value":"fullwidth_ascii"}),
            "３－ｊｉ",
        ),
        (json!({"kind":"char","value":"p"}), "３－ＪＩ"),
        (
            json!({"kind":"fn_kana","value":"fullwidth_ascii"}),
            "３－Ｊｉ",
        ),
        (json!({"kind":"fn_kana","value":"halfwidth_ascii"}), "3-ji"),
        (json!({"kind":"char","value":"t"}), "3-JI"),
        (json!({"kind":"fn_kana","value":"halfwidth_ascii"}), "3-Ji"),
    ] {
        let ctrl = key["value"] == "t" || key["value"] == "p";
        line.clear();
        writeln!(
            stdin,
            "{}",
            json!({"type":"ime_key_event","context_id":"win-a","key":key,"mods":{"ctrl":ctrl}})
        )
        .unwrap();
        reader.read_line(&mut line).unwrap();
        let action: Value = serde_json::from_str(&line).unwrap();
        if key["kind"] == "space" {
            assert_eq!(action["state"]["mode"]["kind"], "converting");
        } else {
            assert_eq!(action["preedit"]["text"], expected, "key={key}");
        }
    }

    // 2. OS-agnostic `ime_key_event` path (used by Windows TSF & future macOS IMK)
    for ch in "sennyou".chars() {
        line.clear();
        writeln!(
            stdin,
            "{}",
            json!({"type":"ime_key_event","context_id":"win-b","key":{"kind":"char","value":ch},"mods":{}})
        )
        .unwrap();
        reader.read_line(&mut line).unwrap();
    }
    let pre_b: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(pre_b["preedit"]["text"], "せんよう");
    assert_eq!(pre_b["state"]["mode"]["kind"], "composing");

    line.clear();
    writeln!(
        stdin,
        "{}",
        json!({"type":"ime_key_event","context_id":"win-b","key":{"kind":"toggle_direct_mode"},"mods":{}})
    )
    .unwrap();
    reader.read_line(&mut line).unwrap();
    let toggled: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(toggled["state"]["direct_mode"], true);
    assert_eq!(toggled["state"]["mode"]["kind"], "idle");

    line.clear();
    writeln!(stdin, "{}", json!({"type":"shutdown"})).unwrap();
    reader.read_line(&mut line).unwrap();
    let shut: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(shut["type"], "shutdown");
    assert!(child.wait().unwrap().success());
}
