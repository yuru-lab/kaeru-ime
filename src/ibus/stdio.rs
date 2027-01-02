//! JSONL stdio protocol server (used by macOS InputMethodKit, CLI, and protocol tests)
//! and IBus component XML generator.
use super::controller::IbusBridge;
use super::{bridge_failure, request_failed};
use crate::diag_log::{log, Cause, LogEvent, Op};
use kaeru_engine::{ImeKey, ImeModifiers};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StdioCommand {
    /// OS-agnostic key event carrying `kaeru_engine::{ImeKey, ImeModifiers}` directly
    /// (used by Windows TSF and future macOS IMK; zero X11/IBus keysym coupling).
    ImeKeyEvent {
        #[serde(default = "default_context_id")]
        context_id: String,
        key: ImeKey,
        #[serde(default)]
        mods: ImeModifiers,
    },
    /// Legacy/IBus X11 keysym event (kept for `ibus-stdio` and existing CLI/E2E harnesses).
    KeyEvent {
        #[serde(default = "default_context_id")]
        context_id: String,
        keyval: u32,
        #[serde(default)]
        keycode: u32,
        #[serde(default)]
        state: u32,
    },
    Poll {
        #[serde(default = "default_context_id")]
        context_id: String,
        poll_id: Option<u64>,
    },
    TimerFailed {
        #[serde(default = "default_context_id")]
        context_id: String,
        poll_id: u64,
    },
    FocusIn {
        #[serde(default = "default_context_id")]
        context_id: String,
        #[serde(default)]
        app_id: Option<String>,
    },
    FocusOut {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    Reset {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    SetContentType {
        #[serde(default = "default_context_id")]
        context_id: String,
        purpose: u32,
        #[serde(default)]
        hints: u32,
    },
    SetSurroundingText {
        #[serde(default = "default_context_id")]
        context_id: String,
        text: String,
        cursor_pos: u32,
    },
    CandidateClicked {
        #[serde(default = "default_context_id")]
        context_id: String,
        index: usize,
        candidate_id: Option<u64>,
    },
    TabSelected {
        #[serde(default = "default_context_id")]
        context_id: String,
        tab_index: usize,
        candidate_id: Option<u64>,
    },
    PageUp {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    PageDown {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    CursorUp {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    CursorDown {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    Reconvert {
        #[serde(default = "default_context_id")]
        context_id: String,
        text: String,
    },
    ValidateEdit {
        #[serde(default = "default_context_id")]
        context_id: String,
        privacy_generation: u64,
        commit_id: Option<u64>,
    },
    Applied {
        #[serde(default = "default_context_id")]
        context_id: String,
        commit_id: u64,
        applied: bool,
        #[serde(default)]
        replacement_verified: bool,
    },
    Status,
    Shutdown,
}

fn default_context_id() -> String {
    "default".to_string()
}

/// Dispatches a single JSON-encoded `StdioCommand` against `bridge`.
/// Returns `Ok(None)` on `Shutdown`, `Ok(Some(value))` for all other commands.
/// Shared by `ibus-stdio` (Linux/CLI) and `tsf-server` (Windows Named Pipe).
pub fn handle_stdio_command_json(
    bridge: &mut IbusBridge,
    text: &str,
) -> Result<Option<Value>, (Cause, String)> {
    dispatch(bridge, text, "")
}

// The resident TSF server multiplexes many connections onto the same controller.
pub(super) fn dispatch(
    bridge: &mut IbusBridge,
    text: &str,
    namespace: &str,
) -> Result<Option<Value>, (Cause, String)> {
    let mut cmd: StdioCommand = serde_json::from_str(text).map_err(|_| {
        (
            request_failed(Op::Parse, Cause::InvalidCommand),
            "invalid input command, check the command type and fields".to_owned(),
        )
    })?;
    use StdioCommand::*;
    if !namespace.is_empty() {
        bridge.confirm_delivery = true;
        match &mut cmd {
            ImeKeyEvent { context_id, .. }
            | KeyEvent { context_id, .. }
            | Poll { context_id, .. }
            | TimerFailed { context_id, .. }
            | FocusIn { context_id, .. }
            | FocusOut { context_id }
            | Reset { context_id }
            | SetContentType { context_id, .. }
            | SetSurroundingText { context_id, .. }
            | CandidateClicked { context_id, .. }
            | TabSelected { context_id, .. }
            | PageUp { context_id }
            | PageDown { context_id }
            | CursorUp { context_id }
            | CursorDown { context_id }
            | ValidateEdit { context_id, .. }
            | Applied { context_id, .. }
            | Reconvert { context_id, .. } => context_id.insert_str(0, namespace),
            Status | Shutdown => {
                return Err((
                    Cause::InvalidCommand,
                    "management commands are unavailable on the input pipe".into(),
                ))
            }
        }
    }
    let mut response = match cmd {
        StdioCommand::ImeKeyEvent {
            context_id,
            key,
            mods,
        } => serde_json::to_value(
            bridge
                .input_action(&context_id, |b| b.process_ime_key(&context_id, key, mods))
                .map_err(bridge_failure(Op::KeyEvent))?,
        )
        .unwrap(),
        StdioCommand::KeyEvent {
            context_id,
            keyval,
            keycode,
            state,
        } => serde_json::to_value(
            bridge
                .input_action(&context_id, |b| {
                    b.process_key_event(&context_id, keyval, keycode, state)
                })
                .map_err(bridge_failure(Op::KeyEvent))?,
        )
        .unwrap(),
        StdioCommand::Poll {
            context_id,
            poll_id,
        } => serde_json::to_value(
            bridge
                .poll(&context_id, poll_id)
                .map_err(bridge_failure(Op::Poll))?,
        )
        .unwrap(),
        StdioCommand::TimerFailed {
            context_id,
            poll_id,
        } => serde_json::to_value(
            bridge
                .timer_failed(&context_id, poll_id)
                .map_err(bridge_failure(Op::Poll))?,
        )
        .unwrap(),
        StdioCommand::FocusIn { context_id, app_id } => {
            if let Some(app) = app_id.as_deref() {
                bridge.set_client_app(&context_id, app);
            }
            serde_json::to_value(bridge.focus_in(&context_id)).unwrap()
        }
        StdioCommand::FocusOut { context_id } => {
            serde_json::to_value(bridge.focus_out(&context_id)).unwrap()
        }
        StdioCommand::Reset { context_id } => {
            serde_json::to_value(bridge.reset(&context_id)).unwrap()
        }
        StdioCommand::SetContentType {
            context_id,
            purpose,
            hints,
        } => {
            let mut view =
                serde_json::to_value(bridge.set_content_type(&context_id, purpose, hints)).unwrap();
            view["allow_host_text"] = json!(bridge.allows_host_text(&context_id));
            view
        }
        StdioCommand::SetSurroundingText {
            context_id,
            text,
            cursor_pos,
        } => {
            bridge.set_surrounding_text(&context_id, &text, cursor_pos);
            json!({"type": "surrounding_ok"})
        }
        StdioCommand::CandidateClicked {
            context_id,
            index,
            candidate_id,
        } => serde_json::to_value(
            bridge
                .native_click(&context_id, index, candidate_id)
                .map_err(bridge_failure(Op::CandidateClicked))?,
        )
        .unwrap(),
        StdioCommand::TabSelected {
            context_id,
            tab_index,
            candidate_id,
        } => serde_json::to_value(bridge.select_tab(&context_id, tab_index, candidate_id)).unwrap(),
        StdioCommand::PageUp { context_id } => {
            serde_json::to_value(bridge.page_step(&context_id, -1)).unwrap()
        }
        StdioCommand::PageDown { context_id } => {
            serde_json::to_value(bridge.page_step(&context_id, 1)).unwrap()
        }
        StdioCommand::CursorUp { context_id } => {
            serde_json::to_value(bridge.cursor_step(&context_id, -1)).unwrap()
        }
        StdioCommand::CursorDown { context_id } => {
            serde_json::to_value(bridge.cursor_step(&context_id, 1)).unwrap()
        }
        StdioCommand::Reconvert { context_id, text } => serde_json::to_value(
            bridge
                .reconvert(&context_id, &text)
                .map_err(bridge_failure(Op::Reconvert))?,
        )
        .unwrap(),
        StdioCommand::ValidateEdit { context_id, privacy_generation, commit_id } => {
            // A TSF edit can run long after the key response. This request must
            // neither reactivate a background target nor return any input text.
            let valid = bridge.validate_edit(&context_id, privacy_generation, commit_id);
            json!({"handled": valid})
        }
        StdioCommand::Applied {
            context_id,
            commit_id,
            applied,
            replacement_verified,
        } => {
            json!({"type": "applied", "accepted": bridge.applied(&context_id, commit_id, applied, replacement_verified)})
        }
        StdioCommand::Status => bridge.session.status(),
        StdioCommand::Shutdown => return Ok(None),
    };
    if !namespace.is_empty() {
        if let Some(Value::String(id)) = response.get_mut("context_id") {
            let generation = bridge.contexts.get(id).map_or(0, |ctx| ctx.privacy_generation);
            id.drain(..namespace.len());
            response["privacy_generation"] = json!(generation);
        }
    }
    Ok(Some(response))
}

pub fn run_stdio(mut bridge: IbusBridge) -> Result<(), (Cause, String)> {
    bridge.confirm_delivery = bridge.config.path().is_some();
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut send = |response: Value| {
        writeln!(stdout, "{response}")
            .and_then(|_| stdout.flush())
            .map_err(|e| (request_failed(Op::Write, Cause::from_io(&e)), e.to_string()))
    };
    send(json!({
        "type": "ready",
        "protocol": "kaeru-ibus-stdio-v1",
        "status": bridge.session.status(),
    }))?;
    log(LogEvent::Ready);

    let mut reader = BufReader::new(stdin.lock());
    loop {
        let mut line = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let available = reader
                .fill_buf()
                .map_err(|e| (request_failed(Op::Read, Cause::from_io(&e)), e.to_string()))?;
            if available.is_empty() {
                return Ok(());
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                line.extend_from_slice(&available[..=pos]);
                reader.consume(pos + 1);
                break;
            }
            let n = available.len().min(chunk.len());
            chunk[..n].copy_from_slice(&available[..n]);
            reader.consume(n);
            line.extend_from_slice(&chunk[..n]);
            if line.len() > 16 * 1024 {
                return Err((
                    request_failed(Op::Read, Cause::LineTooLong),
                    "ibus-stdio line exceeds 16 KiB".into(),
                ));
            }
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| {
                (
                    request_failed(Op::Parse, Cause::InvalidCommand),
                    "ibus-stdio input must be UTF-8".into(),
                )
            })?
            .trim();
        if text.is_empty() {
            continue;
        }
        let Some(response) = handle_stdio_command_json(&mut bridge, text)? else {
            return send(json!({"type": "shutdown"}));
        };
        send(response)?;
    }
}

/// Detects whether the Linux host uses a Japanese (JIS 106/109) keyboard layout
/// by inspecting `/etc/default/keyboard` (`XKBLAYOUT`). Returns `"jp"` on JIS hosts
/// so GNOME Wayland preserves the JIS keymap (and the `半角/全角` key as `Zenkaku_Hankaku`
/// instead of falling back to US `grave`), and `"default"` on non-JIS hosts.
pub fn detect_system_xkb_layout() -> &'static str {
    #[cfg(unix)]
    {
        if let Ok(raw) = std::fs::read_to_string("/etc/default/keyboard") {
            for line in raw.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("XKBLAYOUT=") {
                    let val = rest.trim().trim_matches('"').trim_matches('\'');
                    if val.split(',').any(|part| part.trim() == "jp") {
                        return "jp";
                    }
                }
            }
        }
    }
    "default"
}

pub fn component_xml(exec_command: &str) -> String {
    component_xml_with_layout(exec_command, detect_system_xkb_layout())
}

pub fn component_xml_with_layout(exec_command: &str, layout: &str) -> String {
    let version = crate::VERSION;
    let escaped = exec_command
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let escaped_layout = layout
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<component>
  <name>org.freedesktop.IBus.KaeruIme</name>
  <description>Kaeru IME</description>
  <exec>{escaped}</exec>
  <version>{version}</version>
  <author>Kaeru IME</author>
  <license>BSD-3-Clause</license>
  <homepage>https://github.com/yuru-lab/kaeru-ime</homepage>
  <textdomain>kaeru-ime</textdomain>
  <engines>
    <engine>
      <name>kaeru-ime</name>
      <language>ja</language>
      <license>BSD-3-Clause</license>
      <author>Kaeru IME</author>
      <icon>kaeru-settings</icon>
      <icon_prop_key>InputMode</icon_prop_key>
      <symbol>あ</symbol>
      <setup>/usr/bin/kaeru-settings</setup>
      <layout>{escaped_layout}</layout>
      <longname>Kaeru IME</longname>
      <description>Local-first Japanese AI IME</description>
      <rank>0</rank>
    </engine>
  </engines>
</component>
"#
    )
}
