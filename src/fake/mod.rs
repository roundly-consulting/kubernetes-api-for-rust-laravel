//! The fake: an in-memory apiserver behind the real API, so code under test resolves
//! clusters, builds resources and sends requests as it would in production, and the test
//! asserts on what was sent.

pub(crate) mod recorded;
mod server;

use std::sync::Arc;

use package_toolkit_for_rust_laravel::async_trait;
use serde_json::Value;

pub use self::recorded::{RecordedRequest, RequestVerb};
use self::server::{FakeServer, FakeTransport};
use crate::data::{ExecResult, KubeConfig, VersionInfo};
use crate::kind::{Kind, ResourceType, kinds};
use crate::{Attributes, Cluster, ClusterDefinition, KubernetesApi, KubernetesError, KubernetesManager, Resource};

/// A test double for the package's API: the real manager over an in-memory apiserver.
///
/// ```ignore
/// let fake = KubernetesFake::install(&app).await;
/// fake.seed::<Pod>([json!({"metadata": {"name": "web-0"}})], None).await?;
/// // … run the code under test …
/// fake.assert_created::<Deployment>(Some("web"));
/// ```
pub struct KubernetesFake {
    manager: KubernetesManager,
    server: Arc<FakeServer>,
}

impl std::fmt::Debug for KubernetesFake {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KubernetesFake")
            .field("recorded", &self.recorded().len())
            .finish_non_exhaustive()
    }
}

impl Default for KubernetesFake {
    fn default() -> Self {
        Self::new()
    }
}

/// What a recorded request must match in an `assert_*`: any, an object's name, or a check.
#[derive(Clone, Copy)]
pub enum Constraint<'a> {
    /// Any request.
    Any,
    /// The object's name.
    Name(&'a str),
    /// A check on the request.
    Check(&'a dyn Fn(&RecordedRequest) -> bool),
}

impl<'a> From<&'a str> for Constraint<'a> {
    fn from(name: &'a str) -> Self {
        Self::Name(name)
    }
}

impl<'a> From<Option<&'a str>> for Constraint<'a> {
    fn from(name: Option<&'a str>) -> Self {
        name.map_or(Self::Any, Self::Name)
    }
}

/// `$target->resource($class)->setAttributes($item)`.
fn seeded<K: Kind>(template: Resource<K>, item: Value) -> Resource<K> {
    match item {
        Value::Object(attributes) => template.set_attributes(attributes),
        _ => template,
    }
}

impl KubernetesFake {
    /// A fake with an empty apiserver answering version `v1.34.0` and exec with exit code 0.
    pub fn new() -> Self {
        let server = Arc::new(FakeServer::default());
        Self {
            manager: KubernetesManager::with_transport(Arc::new(FakeTransport(Arc::clone(&server))), true),
            server,
        }
    }

    /// Swaps a new fake into `app` in place of the API, keeping the clusters and resource
    /// types registered in code, and returns it.
    pub async fn install(app: &laravel::Application) -> Arc<Self> {
        let current = app.resolve::<dyn KubernetesApi>().await;
        let fake = Arc::new(Self::new());
        for (name, definition) in current.cluster_definitions() {
            fake.register_cluster(&name, definition);
        }
        fake.manager.adopt_resources(current.registered_resources());
        app.swap_as(Arc::clone(&fake) as Arc<dyn KubernetesApi>);
        fake
    }

    /// Stores `items` (manifests, or resources) of kind `K` in `cluster` (the default one when
    /// `None`), as if they existed: each gets a uid, a creation time and a resource version.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::SeedWithoutName`] for an item without `metadata.name`, and the
    /// errors of resolving `cluster`.
    pub async fn seed<K: Kind>(
        &self,
        items: impl IntoIterator<Item = impl Into<Value>>,
        cluster: Option<&str>,
    ) -> Result<&Self, KubernetesError> {
        let target = self.manager.cluster(cluster).await?;
        for item in items {
            let object = seeded(target.resource::<K>(), item.into());
            self.store(&target, cluster, object)?;
        }
        Ok(self)
    }

    /// Stores `items` of the type registered under `resource` (`pods`, or a custom name).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::UnknownResource`] for an unknown name, as [`seed`](Self::seed)
    /// otherwise.
    pub async fn seed_named(
        &self,
        resource: &str,
        items: impl IntoIterator<Item = impl Into<Value>>,
        cluster: Option<&str>,
    ) -> Result<&Self, KubernetesError> {
        let target = self.manager.cluster(cluster).await?;
        let template = target.resource_named(resource)?;
        for item in items {
            self.store(&target, cluster, seeded(template.clone(), item.into()))?;
        }
        Ok(self)
    }

    fn store<K: Kind>(
        &self,
        target: &Cluster,
        cluster: Option<&str>,
        object: Resource<K>,
    ) -> Result<(), KubernetesError> {
        let object = if object.namespace_scope().is_none() {
            object.set_default_namespace(target.default_namespace())?
        } else {
            object
        };
        let Some(name) = object.name().filter(|name| !name.is_empty()).map(str::to_owned) else {
            return Err(KubernetesError::SeedWithoutName {
                resource: object.kind(),
            });
        };
        let namespace = object.uses_namespaces().then(|| object.namespace());
        let mut manifest = object.to_value();
        if let (Some(namespace), Some(metadata)) =
            (&namespace, manifest.get_mut("metadata").and_then(Value::as_object_mut))
        {
            metadata.insert("namespace".to_owned(), Value::String(namespace.clone()));
        }
        self.server.put(
            cluster,
            &object.api_version(),
            &object.plural(),
            namespace.as_deref(),
            &name,
            manifest,
        );
        Ok(())
    }

    /// Answers `pod`'s log requests with `logs`.
    pub fn seed_logs(&self, pod: &str, logs: &str, namespace: &str, cluster: Option<&str>) -> &Self {
        self.server.put_logs(cluster, namespace, pod, logs);
        self
    }

    /// Answers every exec with `result`.
    pub fn stub_exec(&self, result: ExecResult) -> &Self {
        self.server.state().exec = Arc::new(move |_| result.clone());
        self
    }

    /// Answers every exec with what `answer` returns for the request.
    pub fn stub_exec_with(&self, answer: impl Fn(&RecordedRequest) -> ExecResult + Send + Sync + 'static) -> &Self {
        self.server.state().exec = Arc::new(answer);
        self
    }

    /// Answers `/version` with `version`.
    pub fn stub_version(&self, version: VersionInfo) -> &Self {
        self.server.state().version = version;
        self
    }

    /// Answers `/version` with a version parsed from a git version (`v1.31.2`).
    pub fn stub_git_version(&self, git_version: &str) -> &Self {
        self.stub_version(VersionInfo::from_git_version(git_version))
    }

    /// Makes every cluster unreachable (or reachable again).
    pub fn unreachable(&self, unreachable: bool) -> &Self {
        self.server.state().unreachable = unreachable;
        self
    }

    /// Every request sent so far.
    pub fn recorded(&self) -> Vec<RecordedRequest> {
        self.server.state().recorded.clone()
    }

    /// The requests that pass `filter`.
    pub fn recorded_where(&self, filter: impl Fn(&RecordedRequest) -> bool) -> Vec<RecordedRequest> {
        self.recorded().into_iter().filter(|request| filter(request)).collect()
    }

    /// Asserts a request passing `check` was sent.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_sent(&self, check: impl Fn(&RecordedRequest) -> bool) {
        assert!(
            !self.recorded_where(check).is_empty(),
            "No matching Kubernetes request was sent."
        );
    }

    /// Asserts no request was sent.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_nothing_sent(&self) {
        let count = self.recorded().len();
        assert!(count == 0, "Expected no Kubernetes request, but {count} were sent.");
    }

    /// Asserts a `K` was created (by name, or passing a check).
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_created<'a, K: Kind>(&self, constraint: impl Into<Constraint<'a>>) {
        self.assert_verb::<K>(RequestVerb::Create, "created", constraint.into(), None);
    }

    /// Asserts nothing was created.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_created(&self) {
        self.assert_no_verb(RequestVerb::Create, "created");
    }

    /// Asserts a `K` was replaced.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_updated<'a, K: Kind>(&self, constraint: impl Into<Constraint<'a>>) {
        self.assert_verb::<K>(RequestVerb::Update, "updated", constraint.into(), None);
    }

    /// Asserts nothing was replaced.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_updated(&self) {
        self.assert_no_verb(RequestVerb::Update, "updated");
    }

    /// Asserts a `K` was patched.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_patched<'a, K: Kind>(&self, constraint: impl Into<Constraint<'a>>) {
        self.assert_verb::<K>(RequestVerb::Patch, "patched", constraint.into(), None);
    }

    /// Asserts nothing was patched.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_patched(&self) {
        self.assert_no_verb(RequestVerb::Patch, "patched");
    }

    /// Asserts the `K` `name` was scaled (to `replicas`, when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_scaled<K: Kind>(&self, name: &str, replicas: Option<i64>) {
        let check = |request: &RecordedRequest| {
            request.name.as_deref() == Some(name)
                && request.subresource.as_deref() == Some("scale")
                && replicas
                    .is_none_or(|replicas| request.input("spec.replicas").and_then(Value::as_i64) == Some(replicas))
        };
        let past = replicas.map_or_else(|| "scaled".to_owned(), |replicas| format!("scaled to {replicas}"));
        self.assert_verb::<K>(RequestVerb::Patch, &past, Constraint::Check(&check), Some(name));
    }

    /// Asserts nothing was scaled.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_scaled(&self) {
        let scaled = self.mutations(RequestVerb::Patch, |request| {
            request.subresource.as_deref() == Some("scale")
        });
        assert!(
            scaled.is_empty(),
            "Expected nothing to be scaled, but {} scale request(s) were sent.",
            scaled.len()
        );
    }

    /// Asserts the `K` `name` was rollout-restarted.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_restarted<K: Kind>(&self, name: &str) {
        let check = |request: &RecordedRequest| request.name.as_deref() == Some(name) && request.is_rollout_restart();
        self.assert_verb::<K>(
            RequestVerb::Patch,
            "rollout-restarted",
            Constraint::Check(&check),
            Some(name),
        );
    }

    /// Asserts nothing was rollout-restarted.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_restarted(&self) {
        let restarted = self.mutations(RequestVerb::Patch, RecordedRequest::is_rollout_restart);
        assert!(
            restarted.is_empty(),
            "Expected no rollout restart, but {} were sent.",
            restarted.len()
        );
    }

    /// Asserts a `K` was deleted.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_deleted<'a, K: Kind>(&self, constraint: impl Into<Constraint<'a>>) {
        self.assert_verb::<K>(RequestVerb::Delete, "deleted", constraint.into(), None);
    }

    /// Asserts nothing was deleted.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_deleted(&self) {
        self.assert_no_verb(RequestVerb::Delete, "deleted");
    }

    /// Asserts a command (any, or `command`) ran in `pod`.
    ///
    /// # Panics
    ///
    /// When none did.
    #[track_caller]
    pub fn assert_executed(&self, pod: &str, command: Option<&[&str]>) {
        let matches = self.recorded_where(|request| {
            request.verb == RequestVerb::Exec
                && request.name.as_deref() == Some(pod)
                && command.is_none_or(|command| request.command.iter().map(String::as_str).eq(command.iter().copied()))
        });
        let expected = command.map_or_else(String::new, |command| format!(" `{}`", command.join(" ")));
        assert!(
            !matches.is_empty(),
            "Expected{expected} to be executed in pod '{pod}', but it was not."
        );
    }

    /// Asserts nothing ran.
    ///
    /// # Panics
    ///
    /// When something did.
    #[track_caller]
    pub fn assert_nothing_executed(&self) {
        self.assert_no_verb(RequestVerb::Exec, "executed");
    }

    /// Asserts a token was requested for `service_account` (in `namespace`, for
    /// `expiration_seconds`, when given).
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_token_requested(
        &self,
        service_account: &str,
        namespace: Option<&str>,
        expiration_seconds: Option<i64>,
    ) {
        let matches = self.token_requests(|request| {
            request.name.as_deref() == Some(service_account)
                && namespace.is_none_or(|namespace| request.namespace.as_deref() == Some(namespace))
                && expiration_seconds.is_none_or(|seconds| {
                    request.input("spec.expirationSeconds").and_then(Value::as_i64) == Some(seconds)
                })
        });
        let account = namespace.map_or_else(
            || service_account.to_owned(),
            |namespace| format!("{namespace}/{service_account}"),
        );
        let lifetime = expiration_seconds.map_or_else(String::new, |seconds| format!(" for {seconds} seconds"));
        assert!(
            !matches.is_empty(),
            "Expected a token to be requested{lifetime} for service account '{account}', but none was."
        );
    }

    /// Asserts no token was requested.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_no_token_requested(&self) {
        let requested = self.token_requests(|_| true);
        assert!(
            requested.is_empty(),
            "Expected no service-account token request, but {} were sent.",
            requested.len()
        );
    }

    #[track_caller]
    fn assert_verb<K: Kind>(&self, verb: RequestVerb, past: &str, constraint: Constraint<'_>, name: Option<&str>) {
        let target = K::resource_type();
        let (api_version, plural) = (target.api_version().to_owned(), target.plural());
        let matches = self.mutations(verb, |request| {
            request.api_version.as_deref() == Some(api_version.as_str())
                && request.plural.as_deref() == Some(plural.as_str())
                && match &constraint {
                    Constraint::Any => true,
                    Constraint::Name(name) => request.name.as_deref() == Some(*name),
                    Constraint::Check(check) => check(request),
                }
        });
        let name = name.or(match constraint {
            Constraint::Name(name) => Some(name),
            _ => None,
        });
        let described = name.map_or_else(
            || target.kind().to_owned(),
            |name| format!("{} '{name}'", target.kind()),
        );
        assert!(
            !matches.is_empty(),
            "Expected {described} to be {past}, but it was not."
        );
    }

    #[track_caller]
    fn assert_no_verb(&self, verb: RequestVerb, past: &str) {
        let matches = self.mutations(verb, |_| true);
        assert!(
            matches.is_empty(),
            "Expected nothing to be {past}, but {} request(s) were.",
            matches.len()
        );
    }

    fn mutations(&self, verb: RequestVerb, filter: impl Fn(&RecordedRequest) -> bool) -> Vec<RecordedRequest> {
        self.recorded_where(|request| request.verb == verb && !request.is_dry_run() && filter(request))
    }

    fn token_requests(&self, filter: impl Fn(&RecordedRequest) -> bool) -> Vec<RecordedRequest> {
        let account = kinds::ServiceAccount::resource_type();
        let (api_version, plural) = (account.api_version().to_owned(), account.plural());
        self.mutations(RequestVerb::Create, |request| {
            request.api_version.as_deref() == Some(api_version.as_str())
                && request.plural.as_deref() == Some(plural.as_str())
                && request.subresource.as_deref() == Some("token")
                && filter(request)
        })
    }
}

#[async_trait]
impl KubernetesApi for KubernetesFake {
    async fn cluster(&self, name: Option<&str>) -> Result<Cluster, KubernetesError> {
        self.manager.cluster(name).await
    }

    fn has_cluster(&self, name: &str) -> bool {
        self.manager.has_cluster(name)
    }

    fn clusters(&self) -> Vec<String> {
        self.manager.clusters()
    }

    fn register_cluster(&self, name: &str, definition: ClusterDefinition) {
        self.manager.register_cluster(name, definition);
    }

    fn register_resource(&self, name: &str, resource: ResourceType) -> Result<(), KubernetesError> {
        self.manager.register_resource(name, resource)
    }

    async fn namespace(&self, namespace: &str) -> Result<Cluster, KubernetesError> {
        self.manager.namespace(namespace).await
    }

    async fn ping(&self) -> Result<bool, KubernetesError> {
        self.manager.ping().await
    }

    async fn version(&self) -> Result<VersionInfo, KubernetesError> {
        self.manager.version().await
    }

    fn url(&self, url: &str) -> Cluster {
        self.manager.url(url)
    }

    fn connect(&self, config: KubeConfig) -> Cluster {
        self.manager.connect(config)
    }

    async fn from_kube_config(&self, path: Option<&str>, context: Option<&str>) -> Result<Cluster, KubernetesError> {
        self.manager.from_kube_config(path, context).await
    }

    async fn in_cluster(&self) -> Result<Cluster, KubernetesError> {
        self.manager.in_cluster().await
    }

    fn registered_resources(&self) -> Vec<(String, ResourceType)> {
        self.manager.registered_resources()
    }

    fn cluster_definitions(&self) -> Vec<(String, ClusterDefinition)> {
        self.manager.cluster_definitions()
    }
}
