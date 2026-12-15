use std::sync::Arc;

use package_toolkit_for_rust_laravel::async_trait;

use crate::cluster::accessors;
use crate::data::{KubeConfig, VersionInfo};
use crate::kind::{Kind, ResourceType, kinds};
use crate::{Cluster, KubernetesError, Resource};

/// A cluster built in code, registered with
/// [`register_cluster`](KubernetesApi::register_cluster): it gets a cluster carrying the
/// name (and the HTTP transport, or the fake's) and returns it configured.
pub type ClusterDefinition = Arc<dyn Fn(Cluster) -> Result<Cluster, KubernetesError> + Send + Sync>;

/// Everything the package offers an application: the configured clusters, ad-hoc ones, and
/// the default cluster's shortcuts.
///
/// Resolve it with [`kubernetes()`](crate::kubernetes); a test swaps in
/// [`KubernetesFake`](crate::KubernetesFake).
#[async_trait]
pub trait KubernetesApi: Send + Sync {
    /// The cluster `name` (the default cluster, `kubernetes.default`, when `None`), resolved
    /// once and reused.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::ClusterNotFound`] for an unknown name,
    /// [`KubernetesError::KubeConfig`] when its kubeconfig or service account can't be
    /// loaded, or the error its definition returned.
    async fn cluster(&self, name: Option<&str>) -> Result<Cluster, KubernetesError>;

    /// Whether `name` is configured or registered.
    fn has_cluster(&self, name: &str) -> bool;

    /// Every configured and registered cluster name.
    fn clusters(&self) -> Vec<String>;

    /// Registers (or replaces) the cluster `name`, built in code.
    fn register_cluster(&self, name: &str, definition: ClusterDefinition);

    /// Registers a custom resource type under `name`, for
    /// [`Cluster::resource_named`](Cluster::resource_named).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::UnusableName`] for a name that isn't an identifier or that a
    /// `Cluster` method already answers.
    fn register_resource(&self, name: &str, resource: ResourceType) -> Result<(), KubernetesError>;

    /// The default cluster, scoped to `namespace`.
    ///
    /// # Errors
    ///
    /// As [`cluster`](Self::cluster), and [`KubernetesError::InvalidSegment`] for an invalid
    /// namespace.
    async fn namespace(&self, namespace: &str) -> Result<Cluster, KubernetesError>;

    /// Whether the default cluster's apiserver answers `/version`.
    ///
    /// # Errors
    ///
    /// As [`cluster`](Self::cluster), and a spent rate limit.
    async fn ping(&self) -> Result<bool, KubernetesError>;

    /// The default cluster's apiserver version.
    ///
    /// # Errors
    ///
    /// As [`cluster`](Self::cluster), and any request error.
    async fn version(&self) -> Result<VersionInfo, KubernetesError>;

    /// An ad-hoc cluster at `url`.
    fn url(&self, url: &str) -> Cluster;

    /// An ad-hoc cluster connected as `config` says.
    fn connect(&self, config: KubeConfig) -> Cluster;

    /// An ad-hoc cluster from a kubeconfig file (or `KUBECONFIG` / `~/.kube/config`).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::KubeConfig`] for a missing, invalid or unsupported kubeconfig.
    #[allow(clippy::wrong_self_convention)] // the PHP twin's `fromKubeConfig()`
    async fn from_kube_config(&self, path: Option<&str>, context: Option<&str>) -> Result<Cluster, KubernetesError>;

    /// An ad-hoc cluster from the pod's service account.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::KubeConfig`] outside a pod or without the token or CA.
    async fn in_cluster(&self) -> Result<Cluster, KubernetesError>;

    /// The clusters registered in code, so a fake installed later keeps them.
    #[doc(hidden)]
    fn cluster_definitions(&self) -> Vec<(String, ClusterDefinition)> {
        Vec::new()
    }

    /// The host's own resource types (config and [`register_resource`](Self::register_resource)),
    /// so a fake installed later keeps them.
    #[doc(hidden)]
    fn registered_resources(&self) -> Vec<(String, ResourceType)> {
        Vec::new()
    }
}

impl dyn KubernetesApi {
    /// A new `K` bound to the default cluster.
    ///
    /// # Errors
    ///
    /// As [`cluster`](KubernetesApi::cluster).
    pub async fn resource<K: Kind>(&self) -> Result<Resource<K>, KubernetesError> {
        Ok(self.cluster(None).await?.resource::<K>())
    }

    /// A new resource of the type registered under `name`, bound to the default cluster.
    ///
    /// # Errors
    ///
    /// As [`cluster`](KubernetesApi::cluster), and [`KubernetesError::UnknownResource`].
    pub async fn resource_named(&self, name: &str) -> Result<Resource<kinds::Dynamic>, KubernetesError> {
        self.cluster(None).await?.resource_named(name)
    }
}

macro_rules! api_accessors {
    ($($method:ident => $name:literal => $kind:ident;)*) => {
        impl dyn KubernetesApi {
            $(
                #[doc = concat!("A new `", stringify!($kind), "` bound to the default cluster (the `", $name, "` accessor).")]
                ///
                /// # Errors
                ///
                /// As [`cluster`](KubernetesApi::cluster).
                pub async fn $method(&self) -> Result<Resource<kinds::$kind>, KubernetesError> {
                    Ok(self.cluster(None).await?.$method())
                }
            )*
        }
    };
}

accessors!(api_accessors);
