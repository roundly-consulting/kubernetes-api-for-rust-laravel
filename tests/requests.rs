//! What goes on the wire matches the PHP twin's `requests.json`: method, URL, the headers
//! that matter and the body, recorded against a faked apiserver.

mod common;

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use kubernetes_api_for_rust_laravel::data::{KubernetesPatch, PatchType, PodLogOptions};
use kubernetes_api_for_rust_laravel::{Attributes, Cluster, Kind, Query, Resource, ResourceType, Type, kinds};
use laravel::Application;
use laravel::http::client::{self, FakeResponse, Request};
use serde_json::{Map, Value, json};

struct Application_;

impl Kind for Application_ {
    fn resource_type() -> ResourceType {
        ResourceType::custom("Application", "example.com/v1", true)
    }
}

fn json_response(status: u16, body: &str) -> FakeResponse {
    client::response()
        .status(status)
        .header("content-type", "application/json")
        .body(body.to_owned())
}

fn text_response(body: &str) -> FakeResponse {
    client::response()
        .status(200)
        .header("content-type", "text/plain")
        .body(body.to_owned())
}

/// Runs `operation` against a fake answering from `responses` in order (then `200 {}`) and
/// returns what went on the wire, shaped like the PHP twin's recording.
async fn record<F, Fut, T>(responses: Vec<FakeResponse>, operation: F) -> Value
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = T>,
{
    let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
    let http = client::fake().with("*", move |_: &Request| {
        queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| json_response(200, "{}"))
    });
    // The wire is what counts; a failure the case expects is fine.
    let _ = operation().await;
    let sent = http
        .sent()
        .iter()
        .map(|request| {
            let mut headers = Map::new();
            for name in ["content-type", "accept-encoding", "user-agent", "authorization"] {
                if let Some(value) = request.header(name) {
                    // The HTTP client's own user agent is PHP's Guzzle default: left out.
                    if name == "user-agent" && value.starts_with("Laravel-Rust/") {
                        continue;
                    }
                    headers.insert(name.to_owned(), json!(value));
                }
            }
            json!({
                "method": request.method().as_str(),
                "url": request.url(),
                "headers": headers,
                "body": String::from_utf8_lossy(request.body()),
            })
        })
        .collect();
    Value::Array(sent)
}

fn found() -> FakeResponse {
    json_response(200, r#"{"metadata":{"name":"web","resourceVersion":"42"}}"#)
}

fn missing() -> FakeResponse {
    json_response(
        404,
        r#"{"kind":"Status","reason":"NotFound","message":"not found","code":404}"#,
    )
}

fn token() -> FakeResponse {
    json_response(
        201,
        r#"{"status":{"token":"minted","expirationTimestamp":"2026-01-02T04:04:05Z"}}"#,
    )
}

#[expect(clippy::too_many_lines, reason = "one block per PHP case keeps the fixture readable")]
async fn cases(cluster: &Cluster) -> Map<String, Value> {
    let mut out = Map::new();
    macro_rules! case {
        ($name:literal, $responses:expr, $operation:expr) => {
            out.insert(
                $name.to_owned(),
                record($responses, || async { $operation }).await,
            );
        };
        ($name:literal, $operation:expr) => {
            case!($name, Vec::new(), $operation);
        };
    }

    case!("list_selectors", {
        let pods = cluster
            .pods()
            .where_label("app", "web")?
            .where_label_not("tier", "db")?
            .where_label_in("env", ["prod", "stage"])?
            .where_label_not_in("zone", ["a"])?
            .where_label_exists("example.com/owner")?
            .where_label_missing("canary")?
            .where_field("status.phase", "Running")
            .where_field_not("spec.nodeName", "node-1")
            .limit(5)
            .continue_from(Some("token-1".to_owned()));
        pods.get().await.map(drop)
    });
    case!(
        "list_all_namespaces",
        cluster.deployments().all_namespaces(true)?.get().await.map(drop)
    );
    case!(
        "list_cluster_scoped",
        cluster.nodes().get_with(Query::new().with("pretty", 0)).await.map(drop)
    );
    case!(
        "list_custom_query",
        cluster
            .config_maps()
            .get_with(
                Query::new()
                    .with("resourceVersion", "0")
                    .with("pretty", true)
                    .with("x", "a b&c#d+e/f")
            )
            .await
            .map(drop)
    );
    case!("find", cluster.pods().set_name("web-0").find().await.map(drop));
    case!(
        "find_rbac_name",
        cluster
            .cluster_roles()
            .set_name("system:controller:job@x+y")
            .find()
            .await
            .map(drop)
    );
    case!(
        "find_namespace_resource",
        cluster.namespaces().set_name("prod").find().await.map(drop)
    );
    case!(
        "find_scoped",
        cluster
            .namespace("prod")?
            .secrets()
            .set_name("db")
            .find()
            .await
            .map(drop)
    );
    case!(
        "create",
        cluster
            .config_maps()
            .set_name("cfg")
            .set_labels([("app", "web")])
            .set_data([("app.env", "A=1"), ("note", "héllo/日本 😀")])
            .create()
            .await
            .map(drop)
    );
    case!(
        "create_dry_run",
        cluster
            .secrets()
            .set_name("creds")
            .set_data([("password", "s3cret")])
            .dry_run(true)
            .create()
            .await
            .map(drop)
    );
    case!(
        "create_generate_name",
        cluster
            .jobs()
            .set_attribute("metadata.generateName", "job-")
            .create()
            .await
            .map(drop)
    );
    case!(
        "create_without_manager",
        common::contract_cluster("https://k8s.test:6443", None)
            .services()
            .set_name("web")
            .create()
            .await
            .map(drop)
    );
    case!(
        "update",
        cluster
            .deployments()
            .set_name("web")
            .set_replicas(3)
            .update()
            .await
            .map(drop)
    );
    case!(
        "update_or_create_found",
        vec![found()],
        cluster
            .deployments()
            .set_name("web")
            .set_replicas(2)
            .update_or_create()
            .await
            .map(drop)
    );
    case!(
        "update_or_create_missing",
        vec![missing()],
        cluster
            .deployments()
            .set_name("web")
            .set_replicas(2)
            .update_or_create()
            .await
            .map(drop)
    );
    case!(
        "patch_strategic",
        cluster
            .deployments()
            .set_name("web")
            .patch(&KubernetesPatch::strategic_merge(json!({"spec": {"replicas": 2}})))
            .await
            .map(drop)
    );
    case!(
        "patch_merge",
        cluster
            .config_maps()
            .set_name("cfg")
            .patch(&KubernetesPatch::merge(
                json!({"data": {"note": "héllo/日本"}, "metadata": {"labels": {"gone": null}}})
            ))
            .await
            .map(drop)
    );
    case!(
        "patch_json",
        cluster
            .deployments()
            .set_name("web")
            .patch(&KubernetesPatch::json(
                json!([{"op": "replace", "path": "/spec/replicas", "value": 4}])
            ))
            .await
            .map(drop)
    );
    case!(
        "patch_apply",
        cluster
            .deployments()
            .set_name("web")
            .dry_run(true)
            .patch(&KubernetesPatch::apply(
                json!({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": "web"}}),
                true
            ))
            .await
            .map(drop)
    );
    case!(
        "patch_apply_fallback_manager",
        common::contract_cluster("https://k8s.test:6443", None)
            .deployments()
            .set_name("web")
            .patch(&KubernetesPatch::apply(json!({"spec": {"replicas": 1}}), false))
            .await
            .map(drop)
    );
    case!(
        "patch_merge_ignores_force",
        cluster
            .deployments()
            .set_name("web")
            .patch(&KubernetesPatch::new(PatchType::Merge, json!({"spec": []}), true))
            .await
            .map(drop)
    );
    case!(
        "delete_default",
        cluster.pods().set_name("web-0").delete().await.map(drop)
    );
    case!(
        "delete_options",
        cluster
            .pods()
            .set_name("web-0")
            .dry_run(true)
            .delete_with(
                Query::new().with("gracePeriodSeconds", 0),
                Some(
                    Type::new()
                        .set_attribute("propagationPolicy", "Background")
                        .set_attribute("gracePeriodSeconds", 0)
                ),
            )
            .await
            .map(drop)
    );
    case!("scale", cluster.deployments().set_name("web").scale(4).await.map(drop));
    case!(
        "rollout_restart",
        cluster.stateful_sets().set_name("db").rollout_restart().await.map(drop)
    );
    case!(
        "logs",
        vec![text_response("a\nb\n")],
        cluster
            .pods()
            .set_name("web-0")
            .logs(Some(
                PodLogOptions::new()
                    .container("app")
                    .tail_lines(10)
                    .since_seconds(60)
                    .timestamps()
                    .previous()
                    .limit_bytes(1024)
            ))
            .await
            .map(drop)
    );
    case!(
        "logs_default",
        cluster.pods().set_name("web-0").logs(None).await.map(drop)
    );
    case!("stream_logs", vec![text_response("a\nb\n")], {
        let lines = cluster.pods().set_name("web-0").stream_logs(None).await?;
        let lines: Vec<_> = lines.collect().await;
        Ok::<_, kubernetes_api_for_rust_laravel::KubernetesError>(lines.len())
    });
    case!("watch", {
        let events = cluster
            .pods()
            .where_label("app", "web")?
            .watch_with(Query::new().with("resourceVersion", "10").with("timeoutSeconds", 30))
            .await?;
        let events: Vec<_> = events.collect().await;
        Ok::<_, kubernetes_api_for_rust_laravel::KubernetesError>(events.len())
    });
    case!("watch_all_namespaces", {
        let events = cluster.events().all_namespaces(true)?.watch().await?;
        let events: Vec<_> = events.collect().await;
        Ok::<_, kubernetes_api_for_rust_laravel::KubernetesError>(events.len())
    });
    case!(
        "token_request",
        vec![token()],
        cluster
            .service_accounts()
            .set_name("ci")
            .request_token(
                Some(900),
                ["vault", "https://k8s.test"],
                Some(&Resource::<kinds::Pod>::from_value(
                    json!({"metadata": {"name": "web-0", "uid": "uid-1"}})
                )),
            )
            .await
            .map(drop)
    );
    case!(
        "token_request_minimal",
        vec![token()],
        cluster
            .service_accounts()
            .set_name("ci")
            .request_token::<kinds::Pod, &str>(None, [], None)
            .await
            .map(drop)
    );
    case!(
        "version",
        vec![json_response(
            200,
            r#"{"major":"1","minor":"34","gitVersion":"v1.34.0"}"#
        )],
        cluster.version().await.map(drop)
    );
    case!("traefik_list", cluster.traefik_ingress_routes().get().await.map(drop));
    case!(
        "custom_resource",
        cluster
            .resource::<Application_>()
            .set_name("shop")
            .find()
            .await
            .map(drop)
    );
    case!(
        "path_prefix",
        common::contract_cluster("https://rancher.test/k8s/clusters/c-1/", Some("roundly"))
            .pods()
            .set_name("web-0")
            .find()
            .await
            .map(drop)
    );
    case!(
        "no_token",
        Cluster::new()
            .with_url("http://127.0.0.1:8001")
            .pods()
            .get()
            .await
            .map(drop)
    );
    out
}

#[laravel::test(app = common::create)]
async fn what_goes_on_the_wire_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    app.travel_to(common::fixture_time());
    let golden = common::golden("requests.json");
    let cluster = common::cluster();
    let mut out = cases(&cluster).await;
    let pod = cluster.pods().set_name("web-0");
    out.insert(
        "exec_path".into(),
        json!(pod.exec_path(["sh", "-c", "echo a&b c"], Some("app"), true)?),
    );
    out.insert("exec_path_default".into(), json!(pod.exec_path(["ls"], None, false)?));
    for (case, recorded) in &out {
        assert_eq!(*recorded, golden[case], "{case}: {recorded:#}");
    }
    let ported = out.len() + 1; // + traefik_override, below
    assert_eq!(ported, golden.as_object().unwrap().len(), "every PHP case is ported");
    Ok(())
}

fn traefik_v2() -> Application {
    common::create_configured(|config| config.traefik = Some("traefik.containo.us/v1alpha1".to_owned()))
}

#[laravel::test(app = traefik_v2)]
async fn the_traefik_group_override_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let cluster = common::cluster();
    let recorded = record(Vec::new(), || async {
        cluster.traefik_middlewares().set_name("https").find().await
    })
    .await;
    assert_eq!(recorded, common::golden("requests.json")["traefik_override"]);
    Ok(())
}
