//! The connection for code running in a pod: the service host and port from the
//! environment, the mounted service-account token and CA.

use crate::data::KubeConfig;
use crate::{KubeConfigError, php};

const TOKEN_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/token";
const CA_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt";

/// Loads the in-cluster service-account connection.
#[derive(Debug, Clone)]
#[allow(clippy::option_option)] // `None` reads the environment; `Some(None)` is an unset variable
pub struct InClusterConfigLoader {
    token_path: String,
    ca_path: String,
    host: Option<Option<String>>,
    port: Option<Option<String>>,
}

impl Default for InClusterConfigLoader {
    fn default() -> Self {
        Self::new(TOKEN_PATH, CA_PATH)
    }
}

impl InClusterConfigLoader {
    /// A loader reading the token and CA from these paths.
    pub fn new(token_path: impl Into<String>, ca_path: impl Into<String>) -> Self {
        Self {
            token_path: token_path.into(),
            ca_path: ca_path.into(),
            host: None,
            port: None,
        }
    }

    /// Uses this service host and port instead of `KUBERNETES_SERVICE_HOST` / `_PORT`.
    #[must_use]
    pub fn with_service(mut self, host: Option<&str>, port: Option<&str>) -> Self {
        self.host = Some(host.map(str::to_owned));
        self.port = Some(port.map(str::to_owned));
        self
    }

    /// The connection. The token is re-read before every request (the kubelet rotates
    /// it); the one read here is the fallback while the file can't be read.
    ///
    /// # Errors
    ///
    /// [`KubeConfigError`] outside a pod, or without a token or the CA (a token never
    /// travels over unverified TLS).
    pub async fn load(&self) -> Result<KubeConfig, KubeConfigError> {
        let host = match &self.host {
            Some(host) => host.clone(),
            None => std::env::var("KUBERNETES_SERVICE_HOST").ok(),
        };
        let port = match &self.port {
            Some(port) => port.clone(),
            None => std::env::var("KUBERNETES_SERVICE_PORT").ok(),
        };
        let (Some(mut host), Some(port)) = (
            host.filter(|host| !host.is_empty()),
            port.filter(|port| !port.is_empty()),
        ) else {
            return Err(KubeConfigError::NotInCluster);
        };
        if !is_file(&self.token_path).await {
            return Err(KubeConfigError::TokenNotFound {
                path: self.token_path.clone(),
            });
        }
        let token = tokio::fs::read(&self.token_path)
            .await
            .map_err(|_| KubeConfigError::TokenEmpty)?;
        let token = String::from_utf8_lossy(&token);
        let token = php::trim(&token);
        if token.is_empty() {
            return Err(KubeConfigError::TokenEmpty);
        }
        if !is_file(&self.ca_path).await {
            return Err(KubeConfigError::CaNotFound {
                path: self.ca_path.clone(),
            });
        }
        if host.contains(':') && !host.starts_with('[') {
            host = format!("[{host}]");
        }
        let mut config = KubeConfig::new(format!("https://{host}:{port}"));
        config.token = Some(token.to_owned());
        config.certificate_authority_path = Some(self.ca_path.clone());
        config.token_file = Some(self.token_path.clone());
        Ok(config)
    }
}

async fn is_file(path: &str) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|metadata| metadata.is_file())
}
