//! The `kubernetes` settings, with the PHP twin's environment variables.
//!
//! The default cluster (`clusters.default` in PHP) reads `KUBERNETES_SOURCE`, `KUBERNETES_URL`,
//! `KUBERNETES_TOKEN`, …; more clusters, the request timeout, global redirects, the Traefik
//! group and custom resources are set in code, as they are file-only in PHP:
//!
//! ```no_run
//! use kubernetes_api_for_rust_laravel::{ClusterConfig, KubernetesConfig};
//!
//! let app = laravel::Application::configure().with_config(|config, _| {
//!     let kubernetes = config.section_mut::<KubernetesConfig>();
//!     kubernetes.clusters.insert("staging".into(), ClusterConfig::url("https://k8s.staging:6443").namespace("apps"));
//! });
//! ```
//!
//! Every value is checked when the application starts: a junk boolean, number or source stops
//! the boot with the variable's name, instead of misbehaving at the first request.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use http_client_rate_limits_for_rust_laravel::Timespan;
use laravel::config::Section;
use laravel::context::Context;
use package_toolkit_for_rust_laravel::config::{ConfigValueError, Ranged, Secret};

use crate::ResourceType;

/// The bundled Traefik CRD group (Traefik v3).
pub const DEFAULT_TRAEFIK_GROUP: &str = "traefik.io/v1alpha1";

/// The `kubernetes` section.
#[derive(Clone, Debug, Section)]
#[allow(clippy::struct_excessive_bools)] // the PHP twin\'s flags, one setting each
pub struct KubernetesConfig {
    /// The cluster the shortcuts and `kubernetes:ping` use (`KUBERNETES_CLUSTER`, `default`).
    #[env("KUBERNETES_CLUSTER", default = "default")]
    pub default: String,

    /// Where the default cluster's connection comes from (`KUBERNETES_SOURCE`: `url`,
    /// `kubeconfig` or `in-cluster`).
    #[env("KUBERNETES_SOURCE", default = ClusterSource::Url)]
    pub source: ClusterSource,
    /// The apiserver URL (`KUBERNETES_URL`).
    #[env("KUBERNETES_URL")]
    pub url: Option<String>,
    /// The bearer token (`KUBERNETES_TOKEN`). Never printed.
    #[env("KUBERNETES_TOKEN")]
    pub token: Option<Secret>,
    /// The client certificate's path (`KUBERNETES_CLIENT_CERTIFICATE`).
    #[env("KUBERNETES_CLIENT_CERTIFICATE")]
    pub certificate: Option<String>,
    /// The client key's path (`KUBERNETES_CLIENT_KEY`).
    #[env("KUBERNETES_CLIENT_KEY")]
    pub private_key: Option<String>,
    /// The CA bundle's path (`KUBERNETES_CA_CERTIFICATE`).
    #[env("KUBERNETES_CA_CERTIFICATE")]
    pub ca_certificate: Option<String>,
    /// Verify the apiserver's certificate (`KUBERNETES_VERIFY_SSL`, `true`).
    #[env("KUBERNETES_VERIFY_SSL", default = true)]
    pub verify: bool,
    /// The kubeconfig file; unset: every `KUBECONFIG` file merged, or `~/.kube/config`
    /// (`KUBERNETES_KUBECONFIG`).
    #[env("KUBERNETES_KUBECONFIG")]
    pub kubeconfig: Option<String>,
    /// The kubeconfig context; unset: `current-context` (`KUBERNETES_CONTEXT`).
    #[env("KUBERNETES_CONTEXT")]
    pub context: Option<String>,
    /// The default namespace; unset: the kubeconfig context's, else `default`
    /// (`KUBERNETES_NAMESPACE`).
    #[env("KUBERNETES_NAMESPACE")]
    pub namespace: Option<String>,
    /// The field manager sent with every write, and the user agent (`KUBERNETES_MANAGER`).
    #[env("KUBERNETES_MANAGER")]
    pub manager: Option<String>,
    /// Follow HTTP redirects (`KUBERNETES_FOLLOW_REDIRECTS`, `false`).
    #[env("KUBERNETES_FOLLOW_REDIRECTS", default = false)]
    pub follow_redirects: bool,
    /// Cut error messages to status and reason (`KUBERNETES_REDACT_ERRORS`, `false`).
    #[env("KUBERNETES_REDACT_ERRORS", default = false)]
    pub redact_errors: bool,

    /// More named clusters (code only). An entry named `default` replaces the one above.
    pub clusters: BTreeMap<String, ClusterConfig>,

    /// The timeout of an ordinary request, body included (code only; unset: 5 seconds, zero:
    /// none). For a watch or a log stream it bounds connecting and the response headers.
    pub timeout: Option<Duration>,
    /// Follow redirects on every cluster that doesn't opt in itself (code only).
    pub allow_redirects: bool,
    /// Extra headers sent with every apiserver request (code only; PHP's `client.options.headers`).
    /// They never replace the ones the client sets itself (authorization, user agent, content
    /// type).
    pub headers: BTreeMap<String, String>,
    /// The proxy every HTTP apiserver request goes through, such as `http://proxy.internal:3128`
    /// (code only; PHP's `client.options.proxy`). Unset or blank: the HTTP client's default.
    /// `exec` opens its WebSocket directly and doesn't use it, as in PHP.
    pub proxy: Option<String>,
    /// How long connecting may take (code only; PHP's `client.options.connect_timeout`), `exec`'s
    /// WebSocket included. Unset: bounded only by `timeout` (`exec`: 30 seconds).
    pub connect_timeout: Option<Duration>,
    /// Seconds of silence after which a watch or log stream ends cleanly; 0 waits forever
    /// (`KUBERNETES_STREAM_TIMEOUT`, 0 to 86400).
    #[env("KUBERNETES_STREAM_TIMEOUT", default = "0")]
    pub stream_timeout: Ranged<0, 86_400>,

    /// Throttle apiserver requests on the client (`KUBERNETES_RATELIMIT_ENABLED`, `true`).
    #[env("KUBERNETES_RATELIMIT_ENABLED", default = true)]
    pub rate_limit_enabled: bool,
    /// Whose budget the requests count against (`KUBERNETES_RATELIMIT_OWNER`, `app`).
    #[env("KUBERNETES_RATELIMIT_OWNER", default = "app")]
    pub rate_limit_owner: String,
    /// Requests per window (`KUBERNETES_RATELIMIT`, 400).
    #[env("KUBERNETES_RATELIMIT", default = "400")]
    pub rate_limit: Ranged<1, { u32::MAX as i64 }>,
    /// The window (`KUBERNETES_RATELIMIT_TIMESPAN`: second, minute, hour, day).
    #[env("KUBERNETES_RATELIMIT_TIMESPAN", default = Timespan::Minute)]
    pub rate_limit_timespan: Timespan,
    /// Honour the apiserver's `Retry-After` (`KUBERNETES_RATELIMIT_ADAPTIVE`, `true`).
    #[env("KUBERNETES_RATELIMIT_ADAPTIVE", default = true)]
    pub rate_limit_adaptive: bool,
    /// The longest wait for a slot in ms; unset: wait (`KUBERNETES_RATELIMIT_MAX_WAIT`).
    #[env("KUBERNETES_RATELIMIT_MAX_WAIT")]
    pub rate_limit_max_wait: Option<u64>,
    /// A random extra wait in ms (`KUBERNETES_RATELIMIT_JITTER`).
    #[env("KUBERNETES_RATELIMIT_JITTER")]
    pub rate_limit_jitter: Option<u64>,

    /// The Traefik CRD group (code only; unset: `traefik.io/v1alpha1`, set
    /// `traefik.containo.us/v1alpha1` for Traefik v2).
    pub traefik: Option<String>,
    /// Custom resources by accessor name (code only), for [`Cluster::resource_named`](crate::Cluster::resource_named).
    pub resources: BTreeMap<String, ResourceType>,
}

impl KubernetesConfig {
    /// The running application's section, or the defaults outside one (never panics).
    pub fn current() -> Self {
        Context::current()
            .and_then(|_| laravel::config().get::<Self>().cloned())
            .unwrap_or_default()
    }

    /// The default cluster's name (`default` when blank).
    pub fn default_cluster(&self) -> &str {
        if self.default.trim().is_empty() {
            "default"
        } else {
            &self.default
        }
    }

    /// The configured clusters: the env-driven `default` plus the code-only ones.
    pub fn cluster_definitions(&self) -> BTreeMap<String, ClusterConfig> {
        let mut clusters = BTreeMap::new();
        clusters.insert(
            "default".to_owned(),
            ClusterConfig {
                source: self.source,
                url: self.url.clone(),
                token: self.token.clone(),
                certificate: self.certificate.clone(),
                private_key: self.private_key.clone(),
                ca_certificate: self.ca_certificate.clone(),
                verify: self.verify,
                kubeconfig: self.kubeconfig.clone(),
                context: self.context.clone(),
                namespace: self.namespace.clone(),
                manager: self.manager.clone(),
                follow_redirects: self.follow_redirects,
                redact_errors: self.redact_errors,
            },
        );
        for (name, cluster) in &self.clusters {
            clusters.insert(name.clone(), cluster.clone());
        }
        clusters
    }

    /// The request timeout (5 seconds unless set; zero means none).
    pub fn request_timeout(&self) -> Duration {
        self.timeout.unwrap_or(Duration::from_secs(5))
    }

    /// The stream idle timeout (zero means none).
    pub fn stream_idle_timeout(&self) -> Duration {
        Duration::from_secs(u64::try_from(i64::from(self.stream_timeout)).unwrap_or(0))
    }

    /// The Traefik CRD group.
    pub fn traefik_group(&self) -> String {
        self.traefik
            .as_deref()
            .map(str::trim)
            .filter(|group| !group.is_empty())
            .unwrap_or(DEFAULT_TRAEFIK_GROUP)
            .to_owned()
    }
}

/// One cluster's connection settings (the PHP twin's `kubernetes.clusters.<name>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterConfig {
    /// Where the connection comes from.
    pub source: ClusterSource,
    /// The apiserver URL (`url` source).
    pub url: Option<String>,
    /// The bearer token (`url` source). Never printed.
    pub token: Option<Secret>,
    /// The client certificate's path (`url` source).
    pub certificate: Option<String>,
    /// The client key's path (`url` source).
    pub private_key: Option<String>,
    /// The CA bundle's path (`url` source).
    pub ca_certificate: Option<String>,
    /// Verify the apiserver's certificate (`url` source).
    pub verify: bool,
    /// The kubeconfig file (`kubeconfig` source).
    pub kubeconfig: Option<String>,
    /// The kubeconfig context (`kubeconfig` source).
    pub context: Option<String>,
    /// The default namespace.
    pub namespace: Option<String>,
    /// The field manager and user agent.
    pub manager: Option<String>,
    /// Follow HTTP redirects.
    pub follow_redirects: bool,
    /// Cut error messages to status and reason.
    pub redact_errors: bool,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            source: ClusterSource::Url,
            url: None,
            token: None,
            certificate: None,
            private_key: None,
            ca_certificate: None,
            verify: true,
            kubeconfig: None,
            context: None,
            namespace: None,
            manager: None,
            follow_redirects: false,
            redact_errors: false,
        }
    }
}

impl ClusterConfig {
    /// A cluster at `url`.
    pub fn url(url: impl Into<String>) -> Self {
        Self {
            url: Some(url.into()),
            ..Self::default()
        }
    }

    /// A cluster from a kubeconfig file (`None`: `KUBECONFIG` / `~/.kube/config`) and context.
    pub fn kubeconfig(path: Option<String>, context: Option<String>) -> Self {
        Self {
            source: ClusterSource::KubeConfig,
            kubeconfig: path,
            context,
            ..Self::default()
        }
    }

    /// The pod's own service account.
    pub fn in_cluster() -> Self {
        Self {
            source: ClusterSource::InCluster,
            ..Self::default()
        }
    }

    /// The cluster with a bearer token.
    #[must_use]
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(Secret::new(token));
        self
    }

    /// The cluster with a field manager.
    #[must_use]
    pub fn manager(mut self, manager: impl Into<String>) -> Self {
        self.manager = Some(manager.into());
        self
    }

    /// The cluster with a default namespace.
    #[must_use]
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }
}

/// Where a configured cluster's connection comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClusterSource {
    /// The `url` and credential settings.
    #[default]
    Url,
    /// A kubeconfig file.
    KubeConfig,
    /// The pod's service account.
    InCluster,
}

impl ClusterSource {
    /// The setting's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::KubeConfig => "kubeconfig",
            Self::InCluster => "in-cluster",
        }
    }
}

impl FromStr for ClusterSource {
    type Err = ConfigValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim() {
            "url" => Ok(Self::Url),
            "kubeconfig" => Ok(Self::KubeConfig),
            "in-cluster" => Ok(Self::InCluster),
            other => Err(ConfigValueError(format!(
                "unknown source '{other}'. Use 'url', 'kubeconfig' or 'in-cluster'"
            ))),
        }
    }
}

impl fmt::Display for ClusterSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}
