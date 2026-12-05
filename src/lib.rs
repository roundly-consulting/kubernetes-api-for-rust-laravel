//! A Kubernetes API client for Laravel Rust: configured and ad-hoc clusters, 33 typed
//! resources plus custom ones, kubeconfig and in-cluster auth, list / watch / logs / exec,
//! patches (strategic merge, merge, JSON, server-side apply), scale, rollout restarts,
//! service-account token requests, per-cluster rate limits and a fake apiserver for tests.
//!
//! The twin of the PHP package `roundly-consulting/kubernetes-api-for-laravel`: the same
//! settings, requests, manifests and errors.
//!
//! The public API comes in three layers that run the same code:
//!
//! - [`kubernetes()`]: the facade stand-in, resolving the [`KubernetesApi`] contract from
//!   the container (a test can swap in [`KubernetesFake`]);
//! - [`KubernetesManager`]: the contract's implementation, for dependency injection;
//! - [`actions`]: the cluster-level use cases; resource operations live on [`Resource`].
//!
//! Register [`KubernetesServiceProvider`] (and, with rate limits on, the
//! `http-client-rate-limits` provider) in your application:
//!
//! ```ignore
//! Application::configure().with_providers(|providers| {
//!     providers.add(http_client_rate_limits_for_rust_laravel::HttpClientRateLimitsServiceProvider);
//!     providers.add(kubernetes_api_for_rust_laravel::KubernetesServiceProvider);
//! });
//! ```

use laravel::container::Inject;

pub mod actions;
mod attributes;
mod cluster;
mod commands;
mod config;
mod contract;
#[cfg(test)]
mod contract_tests;
pub mod data;
mod error;
mod fake;
mod integration_guard;
mod kind;
mod kubeconfig;
mod manager;
mod php;
mod provider;
mod query;
mod resource;
mod resources;
mod support;
mod transport;
pub mod types;
pub mod websocket;

pub use attributes::{Attributes, Type};
pub use cluster::{ByteStream, Cluster};
pub use config::{ClusterConfig, ClusterSource, DEFAULT_TRAEFIK_GROUP, KubernetesConfig};
pub use contract::{ClusterDefinition, KubernetesApi};
/// Re-exported for the enums' `label()` and `options()`, so hosts need no enums line.
pub use enums_for_rust_laravel::Helpers;
pub use error::{ApiError, KubeConfigError, KubernetesError, ScopeViolation, TokenRequestProblem, WebSocketError};
pub use fake::{Constraint, KubernetesFake, RecordedRequest, RequestVerb};
pub use integration_guard::IntegrationGuard;
pub use kind::{Kind, ResourceRegistry, ResourceType, kinds};
pub use kubeconfig::{InClusterConfigLoader, KubeConfigLoader, remove_temporary_pem_files};
pub use manager::KubernetesManager;
pub use provider::KubernetesServiceProvider;
pub use query::{Query, QueryValue};
pub use resource::Resource;
pub use resource::{DEFAULT_FIELD_MANAGER, LineStream, ResourceStream, WatchStream};
pub use resources::{MIN_TOKEN_EXPIRATION_SECONDS, TOKEN_BINDABLE_KINDS, VOLUME_SOURCES};
pub use transport::ApiResponse;

#[doc(hidden)]
pub use resources::iso;
#[doc(hidden)]
pub use support::path_segment::check as check_segment;

/// The package's API, as registered in the container: the manager, or a fake in tests.
///
/// # Errors
///
/// The toolkit's [`NoApplication`](package_toolkit_for_rust_laravel::app::NoApplication)
/// outside a running application (never a panic), or the container's error when no provider
/// registered it (`KubernetesServiceProvider` is missing).
pub async fn kubernetes() -> laravel::Result<Inject<dyn KubernetesApi>> {
    package_toolkit_for_rust_laravel::app::resolve::<dyn KubernetesApi>().await
}
