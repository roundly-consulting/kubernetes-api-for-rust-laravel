//! The fake apiserver: a real in-memory store behind the API, with recorded requests and
//! asserts (the PHP twin's `KubernetesFakeTest`).

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use futures_util::StreamExt;
use http::Method;
use kubernetes_api_for_rust_laravel::data::{ExecResult, KubernetesPatch, PodLogOptions, VersionInfo};
use kubernetes_api_for_rust_laravel::kinds::{ConfigMap, Deployment, Namespace, Node, Pod};
use kubernetes_api_for_rust_laravel::{
    Attributes, Cluster, ClusterDefinition, Constraint, KubernetesApi, KubernetesError, KubernetesFake, Query,
    RecordedRequest, RequestVerb, Resource, kubernetes,
};
use laravel::Application;
use laravel::container::Inject;
use serde_json::{Value, json};

fn web(replicas: i64, namespace: &str) -> Value {
    json!({
        "metadata": {"name": "web", "namespace": namespace, "labels": {"app": "web", "tier": "frontend"}},
        "spec": {"replicas": replicas},
    })
}

fn failure(check: impl FnOnce()) -> String {
    let error = catch_unwind(AssertUnwindSafe(check)).expect_err("the assert should fail");
    error
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| error.downcast_ref::<&str>().map(|message| (*message).to_owned()))
        .unwrap_or_default()
}

fn names<K: kubernetes_api_for_rust_laravel::Kind>(items: &[Resource<K>]) -> Vec<String> {
    items
        .iter()
        .map(|item| item.name().unwrap_or_default().to_owned())
        .collect()
}

fn definition(
    change: impl Fn(Cluster) -> Result<Cluster, KubernetesError> + Send + Sync + 'static,
) -> ClusterDefinition {
    Arc::new(change)
}

async fn faked(app: &Application) -> (Arc<KubernetesFake>, Inject<dyn KubernetesApi>) {
    let fake = KubernetesFake::install(app).await;
    (fake, kubernetes().await.unwrap())
}

#[laravel::test(app = common::create)]
async fn it_installs_itself_and_keeps_registered_clusters(app: Application) -> laravel::Result<()> {
    kubernetes().await?.register_cluster(
        "prod",
        definition(|cluster| Ok(cluster.with_url("https://prod.example").with_manager_name("prod-app"))),
    );
    let (fake, api) = faked(&app).await;
    assert!(api.has_cluster("prod"));
    assert_eq!(api.cluster(Some("prod")).await?.manager_name(), Some("prod-app"));
    api.pods().await?.get().await?;
    assert_eq!(fake.recorded().len(), 1, "the API in the container is the fake");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_round_trips_seed_list_find_update_patch_and_delete(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed::<Deployment>([web(2, "default")], None).await?;

    let all = api.deployments().await?.get().await?;
    let found = api.deployments().await?.set_name("web").find().await?;
    assert_eq!(all.len(), 1);
    assert_eq!(found.replicas(), 2);
    assert!(found.exists());

    found.set_replicas(4).update().await?;
    api.deployments()
        .await?
        .set_name("web")
        .patch(&KubernetesPatch::merge(
            json!({"metadata": {"labels": {"tier": null, "env": "prod"}}}),
        ))
        .await?;
    let patched = api.deployments().await?.set_name("web").find().await?;
    assert_eq!(patched.replicas(), 4);
    assert_eq!(Value::Object(patched.labels()), json!({"app": "web", "env": "prod"}));

    api.deployments().await?.set_name("web").delete().await?;
    assert_eq!(
        api.deployments().await?.get().await?,
        [] as [kubernetes_api_for_rust_laravel::Resource<kubernetes_api_for_rust_laravel::kinds::Deployment>; 0]
    );
    assert!(!api.deployments().await?.set_name("web").exists_on_cluster().await?);
    assert!(api.deployments().await?.set_name("web").missing_on_cluster().await?);

    fake.assert_updated::<Deployment>("web");
    fake.assert_patched::<Deployment>("web");
    fake.assert_deleted::<Deployment>("web");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_creates_objects_it_then_serves(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    let created = api
        .namespace("prod")
        .await?
        .config_maps()
        .set_name("settings")
        .set_data([("KEY", "v")])
        .create()
        .await?;
    assert!(created.was_recently_created());
    assert!(created.attribute("metadata.uid").is_some_and(Value::is_string));
    assert!(
        created
            .attribute("metadata.resourceVersion")
            .is_some_and(Value::is_string)
    );
    let read = api
        .namespace("prod")
        .await?
        .config_maps()
        .set_name("settings")
        .find()
        .await?;
    assert_eq!(Value::Object(read.data()), json!({"KEY": "v"}));
    assert_eq!(
        api.config_maps().await?.get().await?,
        [] as [kubernetes_api_for_rust_laravel::Resource<kubernetes_api_for_rust_laravel::kinds::ConfigMap>; 0]
    );

    fake.assert_created::<ConfigMap>("settings");
    let in_prod = |request: &RecordedRequest| request.namespace.as_deref() == Some("prod");
    fake.assert_created::<ConfigMap>(Constraint::Check(&in_prod));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_answers_like_the_apiserver_when_things_go_wrong(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    let missing = api.pods().await?.set_name("ghost").find().await.unwrap_err();
    assert_eq!(
        missing.api().map(kubernetes_api_for_rust_laravel::ApiError::status),
        Some(404)
    );
    assert_eq!(missing.to_string(), "pods \"ghost\" not found");
    assert!(missing.is_not_found());

    fake.seed_named("deployments", [web(2, "default")], None).await?;
    let duplicate = api.deployments().await?.set_name("web").create().await.unwrap_err();
    assert_eq!(duplicate.to_string(), "deployments.apps \"web\" already exists");

    let unnamed = api.config_maps().await?.create().await.unwrap_err();
    assert!(
        unnamed.to_string().contains("name or generateName is required"),
        "{unnamed}"
    );

    for result in [
        api.deployments()
            .await?
            .set_name("ghost")
            .patch(&KubernetesPatch::merge(json!({"a": 1})))
            .await,
        api.deployments().await?.set_name("ghost").update().await,
        api.deployments().await?.set_name("ghost").delete().await,
    ] {
        assert_eq!(common::message(result), "deployments.apps \"ghost\" not found");
    }

    for path in [
        (Method::GET, "/healthz"),
        (Method::POST, "/api/v1/namespaces/default/pods/api/eviction"),
        (Method::PUT, "/api/v1/namespaces/default/pods"),
        (Method::OPTIONS, "/api/v1/pods"),
    ] {
        let answer = api
            .cluster(None)
            .await?
            .request(path.0.clone(), path.1, Query::new(), "", None)
            .await;
        assert!(
            common::message(answer).starts_with("the server could not find the requested resource"),
            "{path:?}"
        );
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_generates_names_and_refuses_stale_updates(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    let created = api
        .config_maps()
        .await?
        .set_attribute("metadata.generateName", "job-")
        .create()
        .await?;
    let name = created.name().unwrap().to_owned();
    assert!(created.was_recently_created());
    assert!(
        name.len() == 9
            && name.starts_with("job-")
            && name[4..].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
        "{name}"
    );
    assert_eq!(created.attribute_str("metadata.generateName"), Some("job-"));
    assert_eq!(
        api.config_maps().await?.set_name(name.as_str()).find().await?.name(),
        Some(name.as_str())
    );
    let other = api
        .config_maps()
        .await?
        .set_attribute("metadata.generateName", "job-")
        .create()
        .await?;
    assert_ne!(other.name(), Some(name.as_str()));

    fake.seed::<Deployment>([web(2, "default")], None).await?;
    let stale = api.deployments().await?.set_name("web").find().await?;
    api.deployments()
        .await?
        .set_name("web")
        .find()
        .await?
        .set_replicas(3)
        .update()
        .await?;
    let conflict = stale.set_replicas(9).update().await.unwrap_err();
    assert!(
        conflict.to_string().contains("the object has been modified"),
        "{conflict}"
    );

    let overwritten = api
        .deployments()
        .await?
        .set_name("web")
        .set_attribute("metadata.resourceVersion", "stale")
        .update_or_create()
        .await
        .unwrap_err();
    assert!(overwritten.to_string().contains("the object has been modified"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_updates_or_creates_and_keeps_the_stored_status(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    api.deployments()
        .await?
        .set_name("web")
        .set_replicas(1)
        .update_or_create()
        .await?;
    api.deployments()
        .await?
        .set_name("web")
        .set_replicas(3)
        .update_or_create()
        .await?;
    assert_eq!(api.deployments().await?.set_name("web").find().await?.replicas(), 3);
    fake.assert_created::<Deployment>("web");
    fake.assert_updated::<Deployment>("web");

    let mut seeded = web(2, "default");
    seeded["metadata"]["name"] = json!("api");
    seeded["status"] = json!({"readyReplicas": 2});
    fake.seed::<Deployment>([seeded], None).await?;
    let updated = api
        .deployments()
        .await?
        .set_name("api")
        .set_replicas(4)
        .update_or_create()
        .await?;
    assert_eq!(updated.attribute("status"), Some(&json!({"readyReplicas": 2})));
    assert_eq!(updated.replicas(), 4);
    let put = api
        .deployments()
        .await?
        .set_name("api")
        .find()
        .await?
        .set_attribute("status.readyReplicas", 99)
        .set_replicas(5)
        .update()
        .await?;
    assert_eq!(put.attribute("status"), Some(&json!({"readyReplicas": 2})));
    let patched = api
        .deployments()
        .await?
        .set_name("api")
        .patch(&KubernetesPatch::merge(
            json!({"spec": {"replicas": 6}, "status": {"readyReplicas": 42}}),
        ))
        .await?;
    assert_eq!(patched.attribute("status"), Some(&json!({"readyReplicas": 2})));
    assert_eq!(patched.replicas(), 6);
    let json_patched = api
        .deployments()
        .await?
        .set_name("api")
        .patch(&KubernetesPatch::json(
            json!([{"op": "replace", "path": "/status/readyReplicas", "value": 7}]),
        ))
        .await?;
    assert_eq!(json_patched.attribute("status"), Some(&json!({"readyReplicas": 2})));

    fake.seed::<ConfigMap>([json!({"metadata": {"name": "cfg"}, "data": {"a": "b"}})], None)
        .await?;
    let config = api
        .config_maps()
        .await?
        .set_name("cfg")
        .set_attribute("status", json!({"x": 1}))
        .set_data([("a", "c")])
        .update()
        .await?;
    assert_eq!(config.attribute("status"), None, "no status is invented");
    assert_eq!(Value::Object(config.data()), json!({"a": "c"}));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_filters_by_label_and_field_selectors(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed_named(
        "pods",
        [
            json!({"metadata": {"name": "web-1", "labels": {"app": "web", "tier": "frontend"}}, "status": {"phase": "Running"}}),
            json!({"metadata": {"name": "web-2", "labels": {"app": "web", "tier": "backend"}}, "status": {"phase": "Pending"}}),
            json!({"metadata": {"name": "db", "labels": {"app": "db", "team": "data"}}, "status": {"phase": "Running"}}),
            json!({"metadata": {"name": "a"}, "spec": {"nodeName": "n1"}}),
        ],
        None,
    )
    .await?;
    let pods = || async { api.pods().await.unwrap() };
    assert_eq!(
        names(&pods().await.where_label("app", "web")?.get().await?),
        ["web-1", "web-2"]
    );
    assert_eq!(
        names(&pods().await.where_label_not("app", "web")?.get().await?),
        ["a", "db"]
    );
    assert_eq!(
        names(&pods().await.where_label_in("tier", ["frontend", "edge"])?.get().await?),
        ["web-1"]
    );
    assert_eq!(
        names(&pods().await.where_label_not_in("tier", ["frontend"])?.get().await?),
        ["a", "db", "web-2"]
    );
    assert_eq!(names(&pods().await.where_label_exists("team")?.get().await?), ["db"]);
    assert_eq!(
        names(&pods().await.where_label_missing("team")?.get().await?),
        ["a", "web-1", "web-2"]
    );
    assert_eq!(
        names(&pods().await.where_field("status.phase", "Running").get().await?),
        ["db", "web-1"]
    );
    assert_eq!(
        names(&pods().await.where_field_not("metadata.name", "db").get().await?),
        ["a", "web-1", "web-2"]
    );
    assert_eq!(
        names(
            &pods()
                .await
                .where_label("app", "web")?
                .where_field("status.phase", "Pending")
                .get()
                .await?
        ),
        ["web-2"]
    );

    let cluster = api.cluster(None).await?;
    let listed = |selector: &'static str| {
        let cluster = cluster.clone();
        async move {
            let query = Query::new().with("fieldSelector", selector);
            let answer = cluster
                .request(Method::GET, "/api/v1/namespaces/default/pods", query, "", None)
                .await
                .unwrap();
            answer.json()["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["metadata"]["name"].clone())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(listed("spec.nodeName").await, [json!("a")]);
    assert_eq!(listed("!spec.nodeName").await.len(), 3);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_paginates_lazily_and_keeps_the_builder_on_its_page(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    let maps: Vec<Value> = (1..=5)
        .map(|index| json!({"metadata": {"name": format!("cm-{index}")}}))
        .collect();
    fake.seed::<ConfigMap>(maps, None).await?;

    let first = api.config_maps().await?.limit(2).get_page().await?;
    let second = api
        .config_maps()
        .await?
        .limit(2)
        .continue_from(first.continue_token.clone())
        .get_page()
        .await?;
    let everything: Vec<_> = api.config_maps().await?.limit(2).lazy().collect().await;
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.continue_token.as_deref(), Some("2"));
    assert_eq!(first.remaining_item_count, Some(3));
    assert!(first.has_more());
    assert_eq!(second.items[0].name(), Some("cm-3"));
    assert_eq!(everything.len(), 5);

    let unlimited = api.config_maps().await?.limit(0).get_page().await?;
    assert_eq!(
        (
            unlimited.items.len(),
            unlimited.continue_token,
            unlimited.remaining_item_count
        ),
        (5, None, None)
    );

    let builder = api.config_maps().await?.limit(1);
    let lazily = |builder: &Resource<ConfigMap>| {
        let stream = builder.lazy();
        async move {
            stream
                .map(|item| item.unwrap().name().unwrap().to_owned())
                .collect::<Vec<_>>()
                .await
        }
    };
    assert_eq!(lazily(&builder).await.len(), 5);
    assert_eq!(lazily(&builder).await.len(), 5);
    assert_eq!(names(&builder.get().await?), ["cm-1"]);
    let mut seen = Vec::new();
    builder.each(|item| seen.push(item.name().unwrap().to_owned())).await?;
    assert_eq!(seen.len(), 5);

    let resumed = api.config_maps().await?.limit(1).continue_from(Some("1".into()));
    assert_eq!(lazily(&resumed).await, ["cm-2", "cm-3", "cm-4", "cm-5"]);
    assert_eq!(names(&resumed.get().await?), ["cm-2"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_keeps_namespaces_and_clusters_apart(app: Application) -> laravel::Result<()> {
    kubernetes()
        .await?
        .register_cluster("prod", definition(|cluster| cluster.with_default_namespace("shop")));
    let (fake, api) = faked(&app).await;
    fake.seed::<Deployment>([web(2, "prod"), web(2, "staging")], None)
        .await?;
    assert_eq!(api.deployments().await?.all_namespaces(true)?.get().await?.len(), 2);
    assert_eq!(api.namespace("prod").await?.deployments().get().await?.len(), 1);
    assert_eq!(
        api.deployments().await?.get().await?,
        [] as [kubernetes_api_for_rust_laravel::Resource<kubernetes_api_for_rust_laravel::kinds::Deployment>; 0]
    );

    fake.seed::<ConfigMap>(
        [
            json!({"metadata": {"name": "a"}}),
            Value::from(Resource::<ConfigMap>::new().set_name("b")),
        ],
        Some("prod"),
    )
    .await?
    .seed::<ConfigMap>([json!({"metadata": {"name": "c", "namespace": "ops"}})], Some("prod"))
    .await?;
    let prod = api.cluster(Some("prod")).await?;
    let listed: Vec<String> = prod
        .config_maps()
        .get()
        .await?
        .iter()
        .map(|item| format!("{}@{}", item.name().unwrap(), item.namespace()))
        .collect();
    assert_eq!(listed, ["a@shop", "b@shop"]);
    assert_eq!(names(&prod.config_maps().set_namespace("ops")?.get().await?), ["c"]);
    assert!(
        api.config_maps().await?.get().await?.is_empty(),
        "every cluster has its own store"
    );

    let created = prod.config_maps().set_name("d").create().await?;
    let in_prod = |request: &RecordedRequest| request.cluster.as_deref() == Some("prod");
    let in_default = |request: &RecordedRequest| request.cluster.as_deref() == Some("default");
    fake.assert_created::<ConfigMap>(Constraint::Check(&in_prod));
    assert!(
        failure(|| fake.assert_created::<ConfigMap>(Constraint::Check(&in_default)))
            .contains("ConfigMap to be created")
    );
    assert_eq!(created.namespace(), "shop");

    // A standalone resource bound to a faked cluster goes through the fake too.
    Resource::<ConfigMap>::new()
        .set_cluster(&api.cluster(None).await?)?
        .set_name("settings")
        .create()
        .await?;
    fake.assert_created::<ConfigMap>("settings");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn ad_hoc_clusters_share_the_default_store_and_never_read_credentials(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed_named("nodes", [json!({"metadata": {"name": "node-1"}})], None)
        .await?;
    assert_eq!(
        api.from_kube_config(Some("/does/not/exist"), None)
            .await?
            .nodes()
            .get()
            .await?
            .len(),
        1
    );
    assert_eq!(api.in_cluster().await?.nodes().get().await?.len(), 1);
    assert_eq!(api.url("https://ad-hoc.example").nodes().get().await?.len(), 1);

    fake.seed::<Namespace>([Resource::<Namespace>::new().set_name("prod")], None)
        .await?;
    assert_eq!(
        api.namespaces().await?.set_name("prod").find().await?.name(),
        Some("prod")
    );
    assert_eq!(api.namespaces().await?.get().await?.len(), 1);

    let unnamed = fake
        .seed_named("pods", [json!({"spec": {}})], None)
        .await
        .err()
        .unwrap();
    assert!(unnamed.to_string().contains("needs metadata.name"), "{unnamed}");
    let unknown = fake
        .seed_named("gizmos", [json!({"metadata": {"name": "a"}})], None)
        .await
        .err()
        .unwrap();
    assert!(
        unknown
            .to_string()
            .contains("'gizmos' is neither a resource class nor a registered resource name")
    );
    Ok(())
}

fn configured_sources() -> Application {
    use kubernetes_api_for_rust_laravel::{ClusterConfig, ClusterSource};
    common::create_configured(|config| {
        config.clusters.insert(
            "local".into(),
            ClusterConfig {
                source: ClusterSource::KubeConfig,
                kubeconfig: Some("/does/not/exist".into()),
                ..ClusterConfig::default()
            },
        );
        config.clusters.insert(
            "pod".into(),
            ClusterConfig {
                source: ClusterSource::InCluster,
                namespace: Some("apps".into()),
                ..ClusterConfig::default()
            },
        );
    })
}

#[laravel::test(app = configured_sources)]
async fn configured_kubeconfig_and_in_cluster_sources_read_nothing_under_the_fake(
    app: Application,
) -> laravel::Result<()> {
    let (_fake, api) = faked(&app).await;
    assert!(api.cluster(Some("local")).await?.ping().await?);
    assert_eq!(api.cluster(Some("pod")).await?.pods().namespace(), "apps");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_scales_and_restarts(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed::<Deployment>([web(2, "default")], None).await?;
    let scale = api.deployments().await?.set_name("web").scale(5).await?;
    assert_eq!(
        (
            scale.name.as_str(),
            scale.namespace.as_deref(),
            scale.replicas,
            scale.current_replicas
        ),
        ("web", Some("default"), 5, 5)
    );
    assert!(scale.resource_version.is_some());
    assert_eq!(api.deployments().await?.set_name("web").find().await?.replicas(), 5);
    let read = api
        .cluster(None)
        .await?
        .request(
            Method::GET,
            "/apis/apps/v1/namespaces/default/deployments/web/scale",
            Query::new(),
            "",
            None,
        )
        .await?;
    assert_eq!(read.json()["spec"]["replicas"], json!(5));
    fake.assert_scaled::<Deployment>("web", None);
    fake.assert_scaled::<Deployment>("web", Some(5));
    fake.assert_patched::<Deployment>("web");
    assert_eq!(
        failure(|| fake.assert_scaled::<Deployment>("web", Some(7))),
        "Expected Deployment 'web' to be scaled to 7, but it was not."
    );

    api.deployments().await?.set_name("web").rollout_restart().await?;
    let restarted = api.deployments().await?.set_name("web").find().await?;
    assert!(
        restarted
            .attribute("spec.template.metadata.annotations.kubectl\\.kubernetes\\.io/restartedAt")
            .is_some()
            || restarted
                .attribute("spec.template.metadata.annotations")
                .is_some_and(|annotations| annotations.get("kubectl.kubernetes.io/restartedAt").is_some())
    );
    fake.assert_restarted::<Deployment>("web");
    assert!(failure(|| fake.assert_restarted::<Deployment>("api")).contains("'api' to be rollout-restarted"));
    assert_eq!(
        failure(|| fake.assert_nothing_restarted()),
        "Expected no rollout restart, but 1 were sent."
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_applies_json_patches_and_rejects_failing_ones(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed::<Deployment>(
        [json!({
            "metadata": {"name": "web", "annotations": {"a~b": "x", "drop": "me"}},
            "spec": {"replicas": 1, "template": {"spec": {"containers": [{"name": "app"}, {"name": "sidecar"}]}}},
        })],
        None,
    )
    .await?;
    let patched = api
        .deployments()
        .await?
        .set_name("web")
        .patch(&KubernetesPatch::json(json!([
            {"op": "test", "path": "/spec/replicas", "value": 1},
            {"op": "replace", "path": "/spec/replicas", "value": 3},
            {"op": "add", "path": "/metadata/labels/app", "value": "web"},
            {"op": "add", "path": "/spec/template/spec/containers/1", "value": {"name": "init"}},
            {"op": "add", "path": "/spec/template/spec/containers/-", "value": {"name": "last"}},
            {"op": "remove", "path": "/spec/template/spec/containers/0"},
            {"op": "remove", "path": "/metadata/annotations/drop"},
            {"op": "replace", "path": "/metadata/annotations/a~0b", "value": "y"},
            {"op": "remove", "path": "/status/missing/deep"},
        ])))
        .await?;
    assert_eq!(patched.replicas(), 3);
    assert_eq!(Value::Object(patched.labels()), json!({"app": "web"}));
    assert_eq!(Value::Object(patched.annotations()), json!({"a~b": "y"}));
    let containers: Vec<Value> = patched
        .attribute("spec.template.spec.containers")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].clone())
        .collect();
    assert_eq!(containers, [json!("init"), json!("sidecar"), json!("last")]);

    for operation in [
        json!({"op": "test", "path": "/spec/replicas", "value": 99}),
        json!({"op": "move", "from": "/a", "path": "/b"}),
        json!({"op": "add"}),
    ] {
        let failed = api
            .deployments()
            .await?
            .set_name("web")
            .patch(&KubernetesPatch::json(json!([operation])))
            .await;
        assert!(common::message(failed).contains("could not be applied"), "{operation}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn dry_runs_validate_without_persisting_or_satisfying_the_asserts(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed::<Deployment>([web(2, "default")], None).await?;
    api.config_maps()
        .await?
        .set_name("draft")
        .dry_run(true)
        .create()
        .await?;
    api.deployments().await?.set_name("web").dry_run(true).scale(9).await?;
    api.deployments()
        .await?
        .set_name("web")
        .find()
        .await?
        .set_replicas(8)
        .dry_run(true)
        .update()
        .await?;
    api.deployments().await?.set_name("web").dry_run(true).delete().await?;
    assert_eq!(
        api.config_maps().await?.get().await?,
        [] as [kubernetes_api_for_rust_laravel::Resource<kubernetes_api_for_rust_laravel::kinds::ConfigMap>; 0]
    );
    assert_eq!(api.deployments().await?.set_name("web").find().await?.replicas(), 2);
    assert_eq!(fake.recorded_where(RecordedRequest::is_dry_run).len(), 4);
    fake.assert_nothing_created();
    fake.assert_nothing_scaled();
    fake.assert_nothing_updated();
    fake.assert_nothing_deleted();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_streams_watches_and_logs(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed_named(
        "pods",
        [
            json!({"metadata": {"name": "a", "labels": {"app": "web"}}}),
            json!({"metadata": {"name": "b", "labels": {"app": "db"}}}),
        ],
        None,
    )
    .await?;
    let events: Vec<_> = api
        .pods()
        .await?
        .where_label("app", "web")?
        .watch()
        .await?
        .collect()
        .await;
    assert_eq!(events.len(), 1);
    let event = events[0].as_ref().unwrap();
    assert!(event.is_added());
    assert_eq!(event.object.name(), Some("a"));
    let none: Vec<_> = api
        .pods()
        .await?
        .where_label("app", "nothing")?
        .watch()
        .await?
        .collect()
        .await;
    assert!(none.is_empty());

    fake.seed_logs("api", "one\ntwo\nthree\n", "prod", None);
    let pod = api.namespace("prod").await?.pods().set_name("api");
    assert_eq!(pod.logs(None).await?, "one\ntwo\nthree\n");
    assert_eq!(pod.logs(Some(PodLogOptions::new().tail_lines(2))).await?, "two\nthree");
    let lines: Vec<String> = pod.stream_logs(None).await?.map(|line| line.unwrap()).collect().await;
    assert_eq!(lines, ["one", "two", "three"]);
    assert_eq!(api.pods().await?.set_name("api").logs(None).await?, "");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_records_exec_and_returns_the_stubbed_result(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    let default = api.pods().await?.set_name("api").exec(["ls"], None, false).await?;
    fake.stub_exec(ExecResult {
        stdout: "hi\n".into(),
        stderr: String::new(),
        exit_code: Some(0),
    });
    let fixed = api
        .pods()
        .await?
        .set_name("api")
        .exec(["sh", "-c", "echo hi"], Some("app"), false)
        .await?;
    fake.stub_exec_with(|request| ExecResult {
        stdout: String::new(),
        stderr: request.command.join(" "),
        exit_code: Some(1),
    });
    let dynamic = api
        .pods()
        .await?
        .set_name("worker")
        .exec(["false"], None, false)
        .await?;

    assert!(default.successful());
    assert_eq!(fixed.stdout, "hi\n");
    assert_eq!((dynamic.stderr.as_str(), dynamic.exit_code), ("false", Some(1)));
    let execs = fake.recorded_where(|request| request.verb == RequestVerb::Exec);
    assert_eq!(execs[1].container.as_deref(), Some("app"));

    fake.assert_executed("api", None);
    fake.assert_executed("api", Some(&["sh", "-c", "echo hi"]));
    assert_eq!(
        failure(|| fake.assert_executed("api", Some(&["rm", "-rf", "/"]))),
        "Expected `rm -rf /` to be executed in pod 'api', but it was not."
    );
    assert_eq!(
        failure(|| fake.assert_executed("db", None)),
        "Expected to be executed in pod 'db', but it was not."
    );
    assert_eq!(
        failure(|| fake.assert_nothing_executed()),
        "Expected nothing to be executed, but 3 request(s) were."
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_reports_a_stubbed_version_and_simulates_an_unreachable_apiserver(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    assert_eq!(api.version().await?.git_version, "v1.34.0");
    assert!(api.ping().await?);
    fake.stub_git_version("v1.30.2");
    let version = api.version().await?;
    assert_eq!((version.major.as_str(), version.minor.as_str()), ("1", "30"));
    fake.stub_version(VersionInfo {
        platform: "linux/arm64".into(),
        ..VersionInfo::from_git_version("v1.29.0+k3s1")
    });
    assert_eq!(api.version().await?.platform, "linux/arm64");

    fake.unreachable(true);
    assert!(!api.ping().await?);
    let down = api.pods().await?.get().await.unwrap_err();
    assert!(down.is_connection());
    assert_eq!(down.to_string(), "Kubernetes fake: cluster default is unreachable.");
    let ad_hoc = api
        .url("https://x.example")
        .pods()
        .set_name("a")
        .exec(["ls"], None, false)
        .await;
    assert!(common::message(ad_hoc).contains("cluster ad-hoc is unreachable"));
    fake.unreachable(false);
    assert!(api.ping().await?);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_records_every_request_and_asserts_on_them(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.assert_nothing_sent();
    assert_eq!(
        failure(|| fake.assert_sent(|_| true)),
        "No matching Kubernetes request was sent."
    );
    api.pods().await?.get().await?;
    fake.assert_sent(|request| request.verb == RequestVerb::List && request.plural.as_deref() == Some("pods"));
    let recorded = fake.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].cluster.as_deref(), Some("default"));
    assert_eq!(recorded[0].input("metadata.name"), None);
    assert_eq!(
        failure(|| fake.assert_nothing_sent()),
        "Expected no Kubernetes request, but 1 were sent."
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn every_mutation_assert_passes_and_fails(app: Application) -> laravel::Result<()> {
    let (fake, api) = faked(&app).await;
    fake.seed::<Deployment>([web(2, "default")], None).await?;
    fake.assert_nothing_created();
    fake.assert_nothing_updated();
    fake.assert_nothing_patched();
    fake.assert_nothing_deleted();
    fake.assert_nothing_scaled();
    fake.assert_nothing_restarted();
    fake.assert_nothing_executed();
    fake.assert_no_token_requested();

    assert_eq!(
        failure(|| fake.assert_created::<Deployment>(None)),
        "Expected Deployment to be created, but it was not."
    );
    assert!(failure(|| fake.assert_updated::<Deployment>("web")).contains("Deployment 'web' to be updated"));
    assert!(failure(|| fake.assert_patched::<Deployment>("web")).contains("Deployment 'web' to be patched"));
    assert!(failure(|| fake.assert_deleted::<Deployment>("web")).contains("Deployment 'web' to be deleted"));
    assert!(failure(|| fake.assert_scaled::<Deployment>("web", None)).contains("Deployment 'web' to be scaled"));

    api.deployments().await?.set_name("api").create().await?;
    api.deployments().await?.set_name("web").find().await?.update().await?;
    api.deployments()
        .await?
        .set_name("web")
        .patch(&KubernetesPatch::strategic_merge(json!({"spec": {"paused": true}})))
        .await?;
    api.deployments().await?.set_name("web").scale(3).await?;
    api.deployments().await?.set_name("web").delete().await?;

    fake.assert_created::<Deployment>(None);
    fake.assert_created::<Deployment>("api");
    fake.assert_updated::<Deployment>("web");
    let paused = |request: &RecordedRequest| request.input("spec.paused") == Some(&json!(true));
    fake.assert_patched::<Deployment>(Constraint::Check(&paused));
    fake.assert_deleted::<Deployment>("web");

    failure(|| fake.assert_created::<Deployment>("web"));
    assert!(failure(|| fake.assert_created::<Node>(None)).contains("Node to be created"));
    assert_eq!(
        failure(|| fake.assert_nothing_created()),
        "Expected nothing to be created, but 1 request(s) were."
    );
    assert!(failure(|| fake.assert_nothing_updated()).contains("to be updated, but 1"));
    assert!(failure(|| fake.assert_nothing_patched()).contains("to be patched, but 2"));
    assert!(failure(|| fake.assert_nothing_deleted()).contains("to be deleted, but 1"));
    assert_eq!(
        failure(|| fake.assert_nothing_scaled()),
        "Expected nothing to be scaled, but 1 scale request(s) were sent."
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_mints_service_account_tokens(app: Application) -> laravel::Result<()> {
    app.travel_to(common::fixture_time());
    let (fake, api) = faked(&app).await;
    let account = api.namespace("ci").await?.service_accounts().set_name("deployer");
    let missing = common::message(account.request_token::<Pod, &str>(None, [], None).await);
    assert_eq!(
        missing, "HTTP 404 NotFound",
        "the account must exist; token errors are redacted"
    );
    fake.seed_named(
        "serviceAccounts",
        [json!({"metadata": {"name": "deployer", "namespace": "ci"}})],
        None,
    )
    .await?;
    let token = account.request_token::<Pod, &str>(Some(900), ["vault"], None).await?;
    assert!(token.token.expose().starts_with("fake-token-ci.deployer."));
    assert_eq!(token.audiences, ["vault"]);
    assert_eq!(
        token.expires_at,
        common::fixture_time() + laravel::time::SignedDuration::from_secs(900)
    );
    assert!(!token.is_expired());
    fake.assert_token_requested("deployer", Some("ci"), Some(900));
    fake.assert_token_requested("deployer", None, None);
    assert_eq!(
        failure(|| fake.assert_token_requested("deployer", Some("ci"), Some(600))),
        "Expected a token to be requested for 600 seconds for service account 'ci/deployer', but none was."
    );
    assert_eq!(
        failure(|| fake.assert_no_token_requested()),
        "Expected no service-account token request, but 2 were sent."
    );
    assert!(
        !format!("{token:?}").contains("fake-token"),
        "Debug never shows the token"
    );

    let pod = Resource::<Pod>::from_value(json!({"metadata": {"name": "web-0", "uid": "uid-1"}}));
    let bound = account.request_token(None, Vec::<String>::new(), Some(&pod)).await?;
    assert_eq!(
        bound
            .bound_object_ref
            .as_ref()
            .and_then(|bound| bound.get("uid"))
            .map(String::as_str),
        Some("uid-1")
    );
    Ok(())
}

#[test]
fn verbs_tell_mutations_from_reads() {
    for (verb, mutates) in [
        (RequestVerb::Create, true),
        (RequestVerb::Update, true),
        (RequestVerb::Patch, true),
        (RequestVerb::Delete, true),
        (RequestVerb::Exec, true),
        (RequestVerb::Get, false),
        (RequestVerb::List, false),
        (RequestVerb::Watch, false),
        (RequestVerb::Logs, false),
        (RequestVerb::Version, false),
        (RequestVerb::Unknown, false),
    ] {
        assert_eq!(verb.mutates(), mutates, "{}", verb.as_str());
    }
}
