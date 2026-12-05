//! PHP's `client.options` beyond `timeout` / `allow_redirects`: extra headers, a proxy and a
//! connect timeout, applied to every apiserver request.

mod common;

use std::time::Duration;

use common::server::{MockServer, Reply};
use kubernetes_api_for_rust_laravel::{Cluster, KubernetesConfig};
use laravel::Application;
use serde_json::json;

fn with_options() -> Application {
    common::create_configured(move |config: &mut KubernetesConfig| {
        config.headers.insert("X-Tenant".to_owned(), "acme".to_owned());
        config
            .headers
            .insert("Authorization".to_owned(), "Bearer stolen".to_owned());
        config.connect_timeout = Some(Duration::from_secs(2));
    })
}

#[laravel::test(app = with_options)]
async fn extra_headers_go_with_every_request(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|_| Reply::json(&json!({"items": []}))).await;
    Cluster::new()
        .with_url(&server.url)
        .with_token("real")
        .pods()
        .get()
        .await?;
    let seen = &server.seen()[0];
    assert_eq!(seen.header("x-tenant"), Some("acme"));
    let authorization: Vec<_> = seen
        .headers
        .iter()
        .filter(|(name, _)| name == "authorization")
        .collect();
    assert_eq!(authorization.len(), 1, "{authorization:?}");
    assert_eq!(authorization[0].1, "Bearer real");
    Ok(())
}

#[tokio::test]
async fn requests_go_through_the_configured_proxy() {
    let proxy = MockServer::http(|_| Reply::json(&json!({"items": []}))).await;
    let url = proxy.url.clone();
    let app = common::create_configured(move |config: &mut KubernetesConfig| config.proxy = Some(url.clone()));
    app.scope(async || {
        Cluster::new()
            .with_url("http://apiserver.invalid")
            .pods()
            .get()
            .await
            .unwrap();
    })
    .await;
    let request = &proxy.seen()[0];
    assert!(
        request.target.starts_with("http://apiserver.invalid/api/v1/"),
        "{}",
        request.target
    );
}

#[test]
#[should_panic(expected = "proxy [not a url] is not a URL")]
fn a_proxy_that_is_no_url_stops_the_boot() {
    let app = common::create_configured(|config: &mut KubernetesConfig| config.proxy = Some("not a url".to_owned()));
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

#[laravel::test(app = with_options)]
async fn a_raw_request_can_stream_its_answer(app: Application) -> laravel::Result<()> {
    use futures_util::StreamExt;
    use kubernetes_api_for_rust_laravel::{KubernetesError, Query};

    let _ = &app;
    let server = MockServer::http(|seen| {
        if seen.target.starts_with("/missing") {
            Reply::Full {
                status: 404,
                headers: vec![],
                body: b"{\"kind\":\"Status\",\"code\":404}".to_vec(),
            }
        } else {
            Reply::Chunks {
                status: 200,
                parts: vec![
                    (Duration::ZERO, b"line one\n".to_vec()),
                    (Duration::from_millis(50), b"line two\n".to_vec()),
                ],
                hold: Duration::ZERO,
            }
        }
    })
    .await;
    let cluster = Cluster::new().with_url(&server.url);
    let mut stream = cluster
        .request_stream(
            http::Method::GET,
            "/api/v1/namespaces/default/pods/web/log",
            Query::new(),
            "",
            None,
        )
        .await?;
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk?);
    }
    assert_eq!(body, b"line one\nline two\n");
    assert_eq!(
        server.seen()[0].header("accept-encoding"),
        None,
        "a stream stays uncompressed"
    );

    let missing = cluster
        .request_stream(http::Method::GET, "/missing", Query::new(), "", None)
        .await;
    assert!(matches!(missing, Err(KubernetesError::Api(ref error)) if error.status() == 404));
    Ok(())
}
