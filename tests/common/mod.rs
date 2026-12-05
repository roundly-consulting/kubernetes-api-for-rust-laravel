//! The test application and the cluster the contract fixtures are recorded against.

#![allow(dead_code)]

use kubernetes_api_for_rust_laravel::{Cluster, KubernetesServiceProvider};
use laravel::Application;
use laravel::foundation::ApplicationBuilder;

/// Rate limits off: tests that need them register the limiter provider themselves.
pub const QUIET: [(&str, &str); 1] = [("KUBERNETES_RATELIMIT_ENABLED", "false")];

/// The package's test app builder, quiet.
pub fn configure() -> ApplicationBuilder {
    testing_for_rust_laravel::app::configure(env!("CARGO_MANIFEST_DIR"), KubernetesServiceProvider).with_envs(QUIET)
}

/// The package's test app, quiet.
pub fn create() -> Application {
    configure().create()
}

/// The test app with extra settings.
pub fn create_with(envs: &[(&str, &str)]) -> Application {
    configure()
        .with_envs(envs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())))
        .create()
}

/// `contractCluster()`: the cluster the PHP fixtures were recorded against.
pub fn contract_cluster(url: &str, manager: Option<&str>) -> Cluster {
    let cluster = Cluster::new().with_url(url).with_token("test-token");
    let cluster = match manager {
        Some(manager) => cluster.with_manager_name(manager),
        None => cluster.without_manager_name(),
    };
    cluster
        .with_default_namespace("apps")
        .unwrap_or_else(|error| panic!("{error}"))
}

/// The default contract cluster.
pub fn cluster() -> Cluster {
    contract_cluster("https://k8s.test:6443", Some("roundly"))
}

/// The error message, or `(no error)`.
pub fn message<T, E: std::fmt::Display>(result: Result<T, E>) -> String {
    match result {
        Ok(_) => "(no error)".to_owned(),
        Err(error) => error.to_string(),
    }
}

/// The messages name Rust methods where PHP names its own (a documented deviation): this maps
/// them back so the PHP goldens compare.
pub fn php_spelling(message: &str) -> String {
    [
        ("set_name()", "setName()"),
        ("set_cluster()", "setCluster()"),
        ("kubernetes()", "the Kubernetes facade"),
        ("request_token()", "requestToken()"),
        ("dry_run()", "dryRun()"),
        ("with_redirects()", "withRedirects()"),
    ]
    .iter()
    .fold(message.to_owned(), |message, (rust, php)| message.replace(rust, php))
}

/// The error message in PHP spelling, or `(no error)`.
pub fn php_message<T, E: std::fmt::Display>(result: Result<T, E>) -> String {
    php_spelling(&message(result))
}

/// A contract fixture copied from the PHP twin.
pub fn golden(name: &str) -> serde_json::Value {
    testing_for_rust_laravel::goldens::json(env!("CARGO_MANIFEST_DIR"), &format!("contract/{name}"))
}

/// The test app with code-only settings changed.
pub fn create_configured(
    change: impl Fn(&mut kubernetes_api_for_rust_laravel::KubernetesConfig) + Send + Sync + 'static,
) -> Application {
    configure()
        .with_config(move |config, _| change(config.section_mut::<kubernetes_api_for_rust_laravel::KubernetesConfig>()))
        .create()
}

/// The moment the PHP fixtures were recorded at (`2026-01-02T03:04:05Z`).
pub fn fixture_time() -> laravel::time::Timestamp {
    "2026-01-02T03:04:05Z".parse().unwrap_or_else(|error| panic!("{error}"))
}

pub mod server;

/// The test app with the HTTP-client rate limiter registered and rate limits on.
pub fn limited_with(envs: &'static [(&'static str, &'static str)]) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(http_client_rate_limits_for_rust_laravel::HttpClientRateLimitsServiceProvider);
            providers.add(KubernetesServiceProvider);
        })
        .with_envs(envs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())))
        .create()
}
