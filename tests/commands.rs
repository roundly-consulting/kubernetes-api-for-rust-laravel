//! `kubernetes:ping`.

mod common;

use std::sync::Arc;

use common::server::{MockServer, Reply};
use kubernetes_api_for_rust_laravel::{KubernetesError, KubernetesFake, kubernetes};
use laravel::testing::prelude::*;
use serde_json::json;

#[laravel::test(app = common::create)]
async fn it_reports_a_successful_connection(app: Application) -> laravel::Result<()> {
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
    app.command("kubernetes:ping missing")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("No cluster 'missing' definition found.");
    app.command("kubernetes:ping")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("No cluster URL configured");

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
        Arc::new(|_| Err(KubernetesError::Unavailable("no credentials".into()))),
    );
    app.command("kubernetes:ping refused").await.assert_exit_code(1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_is_answered_by_the_fake(app: Application) -> laravel::Result<()> {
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
