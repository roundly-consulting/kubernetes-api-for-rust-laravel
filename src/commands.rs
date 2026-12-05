//! The `kubernetes:ping` console command, with the PHP twin's name, argument and output.

use laravel::console::{Console, command};

use crate::KubernetesError;

/// Check connectivity to a Kubernetes cluster by calling its /version endpoint.
#[command("kubernetes:ping")]
pub async fn ping(
    /// The cluster name to ping (the default cluster when omitted).
    cluster: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let name = cluster.filter(|name| !name.is_empty());
    let api = crate::kubernetes().await?;
    let cluster = match api.cluster(name.as_deref()).await {
        Ok(cluster) => cluster,
        Err(error @ KubernetesError::ClusterNotFound { .. }) => {
            console.error(error.to_string());
            return Ok(1);
        }
        Err(error) => return Err(error.into()),
    };
    let label = cluster.name().map_or_else(|| cluster.url().to_owned(), str::to_owned);
    // Through the cluster's transport: the same rate limiter as resource operations, and the
    // fake answers it in tests.
    match cluster.version().await {
        Ok(version) => {
            let server = if version.git_version.is_empty() {
                "unknown"
            } else {
                version.git_version.as_str()
            };
            console.info(format!("Connected to {label} — server {server}"));
            Ok(0)
        }
        Err(error) => {
            console.error(format!("Could not reach {label}: {error}"));
            Ok(1)
        }
    }
}
