//! Demultiplexes `v4.channel.k8s.io` messages: stdout (1), stderr (2) and the error
//! channel's final status (3), which carries the exit code.

use serde_json::Value;

use crate::data::ExecResult;
use crate::error::WebSocketError;
use crate::php;

/// stdout.
pub const CHANNEL_STDOUT: u8 = 1;
/// stderr.
pub const CHANNEL_STDERR: u8 = 2;
/// The final status.
pub const CHANNEL_ERROR: u8 = 3;

/// The most output one exec session may collect (stdout, stderr and the status together):
/// the HTTP body cap, 256 MiB.
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024 * 1024;

/// Collects an exec session's output, at most a limit in all.
#[derive(Debug, Clone)]
pub struct ExecStreamParser {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    error: Vec<u8>,
    status_received: bool,
    limit: usize,
}

impl Default for ExecStreamParser {
    fn default() -> Self {
        Self::with_limit(MAX_OUTPUT_BYTES)
    }
}

impl ExecStreamParser {
    /// An empty parser that collects at most [`MAX_OUTPUT_BYTES`].
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty parser that collects at most `limit` bytes.
    pub fn with_limit(limit: usize) -> Self {
        Self {
            stdout: Vec::new(),
            stderr: Vec::new(),
            error: Vec::new(),
            status_received: false,
            limit,
        }
    }

    /// Feeds one message (channel byte + payload).
    ///
    /// # Errors
    ///
    /// [`WebSocketError::OutputTooLarge`] when the output would grow past the limit (a chatty
    /// command or a hostile apiserver); nothing of the message is kept.
    pub fn feed(&mut self, message: &[u8]) -> Result<(), WebSocketError> {
        let Some((channel, payload)) = message.split_first() else {
            return Ok(());
        };
        let collected = self.stdout.len() + self.stderr.len() + self.error.len();
        if matches!(*channel, CHANNEL_STDOUT | CHANNEL_STDERR | CHANNEL_ERROR) && collected + payload.len() > self.limit
        {
            return Err(WebSocketError::OutputTooLarge { limit: self.limit });
        }
        match *channel {
            CHANNEL_STDOUT => self.stdout.extend_from_slice(payload),
            CHANNEL_STDERR => self.stderr.extend_from_slice(payload),
            CHANNEL_ERROR => {
                self.status_received = true;
                self.error.extend_from_slice(payload);
            }
            _ => {}
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_output_is_bounded_in_all_not_only_per_message() {
        let mut parser = ExecStreamParser::with_limit(1024);
        let chunk = [&[CHANNEL_STDOUT][..], &[b'x'; 400]].concat();
        parser.feed(&chunk).unwrap();
        parser.feed(&[&[CHANNEL_STDERR][..], &[b'y'; 400]].concat()).unwrap();
        let error = parser.feed(&chunk).unwrap_err();
        assert!(matches!(error, WebSocketError::OutputTooLarge { limit: 1024 }));
        assert_eq!(error.to_string(), "The exec output exceeded 1024 bytes.");
        assert_eq!(parser.result().stdout.len(), 400);
        // Messages on other channels carry no output and are ignored.
        parser.feed(&[&[9][..], &[b'z'; 4096]].concat()).unwrap();
        assert_eq!(ExecStreamParser::new().limit, MAX_OUTPUT_BYTES);
    }
}
