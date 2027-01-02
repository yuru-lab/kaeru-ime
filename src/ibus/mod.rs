//! Unified 3-OS IME controller, JSONL stdio transport, and Linux IBus C-FFI adapter.
mod controller;
mod linux_ffi;
mod lookup_fsm;
mod prediction;
mod protocol;
mod stdio;
#[cfg(test)]
mod tests;

#[cfg(any(windows, test))]
pub(crate) struct PipeSession(String);

#[cfg(any(windows, test))]
impl PipeSession {
    pub fn new(id: u64) -> Self {
        Self(format!("{id}:"))
    }

    pub fn dispatch(
        &self,
        bridge: &mut IbusBridge,
        line: &str,
    ) -> Result<Option<serde_json::Value>, (Cause, String)> {
        stdio::dispatch(bridge, line, &self.0)
    }

    pub fn disconnect(self, bridge: &mut IbusBridge) {
        let ids: Vec<_> = bridge
            .contexts
            .keys()
            .filter(|id| id.starts_with(&self.0))
            .cloned()
            .collect();
        for id in ids {
            bridge.focus_out(&id);
            bridge.contexts.remove(&id);
        }
    }
}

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

fn bridge_failure(op: Op) -> impl FnOnce(String) -> (Cause, String) {
    move |error| {
        let cause = match error.as_str() {
            "reading exceeds 256 characters" => Cause::ReadingTooLong,
            "context exceeds 512 characters" => Cause::ContextTooLong,
            "control characters are not accepted" => Cause::ControlCharacter,
            "stale revision" => Cause::StaleRevision,
            "no active conversion" | "conversion already committed" => Cause::NoActiveConversion,
            "invalid candidate"
            | "invalid candidate index"
            | "candidate is not in this conversion"
            | "invalid or duplicate external candidate"
            | "at most 64 external candidates are supported"
            | "candidates exceed browser prototype limit" => Cause::InvalidCandidate,
            "invalid segment index"
            | "invalid segment state"
            | "invalid segment resize parameters"
            | "segment boundary cannot move further" => Cause::InvalidSegment,
            "deadline exceeded during suffix scoring" => Cause::Deadline,
            "worker queue unavailable" => Cause::WorkerUnavailable,
            _ => Cause::ConversionFailed,
        };
        (request_failed(op, cause), error)
    }
}
