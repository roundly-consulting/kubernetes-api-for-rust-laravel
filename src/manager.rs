use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use package_toolkit_for_rust_laravel::async_trait;

use crate::actions::{LoadInClusterConfig, LoadKubeConfig, PingCluster, ResolveCluster};
use crate::data::{KubeConfig, VersionInfo};
use crate::kind::{ResourceRegistry, ResourceType};
use crate::transport::Transport;
use crate::transport::http::HttpTransport;
use crate::{Cluster, ClusterDefinition, KubernetesApi, KubernetesConfig, KubernetesError};

/// The package's API: the configured clusters, resolved once, and ad-hoc ones. Each method
/// runs an action.
pub struct KubernetesManager {
    transport: Arc<dyn Transport>,
    registry: OnceLock<Arc<ResourceRegistry>>,
    definitions: RwLock<BTreeMap<String, ClusterDefinition>>,
    resolved: RwLock<HashMap<String, Cluster>>,
    /// Bumped (under the `resolved` lock) by every code registration, so a resolution that
    /// started before one is never cached over it.
    generation: AtomicU64,
    offline: bool,
}

impl std::fmt::Debug for KubernetesManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KubernetesManager")
            .field("clusters", &self.clusters())
            .finish_non_exhaustive()
    }
}

impl Default for KubernetesManager {
    fn default() -> Self {
        Self::new()
    }
}

impl KubernetesManager {
    /// A manager sending over HTTP.
    pub fn new() -> Self {
        Self::with_transport(Arc::new(HttpTransport), false)
    }

    /// A manager over `transport`; `offline` resolves kubeconfig and in-cluster sources to
    /// an empty connection (the fake).
    pub(crate) fn with_transport(transport: Arc<dyn Transport>, offline: bool) -> Self {
        Self {
            transport,
            registry: OnceLock::new(),
            definitions: RwLock::new(BTreeMap::new()),
            resolved: RwLock::new(HashMap::new()),
            generation: AtomicU64::new(0),
            offline,
        }
    }

    /// The named resources, read from the configuration on first use.
    fn registry(&self) -> &Arc<ResourceRegistry> {
        self.registry
            .get_or_init(|| ResourceRegistry::new(KubernetesConfig::current().resources))
    }

    /// Takes over the resource types registered on the API a fake replaces.
    pub(crate) fn adopt_resources(&self, types: Vec<(String, ResourceType)>) {
        self.registry().adopt(types);
    }

    fn kube_config(&self) -> LoadKubeConfig {
        if self.offline {
            LoadKubeConfig::offline()
        } else {
            LoadKubeConfig::default()
        }
    }

    fn in_cluster_config(&self) -> LoadInClusterConfig {
        if self.offline {
            LoadInClusterConfig::offline()
        } else {
            LoadInClusterConfig::default()
        }
    }

    fn resolver(&self) -> ResolveCluster {
        ResolveCluster::with(
            Arc::clone(&self.transport),
            Arc::clone(self.registry()),
            self.kube_config(),
            self.in_cluster_config(),
        )
    }

    fn new_cluster(&self, name: Option<&str>) -> Cluster {
        Cluster::with_transport(
            Arc::clone(&self.transport),
            Arc::clone(self.registry()),
            name.map(str::to_owned),
        )
    }

    /// The default cluster's name (`kubernetes.default`).
    pub(crate) fn default_cluster_name() -> String {
        KubernetesConfig::current().default_cluster().to_owned()
    }

    /// Keeps a resolved cluster for later calls, unless a cluster was registered in code since
    /// `generation` (then the caller resolves again; `false`).
    fn cache(&self, name: &str, generation: u64, cluster: &Cluster) -> bool {
        let Ok(mut resolved) = self.resolved.write() else {
            return true;
        };
        if self.generation.load(Ordering::SeqCst) != generation {
            return false;
        }
        resolved.insert(name.to_owned(), cluster.clone());
        true
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    async fn resolve(&self, name: &str) -> Result<Cluster, KubernetesError> {
        let definition = self
            .definitions
            .read()
            .ok()
            .and_then(|definitions| definitions.get(name).cloned());
        if let Some(definition) = definition {
            return definition(self.new_cluster(Some(name)));
        }
        let configured = KubernetesConfig::current().cluster_definitions();
        let Some(config) = configured.get(name) else {
            return Err(KubernetesError::ClusterNotFound { name: name.to_owned() });
        };
        self.resolver().execute(name, config).await
    }
}

#[async_trait]
impl KubernetesApi for KubernetesManager {
    async fn cluster(&self, name: Option<&str>) -> Result<Cluster, KubernetesError> {
        let name = name.map_or_else(Self::default_cluster_name, str::to_owned);
        if let Some(cluster) = self
            .resolved
            .read()
            .ok()
            .and_then(|resolved| resolved.get(&name).cloned())
        {
            return Ok(cluster);
        }
        loop {
            let generation = self.generation();
            let cluster = self.resolve(&name).await?;
            if self.cache(&name, generation, &cluster) {
                return Ok(cluster);
            }
        }
    }

    fn has_cluster(&self, name: &str) -> bool {
        self.definitions
            .read()
            .is_ok_and(|definitions| definitions.contains_key(name))
            || KubernetesConfig::current().cluster_definitions().contains_key(name)
    }

    fn clusters(&self) -> Vec<String> {
        let mut names: Vec<String> = KubernetesConfig::current().cluster_definitions().into_keys().collect();
        if let Ok(definitions) = self.definitions.read() {
            for name in definitions.keys() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        names
    }

    fn register_cluster(&self, name: &str, definition: ClusterDefinition) {
        if let Ok(mut definitions) = self.definitions.write() {
            definitions.insert(name.to_owned(), definition);
        }
        if let Ok(mut resolved) = self.resolved.write() {
            self.generation.fetch_add(1, Ordering::SeqCst);
            resolved.remove(name);
        }
    }

    fn register_resource(&self, name: &str, resource: ResourceType) -> Result<(), KubernetesError> {
        self.registry().register(name, resource)
    }

    async fn namespace(&self, namespace: &str) -> Result<Cluster, KubernetesError> {
        self.cluster(None).await?.namespace(namespace)
    }

    async fn ping(&self) -> Result<bool, KubernetesError> {
        PingCluster::new().execute(&self.cluster(None).await?).await
    }

    async fn version(&self) -> Result<VersionInfo, KubernetesError> {
        self.cluster(None).await?.version().await
    }

    fn url(&self, url: &str) -> Cluster {
        self.new_cluster(None).with_url(url)
    }

    fn connect(&self, config: KubeConfig) -> Cluster {
        self.new_cluster(None).apply_config(config)
    }

    async fn from_kube_config(&self, path: Option<&str>, context: Option<&str>) -> Result<Cluster, KubernetesError> {
        Ok(self.connect(self.kube_config().execute(path, context).await?))
    }

    async fn in_cluster(&self) -> Result<Cluster, KubernetesError> {
        Ok(self.connect(self.in_cluster_config().execute().await?))
    }

    fn registered_resources(&self) -> Vec<(String, ResourceType)> {
        self.registry().custom_types()
    }

    fn cluster_definitions(&self) -> Vec<(String, ClusterDefinition)> {
        self.definitions.read().map_or_default(|definitions| {
            definitions
                .iter()
                .map(|(name, definition)| (name.clone(), Arc::clone(definition)))
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cluster_resolved_before_a_registration_is_not_cached() {
        let manager = KubernetesManager::new();
        let started = manager.generation();
        // Another task registers the name while this one still resolves the configured cluster.
        manager.register_cluster(
            "x",
            Arc::new(|cluster: Cluster| Ok(cluster.with_url("https://code.test"))),
        );
        let stale = Cluster::new().with_url("https://config.test");
        assert!(
            !manager.cache("x", started, &stale),
            "the stale cluster must not be kept"
        );
        assert!(
            manager
                .resolved
                .read()
                .is_ok_and(|resolved| !resolved.contains_key("x"))
        );
        let current = manager.generation();
        assert!(manager.cache("x", current, &stale));
    }
}
