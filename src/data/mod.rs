//! What operations take and return: patches, log options, pages, scale and version answers,
//! minted tokens, watch events, exec results and resolved kubeconfig connections.

mod patch;
mod token;

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

pub use patch::{KubernetesPatch, PatchType};
pub use token::ServiceAccountToken;

use crate::php;
use crate::query::Query;

/// What `exec` captured: stdout, stderr and the exit code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecResult {
    /// Everything the command wrote to stdout.
    pub stdout: String,
    /// Everything the command wrote to stderr.
    pub stderr: String,
    /// The exit code; `None` when the stream ended before the apiserver reported one.
    pub exit_code: Option<i64>,
}

impl ExecResult {
    /// The command finished with exit code 0.
    pub fn successful(&self) -> bool {
        self.exit_code == Some(0)
    }

    /// The command finished and the apiserver reported its exit code.
    pub fn completed(&self) -> bool {
        self.exit_code.is_some()
    }
}

/// A resolved connection: where the apiserver is and how to authenticate (from a kubeconfig
/// file or the pod's service account).
#[derive(Clone, PartialEq, Eq)]
pub struct KubeConfig {
    /// The apiserver URL.
    pub server: String,
    /// The bearer token. Never printed.
    pub token: Option<String>,
    /// The client certificate's path.
    pub client_certificate_path: Option<String>,
    /// The client key's path.
    pub client_key_path: Option<String>,
    /// The CA bundle's path.
    pub certificate_authority_path: Option<String>,
    /// Verify the apiserver's certificate.
    pub verify: bool,
    /// A token file re-read before every request.
    pub token_file: Option<String>,
    /// The context's namespace.
    pub namespace: Option<String>,
}

impl KubeConfig {
    /// A connection to `server` with no credentials.
    pub fn new(server: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            token: None,
            client_certificate_path: None,
            client_key_path: None,
            certificate_authority_path: None,
            verify: true,
            token_file: None,
            namespace: None,
        }
    }

    /// Whether both a client certificate and its key are set.
    pub fn has_client_certificate(&self) -> bool {
        self.client_certificate_path.is_some() && self.client_key_path.is_some()
    }
}

impl fmt::Debug for KubeConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KubeConfig")
            .field("server", &self.server)
            .field("token", &self.token.as_ref().map(|_| "********"))
            .field("client_certificate_path", &self.client_certificate_path)
            .field("client_key_path", &self.client_key_path)
            .field("certificate_authority_path", &self.certificate_authority_path)
            .field("verify", &self.verify)
            .field("token_file", &self.token_file)
            .field("namespace", &self.namespace)
            .finish()
    }
}

/// What `logs()` and `stream_logs()` ask the `/log` subresource for.
///
/// ```
/// use kubernetes_api_for_rust_laravel::data::PodLogOptions;
///
/// let options = PodLogOptions::new().container("app").tail_lines(10).timestamps();
/// assert_eq!(options.to_query().to_query_string(), "container=app&tailLines=10&timestamps=true");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PodLogOptions {
    /// The container (the pod's only one when unset).
    pub container: Option<String>,
    /// Keep the stream open and follow new lines.
    pub follow: bool,
    /// Only the last N lines.
    pub tail_lines: Option<i64>,
    /// Only lines from the last N seconds.
    pub since_seconds: Option<i64>,
    /// Prefix every line with its RFC 3339 timestamp.
    pub timestamps: bool,
    /// The previous, terminated container's logs.
    pub previous: bool,
    /// Stop after N bytes.
    pub limit_bytes: Option<i64>,
}

impl PodLogOptions {
    /// No options.
    pub fn new() -> Self {
        Self::default()
    }

    /// The options `stream_logs()` defaults to: follow.
    pub fn following() -> Self {
        Self::new().follow()
    }

    /// The container.
    #[must_use]
    pub fn container(mut self, container: impl Into<String>) -> Self {
        self.container = Some(container.into());
        self
    }

    /// Follow new lines.
    #[must_use]
    pub fn follow(mut self) -> Self {
        self.follow = true;
        self
    }

    /// Only the last `lines` lines.
    #[must_use]
    pub fn tail_lines(mut self, lines: i64) -> Self {
        self.tail_lines = Some(lines);
        self
    }

    /// Only lines from the last `seconds` seconds.
    #[must_use]
    pub fn since_seconds(mut self, seconds: i64) -> Self {
        self.since_seconds = Some(seconds);
        self
    }

    /// Prefix lines with timestamps.
    #[must_use]
    pub fn timestamps(mut self) -> Self {
        self.timestamps = true;
        self
    }

    /// The previous container's logs.
    #[must_use]
    pub fn previous(mut self) -> Self {
        self.previous = true;
        self
    }

    /// Stop after `bytes` bytes.
    #[must_use]
    pub fn limit_bytes(mut self, bytes: i64) -> Self {
        self.limit_bytes = Some(bytes);
        self
    }

    /// The query string parameters, in the PHP twin's order.
    pub fn to_query(&self) -> Query {
        let mut query = Query::new();
        if let Some(container) = &self.container {
            query = query.with("container", container.as_str());
        }
        if self.follow {
            query = query.with("follow", "true");
        }
        if let Some(lines) = self.tail_lines {
            query = query.with("tailLines", lines);
        }
        if let Some(seconds) = self.since_seconds {
            query = query.with("sinceSeconds", seconds);
        }
        if self.timestamps {
            query = query.with("timestamps", "true");
        }
        if self.previous {
            query = query.with("previous", "true");
        }
        if let Some(bytes) = self.limit_bytes {
            query = query.with("limitBytes", bytes);
        }
        query
    }
}

/// One page of a listing.
#[derive(Debug, Clone)]
pub struct ResourcePage<R> {
    /// The resources on this page.
    pub items: Vec<R>,
    /// The token for the next page (`None` on the last one).
    pub continue_token: Option<String>,
    /// How many items the apiserver says are left.
    pub remaining_item_count: Option<i64>,
}

impl<R> ResourcePage<R> {
    /// Whether another page follows.
    pub fn has_more(&self) -> bool {
        self.continue_token.as_deref().is_some_and(|token| !token.is_empty())
    }
}

/// The `/scale` subresource's answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scale {
    /// The workload's name.
    pub name: String,
    /// Its namespace.
    pub namespace: Option<String>,
    /// The desired replicas (`spec.replicas`).
    pub replicas: i64,
    /// The observed replicas (`status.replicas`).
    pub current_replicas: i64,
    /// The label selector, as a string (`status.selector`).
    pub selector: Option<String>,
    /// The resource version.
    pub resource_version: Option<String>,
}

impl Scale {
    /// Maps a `Scale` payload, as the PHP twin's `Scale::fromResponse`.
    pub fn from_response(payload: &Value) -> Self {
        let section = |key: &str| match payload.get(key) {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        };
        let (metadata, spec, status) = (section("metadata"), section("spec"), section("status"));
        let string = |map: &Map<String, Value>, key: &str| match map.get(key) {
            Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
            _ => None,
        };
        let int = |map: &Map<String, Value>, key: &str| map.get(key).and_then(php::numeric_int).unwrap_or(0);
        Self {
            name: string(&metadata, "name").unwrap_or_default(),
            namespace: string(&metadata, "namespace"),
            replicas: int(&spec, "replicas"),
            current_replicas: int(&status, "replicas"),
            selector: string(&status, "selector"),
            resource_version: string(&metadata, "resourceVersion"),
        }
    }
}

/// The apiserver's `/version`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionInfo {
    /// `1`.
    pub major: String,
    /// `34`.
    pub minor: String,
    /// `v1.34.2`.
    pub git_version: String,
    /// The commit.
    pub git_commit: String,
    /// `clean`.
    pub git_tree_state: String,
    /// The build date.
    pub build_date: String,
    /// The Go version.
    pub go_version: String,
    /// The compiler.
    pub compiler: String,
    /// `linux/arm64`.
    pub platform: String,
}

impl VersionInfo {
    /// Maps the `/version` payload; a missing field is an empty string.
    pub fn from_response(payload: &Map<String, Value>) -> Self {
        let field = |key: &str| payload.get(key).and_then(php::scalar_to_string).unwrap_or_default();
        Self {
            major: field("major"),
            minor: field("minor"),
            git_version: field("gitVersion"),
            git_commit: field("gitCommit"),
            git_tree_state: field("gitTreeState"),
            build_date: field("buildDate"),
            go_version: field("goVersion"),
            compiler: field("compiler"),
            platform: field("platform"),
        }
    }

    /// The info a fake apiserver reports for a `vMAJOR.MINOR.PATCH` string.
    pub fn from_git_version(git_version: &str) -> Self {
        static VERSION: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^v?(\d+)\.(\d+)").ok());
        let captures = VERSION.as_ref().and_then(|regex| regex.captures(git_version));
        let part = |index: usize| {
            captures
                .as_ref()
                .and_then(|captures| captures.get(index))
                .map_or_else(String::new, |part| part.as_str().to_owned())
        };
        Self {
            major: part(1),
            minor: part(2),
            git_version: git_version.to_owned(),
            ..Self::default()
        }
    }
}

/// One change a watch reported.
#[derive(Debug, Clone)]
pub struct WatchEvent<R> {
    /// `ADDED`, `MODIFIED`, `DELETED`, `BOOKMARK`, `ERROR` (`UNKNOWN` when missing).
    pub event_type: String,
    /// The object, as it is now.
    pub object: R,
}

impl<R> WatchEvent<R> {
    /// An `ADDED` event.
    pub fn is_added(&self) -> bool {
        self.event_type == "ADDED"
    }

    /// A `MODIFIED` event.
    pub fn is_modified(&self) -> bool {
        self.event_type == "MODIFIED"
    }

    /// A `DELETED` event.
    pub fn is_deleted(&self) -> bool {
        self.event_type == "DELETED"
    }
}
