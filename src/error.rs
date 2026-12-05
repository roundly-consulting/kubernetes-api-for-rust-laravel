//! The crate's error.
//!
//! The messages are the PHP twin's exception messages, word for word (pinned by the
//! `errors.json` golden), with PHP method names spelled the Rust way (`set_name()` for
//! `setName()`). They are operator-facing, so they stay English. None of them ever carries a
//! bearer token, a private key or an apiserver response body.

use std::fmt;
use std::sync::LazyLock;
use std::time::Duration;

use bytes::Bytes;
use http::HeaderMap;
use http_client_rate_limits_for_rust_laravel::RateLimitError;
use package_toolkit_for_rust_laravel::retry_after::RetryAfter;
use regex::Regex;
use serde_json::Value;

use crate::php;

/// Everything that can go wrong talking to a cluster.
#[derive(Debug, thiserror::Error, laravel::errors::Status)]
pub enum KubernetesError {
    /// The apiserver answered with an error status (or a redirect, or an answer that can't be
    /// read). [`ApiError`] keeps the status, `reason`, `message` and `details`.
    #[error(transparent)]
    #[status(502)]
    Api(#[from] ApiError),

    /// The cluster has no URL to send to.
    #[error("No cluster URL configured for {}.", cluster.as_ref().map_or_else(|| "this ad-hoc cluster".to_owned(), |name| format!("cluster '{name}'")))]
    #[status(500)]
    MissingUrl {
        /// The cluster's name (`None` for an ad-hoc cluster).
        cluster: Option<String>,
    },

    /// A resource with no cluster to send through.
    #[error("{resource} is not bound to a cluster. Resolve it through kubernetes() or call set_cluster().")]
    #[status(500)]
    Unbound {
        /// The resource's kind.
        resource: String,
    },

    /// No cluster of this name is configured or registered.
    #[error("No cluster '{name}' definition found.")]
    #[status(500)]
    ClusterNotFound {
        /// The name asked for.
        name: String,
    },

    /// The request needs the resource's name.
    #[error("A resource name is required for this request: call set_name() first.")]
    #[status(422)]
    MissingName,

    /// A resource name a registered accessor can't use.
    #[error(
        "'{name}' cannot be used as a resource name: it is not a valid method name or a Cluster method already answers it."
    )]
    #[status(500)]
    UnusableName {
        /// The name given.
        name: String,
    },

    /// A resource name nothing is registered under.
    #[error("'{name}' is neither a resource class nor a registered resource name.")]
    #[status(500)]
    UnknownResource {
        /// The name given.
        name: String,
    },

    /// A path segment, label or rule that isn't valid (never sent, so it can't reach another
    /// path or selector).
    #[error("{} is not a valid {what}.", php::var_export(value))]
    #[status(422)]
    InvalidSegment {
        /// What the value was meant to be (`resource name`, `namespace`, `label key`, …).
        what: &'static str,
        /// The value given.
        value: String,
    },

    /// A resource name that isn't a string at all (`metadata.name: 42`).
    #[error("{given_type} is not a valid {what}.")]
    #[status(422)]
    InvalidSegmentType {
        /// What the value was meant to be.
        what: &'static str,
        /// PHP's `get_debug_type` of the value (`int`, `float`, `bool`, `array`).
        given_type: &'static str,
    },

    /// A `ServiceAccount` subject on a `ClusterRoleBinding` without a namespace.
    #[error("The ServiceAccount subject '{name}' needs a namespace on a ClusterRoleBinding.")]
    #[status(422)]
    SubjectNeedsNamespace {
        /// The service account's name.
        name: String,
    },

    /// A token request that can't be sent.
    #[error("{0}")]
    #[status(422)]
    TokenRequest(TokenRequestProblem),

    /// A resource seeded into the fake without `metadata.name`.
    #[error("Every {resource} seeded into the fake needs metadata.name.")]
    #[status(500)]
    SeedWithoutName {
        /// The resource's kind.
        resource: String,
    },

    /// The client is scoped to one namespace and was asked to leave it.
    #[error("This client is scoped to namespace '{scope}' and refuses {}.", violation.describe())]
    #[status(403)]
    NamespaceScope {
        /// The namespace the client is scoped to.
        scope: String,
        /// What it was asked to do.
        violation: ScopeViolation,
    },

    /// The client-side budget for the cluster is spent and waiting would pass the max wait.
    #[error("Rate limit for cluster [{cluster}] exceeded. Retry in {retry_after_seconds} second(s).")]
    #[status(429)]
    RateLimitExceeded {
        /// The cluster's name, or its endpoint key for an ad-hoc cluster.
        cluster: String,
        /// Seconds until a slot frees up, rounded up.
        retry_after_seconds: u64,
    },

    /// The rate limiter failed (its store, its configuration).
    #[error(transparent)]
    #[status(500)]
    RateLimits(RateLimitError),

    /// Rate limits are on, but `http-client-rate-limits` isn't registered.
    #[error(
        "Kubernetes rate limits need HttpClientRateLimitsServiceProvider: register it, or turn them off with KUBERNETES_RATELIMIT_ENABLED=false."
    )]
    #[status(500)]
    RateLimitsUnavailable,

    /// No answer from the apiserver (connection refused, TLS failure, timeout).
    #[error("Could not reach the apiserver: {0}")]
    #[status(502)]
    Connection(#[source] laravel::http::client::Error),

    /// The TLS settings (CA bundle, client certificate or key) can't be used.
    #[error("Unable to set up TLS for the apiserver: {reason}")]
    #[status(500)]
    Tls {
        /// Why (never a key's contents).
        reason: String,
    },

    /// The apiserver didn't answer in full within the request timeout.
    #[error("The apiserver did not answer within {} ms.", after.as_millis())]
    #[status(504)]
    TimedOut {
        /// The timeout.
        after: Duration,
    },

    /// A stream from the apiserver failed part way.
    #[error("The stream from the apiserver broke off: {reason}")]
    #[status(502)]
    StreamBroken {
        /// Why.
        reason: String,
    },

    /// An answer bigger than the crate accepts.
    #[error("The apiserver's answer is larger than {limit} bytes.")]
    #[status(502)]
    TooLarge {
        /// The limit, in bytes.
        limit: usize,
    },

    /// A kubeconfig, in-cluster or PEM problem.
    #[error(transparent)]
    #[status(500)]
    KubeConfig(#[from] KubeConfigError),

    /// An `exec` WebSocket problem.
    #[error(transparent)]
    #[status(502)]
    WebSocket(#[from] WebSocketError),

    /// The fake was told the cluster can't be reached ([`KubernetesFake::unreachable`](crate::KubernetesFake::unreachable)).
    #[error("Kubernetes fake: cluster {cluster} is unreachable.")]
    #[status(503)]
    Unreachable {
        /// The cluster's name (`ad-hoc` for an unnamed one).
        cluster: String,
    },

    /// The integration-test guard refused the target cluster.
    #[error("{0}")]
    #[status(500)]
    IntegrationGuard(String),

    /// The operation needs a running Laravel application (its HTTP client and configuration).
    #[error(
        "The Kubernetes client needs a running Laravel application: call it from inside the app (a handler, job, command or test)."
    )]
    #[status(500)]
    NoApplication,
}

impl KubernetesError {
    /// The [`ApiError`] when the apiserver answered with an error.
    pub fn api(&self) -> Option<&ApiError> {
        match self {
            Self::Api(error) => Some(error),
            _ => None,
        }
    }

    /// Whether the apiserver said `404 Not Found`.
    pub fn is_not_found(&self) -> bool {
        self.api().is_some_and(|error| error.status() == 404)
    }

    /// Whether the apiserver couldn't be reached (PHP: `ConnectionException`).
    pub fn is_connection(&self) -> bool {
        matches!(
            self,
            Self::Connection(_) | Self::Unreachable { .. } | Self::StreamBroken { .. } | Self::TimedOut { .. }
        )
    }

    pub(crate) fn segment(what: &'static str, value: impl Into<String>) -> Self {
        Self::InvalidSegment {
            what,
            value: value.into(),
        }
    }

    pub(crate) fn scope(scope: &str, violation: ScopeViolation) -> Self {
        Self::NamespaceScope {
            scope: scope.to_owned(),
            violation,
        }
    }
}

impl RetryAfter for KubernetesError {
    fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimitExceeded {
                retry_after_seconds, ..
            } => Some(Duration::from_secs(*retry_after_seconds)),
            Self::RateLimits(error) => error.retry_after(),
            _ => None,
        }
    }
}

/// What a namespace-scoped client was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeViolation {
    /// Use another namespace.
    Rescope {
        /// The namespace asked for.
        requested: String,
    },
    /// List across all namespaces.
    AllNamespaces,
    /// Drop the namespace from a namespaced resource.
    IgnoringNamespaces,
}

impl ScopeViolation {
    fn describe(&self) -> String {
        match self {
            Self::Rescope { requested } => format!("namespace '{requested}'"),
            Self::AllNamespaces => "to list across all namespaces".to_owned(),
            Self::IgnoringNamespaces => "to drop the namespace from a namespaced resource".to_owned(),
        }
    }
}

/// Why a `TokenRequest` can't be sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenRequestProblem {
    /// The service account has no name.
    #[error("Name the service account before requesting a token: set_name().")]
    Unnamed,
    /// A dry run mints nothing.
    #[error("A dry-run TokenRequest mints no token: call request_token() without dry_run().")]
    DryRun,
    /// A blank audience.
    #[error("Every token audience must be a non-empty string.")]
    BlankAudience,
    /// Shorter than the apiserver's minimum.
    #[error("A token must live at least 600 seconds (the apiserver minimum), {given} given.")]
    TooShort {
        /// The lifetime asked for, in seconds.
        given: i64,
    },
    /// Bound to a kind a token can't be bound to.
    #[error("A token can be bound to a Pod, Secret or Node, not a {kind}.")]
    UnbindableKind {
        /// The kind given.
        kind: String,
    },
    /// Bound to an object without a name and uid.
    #[error("Bind a token to an existing {kind}, with metadata.name and metadata.uid: find() it first.")]
    UnresolvedObject {
        /// The kind given.
        kind: String,
    },
}

/// A kubeconfig, in-cluster or temp-file problem. Messages never quote a credential.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KubeConfigError {
    /// No kubeconfig file there.
    #[error("Kubeconfig not found at {path}.")]
    NotFound {
        /// The path (or the `KUBECONFIG` paths, comma separated).
        path: String,
    },
    /// The file can't be read.
    #[error("Unable to read kubeconfig at {path}.")]
    Unreadable {
        /// The path.
        path: String,
    },
    /// Not YAML the reader understands.
    #[error("Kubeconfig at {path} is not valid YAML{}.", line.map_or_else(String::new, |line| format!(" (line {line})")))]
    InvalidYaml {
        /// The path.
        path: String,
        /// The line the parser stopped at.
        line: Option<usize>,
    },
    /// No context asked for and no `current-context`.
    #[error("No context specified and kubeconfig has no current-context.")]
    NoContext,
    /// A named entry that isn't there.
    #[error("No '{name}' entry found under '{section}' in kubeconfig.")]
    MissingEntry {
        /// The name looked for.
        name: String,
        /// `contexts`, `clusters` or `users`.
        section: String,
    },
    /// A cluster entry without `server`.
    #[error("Cluster '{cluster}' has no server URL.")]
    NoServer {
        /// The cluster's name.
        cluster: String,
    },
    /// A user authenticating some unsupported way.
    #[error(
        "User '{user}' authenticates with {method}, which is not supported: use a token, a tokenFile or a client certificate."
    )]
    UnsupportedAuthentication {
        /// The user's name.
        user: String,
        /// `an exec credential plugin`, `an auth provider` or `a username and password`.
        method: &'static str,
    },
    /// A `tokenFile` that can't be read or is blank.
    #[error("User '{user}' has a tokenFile that cannot be read: {path}.")]
    TokenFileUnreadable {
        /// The user's name.
        user: String,
        /// The file.
        path: String,
    },
    /// An `insecure-skip-tls-verify` that isn't a boolean.
    #[error("Cluster '{cluster}' has an invalid insecure-skip-tls-verify value [{value}]: use true or false.")]
    InvalidInsecureSkipTlsVerify {
        /// The cluster's name.
        cluster: String,
        /// The value given.
        value: String,
    },
    /// A `*-data` key that isn't base64.
    #[error("Invalid base64 in kubeconfig '{key}'.")]
    InvalidBase64 {
        /// The key.
        key: String,
    },
    /// A PEM temp file couldn't be created or written.
    #[error("Unable to {action} temp file for kubeconfig PEM.")]
    TempFile {
        /// `create` or `write`.
        action: &'static str,
    },
    /// Not inside a pod.
    #[error("Not running in-cluster: KUBERNETES_SERVICE_HOST/PORT are not set.")]
    NotInCluster,
    /// No service-account token file.
    #[error("Service-account token not found at {path}.")]
    TokenNotFound {
        /// The path.
        path: String,
    },
    /// A blank service-account token.
    #[error("Service-account token is empty.")]
    TokenEmpty,
    /// No service-account CA file.
    #[error("Service-account CA certificate not found at {path}.")]
    CaNotFound {
        /// The path.
        path: String,
    },
}

/// An `exec` WebSocket problem. Messages never carry the raw upgrade response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebSocketError {
    /// The cluster URL has no host.
    #[error("Invalid cluster URL: {url}")]
    InvalidUrl {
        /// The URL.
        url: String,
    },
    /// Not `http` or `https`.
    #[error("Unsupported cluster URL scheme for exec: {scheme}")]
    UnsupportedScheme {
        /// The scheme.
        scheme: String,
    },
    /// The connection (or its TLS handshake) failed.
    #[error("Unable to connect to {host}:{port}: {reason}")]
    Connect {
        /// The host.
        host: String,
        /// The port.
        port: u16,
        /// Why.
        reason: String,
    },
    /// The apiserver refused the upgrade.
    #[error("WebSocket upgrade failed: {}{}", status.as_deref().unwrap_or("no valid HTTP response"), message.as_ref().map_or_else(String::new, |message| format!(": {message}")))]
    UpgradeFailed {
        /// The status line (`HTTP/1.1 403 Forbidden`), when there was one.
        status: Option<String>,
        /// The apiserver's `Status` message (left out with redacted errors).
        message: Option<String>,
    },
    /// A message bigger than the crate accepts.
    #[error("The exec stream sent a message larger than {limit} bytes.")]
    TooLarge {
        /// The limit, in bytes.
        limit: usize,
    },
    /// An exec session's output (stdout, stderr and the status together) grew past the limit.
    #[error("The exec output exceeded {limit} bytes.")]
    OutputTooLarge {
        /// The limit, in bytes.
        limit: usize,
    },
    /// The socket failed part way.
    #[error("The exec stream broke off: {reason}")]
    Broken {
        /// Why.
        reason: String,
    },
}

/// Why the error message isn't the apiserver's.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Explicit {
    Redirect { target: String },
    Malformed { what: String },
}

/// The apiserver answered with an error status, a redirect, or an answer that can't be used.
///
/// The message is the apiserver's `Status` message (`pods "web" already exists`), or
/// `Kubernetes API request failed: HTTP 502 [reason]` without one, or `HTTP 409 AlreadyExists`
/// for a cluster with redacted errors. It never carries the raw body, and `Debug` never shows
/// it either.
#[derive(Clone, thiserror::Error)]
#[error("{}", self.message())]
pub struct ApiError {
    status: u16,
    headers: HeaderMap,
    body: Bytes,
    redacted: bool,
    explicit: Option<Explicit>,
}

impl fmt::Debug for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiError")
            .field("status", &self.status)
            .field("reason", &self.reason())
            .field("message", &self.message())
            .finish_non_exhaustive()
    }
}

impl ApiError {
    pub(crate) fn new(status: u16, headers: HeaderMap, body: Bytes, redacted: bool) -> Self {
        Self {
            status,
            headers,
            body,
            redacted,
            explicit: None,
        }
    }

    /// A `3xx` the client didn't follow.
    pub(crate) fn redirect(status: u16, headers: HeaderMap, base: &str) -> Self {
        let location = headers
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let target = if location.is_empty() {
            "without a Location".to_owned()
        } else {
            format!("to {}", origin_of(location, base))
        };
        Self {
            explicit: Some(Explicit::Redirect { target }),
            ..Self::new(status, headers, Bytes::new(), false)
        }
    }

    /// An answer that doesn't have the shape the operation needs.
    pub(crate) fn malformed(status: u16, headers: HeaderMap, body: Bytes, what: &str) -> Self {
        Self {
            explicit: Some(Explicit::Malformed { what: what.to_owned() }),
            ..Self::new(status, headers, body, false)
        }
    }

    /// The HTTP status.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The response headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// The `Status` reason (`AlreadyExists`), when it is a plain token.
    pub fn reason(&self) -> Option<String> {
        static TOKEN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9]{0,63}$").ok());
        match self.json().as_ref().and_then(|json| json.get("reason")) {
            Some(Value::String(reason)) if TOKEN.as_ref().is_some_and(|token| token.is_match(reason)) => {
                Some(reason.clone())
            }
            _ => None,
        }
    }

    /// The `Status` message, when it isn't blank.
    pub fn api_message(&self) -> Option<String> {
        match self.json().as_ref().and_then(|json| json.get("message")) {
            Some(Value::String(message)) if !message.trim().is_empty() => Some(message.clone()),
            _ => None,
        }
    }

    /// The `Status` details (`{"name": "web", "causes": [...]}`), or `[]` when there are none
    /// (PHP's empty array).
    pub fn details(&self) -> Value {
        match self.json().as_ref().and_then(|json| json.get("details")) {
            Some(details @ (Value::Object(_) | Value::Array(_))) => details.clone(),
            _ => Value::Array(Vec::new()),
        }
    }

    /// Whether the apiserver said `404 Not Found`.
    pub fn is_not_found(&self) -> bool {
        self.status == 404
    }

    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    fn message(&self) -> String {
        match &self.explicit {
            Some(Explicit::Redirect { target }) => format!(
                "Kubernetes API request was redirected (HTTP {} {target}) and the redirect was not followed. The apiserver never redirects: fix the cluster URL, or opt in with with_redirects() / follow_redirects.",
                self.status
            ),
            Some(Explicit::Malformed { what }) => {
                format!(
                    "Malformed {what} response from the Kubernetes API (HTTP {}).",
                    self.status
                )
            }
            None => {
                let status = match self.reason() {
                    Some(reason) => format!("HTTP {} {reason}", self.status),
                    None => format!("HTTP {}", self.status),
                };
                if self.redacted {
                    return status;
                }
                self.api_message()
                    .unwrap_or_else(|| format!("Kubernetes API request failed: {status}"))
            }
        }
    }
}

/// The scheme, host and port of a redirect target, resolved against the cluster URL.
fn origin_of(location: &str, base: &str) -> String {
    static SCHEME: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*$").ok());
    static HOST: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^(?:[a-z0-9.-]+|\[[0-9a-f:.]+\])$").ok());
    let unparseable = || "an unparseable location".to_owned();
    let resolved = match url::Url::parse(base) {
        Ok(base) => base.join(location),
        Err(_) => url::Url::parse(location),
    };
    let Ok(uri) = resolved else {
        return unparseable();
    };
    let scheme = uri.scheme().to_ascii_lowercase();
    let host = uri.host_str().unwrap_or("");
    if !SCHEME.as_ref().is_some_and(|regex| regex.is_match(&scheme))
        || !HOST.as_ref().is_some_and(|regex| regex.is_match(host))
    {
        return unparseable();
    }
    match uri.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}
