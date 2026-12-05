//! The manager-level use cases, one struct each. The manager runs every one of them, so a
//! call through [`kubernetes()`](crate::kubernetes), the
//! [`KubernetesManager`](crate::KubernetesManager) or an action runs the same code.
//! Resource operations (`get`, `create`, `patch`, `watch`, …) live on
//! [`Resource`](crate::Resource), as in the PHP twin.

mod load_in_cluster_config;
mod load_kube_config;
mod ping_cluster;
mod resolve_cluster;

pub use load_in_cluster_config::LoadInClusterConfig;
pub use load_kube_config::LoadKubeConfig;
pub use ping_cluster::PingCluster;
pub use resolve_cluster::ResolveCluster;
