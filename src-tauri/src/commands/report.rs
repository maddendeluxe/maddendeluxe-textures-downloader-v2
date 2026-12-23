//! Where install and sync progress goes: the window, or (a headless run started by a launcher)
//! one JSON line per message on standard output.
//!
//! Every progress message is sent as `reporter.emit(event, payload)`, the call the window has,
//! so the install and sync code is the same for both. A line is
//! `{"event":"<event>","payload":<payload>}`; a headless run ends with one `headless-result` line
//! (see headless.rs).

use serde::Serialize;
use std::io::Write;
use tauri::{Emitter, Window};

#[derive(Clone)]
pub enum Reporter {
    /// The window's page listens for the events.
    Window(Window),
    /// A headless run: each message is a line on standard output.
    Lines,
}

impl From<Window> for Reporter {
    fn from(window: Window) -> Self {
        Reporter::Window(window)
    }
}

impl Reporter {
    pub fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) -> Result<(), String> {
        match self {
            Reporter::Window(window) => window.emit(event, payload).map_err(|e| e.to_string()),
            Reporter::Lines => {
                print_line(&event_line(event, &payload));
                Ok(())
            }
        }
    }
}

/// The line for one message.
pub fn event_line<S: Serialize>(event: &str, payload: &S) -> String {
    serde_json::json!({ "event": event, "payload": payload }).to_string()
}

/// Write one line to standard output and flush it at once, so a launcher reading the pipe sees
/// each message when it happens. A closed pipe (the launcher stopped reading) is not an error
/// for the work itself.
pub fn print_line(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize, Clone)]
    struct P {
        stage: String,
        percent: Option<u32>,
    }

    #[test]
    fn a_message_is_one_json_line_with_its_event_and_payload() {
        let line = event_line("install-progress", &P { stage: "downloading".into(), percent: Some(42) });
        assert!(!line.contains('\n'));
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["event"], "install-progress");
        assert_eq!(v["payload"]["stage"], "downloading");
        assert_eq!(v["payload"]["percent"], 42);
    }
}
