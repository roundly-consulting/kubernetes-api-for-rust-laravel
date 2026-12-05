//! Every error message matches the PHP twin's `errors.json` (Rust method names aside, which
//! `common::php_spelling` maps back).

mod common;

use kubernetes_api_for_rust_laravel::types::{TraefikRoute, Volume};
use kubernetes_api_for_rust_laravel::{
    Cluster, InClusterConfigLoader, KubernetesError, Resource, ResourceType, check_segment, kinds, kubernetes,
};
use laravel::Application;
use laravel::http::client::{self, FakeResponse};
use serde_json::json;

use common::php_message;

fn answer(status: u16, body: &str, content_type: &str) -> FakeResponse {
    client::response()
        .status(status)
        .header("content-type", content_type)
        .body(body.to_owned())
}

async fn api_error(cluster: &Cluster, response: FakeResponse) -> KubernetesError {
    let _http = client::fake().with("*", response);
    match cluster.pods().set_name("web").find().await {
        Ok(_) => panic!("the apiserver answered with an error"),
        Err(error) => error,
    }
}

async fn status(cluster: &Cluster, code: u16, body: &str, content_type: &str) -> String {
    php_message::<(), _>(Err(api_error(cluster, answer(code, body, content_type)).await))
}

async fn redirect(location: &str) -> String {
    let mut response = client::response().status(302);
    if !location.is_empty() {
        response = response.header("location", location);
    }
    php_message::<(), _>(Err(api_error(&common::cluster(), response).await))
}

#[laravel::test(app = common::create)]
async fn api_errors_match_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let golden = common::golden("errors.json");
    let cluster = common::cluster();
    let redacted = cluster.clone().with_redacted_errors();
    let json = "application/json";
    let malformed = {
        let _http = client::fake().with("*", answer(201, "{}", json));
        php_message(
            cluster
                .service_accounts()
                .set_name("ci")
                .request_token::<kinds::Pod, &str>(None, [], None)
                .await,
        )
    };
    let ours = json!({
        "status_message": status(&cluster, 409, r#"{"kind":"Status","reason":"AlreadyExists","message":"pods \"web\" already exists"}"#, json).await,
        "reason_only": status(&cluster, 403, r#"{"reason":"Forbidden"}"#, json).await,
        "bad_reason": status(&cluster, 500, r#"{"reason":"Not A Token","message":"  "}"#, json).await,
        "html": status(&cluster, 502, "<html>Authorization: Bearer leaked</html>", "text/html").await,
        "redacted": status(&redacted, 409, r#"{"reason":"AlreadyExists","message":"secret"}"#, json).await,
        "redacted_no_reason": status(&redacted, 500, "oops", json).await,
        "redirect_absolute": redirect("https://login.example.com:8443/path?token=x").await,
        "redirect_relative": redirect("/elsewhere?x=1").await,
        "redirect_default_port": redirect("http://Example.COM/x").await,
        "redirect_ipv6": redirect("https://[fd00::1]:6443/x").await,
        "redirect_none": redirect("").await,
        "redirect_bad_host": redirect("https://exa mple.com/").await,
        "malformed": malformed,
    });
    assert_eq!(ours, golden["api"]);

    let error = api_error(
        &cluster,
        answer(
            422,
            r#"{"reason":"Invalid","message":"bad","details":{"name":"web","causes":[{"field":"spec"}]}}"#,
            json,
        ),
    )
    .await;
    let api = error.api().unwrap();
    let bare = api_error(&cluster, answer(500, "[]", json)).await;
    let accessors = json!({
        "status": api.status(),
        "reason": api.reason(),
        "apiMessage": api.api_message(),
        "details": api.details(),
        "noDetails": bare.api().unwrap().details(),
    });
    assert_eq!(accessors, golden["api_accessors"]);
    assert!(!format!("{error:?}").contains("causes"), "Debug never shows the body");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn configuration_errors_match_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let golden = &common::golden("errors.json")["config"];
    let missing = KubernetesError::MissingUrl {
        cluster: Some("prod".into()),
    };
    assert_eq!(json!(missing.to_string()), golden["missing_url"]);
    assert_eq!(
        json!(KubernetesError::MissingUrl { cluster: None }.to_string()),
        golden["missing_url_ad_hoc"]
    );
    assert_eq!(
        json!(php_message(Resource::<kinds::Pod>::new().set_name("web").find().await)),
        golden["unbound"]
    );
    assert_eq!(
        json!(php_message(kubernetes().await?.cluster(Some("prod")).await)),
        golden["not_found"]
    );
    assert_eq!(
        json!(php_message(Cluster::new().pods().get().await)),
        golden["no_url_request"]
    );
    // `unknown_source`, `invalid_setting_*` and `verify`: the typed config section rejects a bad
    // value at boot, naming its env var (see tests/package.rs), so these errors can't happen here.
    Ok(())
}

#[laravel::test(app = common::create)]
async fn resource_errors_match_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let golden = &common::golden("errors.json")["resource"];
    let cluster = common::cluster();
    let api = kubernetes().await?;
    let accounts = || cluster.service_accounts().set_name("ci");
    let ours = json!({
        "missing_name": KubernetesError::MissingName.to_string().replace("set_name()", "setName()"),
        "unusable_name": php_message(api.register_resource("url", ResourceType::custom("Url", "v1", true))),
        "unknown": php_message(cluster.resource_named("gizmos")),
        "segment_name": php_message(check_segment("name", "../etc")),
        // PHP's `PathSegment::name(42)`: a Rust name is a string, so only a decoded JSON value
        // can have another type; src/contract_tests.rs pins that message.
        "segment_name_type": golden["segment_name_type"],
        "segment_namespace": php_message(check_segment("namespace", "Prod")),
        "segment_plural": php_message(check_segment("plural", "pods/x")),
        "segment_api_version": php_message(check_segment("apiVersion", "apps//v1")),
        "label_key": php_message(cluster.pods().where_label("bad key", "x")),
        "label_value": php_message(cluster.pods().where_label("app", "a,b")),
        "cluster_role_binding_subject": php_message(Resource::<kinds::ClusterRoleBinding>::new().add_subject("ServiceAccount", "ci", None)),
        "job_selector": php_message(Resource::<kinds::Job>::new().pods_selectors()),
        "service_dns": php_message(Resource::<kinds::Service>::new().cluster_dns()),
        "volume_secret": php_message(Volume::new().from_secret(&Resource::<kinds::Secret>::new(), None)),
        "traefik_host": php_message(TraefikRoute::host_rule("a`) || Host(`b")),
        "traefik_path": php_message(TraefikRoute::path_rule("api")),
        "token_unnamed": php_message(cluster.service_accounts().request_token::<kinds::Pod, &str>(None, [], None).await),
        "token_dry_run": php_message(accounts().dry_run(true).request_token::<kinds::Pod, &str>(None, [], None).await),
        "token_audience": php_message(accounts().request_token::<kinds::Pod, &str>(None, [" "], None).await),
        "token_lifetime": php_message(accounts().request_token::<kinds::Pod, &str>(Some(599), [], None).await),
        "token_bind_kind": php_message(accounts().request_token::<kinds::ConfigMap, &str>(None, [], Some(&Resource::<kinds::ConfigMap>::from_value(json!({"metadata": {"name": "c", "uid": "u"}})))).await),
        "token_bind_uid": php_message(accounts().request_token::<kinds::Pod, &str>(None, [], Some(&Resource::<kinds::Pod>::from_value(json!({"metadata": {"name": "p"}})))).await),
    });
    assert_eq!(ours, *golden);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn scope_rate_limit_and_in_cluster_errors_match_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let golden = common::golden("errors.json");
    let cluster = common::cluster();
    let prod = cluster.namespace("prod")?;
    let ours = json!({
        "rescope": php_message(prod.namespace("dev")),
        "all_namespaces": php_message(prod.pods().all_namespaces(true)),
        "ignore": php_message(prod.pods().ignore_namespace(true)),
        "set_namespace": php_message(prod.pods().set_namespace("dev")),
        "default_namespace": php_message(prod.with_default_namespace("dev")),
        "invalid": php_message(cluster.namespace("Prod")),
    });
    assert_eq!(ours, golden["scope"]);

    let limited = KubernetesError::RateLimitExceeded {
        cluster: "prod".into(),
        retry_after_seconds: 3,
    };
    assert_eq!(json!(limited.to_string()), golden["rate_limit"]);

    let loader = InClusterConfigLoader::new("/nope/token", "/nope/ca");
    let kubeconfig = json!({
        "in_cluster_env": php_message(loader.clone().with_service(None, None).load().await),
        "in_cluster_token": php_message(loader.with_service(Some("10.0.0.1"), Some("443")).load().await),
    });
    assert_eq!(kubeconfig, golden["kubeconfig"]);
    Ok(())
}
