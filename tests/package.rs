//! The crate follows the package rules, and its provider boots and refuses what it can't run.

mod common;

use std::sync::{Arc, Mutex};

use http_client_rate_limits_for_rust_laravel::HttpClientRateLimitsServiceProvider;
use kubernetes_api_for_rust_laravel::{KubernetesError, KubernetesServiceProvider, kubernetes};
use laravel::Application;

const DIR: &str = env!("CARGO_MANIFEST_DIR");

/// `rsa` (D10) comes in through the toolkit; the TLS crates are laravel-rust's own.
#[test]
fn runtime_dependencies_follow_the_policy() {
    testing_for_rust_laravel::deps::assert_runtime_deps_allowed(DIR, &["async-trait", "rsa", "p384", "p521"]);
}

#[test]
fn the_manifest_keeps_the_package_rules() {
    testing_for_rust_laravel::manifest::assert_manifest_conforms(DIR);
}

#[test]
fn the_manager_reaches_every_action() {
    testing_for_rust_laravel::api::assert_manager_reaches_every_action(DIR, 4);
}

fn limited() -> Application {
    Application::configure()
        .for_testing(DIR)
        .with_providers(|providers| {
            providers.add(HttpClientRateLimitsServiceProvider);
            providers.add(KubernetesServiceProvider);
        })
        .create()
}

#[laravel::test(app = limited)]
async fn it_boots_with_the_rate_limiter(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let api = kubernetes().await?;
    assert!(api.has_cluster("default"));
    assert_eq!(api.clusters(), vec!["default".to_owned()]);
    Ok(())
}

#[test]
#[should_panic(expected = "HttpClientRateLimitsServiceProvider")]
fn rate_limits_without_the_limiter_stop_the_boot() {
    let app = testing_for_rust_laravel::app::configure(DIR, KubernetesServiceProvider).create();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        drop(
            app.resolve::<dyn kubernetes_api_for_rust_laravel::KubernetesApi>()
                .await,
        );
    });
}

#[test]
#[should_panic(expected = "KUBERNETES_SOURCE")]
fn a_junk_source_stops_the_boot() {
    let _ = common::create_with(&[("KUBERNETES_SOURCE", "ftp")]);
}

#[test]
#[should_panic(expected = "KUBERNETES_VERIFY_SSL")]
fn a_junk_boolean_stops_the_boot() {
    let _ = common::create_with(&[("KUBERNETES_VERIFY_SSL", "ture")]);
}

#[test]
#[should_panic(expected = "KUBERNETES_STREAM_TIMEOUT")]
fn an_out_of_range_stream_timeout_stops_the_boot() {
    let _ = common::create_with(&[("KUBERNETES_STREAM_TIMEOUT", "-1")]);
}

#[test]
fn server_errors_are_500_class_and_client_errors_are_not() {
    let status = |error: KubernetesError| laravel::Error::from(error).status().as_u16();
    assert_eq!(status(KubernetesError::NoApplication), 500);
    assert_eq!(status(KubernetesError::ClusterNotFound { name: "x".into() }), 500);
    assert_eq!(status(KubernetesError::MissingName), 422);
}

/// A server-side failure is reported like any other 5xx, as the PHP twin leaves its
/// exceptions reportable: the provider must not silence the crate's errors.
#[laravel::test]
async fn a_500_class_error_is_reported() -> laravel::Result<()> {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&seen);
    let app = common::configure()
        .with_errors(move |errors, _| {
            let sink = Arc::clone(&sink);
            errors.report_all(move |error| sink.lock().unwrap().push(error.to_string()));
        })
        .create();
    app.scope(async || {
        laravel::report(KubernetesError::ClusterNotFound { name: "prod".into() });
        Ok::<(), laravel::Error>(())
    })
    .await?;
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen, vec!["No cluster 'prod' definition found.".to_owned()]);
    Ok(())
}
