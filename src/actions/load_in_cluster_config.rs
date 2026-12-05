use crate::data::KubeConfig;
use crate::{InClusterConfigLoader, KubernetesError};

/// Reads the pod's service-account connection.
#[derive(Debug, Clone, Default)]
pub struct LoadInClusterConfig {
    loader: InClusterConfigLoader,
    offline: bool,
}

impl LoadInClusterConfig {
    /// The action, reading the mounted service-account files.
    pub fn new(loader: InClusterConfigLoader) -> Self {
        Self { loader, offline: false }
    }

    /// The fake's version: nothing is read, the connection has no URL.
    pub(crate) fn offline() -> Self {
        Self {
            loader: InClusterConfigLoader::default(),
            offline: true,
        }
    }

    /// The in-cluster settings.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::KubeConfig`] outside a pod or without the token or CA.
    pub async fn execute(&self) -> Result<KubeConfig, KubernetesError> {
        if self.offline {
            return Ok(KubeConfig::new(""));
        }
        Ok(self.loader.load().await?)
    }
}
