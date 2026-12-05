use crate::{Cluster, KubernetesError};

/// Checks that a cluster's apiserver answers `/version`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PingCluster;

impl PingCluster {
    /// The action.
    pub fn new() -> Self {
        Self
    }

    /// Whether `cluster` answers: an error answer, no answer and a missing URL are `false`.
    ///
    /// # Errors
    ///
    /// Anything else, such as a spent rate limit or no running application.
    pub async fn execute(&self, cluster: &Cluster) -> Result<bool, KubernetesError> {
        cluster.ping().await
    }
}
