//! The exec WebSocket: connects (TLS with the cluster's settings), upgrades with the
//! `v4.channel.k8s.io` subprotocol, answers pings, reassembles fragmented messages and
//! reads until the apiserver closes the session, the connection ends or the idle timeout
//! passes.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use regex::bytes::Regex;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use super::frame::{
    self, Decoded, OPCODE_BINARY, OPCODE_CLOSE, OPCODE_CONTINUATION, OPCODE_PING, OPCODE_PONG, OPCODE_TEXT,
};
use super::parser::ExecStreamParser;
use crate::data::ExecResult;
use crate::transport::tls;
use crate::{Cluster, KubernetesError, WebSocketError, php};

const SUBPROTOCOL: &str = "v4.channel.k8s.io";

static SWITCHING: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^HTTP/\d(?:\.\d)? 101\b").ok());

/// The largest message (or frame) the exec stream may send (64 MiB).
pub(crate) const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// The most of an upgrade response read before giving up on it (64 KiB).
const MAX_HANDSHAKE_BYTES: usize = 64 * 1024;
/// How long a refused upgrade's body may take to arrive after its headers.
const BODY_TIMEOUT: Duration = Duration::from_secs(5);

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// One exec session.
pub(crate) struct ExecConnection<'a> {
    cluster: &'a Cluster,
    connect_timeout: Duration,
    idle_timeout: Duration,
    socket_timeout: Option<Duration>,
}

impl<'a> ExecConnection<'a> {
    pub(crate) fn new(cluster: &'a Cluster, connect_timeout: Duration, idle_timeout: Duration) -> Self {
        Self {
            cluster,
            connect_timeout,
            idle_timeout,
            socket_timeout: None,
        }
    }

    /// Bounds opening the connection (TCP and TLS) by `timeout`, as the HTTP client's
    /// `connect_timeout` bounds its requests; the upgrade stays bounded by `connect_timeout`.
    pub(crate) fn with_socket_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.socket_timeout = timeout.filter(|timeout| !timeout.is_zero());
        self
    }

    /// Runs the exec request at `path` and returns what it captured.
    pub(crate) async fn send(&self, path: &str) -> Result<ExecResult, KubernetesError> {
        let url = self.cluster.url();
        let parsed = url::Url::parse(url).map_err(|_| WebSocketError::InvalidUrl { url: url.to_owned() })?;
        let Some(host) = parsed.host_str().filter(|host| !host.is_empty()).map(str::to_owned) else {
            return Err(WebSocketError::InvalidUrl { url: url.to_owned() }.into());
        };
        let scheme = parsed.scheme().to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(WebSocketError::UnsupportedScheme { scheme }.into());
        }
        let port = parsed.port().unwrap_or(if scheme == "https" { 443 } else { 80 });
        let prefix = parsed.path().trim_end_matches('/').to_owned();
        let connect = async {
            let open = self.open(&scheme, &host, port);
            let mut socket = match self.socket_timeout {
                Some(timeout) => tokio::time::timeout(timeout, open)
                    .await
                    .map_err(|_| WebSocketError::Connect {
                        host: host.clone(),
                        port,
                        reason: "timed out".to_owned(),
                    })??,
                None => open.await?,
            };
            let leftover = self
                .handshake(&mut socket, &format!("{host}:{port}"), &format!("{prefix}{path}"))
                .await?;
            Ok::<_, KubernetesError>((socket, leftover))
        };
        let (mut socket, leftover) = tokio::time::timeout(self.connect_timeout, connect)
            .await
            .map_err(|_| WebSocketError::Connect {
                host: host.clone(),
                port,
                reason: "timed out".to_owned(),
            })??;
        let result = self.read_stream(&mut socket, leftover).await;
        let _ = socket.shutdown().await;
        result
    }

    async fn open(&self, scheme: &str, host: &str, port: u16) -> Result<Box<dyn Io>, KubernetesError> {
        let unreachable = |reason: String| WebSocketError::Connect {
            host: host.to_owned(),
            port,
            reason,
        };
        let address = host.trim_matches(['[', ']']);
        let tcp = TcpStream::connect((address, port))
            .await
            .map_err(|error| unreachable(error.to_string()))?;
        if scheme == "http" {
            return Ok(Box::new(tcp));
        }
        let config: Arc<rustls::ClientConfig> = tls::client_config(self.cluster).await?;
        let connector = tokio_rustls::TlsConnector::from(config);
        let stream = connector
            .connect(tls::server_name(host)?, tcp)
            .await
            .map_err(|error| unreachable(error.to_string()))?;
        Ok(Box::new(stream))
    }

    async fn handshake(
        &self,
        socket: &mut Box<dyn Io>,
        host_header: &str,
        path: &str,
    ) -> Result<Vec<u8>, KubernetesError> {
        let key = STANDARD.encode(rand::random::<[u8; 16]>());
        let mut request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {SUBPROTOCOL}"
        );
        if let Some(token) = self.cluster.token().await {
            request.push_str("\r\nAuthorization: Bearer ");
            request.push_str(token.expose());
        }
        request.push_str("\r\n\r\n");
        socket.write_all(request.as_bytes()).await.map_err(broken)?;
        let mut response = Vec::new();
        let mut chunk = [0_u8; 1024];
        let end = loop {
            if let Some(end) = find(&response, b"\r\n\r\n") {
                break Some(end);
            }
            if response.len() > MAX_HANDSHAKE_BYTES {
                break None;
            }
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => break None,
                Ok(read) => response.extend_from_slice(&chunk[..read]),
            }
        };
        match end {
            Some(end) if SWITCHING.as_ref().is_some_and(|regex| regex.is_match(&response)) => {
                Ok(response[end + 4..].to_vec())
            }
            Some(end) => {
                // The refusal's body may arrive after its headers: read up to its
                // Content-Length (bounded in size and time) before looking for the message.
                if let Some(length) = content_length(&response[..end]) {
                    let wanted = (end + 4).saturating_add(length).min(MAX_HANDSHAKE_BYTES);
                    let _ = tokio::time::timeout(BODY_TIMEOUT, async {
                        while response.len() < wanted {
                            match socket.read(&mut chunk).await {
                                Ok(0) | Err(_) => break,
                                Ok(read) => response.extend_from_slice(&chunk[..read]),
                            }
                        }
                    })
                    .await;
                }
                Err(self.upgrade_failure(&response, Some(end)).into())
            }
            None => Err(self.upgrade_failure(&response, end).into()),
        }
    }

    /// Why the upgrade failed, without the raw response: the status line, plus the
    /// apiserver's `Status` message unless the cluster redacts errors.
    fn upgrade_failure(&self, response: &[u8], end: Option<usize>) -> WebSocketError {
        static STATUS: LazyLock<Option<Regex>> =
            LazyLock::new(|| Regex::new(r"^HTTP/\d(?:\.\d)? \d{3}(?: [\x20-\x7E]{0,64})?").ok());
        let status = STATUS
            .as_ref()
            .and_then(|regex| regex.find(response))
            .map(|status| String::from_utf8_lossy(status.as_bytes()).trim_end().to_owned());
        let message = match end {
            Some(end) if !self.cluster.redacts_errors() => {
                serde_json::from_slice::<Value>(response.get(end + 4..).unwrap_or_default())
                    .ok()
                    .and_then(|body| body.get("message").and_then(Value::as_str).map(str::to_owned))
                    .filter(|message| !php::trim(message).is_empty())
            }
            _ => None,
        };
        WebSocketError::UpgradeFailed { status, message }
    }

    async fn read_stream(&self, socket: &mut Box<dyn Io>, mut buffer: Vec<u8>) -> Result<ExecResult, KubernetesError> {
        let mut parser = ExecStreamParser::new();
        let mut message: Option<Vec<u8>> = None;
        let mut chunk = vec![0_u8; 8192];
        loop {
            loop {
                let frame = match frame::decode_bounded(&buffer, MAX_MESSAGE_BYTES) {
                    Decoded::Frame(frame) => frame,
                    Decoded::Incomplete => break,
                    Decoded::TooLarge => {
                        return Err(WebSocketError::TooLarge {
                            limit: MAX_MESSAGE_BYTES,
                        }
                        .into());
                    }
                };
                buffer.drain(..frame.consumed);
                match frame.opcode {
                    OPCODE_CLOSE => return Ok(parser.result()),
                    OPCODE_PING => {
                        socket
                            .write_all(&frame::encode(&frame.payload, OPCODE_PONG))
                            .await
                            .map_err(broken)?;
                    }
                    OPCODE_BINARY | OPCODE_TEXT => message = Some(frame.payload),
                    OPCODE_CONTINUATION => {
                        let mut joined = message.take().unwrap_or_default();
                        if joined.len() + frame.payload.len() > MAX_MESSAGE_BYTES {
                            return Err(WebSocketError::TooLarge {
                                limit: MAX_MESSAGE_BYTES,
                            }
                            .into());
                        }
                        joined.extend_from_slice(&frame.payload);
                        message = Some(joined);
                    }
                    _ => {}
                }
                if frame.fin
                    && frame.opcode < OPCODE_CLOSE
                    && let Some(complete) = message.take()
                {
                    parser.feed(&complete)?;
                }
            }
            let read = if self.idle_timeout.is_zero() {
                socket.read(&mut chunk).await
            } else {
                match tokio::time::timeout(self.idle_timeout, socket.read(&mut chunk)).await {
                    Ok(read) => read,
                    // Silence for the idle timeout ends the session with what arrived.
                    Err(_) => return Ok(parser.result()),
                }
            };
            match read {
                Ok(0) | Err(_) => return Ok(parser.result()),
                Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            }
            if buffer.len() > MAX_MESSAGE_BYTES + 14 {
                return Err(WebSocketError::TooLarge {
                    limit: MAX_MESSAGE_BYTES,
                }
                .into());
            }
        }
    }
}

#[allow(clippy::needless_pass_by_value)] // used as `map_err(broken)`
fn broken(error: std::io::Error) -> KubernetesError {
    WebSocketError::Broken {
        reason: error.to_string(),
    }
    .into()
}

/// The `Content-Length` of a response head, when it has one.
fn content_length(head: &[u8]) -> Option<usize> {
    String::from_utf8_lossy(head).lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse().ok())
            .flatten()
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}
