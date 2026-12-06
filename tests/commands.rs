//! `kubernetes:ping`.

mod common;

use std::sync::Arc;

use common::server::{MockServer, Reply};
use kubernetes_api_for_rust_laravel::{KubeConfigLoader, KubernetesError, KubernetesFake, kubernetes};
use laravel::testing::prelude::*;
use serde_json::json;

/// Every ping removes the temp PEM files the process wrote, so the tests here run one at a time:
/// otherwise one test's ping deletes the file another just asserted on.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[laravel::test(app = common::create)]
async fn it_reports_a_successful_connection(app: Application) -> laravel::Result<()> {
    let _serial = SERIAL.lock().await;
    let server = MockServer::http(|_| Reply::json(&json!({"gitVersion": "v1.34.0"}))).await;
    let url = server.url.clone();
    kubernetes()
        .await?
        .register_cluster("orbstack", Arc::new(move |cluster| Ok(cluster.with_url(&url))));
    app.command("kubernetes:ping orbstack")
        .await
        .assert_successful()
        .assert_error_output_contains("Connected to orbstack — server v1.34.0");

    let empty = MockServer::http(|_| Reply::json(&json!({}))).await;
    let url = empty.url.clone();
    kubernetes()
        .await?
        .register_cluster("bare", Arc::new(move |cluster| Ok(cluster.with_url(&url))));
    app.command("kubernetes:ping bare")
        .await
        .assert_successful()
        .assert_error_output_contains("server unknown");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_fails_for_an_unknown_cluster_a_missing_url_or_an_unreachable_server(
    app: Application,
) -> laravel::Result<()> {
    let _serial = SERIAL.lock().await;
    app.command("kubernetes:ping missing")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("No cluster 'missing' definition found.");
    let missing_url = KubernetesError::MissingUrl {
        cluster: Some("default".into()),
    }
    .to_string();
    app.command("kubernetes:ping")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains(&missing_url)
        .assert_output_missing("Could not reach");

    let server = MockServer::http(|_| Reply::Full {
        status: 500,
        headers: Vec::new(),
        body: b"boom".to_vec(),
    })
    .await;
    let url = server.url.clone();
    kubernetes()
        .await?
        .register_cluster("broken", Arc::new(move |cluster| Ok(cluster.with_url(&url))));
    app.command("kubernetes:ping broken")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("Could not reach broken");

    kubernetes().await?.register_cluster(
        "refused",
        Arc::new(|_| Err(KubernetesError::IntegrationGuard("no credentials".into()))),
    );
    app.command("kubernetes:ping refused")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("no credentials");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_is_answered_by_the_fake(app: Application) -> laravel::Result<()> {
    let _serial = SERIAL.lock().await;
    let fake = KubernetesFake::install(&app).await;
    fake.stub_git_version("v1.31.4");
    app.command("kubernetes:ping")
        .await
        .assert_successful()
        .assert_error_output_contains("v1.31.4");
    fake.unreachable(true);
    app.command("kubernetes:ping")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("Could not reach default: Kubernetes fake: cluster default is unreachable.");
    Ok(())
}

fn limited() -> Application {
    common::limited_with(&[])
}

#[laravel::test(app = limited)]
async fn the_ping_goes_through_the_cluster_rate_limiter(app: Application) -> laravel::Result<()> {
    let _serial = SERIAL.lock().await;
    let limits = http_client_rate_limits_for_rust_laravel::RateLimitsFake::install(&app);
    let server = MockServer::http(|_| Reply::json(&json!({"gitVersion": "v1.34.0"}))).await;
    let url = server.url.clone();
    kubernetes()
        .await?
        .register_cluster("orbstack", Arc::new(move |cluster| Ok(cluster.with_url(&url))));
    app.command("kubernetes:ping orbstack").await.assert_successful();
    limits.assert_allowed(Some(&format!("k8s:app:127.0.0.1:{}", server.port)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_ping_removes_the_key_files_an_inline_kubeconfig_wrote(app: Application) -> laravel::Result<()> {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config");
    // base64 of "ping-only CA": contents no other test writes.
    std::fs::write(
        &path,
        "current-context: a\nclusters:\n- name: a\n  cluster: {server: https://x, certificate-authority-data: cGluZy1vbmx5IENB}\nusers:\n- name: a\n  user: {}\ncontexts:\n- name: a\n  context: {cluster: a, user: a}\n",
    )
    .unwrap();
    let pem = KubeConfigLoader::new()
        .with_kubeconfig_env(None)
        .with_home(None)
        .load(path.to_str(), None)
        .await?
        .certificate_authority_path
        .unwrap();
    assert!(std::path::Path::new(&pem).exists());
    let server = MockServer::http(|_| Reply::json(&json!({"gitVersion": "v1.34.0"}))).await;
    let url = server.url.clone();
    kubernetes()
        .await?
        .register_cluster("inline", Arc::new(move |cluster| Ok(cluster.with_url(&url))));
    app.command("kubernetes:ping inline").await.assert_successful();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(!std::path::Path::new(&pem).exists());
    Ok(())
}
