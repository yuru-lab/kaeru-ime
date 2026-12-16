//! JSONL stdio protocol server (used by macOS InputMethodKit, CLI, and protocol tests)
//! and IBus component XML generator.
use super::controller::IbusBridge;
use crate::interaction::Session;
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
    History {
        enabled: bool,
    },
    /// Replies `{"type":"live_conversion","enabled":<bool>}` after re-reading a changed
    /// `config.json`. Only this one value: the Windows pipe shares this handler, so the reply must
    /// never carry the rest of the user's config (user dictionary, paths).
    GetLiveConversion,
    /// Saves `live_conversion_enabled` to `config.json` (the macOS input menu's ライブ変換 item);
    /// replies like `get_live_conversion`, or `{"type":"error","error":...}` changing nothing.
    SetLiveConversion {
        enabled: bool,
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
) -> Result<Option<Value>, String> {
    let cmd: StdioCommand =
        serde_json::from_str(text).map_err(|e| format!("invalid ibus-stdio command: {e}"))?;
    let response = match cmd {
        StdioCommand::ImeKeyEvent {
            context_id,
            key,
            mods,
        } => serde_json::to_value(bridge.process_ime_key(&context_id, key, mods)?).unwrap(),
        StdioCommand::KeyEvent {
            context_id,
            keyval,
            keycode,
            state,
        } => serde_json::to_value(bridge.process_key_event(
            &context_id,
            keyval,
            keycode,
            state,
        )?)
        .unwrap(),
        StdioCommand::Poll { context_id } => {
            serde_json::to_value(bridge.poll(&context_id)?).unwrap()
        }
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
        } => serde_json::to_value(bridge.set_content_type(&context_id, purpose, hints)).unwrap(),
        StdioCommand::SetSurroundingText {
            context_id,
            text,
            cursor_pos,
        } => {
            bridge.set_surrounding_text(&context_id, &text, cursor_pos);
            json!({"type": "surrounding_ok"})
        }
        StdioCommand::CandidateClicked { context_id, index } => {
            serde_json::to_value(bridge.candidate_clicked(&context_id, index)?).unwrap()
        }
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
        StdioCommand::Reconvert { context_id, text } => {
            serde_json::to_value(bridge.reconvert(&context_id, &text)?).unwrap()
        }
        StdioCommand::History { enabled } => {
            bridge.session.engine.set_history(enabled);
            json!({
                "type": "history",
                "enabled": bridge.session.engine.history_enabled(),
                "entries": bridge.session.engine.history_len(),
            })
        }
        StdioCommand::GetLiveConversion => live_conversion_reply(bridge.live_conversion_enabled()),
        StdioCommand::SetLiveConversion { enabled } => match bridge.set_live_conversion(enabled) {
            Ok(enabled) => live_conversion_reply(enabled),
            // A reply, not `Err`: `Err` ends the `ibus-stdio` session. Same shape as tsf_server's.
            Err(error) => json!({"type": "error", "error": error}),
        },
        StdioCommand::Status => bridge.session.status(),
        StdioCommand::Shutdown => return Ok(None),
    };
    Ok(Some(response))
}

fn live_conversion_reply(enabled: bool) -> Value {
    json!({"type": "live_conversion", "enabled": enabled})
}

pub fn run_stdio(session: Session) -> Result<(), String> {
    run_stdio_inner(IbusBridge::new(session))
}

pub fn run_stdio_with_user_config(session: Session) -> Result<(), String> {
    run_stdio_inner(IbusBridge::new_with_user_config(session))
}

fn run_stdio_inner(mut bridge: IbusBridge) -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let ready = json!({
        "type": "ready",
        "protocol": "kaeru-ibus-stdio-v1",
        "status": bridge.session.status(),
    });
    writeln!(stdout, "{ready}").map_err(|e| e.to_string())?;
    stdout.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stdin.lock());
    loop {
        let mut line = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let available = reader.fill_buf().map_err(|e| e.to_string())?;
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
                return Err("ibus-stdio line exceeds 16 KiB".into());
            }
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| "ibus-stdio input must be UTF-8")?
            .trim();
        if text.is_empty() {
            continue;
        }
        let Some(response) = handle_stdio_command_json(&mut bridge, text)? else {
            writeln!(stdout, "{}", json!({"type": "shutdown"})).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
            return Ok(());
        };
        writeln!(stdout, "{response}").map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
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
  <version>0.1.1</version>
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

