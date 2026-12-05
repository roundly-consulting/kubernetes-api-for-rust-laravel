use std::sync::Arc;

use super::{LoadInClusterConfig, LoadKubeConfig};
use crate::kind::ResourceRegistry;
use crate::transport::Transport;
use crate::transport::http::HttpTransport;
use crate::{Cluster, ClusterConfig, ClusterSource, KubernetesConfig, KubernetesError};

/// Builds a configured cluster from its settings: the connection from its source (`url`,
/// `kubeconfig` or `in-cluster`), then the field manager, the default namespace (the
/// cluster's own, then the kubeconfig context's, then `default`), redirects and error
/// redaction.
pub struct ResolveCluster {
    transport: Arc<dyn Transport>,
    registry: Arc<ResourceRegistry>,
    kube_config: LoadKubeConfig,
    in_cluster: LoadInClusterConfig,
}

impl std::fmt::Debug for ResolveCluster {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ResolveCluster").finish_non_exhaustive()
    }
}

impl Default for ResolveCluster {
    fn default() -> Self {
        Self::new()
    }
}

impl ResolveCluster {
    /// The action, sending over HTTP with the configured custom resources.
    pub fn new() -> Self {
        Self {
            transport: Arc::new(HttpTransport),
            registry: ResourceRegistry::new(KubernetesConfig::current().resources),
            kube_config: LoadKubeConfig::default(),
            in_cluster: LoadInClusterConfig::default(),
        }
    }

    pub(crate) fn with(
        transport: Arc<dyn Transport>,
        registry: Arc<ResourceRegistry>,
        kube_config: LoadKubeConfig,
        in_cluster: LoadInClusterConfig,
    ) -> Self {
        Self {
            transport,
            registry,
            kube_config,
            in_cluster,
        }
    }

    /// The cluster `name`, configured as `config` says.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::KubeConfig`] when its kubeconfig or service account can't be
    /// loaded, [`KubernetesError::InvalidSegment`] for an invalid namespace.
    pub async fn execute(&self, name: &str, config: &ClusterConfig) -> Result<Cluster, KubernetesError> {
        let blank = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let mut connection = match config.source {
            ClusterSource::Url => {
                let mut connection = crate::data::KubeConfig::new(blank(&config.url).unwrap_or_default());
                connection.token = config
                    .token
                    .as_ref()
                    .map(|token| token.expose().to_owned())
                    .filter(|token| !token.trim().is_empty());
                connection.client_certificate_path = blank(&config.certificate);
                connection.client_key_path = blank(&config.private_key);
                connection.certificate_authority_path = blank(&config.ca_certificate);
                connection.verify = config.verify;
                connection
            }
            ClusterSource::KubeConfig => {
                self.kube_config
                    .execute(blank(&config.kubeconfig).as_deref(), blank(&config.context).as_deref())
                    .await?
            }
            ClusterSource::InCluster => self.in_cluster.execute().await?,
        };
        let namespace = blank(&config.namespace)
            .or_else(|| connection.namespace.take())
            .unwrap_or_else(|| "default".to_owned());
        let mut cluster = Cluster::with_transport(
            Arc::clone(&self.transport),
            Arc::clone(&self.registry),
            Some(name.to_owned()),
        )
        .apply_config(connection);
        cluster = match blank(&config.manager) {
            Some(manager) => cluster.with_manager_name(manager),
            None => cluster.without_manager_name(),
        };
        let mut cluster = cluster.with_default_namespace(&namespace)?;
        if config.follow_redirects {
            cluster = cluster.with_redirects();
        }
        if config.redact_errors {
            cluster = cluster.with_redacted_errors();
        }
        Ok(cluster)
    }
}
