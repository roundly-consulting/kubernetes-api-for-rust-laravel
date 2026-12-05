use crate::data::KubeConfig;
use crate::{KubeConfigLoader, KubernetesError};

/// Reads a kubeconfig file (or `KUBECONFIG` / `~/.kube/config`) into connection settings.
#[derive(Debug, Clone, Default)]
pub struct LoadKubeConfig {
    loader: KubeConfigLoader,
    offline: bool,
}

impl LoadKubeConfig {
    /// The action, reading the environment's `KUBECONFIG` and `HOME`.
    pub fn new(loader: KubeConfigLoader) -> Self {
        Self { loader, offline: false }
    }

    /// The fake's version: no file is read, the connection has no URL.
    pub(crate) fn offline() -> Self {
        Self {
            loader: KubeConfigLoader::new(),
            offline: true,
        }
    }

    /// The settings for `context` (the `current-context` when `None`) in the file at `path`
    /// (`KUBECONFIG` / `~/.kube/config` when `None`).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::KubeConfig`] for a missing, invalid or unsupported kubeconfig.
    pub async fn execute(&self, path: Option<&str>, context: Option<&str>) -> Result<KubeConfig, KubernetesError> {
        if self.offline {
            return Ok(KubeConfig::new(""));
        }
        Ok(self.loader.load(path, context).await?)
    }
}
