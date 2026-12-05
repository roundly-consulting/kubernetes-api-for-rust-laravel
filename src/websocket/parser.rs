//! Demultiplexes `v4.channel.k8s.io` messages: stdout (1), stderr (2) and the error
//! channel's final status (3), which carries the exit code.

use serde_json::Value;

use crate::data::ExecResult;
use crate::php;

/// stdout.
pub const CHANNEL_STDOUT: u8 = 1;
/// stderr.
pub const CHANNEL_STDERR: u8 = 2;
/// The final status.
pub const CHANNEL_ERROR: u8 = 3;

/// Collects an exec session's output.
#[derive(Debug, Default, Clone)]
pub struct ExecStreamParser {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    error: Vec<u8>,
    status_received: bool,
}

impl ExecStreamParser {
    /// An empty parser.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one message (channel byte + payload).
    pub fn feed(&mut self, message: &[u8]) {
        let Some((channel, payload)) = message.split_first() else {
            return;
        };
        match *channel {
            CHANNEL_STDOUT => self.stdout.extend_from_slice(payload),
            CHANNEL_STDERR => self.stderr.extend_from_slice(payload),
            CHANNEL_ERROR => {
                self.status_received = true;
                self.error.extend_from_slice(payload);
            }
            _ => {}
        }
    }

    /// The captured output so far.
    pub fn result(&self) -> ExecResult {
        ExecResult {
            stdout: String::from_utf8_lossy(&self.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&self.stderr).into_owned(),
            exit_code: self.exit_code(),
        }
    }

    /// `Success` is 0, a non-zero exit code comes from the `ExitCode` cause, any other
    /// failure is 1; no status at all (the stream ended early) is `None`.
    pub fn exit_code(&self) -> Option<i64> {
        if !self.status_received {
            return None;
        }
        let error = String::from_utf8_lossy(&self.error);
        if php::trim(&error).is_empty() {
            return Some(0);
        }
        let status: Value = serde_json::from_str(&error).unwrap_or(Value::Null);
        if status.get("status").and_then(Value::as_str) == Some("Success") {
            return Some(0);
        }
        let causes = status.get("details").and_then(|details| details.get("causes"));
        let causes: Vec<Value> = match causes {
            Some(Value::Array(items)) => items.clone(),
            Some(Value::Object(map)) => map.values().cloned().collect(),
            _ => Vec::new(),
        };
        for cause in causes {
            if cause.get("reason").and_then(Value::as_str) == Some("ExitCode") {
                return Some(
                    cause
                        .get("message")
                        .filter(|message| !message.is_null())
                        .map_or(1, php::int_cast),
                );
            }
        }
        Some(1)
    }
}
