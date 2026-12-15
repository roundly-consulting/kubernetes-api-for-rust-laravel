//! What kind of object a [`Resource`](crate::Resource) is: its `kind`, `apiVersion`, plural
//! and whether it lives in a namespace. The bundled kinds are marker types in [`kinds`];
//! custom resources are a [`ResourceType`] registered by name.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, RwLock};

use regex::Regex;

use crate::KubernetesError;
use crate::config::KubernetesConfig;

/// A kind of Kubernetes object.
///
/// The bundled kinds are the markers in [`kinds`]; a custom resource is either a marker of
/// your own or [`kinds::Dynamic`] with a [`ResourceType`].
///
/// ```
/// use kubernetes_api_for_rust_laravel::{Kind, Resource, ResourceType};
///
/// pub struct Certificate;
///
/// impl Kind for Certificate {
///     fn resource_type() -> ResourceType {
///         ResourceType::custom("Certificate", "cert-manager.io/v1", true)
///     }
/// }
///
/// let certificate = Resource::<Certificate>::new().set_name("web-tls");
/// assert_eq!(certificate.plural(), "certificates");
/// ```
pub trait Kind: Send + Sync + 'static {
    /// The kind's `kind`, `apiVersion`, plural and namespacing.
    fn resource_type() -> ResourceType;
}

/// The `kind`, `apiVersion`, plural and namespacing of a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceType {
    pub(crate) kind: String,
    pub(crate) api_version: String,
    pub(crate) plural: Option<String>,
    pub(crate) namespaced: bool,
    pub(crate) object_paths: Vec<String>,
}

impl ResourceType {
    /// A custom resource: its `kind`, `apiVersion` and whether it is namespaced. The plural is
    /// the kind's lower-case English plural unless [`with_plural`](Self::with_plural) sets one.
    pub fn custom(kind: impl Into<String>, api_version: impl Into<String>, namespaced: bool) -> Self {
        Self {
            kind: kind.into(),
            api_version: api_version.into(),
            plural: None,
            namespaced,
            object_paths: Vec::new(),
        }
    }

    /// The bundled kind `K`'s type.
    pub fn of<K: Kind>() -> Self {
        K::resource_type()
    }

    /// The type with an explicit plural (`networkpolicies`).
    #[must_use]
    pub fn with_plural(mut self, plural: impl Into<String>) -> Self {
        self.plural = Some(plural.into());
        self
    }

    /// The type with extra paths that are always JSON objects (`data`, `spec.template.metadata.labels`).
    #[must_use]
    pub fn with_object_paths<S: Into<String>>(mut self, paths: impl IntoIterator<Item = S>) -> Self {
        self.object_paths.extend(paths.into_iter().map(Into::into));
        self
    }

    /// The `kind`.
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The `apiVersion`.
    pub fn api_version(&self) -> &str {
        &self.api_version
    }

    /// Whether the kind lives in a namespace.
    pub fn is_namespaced(&self) -> bool {
        self.namespaced
    }

    /// The URL plural (`pods`).
    pub fn plural(&self) -> String {
        self.plural
            .clone()
            .unwrap_or_else(|| crate::php::plural(&self.kind.to_lowercase()))
    }

    fn bundled(kind: &str, api_version: &str, namespaced: bool) -> Self {
        Self::custom(kind, api_version, namespaced)
    }
}

/// The Traefik CRD group (`kubernetes.traefik.group`; `traefik.io/v1alpha1` by default).
fn traefik_group() -> String {
    KubernetesConfig::current().traefik_group()
}

const POD_TEMPLATE_PATHS: [&str; 2] = ["spec.template.metadata.labels", "spec.template.metadata.annotations"];

macro_rules! bundled_kinds {
    ($($(#[$meta:meta])* $name:ident => $body:expr;)*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
            pub struct $name;

            impl Kind for $name {
                fn resource_type() -> ResourceType {
                    $body
                }
            }
        )*
    };
}

/// The bundled kinds, as marker types: `Resource<kinds::Pod>` is a pod.
pub mod kinds {
    use super::{Kind, POD_TEMPLATE_PATHS, ResourceType, traefik_group};

    bundled_kinds! {
        /// `ClusterRole` (`rbac.authorization.k8s.io/v1`, cluster-wide).
        ClusterRole => ResourceType::bundled("ClusterRole", "rbac.authorization.k8s.io/v1", false);
        /// `ClusterRoleBinding` (`rbac.authorization.k8s.io/v1`, cluster-wide).
        ClusterRoleBinding => ResourceType::bundled("ClusterRoleBinding", "rbac.authorization.k8s.io/v1", false);
        /// `ConfigMap` (`v1`).
        ConfigMap => ResourceType::bundled("ConfigMap", "v1", true).with_object_paths(["data", "binaryData"]);
        /// `CronJob` (`batch/v1`).
        CronJob => ResourceType::bundled("CronJob", "batch/v1", true).with_object_paths([
            "spec.jobTemplate.metadata.labels",
            "spec.jobTemplate.metadata.annotations",
            "spec.jobTemplate.spec.template.metadata.labels",
            "spec.jobTemplate.spec.template.metadata.annotations",
        ]);
        /// `DaemonSet` (`apps/v1`).
        DaemonSet => ResourceType::bundled("DaemonSet", "apps/v1", true).with_object_paths(POD_TEMPLATE_PATHS);
        /// `Deployment` (`apps/v1`).
        Deployment => ResourceType::bundled("Deployment", "apps/v1", true).with_object_paths(POD_TEMPLATE_PATHS);
        /// `Endpoints` (`v1`).
        Endpoints => ResourceType::bundled("Endpoints", "v1", true).with_plural("endpoints");
        /// `Event` (`v1`).
        Event => ResourceType::bundled("Event", "v1", true);
        /// `HorizontalPodAutoscaler` (`autoscaling/v2`).
        HorizontalPodAutoscaler => ResourceType::bundled("HorizontalPodAutoscaler", "autoscaling/v2", true);
        /// `Ingress` (`networking.k8s.io/v1`).
        Ingress => ResourceType::bundled("Ingress", "networking.k8s.io/v1", true);
        /// `Job` (`batch/v1`).
        Job => ResourceType::bundled("Job", "batch/v1", true).with_object_paths(POD_TEMPLATE_PATHS);
        /// `LimitRange` (`v1`).
        LimitRange => ResourceType::bundled("LimitRange", "v1", true);
        /// `Namespace` (`v1`, cluster-wide; the PHP twin's `KubernetesNamespace`).
        Namespace => ResourceType::bundled("Namespace", "v1", false);
        /// `NetworkPolicy` (`networking.k8s.io/v1`).
        NetworkPolicy => ResourceType::bundled("NetworkPolicy", "networking.k8s.io/v1", true).with_plural("networkpolicies");
        /// `Node` (`v1`, cluster-wide).
        Node => ResourceType::bundled("Node", "v1", false);
        /// `PersistentVolume` (`v1`, cluster-wide).
        PersistentVolume => ResourceType::bundled("PersistentVolume", "v1", false);
        /// `PersistentVolumeClaim` (`v1`).
        PersistentVolumeClaim => ResourceType::bundled("PersistentVolumeClaim", "v1", true);
        /// `Pod` (`v1`).
        Pod => ResourceType::bundled("Pod", "v1", true);
        /// `ReplicaSet` (`apps/v1`).
        ReplicaSet => ResourceType::bundled("ReplicaSet", "apps/v1", true).with_object_paths(POD_TEMPLATE_PATHS);
        /// `ReplicationController` (`v1`).
        ReplicationController => ResourceType::bundled("ReplicationController", "v1", true).with_object_paths(POD_TEMPLATE_PATHS);
        /// `ResourceQuota` (`v1`).
        ResourceQuota => ResourceType::bundled("ResourceQuota", "v1", true);
        /// `Role` (`rbac.authorization.k8s.io/v1`).
        Role => ResourceType::bundled("Role", "rbac.authorization.k8s.io/v1", true);
        /// `RoleBinding` (`rbac.authorization.k8s.io/v1`).
        RoleBinding => ResourceType::bundled("RoleBinding", "rbac.authorization.k8s.io/v1", true);
        /// `Secret` (`v1`).
        Secret => ResourceType::bundled("Secret", "v1", true).with_object_paths(["data", "stringData"]);
        /// `ServiceAccount` (`v1`).
        ServiceAccount => ResourceType::bundled("ServiceAccount", "v1", true);
        /// `Service` (`v1`).
        Service => ResourceType::bundled("Service", "v1", true);
        /// `StatefulSet` (`apps/v1`).
        StatefulSet => ResourceType::bundled("StatefulSet", "apps/v1", true).with_object_paths(POD_TEMPLATE_PATHS);
        /// `StorageClass` (`storage.k8s.io/v1`, cluster-wide).
        StorageClass => ResourceType::bundled("StorageClass", "storage.k8s.io/v1", false);
        /// Traefik's `IngressRoute` (the configured Traefik group).
        TraefikIngressRoute => ResourceType::bundled("IngressRoute", &traefik_group(), true);
        /// Traefik's `Middleware` (the configured Traefik group).
        TraefikMiddleware => ResourceType::bundled("Middleware", &traefik_group(), true).with_plural("middlewares");
        /// Traefik's `ServersTransport` (the configured Traefik group).
        TraefikServersTransport => ResourceType::bundled("ServersTransport", &traefik_group(), true).with_plural("serverstransports");
        /// Traefik's `TLSOption` (the configured Traefik group).
        TraefikTlsOption => ResourceType::bundled("TLSOption", &traefik_group(), true).with_plural("tlsoptions");
        /// Traefik's `TLSStore` (the configured Traefik group).
        TraefikTlsStore => ResourceType::bundled("TLSStore", &traefik_group(), true).with_plural("tlsstores");
    }

    /// A resource whose type is decided at run time ([`resource_named`](crate::Cluster::resource_named),
    /// the fake's seeding by name). On its own it is an untyped `v1` object.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Dynamic;

    impl Kind for Dynamic {
        fn resource_type() -> ResourceType {
            ResourceType::custom("", "v1", false)
        }
    }
}

/// The accessor names of the bundled kinds, with their types.
pub(crate) fn bundled() -> Vec<(&'static str, ResourceType)> {
    use kinds::{
        ClusterRole, ClusterRoleBinding, ConfigMap, CronJob, DaemonSet, Deployment, Endpoints, Event,
        HorizontalPodAutoscaler, Ingress, Job, LimitRange, Namespace, NetworkPolicy, Node, PersistentVolume,
        PersistentVolumeClaim, Pod, ReplicaSet, ReplicationController, ResourceQuota, Role, RoleBinding, Secret,
        Service, ServiceAccount, StatefulSet, StorageClass, TraefikIngressRoute, TraefikMiddleware,
        TraefikServersTransport, TraefikTlsOption, TraefikTlsStore,
    };
    vec![
        ("clusterRoles", ClusterRole::resource_type()),
        ("clusterRoleBindings", ClusterRoleBinding::resource_type()),
        ("configMaps", ConfigMap::resource_type()),
        ("cronJobs", CronJob::resource_type()),
        ("daemonSets", DaemonSet::resource_type()),
        ("deployments", Deployment::resource_type()),
        ("endpoints", Endpoints::resource_type()),
        ("events", Event::resource_type()),
        ("horizontalPodAutoscalers", HorizontalPodAutoscaler::resource_type()),
        ("ingresses", Ingress::resource_type()),
        ("jobs", Job::resource_type()),
        ("limitRanges", LimitRange::resource_type()),
        ("namespaces", Namespace::resource_type()),
        ("networkPolicies", NetworkPolicy::resource_type()),
        ("nodes", Node::resource_type()),
        ("persistentVolumes", PersistentVolume::resource_type()),
        ("persistentVolumeClaims", PersistentVolumeClaim::resource_type()),
        ("pods", Pod::resource_type()),
        ("replicaSets", ReplicaSet::resource_type()),
        ("replicationControllers", ReplicationController::resource_type()),
        ("resourceQuotas", ResourceQuota::resource_type()),
        ("roles", Role::resource_type()),
        ("roleBindings", RoleBinding::resource_type()),
        ("secrets", Secret::resource_type()),
        ("serviceAccounts", ServiceAccount::resource_type()),
        ("services", Service::resource_type()),
        ("statefulSets", StatefulSet::resource_type()),
        ("storageClasses", StorageClass::resource_type()),
        ("traefikIngressRoutes", TraefikIngressRoute::resource_type()),
        ("traefikMiddlewares", TraefikMiddleware::resource_type()),
        ("traefikServersTransports", TraefikServersTransport::resource_type()),
        ("traefikTlsOptions", TraefikTlsOption::resource_type()),
        ("traefikTlsStores", TraefikTlsStore::resource_type()),
    ]
}

/// Names a `Cluster` already answers (the PHP twin's `Cluster` methods, and their Rust
/// spellings): a resource can't be registered under them.
const CLUSTER_METHODS: &[&str] = &[
    "name",
    "applyConfig",
    "apply_config",
    "namespace",
    "withRedirects",
    "with_redirects",
    "withoutRedirects",
    "without_redirects",
    "followsRedirects",
    "follows_redirects",
    "withRedactedErrors",
    "with_redacted_errors",
    "redactsErrors",
    "redacts_errors",
    "namespaceScope",
    "namespace_scope",
    "withDefaultNamespace",
    "with_default_namespace",
    "defaultNamespace",
    "default_namespace",
    "resource",
    "hasResource",
    "has_resource",
    "resource_named",
    "ping",
    "version",
    "request",
    "execute",
    "url",
    "getUrl",
    "withToken",
    "with_token",
    "withTokenFile",
    "with_token_file",
    "getToken",
    "token",
    "hasToken",
    "has_token",
    "getTokenFile",
    "token_file",
    "withCertificate",
    "with_certificate",
    "withPrivateKey",
    "with_private_key",
    "withCaCertificate",
    "with_ca_certificate",
    "withoutSslVerification",
    "without_ssl_verification",
    "withSslVerification",
    "with_ssl_verification",
    "shouldVerify",
    "should_verify",
    "getManagerName",
    "manager_name",
    "withManagerName",
    "with_manager_name",
    "make",
    "new",
    "when",
    "unless",
    "macro",
    "mixin",
    "hasMacro",
    "flushMacros",
];

/// The resources a cluster resolves by name: the bundled accessors plus the host's own.
#[derive(Debug, Default)]
pub struct ResourceRegistry {
    custom: RwLock<BTreeMap<String, ResourceType>>,
}

impl ResourceRegistry {
    /// A registry with the bundled names and `custom` on top.
    pub(crate) fn new(custom: BTreeMap<String, ResourceType>) -> Arc<Self> {
        Arc::new(Self {
            custom: RwLock::new(custom),
        })
    }

    /// The type registered under `name` (a host's registration wins over a bundled name).
    pub fn type_for(&self, name: &str) -> Option<ResourceType> {
        if let Ok(custom) = self.custom.read()
            && let Some(resource) = custom.get(name)
        {
            return Some(resource.clone());
        }
        bundled()
            .into_iter()
            .find(|(accessor, _)| *accessor == name)
            .map(|(_, resource)| resource)
    }

    /// A host's own type under `name` (config or [`register`](Self::register)), not a
    /// bundled one.
    pub(crate) fn custom_type(&self, name: &str) -> Option<ResourceType> {
        self.custom.read().ok().and_then(|custom| custom.get(name).cloned())
    }

    /// The host's own types (config and [`register`](Self::register)), by name.
    pub(crate) fn custom_types(&self) -> Vec<(String, ResourceType)> {
        self.custom.read().map_or_default(|custom| {
            custom
                .iter()
                .map(|(name, resource)| (name.clone(), resource.clone()))
                .collect()
        })
    }

    /// Takes over types another registry already accepted (names already checked there).
    pub(crate) fn adopt(&self, types: Vec<(String, ResourceType)>) {
        if let Ok(mut custom) = self.custom.write() {
            custom.extend(types);
        }
    }

    /// Every registered name.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = bundled().into_iter().map(|(name, _)| name.to_owned()).collect();
        if let Ok(custom) = self.custom.read() {
            for name in custom.keys() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        names
    }

    /// Registers `resource` under `name`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::UnusableName`] for a name that isn't an identifier, or that a
    /// `Cluster` method already answers.
    pub fn register(&self, name: &str, resource: ResourceType) -> Result<(), KubernetesError> {
        static IDENTIFIER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new("^[A-Za-z_][A-Za-z0-9_]*$").ok());
        let accessor = bundled().iter().any(|(accessor, _)| *accessor == name);
        if !IDENTIFIER.as_ref().is_some_and(|regex| regex.is_match(name))
            || (!accessor && CLUSTER_METHODS.contains(&name))
        {
            return Err(KubernetesError::UnusableName { name: name.to_owned() });
        }
        if let Ok(mut custom) = self.custom.write() {
            custom.insert(name.to_owned(), resource);
        }
        Ok(())
    }
}

impl Clone for ResourceRegistry {
    fn clone(&self) -> Self {
        Self {
            custom: RwLock::new(self.custom.read().map_or_default(|custom| custom.clone())),
        }
    }
}
