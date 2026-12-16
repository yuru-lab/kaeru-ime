//! Unified 3-OS IME controller, JSONL stdio transport, and Linux IBus C-FFI adapter.
mod controller;
mod linux_ffi;
mod protocol;
mod stdio;
#[cfg(test)]
mod tests;

pub use controller::{IbusBridge, ImeController};
pub use linux_ffi::run_ibus_daemon_component;
pub use protocol::*;
pub use stdio::{
    component_xml, component_xml_with_layout, detect_system_xkb_layout, handle_stdio_command_json,
    run_stdio,
};

use crate::diag_log::{log, Cause, LogEvent, Op};

pub(crate) fn request_failed(op: Op, cause: Cause) -> Cause {
    log(LogEvent::RequestFailed { op, cause });
    cause
}
