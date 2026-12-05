//! A connection to one apiserver: its URL, credentials, TLS settings, field manager and
//! namespace rules. Cheap to clone; every `with_*` returns a changed copy.

use std::fmt;
use std::sync::Arc;

use futures_util::StreamExt;
use http::Method;
use package_toolkit_for_rust_laravel::config::Secret;

use crate::data::{ExecResult, KubeConfig, VersionInfo};
use crate::kind::{Kind, ResourceRegistry, ResourceType, kinds};
use crate::support::path_segment;
use crate::transport::http::HttpTransport;
use crate::transport::{ApiRequest, ApiResponse, ApiStream, Transport};
use crate::{ApiError, KubernetesConfig, KubernetesError, Query, Resource, ScopeViolation};

/// The most of an error answer kept from a stream (the rest isn't read).
/// A raw answer body, chunk by chunk ([`Cluster::request_stream`]).
pub type ByteStream = std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<bytes::Bytes, KubernetesError>> + Send>>;

const MAX_STREAM_ERROR_BYTES: usize = 1024 * 1024;

/// The most of a token file read (a service-account JWT is a few KB).
const MAX_TOKEN_FILE_BYTES: u64 = 1024 * 1024;

/// A token file's trimmed contents: a regular file of at most [`MAX_TOKEN_FILE_BYTES`] that
/// isn't blank, else `None`.
fn read_token_file(path: &str) -> Option<Secret> {
    use std::io::Read;

    // Checked before opening: opening a FIFO blocks until a writer comes.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut contents = String::new();
    file.take(MAX_TOKEN_FILE_BYTES + 1).read_to_string(&mut contents).ok()?;
    if contents.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return None;
    }
    let token = contents.trim();
    (!token.is_empty()).then(|| Secret::new(token))
}

/// A Kubernetes cluster to talk to.
///
/// Resolve the configured ones with `kubernetes().await?.cluster(..)`, or build one in code:
///
/// ```
/// use kubernetes_api_for_rust_laravel::Cluster;
///
/// let cluster = Cluster::new()
///     .with_url("https://k8s.example.com:6443")
///     .with_token("sa-token")
///     .with_manager_name("billing")
///     .namespace("billing")?;
///
/// assert_eq!(cluster.default_namespace(), "billing");
/// assert!(!format!("{cluster:?}").contains("sa-token"));
/// # Ok::<(), kubernetes_api_for_rust_laravel::KubernetesError>(())
/// ```
#[derive(Clone)]
pub struct Cluster {
    transport: Arc<dyn Transport>,
    registry: Arc<ResourceRegistry>,
    name: Option<String>,
    url: String,
    token: Option<Secret>,
    token_file: Option<String>,
    certificate: Option<String>,
    private_key: Option<String>,
    ca_certificate: Option<String>,
    verify: bool,
    manager_name: Option<String>,
    default_namespace: String,
    namespace_scope: Option<String>,
    follow_redirects: bool,
    redact_errors: bool,
}

impl fmt::Debug for Cluster {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Cluster")
            .field("name", &self.name)
            .field("url", &self.url)
            .field("token", &self.token.as_ref().map(|_| "********"))
            .field("token_file", &self.token_file)
            .field("certificate", &self.certificate)
            .field("private_key", &self.private_key)
            .field("ca_certificate", &self.ca_certificate)
            .field("verify", &self.verify)
            .field("manager_name", &self.manager_name)
            .field("default_namespace", &self.default_namespace)
            .field("namespace_scope", &self.namespace_scope)
            .field("follow_redirects", &self.follow_redirects)
            .field("redact_errors", &self.redact_errors)
            .finish_non_exhaustive()
    }
}

impl Default for Cluster {
    fn default() -> Self {
        Self::new()
    }
}

impl Cluster {
    /// An ad-hoc cluster with no URL yet, sending over HTTP.
    pub fn new() -> Self {
        let resources = KubernetesConfig::current().resources;
        Self::with_transport(Arc::new(HttpTransport), ResourceRegistry::new(resources), None)
    }

    pub(crate) fn with_transport(
        transport: Arc<dyn Transport>,
        registry: Arc<ResourceRegistry>,
        name: Option<String>,
    ) -> Self {
        Self {
            transport,
            registry,
            name,
            url: String::new(),
            token: None,
            token_file: None,
            certificate: None,
            private_key: None,
            ca_certificate: None,
            verify: true,
            manager_name: None,
            default_namespace: "default".to_owned(),
            namespace_scope: None,
            follow_redirects: false,
            redact_errors: false,
        }
    }

    /// The configured name (`None` for an ad-hoc cluster).
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The cluster connected as `config` says: URL, credentials, TLS, and the kubeconfig
    /// context's namespace (unless the cluster is scoped to one).
    #[must_use]
    pub fn apply_config(self, config: KubeConfig) -> Self {
        let scoped = self.namespace_scope.is_some();
        let mut cluster = Self {
            url: config.server,
            token: config.token.map(Secret::new),
            token_file: config.token_file.filter(|path| !path.is_empty()),
            certificate: config.client_certificate_path,
            private_key: config.client_key_path,
            ca_certificate: config.certificate_authority_path,
            verify: config.verify,
            ..self
        };
        if let Some(namespace) = config.namespace
            && !scoped
        {
            cluster.default_namespace = namespace;
        }
        cluster
    }

    /// The cluster at `url` (a path prefix, such as a Rancher proxy's, is kept).
    #[must_use]
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    /// The apiserver URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The cluster with a bearer token (dropping any token file).
    #[must_use]
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(Secret::new(token));
        self.token_file = None;
        self
    }

    /// The cluster without a bearer token.
    #[must_use]
    pub fn without_token(mut self) -> Self {
        self.token = None;
        self.token_file = None;
        self
    }

    /// The cluster reading its bearer token from `path` before every request (a projected
    /// service-account token rotates); the static token is the fallback while it is blank.
    #[must_use]
    pub fn with_token_file(mut self, path: impl Into<String>) -> Self {
        let path = path.into();
        self.token_file = (!path.is_empty()).then_some(path);
        self
    }

    /// The token file.
    pub fn token_file(&self) -> Option<&str> {
        self.token_file.as_deref()
    }

    /// The bearer token for the next request: the token file's (re-read now), else the
    /// static one. Only a regular file is read, and at most 1 MiB of it: a
    /// device or FIFO (`/dev/zero`) would hang the worker. A missing, unreadable, oversized or
    /// blank file falls back to the static token, as PHP's `is_file && is_readable` does.
    pub async fn token(&self) -> Option<Secret> {
        let path = self.token_file.clone();
        let from_file = match path {
            Some(path) => tokio::task::spawn_blocking(move || read_token_file(&path))
                .await
                .ok()
                .flatten(),
            None => None,
        };
        from_file.or_else(|| self.token.clone())
    }

    /// Whether [`token`](Self::token) answers a token: the static one, or a readable,
    /// non-blank token file.
    pub fn has_token(&self) -> bool {
        self.token.is_some() || self.token_file.as_deref().and_then(read_token_file).is_some()
    }

    /// The cluster presenting the client certificate at `path`.
    #[must_use]
    pub fn with_certificate(mut self, path: impl Into<String>) -> Self {
        self.certificate = Some(path.into());
        self
    }

    /// The client certificate's path.
    pub fn certificate(&self) -> Option<&str> {
        self.certificate.as_deref()
    }

    /// The cluster with the client certificate's private key at `path`.
    #[must_use]
    pub fn with_private_key(mut self, path: impl Into<String>) -> Self {
        self.private_key = Some(path.into());
        self
    }

    /// The client key's path.
    pub fn private_key(&self) -> Option<&str> {
        self.private_key.as_deref()
    }

    /// The cluster trusting only the CA bundle at `path`.
    #[must_use]
    pub fn with_ca_certificate(mut self, path: impl Into<String>) -> Self {
        self.ca_certificate = Some(path.into());
        self
    }

    /// The CA bundle's path.
    pub fn ca_certificate(&self) -> Option<&str> {
        self.ca_certificate.as_deref()
    }

    /// The cluster verifying the apiserver's certificate (the default).
    #[must_use]
    pub fn with_ssl_verification(mut self) -> Self {
        self.verify = true;
        self
    }

    /// The cluster trusting any certificate.
    #[must_use]
    pub fn without_ssl_verification(mut self) -> Self {
        self.verify = false;
        self
    }

    /// Whether the apiserver's certificate is verified.
    pub fn verifies(&self) -> bool {
        self.verify
    }

    /// The cluster writing as `manager` (the `fieldManager` and the user agent).
    #[must_use]
    pub fn with_manager_name(mut self, manager: impl Into<String>) -> Self {
        let manager = manager.into();
        self.manager_name = (!manager.is_empty()).then_some(manager);
        self
    }

    /// The cluster without a field manager.
    #[must_use]
    pub fn without_manager_name(mut self) -> Self {
        self.manager_name = None;
        self
    }

    /// The field manager.
    pub fn manager_name(&self) -> Option<&str> {
        self.manager_name.as_deref()
    }

    /// A copy scoped to `namespace`: every namespaced resource from it uses that namespace and
    /// refuses any other, listing across namespaces, and dropping the namespace.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a name that isn't a DNS label,
    /// [`KubernetesError::NamespaceScope`] when already scoped to another namespace.
    pub fn namespace(&self, namespace: &str) -> Result<Self, KubernetesError> {
        path_segment::namespace(namespace)?;
        self.guard_scope(namespace)?;
        let mut cluster = self.clone();
        cluster.namespace_scope = Some(namespace.to_owned());
        namespace.clone_into(&mut cluster.default_namespace);
        Ok(cluster)
    }

    /// The namespace this cluster is scoped to.
    pub fn namespace_scope(&self) -> Option<&str> {
        self.namespace_scope.as_deref()
    }

    /// A copy whose namespaced resources default to `namespace`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] when scoped to another namespace.
    pub fn with_default_namespace(&self, namespace: &str) -> Result<Self, KubernetesError> {
        self.guard_scope(namespace)?;
        let mut cluster = self.clone();
        namespace.clone_into(&mut cluster.default_namespace);
        Ok(cluster)
    }

    /// The default namespace (`default`).
    pub fn default_namespace(&self) -> &str {
        &self.default_namespace
    }

    fn guard_scope(&self, namespace: &str) -> Result<(), KubernetesError> {
        match &self.namespace_scope {
            Some(scope) if scope != namespace => Err(KubernetesError::scope(
                scope,
                ScopeViolation::Rescope {
                    requested: namespace.to_owned(),
                },
            )),
            _ => Ok(()),
        }
    }

    /// The cluster following HTTP redirects. Off by default: the apiserver never redirects,
    /// and a followed redirect would replay the token, the client certificate and the body.
    #[must_use]
    pub fn with_redirects(mut self) -> Self {
        self.follow_redirects = true;
        self
    }

    /// The cluster refusing redirects.
    #[must_use]
    pub fn without_redirects(mut self) -> Self {
        self.follow_redirects = false;
        self
    }

    /// Whether redirects are followed.
    pub fn follows_redirects(&self) -> bool {
        self.follow_redirects
    }

    /// The cluster cutting error messages to status and reason (`HTTP 409 AlreadyExists`).
    #[must_use]
    pub fn with_redacted_errors(mut self) -> Self {
        self.redact_errors = true;
        self
    }

    /// Whether error messages are cut to status and reason.
    pub fn redacts_errors(&self) -> bool {
        self.redact_errors
    }

    /// A new `K` bound to this cluster, in its default namespace.
    pub fn resource<K: Kind>(&self) -> Resource<K> {
        Resource::<K>::new().bound_to(self)
    }

    /// A `K` for the accessor `name`: the host's own type when it registered one under that
    /// name, the bundled one otherwise.
    fn typed<K: Kind>(&self, name: &str) -> Resource<K> {
        match self.registry.custom_type(name) {
            Some(resource_type) => Resource::<K>::with_type(resource_type, serde_json::Map::new()),
            None => Resource::<K>::new(),
        }
        .bound_to(self)
    }

    /// A new resource of `resource_type` bound to this cluster.
    pub fn resource_of(&self, resource_type: ResourceType) -> Resource<kinds::Dynamic> {
        Resource::of_type(resource_type).bound_to(self)
    }

    /// A new resource of the type registered under `name` (`pods`, or a custom one).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::UnknownResource`] when nothing is registered under `name`.
    pub fn resource_named(&self, name: &str) -> Result<Resource<kinds::Dynamic>, KubernetesError> {
        self.registry
            .type_for(name)
            .map(|resource_type| self.resource_of(resource_type))
            .ok_or_else(|| KubernetesError::UnknownResource { name: name.to_owned() })
    }

    /// Whether a resource is registered under `name`.
    pub fn has_resource(&self, name: &str) -> bool {
        self.registry.type_for(name).is_some()
    }

    /// The registry of named resources.
    pub fn registry(&self) -> &ResourceRegistry {
        &self.registry
    }

    /// Whether the apiserver answers `/version`. An error answer, no answer and a missing URL
    /// are `false`.
    ///
    /// # Errors
    ///
    /// Anything else, such as a spent rate limit.
    pub async fn ping(&self) -> Result<bool, KubernetesError> {
        match self.version().await {
            Ok(_) => Ok(true),
            Err(
                KubernetesError::Api(_)
                | KubernetesError::Connection(_)
                | KubernetesError::Unreachable { .. }
                | KubernetesError::TimedOut { .. }
                | KubernetesError::StreamBroken { .. }
                | KubernetesError::TooLarge { .. }
                | KubernetesError::MissingUrl { .. },
            ) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The apiserver's version (`GET /version`).
    ///
    /// # Errors
    ///
    /// As [`request`](Self::request).
    pub async fn version(&self) -> Result<VersionInfo, KubernetesError> {
        let response = self.request(Method::GET, "/version", Query::new(), "", None).await?;
        Ok(VersionInfo::from_response(&response.object()))
    }

    /// Sends a raw request to `path` (with a leading `/`) and returns the answer.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::Api`] for a `4xx`/`5xx` or an unfollowed redirect,
    /// [`KubernetesError::Connection`] when the apiserver can't be reached,
    /// [`KubernetesError::MissingUrl`], [`KubernetesError::RateLimitExceeded`],
    /// [`KubernetesError::NoApplication`] outside a running application.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        query: Query,
        body: &str,
        content_type: Option<&str>,
    ) -> Result<ApiResponse, KubernetesError> {
        let mut request = ApiRequest::new(method, path, query, body);
        request.content_type = content_type.map(str::to_owned);
        self.send(request).await
    }

    /// Sends a raw request to `path` and streams the answer's body as it arrives (PHP's
    /// `request(.., stream: true)`): uncompressed, bounded only by the stream idle timeout
    /// (`KUBERNETES_STREAM_TIMEOUT`). Drop the stream to close the connection.
    ///
    /// # Errors
    ///
    /// As [`Cluster::request`]; an error answer is read (up to 1 MiB) into the
    /// [`KubernetesError::Api`].
    pub async fn request_stream(
        &self,
        method: Method,
        path: &str,
        query: Query,
        body: &str,
        content_type: Option<&str>,
    ) -> Result<ByteStream, KubernetesError> {
        let mut request = ApiRequest::new(method, path, query, body);
        request.content_type = content_type.map(str::to_owned);
        Ok(self.open_stream(request).await?.chunks)
    }

    pub(crate) async fn send(&self, request: ApiRequest) -> Result<ApiResponse, KubernetesError> {
        let response = self.transport.send(self, request).await?;
        if (300..400).contains(&response.status) {
            return Err(ApiError::redirect(response.status, response.headers, &self.url).into());
        }
        if response.status >= 400 {
            return Err(ApiError::new(response.status, response.headers, response.body, self.redact_errors).into());
        }
        Ok(response)
    }

    pub(crate) async fn open_stream(&self, request: ApiRequest) -> Result<ApiStream, KubernetesError> {
        let mut response = self.transport.stream(self, request).await?;
        if (300..400).contains(&response.status) {
            return Err(ApiError::redirect(response.status, response.headers, &self.url).into());
        }
        if response.status >= 400 {
            let mut body = Vec::new();
            while let Some(Ok(chunk)) = response.chunks.next().await {
                body.extend_from_slice(&chunk);
                if body.len() > MAX_STREAM_ERROR_BYTES {
                    body.truncate(MAX_STREAM_ERROR_BYTES);
                    break;
                }
            }
            return Err(ApiError::new(response.status, response.headers, body.into(), self.redact_errors).into());
        }
        Ok(response)
    }

    /// Runs the `exec` request at `path` (the subresource path with its query) over a
    /// WebSocket.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::WebSocket`] when the connection or the upgrade fails.
    pub async fn execute(&self, path: &str) -> Result<ExecResult, KubernetesError> {
        self.transport.exec(self, path).await
    }
}

/// The bundled accessors (`pods()`, `deployments()`, …), on [`Cluster`] and, through the
/// default cluster, on the API.
macro_rules! accessors {
    ($callback:ident) => {
        $callback! {
            cluster_roles => "clusterRoles" => ClusterRole;
            cluster_role_bindings => "clusterRoleBindings" => ClusterRoleBinding;
            config_maps => "configMaps" => ConfigMap;
            cron_jobs => "cronJobs" => CronJob;
            daemon_sets => "daemonSets" => DaemonSet;
            deployments => "deployments" => Deployment;
            endpoints => "endpoints" => Endpoints;
            events => "events" => Event;
            horizontal_pod_autoscalers => "horizontalPodAutoscalers" => HorizontalPodAutoscaler;
            ingresses => "ingresses" => Ingress;
            jobs => "jobs" => Job;
            limit_ranges => "limitRanges" => LimitRange;
            namespaces => "namespaces" => Namespace;
            network_policies => "networkPolicies" => NetworkPolicy;
            nodes => "nodes" => Node;
            persistent_volumes => "persistentVolumes" => PersistentVolume;
            persistent_volume_claims => "persistentVolumeClaims" => PersistentVolumeClaim;
            pods => "pods" => Pod;
            replica_sets => "replicaSets" => ReplicaSet;
            replication_controllers => "replicationControllers" => ReplicationController;
            resource_quotas => "resourceQuotas" => ResourceQuota;
            roles => "roles" => Role;
            role_bindings => "roleBindings" => RoleBinding;
            secrets => "secrets" => Secret;
            service_accounts => "serviceAccounts" => ServiceAccount;
            services => "services" => Service;
            stateful_sets => "statefulSets" => StatefulSet;
            storage_classes => "storageClasses" => StorageClass;
            traefik_ingress_routes => "traefikIngressRoutes" => TraefikIngressRoute;
            traefik_middlewares => "traefikMiddlewares" => TraefikMiddleware;
            traefik_servers_transports => "traefikServersTransports" => TraefikServersTransport;
            traefik_tls_options => "traefikTlsOptions" => TraefikTlsOption;
            traefik_tls_stores => "traefikTlsStores" => TraefikTlsStore;
        }
    };
}

pub(crate) use accessors;

macro_rules! cluster_accessors {
    ($($method:ident => $name:literal => $kind:ident;)*) => {
        impl Cluster {
            $(
                #[doc = concat!("A new `", stringify!($kind), "` bound to this cluster (the `", $name, "` accessor).")]
                pub fn $method(&self) -> Resource<kinds::$kind> {
                    self.typed($name)
                }
            )*
        }
    };
}

accessors!(cluster_accessors);
