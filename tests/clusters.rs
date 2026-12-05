//! Clusters: configured, ad hoc, from a kubeconfig or the pod's service account; immutable
//! mutators; namespace scopes; custom resources.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::server::{MockServer, Reply};
use kubernetes_api_for_rust_laravel::actions::{LoadInClusterConfig, LoadKubeConfig, PingCluster, ResolveCluster};
use kubernetes_api_for_rust_laravel::data::KubeConfig;
use kubernetes_api_for_rust_laravel::kinds::{self, Pod};
use kubernetes_api_for_rust_laravel::{
    Attributes, Cluster, ClusterConfig, ClusterSource, InClusterConfigLoader, Kind, KubeConfigLoader, KubernetesError,
    Resource, ResourceType, ScopeViolation, kubernetes,
};
use laravel::Application;
use laravel::http::client;
use serde_json::json;

fn configured() -> Application {
    common::create_with(&[
        ("KUBERNETES_URL", "https://k8s.example:6443/"),
        ("KUBERNETES_TOKEN", "env-token"),
        ("KUBERNETES_NAMESPACE", "shop"),
        ("KUBERNETES_MANAGER", "shop-app"),
        ("KUBERNETES_VERIFY_SSL", "false"),
        ("KUBERNETES_FOLLOW_REDIRECTS", "true"),
        ("KUBERNETES_REDACT_ERRORS", "true"),
    ])
}

#[laravel::test(app = configured)]
async fn the_default_cluster_comes_from_the_environment(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let api = kubernetes().await?;
    let cluster = api.cluster(None).await?;
    assert_eq!(cluster.name(), Some("default"));
    assert_eq!(cluster.url(), "https://k8s.example:6443/");
    assert_eq!(
        cluster.token().await.map(|token| token.expose().to_owned()).as_deref(),
        Some("env-token")
    );
    assert_eq!(cluster.default_namespace(), "shop");
    assert_eq!(cluster.manager_name(), Some("shop-app"));
    assert!(!cluster.verifies());
    assert!(cluster.follows_redirects());
    assert!(cluster.redacts_errors());
    assert_eq!(api.pods().await?.namespace(), "shop");
    assert!(!format!("{cluster:?}").contains("env-token"));
    assert_eq!(api.clusters(), ["default"]);
    assert!(api.has_cluster("default") && !api.has_cluster("prod"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn registered_definitions_build_on_the_configured_cluster_and_replace_the_cache(
    app: Application,
) -> laravel::Result<()> {
    let _ = &app;
    let api = kubernetes().await?;
    api.register_cluster("prod", Arc::new(|cluster| Ok(cluster.with_url("https://one.example"))));
    assert_eq!(api.cluster(Some("prod")).await?.url(), "https://one.example");
    api.register_cluster("prod", Arc::new(|cluster| Ok(cluster.with_url("https://two.example"))));
    assert_eq!(api.cluster(Some("prod")).await?.url(), "https://two.example");
    assert_eq!(api.clusters(), ["default", "prod"]);
    api.register_cluster("broken", Arc::new(|cluster| cluster.namespace("Bad")));
    assert_eq!(
        common::message(api.cluster(Some("broken")).await),
        "'Bad' is not a valid namespace."
    );
    // Like PHP, a default namespace is checked when a path is built, not when it is set.
    let lenient = api.url("https://x").with_default_namespace("Bad")?;
    assert_eq!(
        common::message(lenient.pods().set_name("a").find().await),
        "'Bad' is not a valid namespace."
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn mutators_return_configured_copies(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let api = kubernetes().await?;
    let base = api.url("https://k8s.example");
    let changed = base
        .clone()
        .with_token("t")
        .with_certificate("/c.crt")
        .with_private_key("/c.key")
        .with_ca_certificate("/ca.crt")
        .without_ssl_verification()
        .with_manager_name("m")
        .with_redirects()
        .with_redacted_errors();
    assert!(!base.has_token() && changed.has_token());
    assert_eq!(
        (changed.certificate(), changed.private_key(), changed.ca_certificate()),
        (Some("/c.crt"), Some("/c.key"), Some("/ca.crt"))
    );
    assert!(base.verifies() && !changed.verifies() && changed.clone().with_ssl_verification().verifies());
    assert!(changed.follows_redirects() && !changed.clone().without_redirects().follows_redirects());
    assert_eq!(base.default_namespace(), "default");
    assert_eq!(base.with_default_namespace("apps")?.default_namespace(), "apps");

    let mut config = KubeConfig::new("https://from.example");
    config.namespace = Some("team".into());
    config.token = Some("kube-token".into());
    let connected = api.connect(config.clone());
    assert_eq!(
        (connected.url(), connected.default_namespace()),
        ("https://from.example", "team")
    );
    let scoped = api.namespace("prod").await?.apply_config(config);
    assert_eq!(
        scoped.default_namespace(),
        "prod",
        "a kubeconfig namespace never moves a scope"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_namespace_scope_is_a_boundary(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let api = kubernetes().await?;
    let prod = api.namespace("prod").await?;
    let pods = prod.pods();
    assert_eq!(
        (pods.namespace(), pods.namespace_scope()),
        ("prod".to_owned(), Some("prod"))
    );
    assert_eq!(pods.attribute_str("metadata.namespace"), Some("prod"));
    assert_eq!(prod.namespace_scope(), Some("prod"));
    assert_eq!(api.cluster(None).await?.namespace_scope(), None);

    let refused = prod.pods().set_namespace("kube-system").unwrap_err();
    assert!(
        matches!(&refused, KubernetesError::NamespaceScope { scope, violation: ScopeViolation::Rescope { .. } } if scope == "prod")
    );
    assert!(prod.pods().set_default_namespace("kube-system").is_err());
    assert!(prod.pods().all_namespaces(true).is_err());
    assert!(prod.pods().ignore_namespace(true).is_err());
    assert!(prod.namespace("staging").is_err());
    assert!(prod.with_default_namespace("staging").is_err());
    let staging = api.namespace("staging").await?;
    assert!(
        Resource::<Pod>::new()
            .set_cluster(&prod)?
            .set_cluster(&staging)
            .is_err()
    );

    // Either order is refused: listing every namespace, or dropping the namespace, before binding.
    let widened = Resource::<Pod>::new()
        .all_namespaces(true)?
        .set_cluster(&prod)
        .unwrap_err();
    assert!(
        matches!(&widened, KubernetesError::NamespaceScope { scope, violation: ScopeViolation::AllNamespaces } if scope == "prod")
    );
    let dropped = Resource::<Pod>::new()
        .ignore_namespace(true)?
        .set_cluster(&prod)
        .unwrap_err();
    assert!(
        matches!(&dropped, KubernetesError::NamespaceScope { scope, violation: ScopeViolation::IgnoringNamespaces } if scope == "prod")
    );
    assert!(
        Resource::<Pod>::new()
            .ignore_namespace(true)?
            .ignore_namespace(false)?
            .all_namespaces(false)?
            .set_cluster(&prod)
            .is_ok()
    );
    // A cluster-wide kind is not narrowed by a namespace, so it still binds.
    assert!(
        Resource::<kinds::Node>::new()
            .ignore_namespace(true)?
            .set_cluster(&prod)
            .is_ok()
    );

    let same = prod.namespace("prod")?.with_default_namespace("prod")?;
    assert_eq!(
        same.pods().set_namespace("prod")?.all_namespaces(false)?.namespace(),
        "prod"
    );
    assert_eq!(Resource::<Pod>::new().set_cluster(&prod)?.namespace(), "prod");

    let prod = prod.with_url("https://k8s.example");
    let http = client::fake().with(
        "*",
        json!({"metadata": {"name": "api"}, "items": [{"metadata": {"name": "api", "namespace": "prod"}}]}),
    );
    prod.pods()
        .set_name("api")
        .set_attribute("metadata.namespace", "kube-system")
        .find()
        .await?;
    let listed = prod.pods().get().await?;
    prod.nodes().get().await?;
    let urls: Vec<String> = http.sent().iter().map(|request| request.url().to_owned()).collect();
    assert!(
        urls[0].starts_with("https://k8s.example/api/v1/namespaces/prod/pods/api"),
        "{urls:?}"
    );
    assert!(
        urls[2].starts_with("https://k8s.example/api/v1/nodes?"),
        "cluster-scoped kinds stay cluster-wide"
    );
    assert_eq!(listed[0].namespace_scope(), Some("prod"));
    assert!(listed[0].clone().set_namespace("kube-system").is_err());
    Ok(())
}

struct Certificate;

impl Kind for Certificate {
    fn resource_type() -> ResourceType {
        ResourceType::custom("Certificate", "cert-manager.io/v1", true)
    }
}

fn with_resources() -> Application {
    common::create_configured(|config| {
        config
            .resources
            .insert("certificates".into(), Certificate::resource_type());
    })
}

#[laravel::test(app = with_resources)]
async fn custom_resources_resolve_by_type_and_by_name(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let api = kubernetes().await?;
    let cluster = api.cluster(None).await?.with_default_namespace("apps")?;
    let typed = cluster.resource::<Certificate>();
    assert_eq!(
        (typed.kind(), typed.api_version(), typed.plural(), typed.namespace()),
        (
            "Certificate".into(),
            "cert-manager.io/v1".into(),
            "certificates".into(),
            "apps".into()
        )
    );
    assert!(cluster.has_resource("certificates"));
    assert_eq!(cluster.resource_named("certificates")?.kind(), "Certificate");
    assert_eq!(api.resource_named("certificates").await?.kind(), "Certificate");
    api.register_resource(
        "issuers",
        ResourceType::custom("Issuer", "cert-manager.io/v1", true).with_plural("issuers"),
    )?;
    assert_eq!(api.resource_named("issuers").await?.plural(), "issuers");
    assert_eq!(api.resource::<kinds::Pod>().await?.kind(), "Pod");
    assert!(cluster.registry().names().contains(&"certificates".to_owned()));
    let unknown = common::message(cluster.resource_named("gizmos"));
    assert_eq!(
        unknown,
        "'gizmos' is neither a resource class nor a registered resource name."
    );
    let dynamic = cluster.resource_of(ResourceType::custom("Widget", "example.com/v1", false));
    assert_eq!(dynamic.listing_path(false)?, "/apis/example.com/v1/widgets");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn raw_requests_go_through_the_transport(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|seen| {
        if seen.target == "/healthz" {
            Reply::Full {
                status: 200,
                headers: Vec::new(),
                body: b"ok".to_vec(),
            }
        } else {
            Reply::status(409, &json!({"reason": "Conflict", "message": "busy"}))
        }
    })
    .await;
    let cluster = Cluster::new().with_url(&server.url);
    let answer = cluster
        .request(
            http::Method::GET,
            "/healthz",
            kubernetes_api_for_rust_laravel::Query::new(),
            "",
            None,
        )
        .await?;
    assert_eq!((answer.status(), answer.text()), (200, "ok".to_owned()));
    assert!(answer.headers().contains_key("content-length"));
    assert!(answer.object().is_empty() && answer.json().is_null() && !answer.body().is_empty());
    let failed = cluster
        .request(
            http::Method::POST,
            "/apis/x",
            kubernetes_api_for_rust_laravel::Query::new(),
            "{}",
            Some("application/json"),
        )
        .await
        .unwrap_err();
    assert_eq!(failed.to_string(), "busy");
    assert_eq!(server.seen()[0].target, "/healthz", "no trailing ? without a query");
    assert!(PingCluster::new().execute(&cluster).await.is_ok());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn kubeconfig_and_in_cluster_sources_resolve_through_the_actions(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config");
    std::fs::write(
        &path,
        "current-context: a\nclusters:\n- name: a\n  cluster: {server: https://kube.example}\nusers:\n- name: a\n  user: {token: kube-token}\ncontexts:\n- name: a\n  context: {cluster: a, user: a, namespace: team}\n",
    )
    .unwrap();
    let path = path.to_str().unwrap();
    let loader = KubeConfigLoader::new().with_kubeconfig_env(None).with_home(None);
    let resolved = LoadKubeConfig::new(loader.clone()).execute(Some(path), None).await?;
    assert_eq!(
        (resolved.server.as_str(), resolved.namespace.as_deref()),
        ("https://kube.example", Some("team"))
    );
    let missing = LoadKubeConfig::new(loader.clone()).execute(None, None).await;
    assert!(common::message(missing).contains("Kubeconfig not found"));
    let home = KubeConfigLoader::new()
        .with_kubeconfig_env(None)
        .with_home(Some(dir.path().to_str().unwrap()));
    assert!(common::message(home.load(None, None).await).contains(".kube/config"));

    let token = dir.path().join("token");
    let ca = dir.path().join("ca.crt");
    std::fs::write(&token, "sa-token\n").unwrap();
    std::fs::write(&ca, "CA").unwrap();
    let in_cluster = InClusterConfigLoader::new(token.to_str().unwrap(), ca.to_str().unwrap())
        .with_service(Some("fd00::1"), Some("443"));
    let pod = LoadInClusterConfig::new(in_cluster.clone()).execute().await?;
    assert_eq!(pod.server, "https://[fd00::1]:443");
    assert_eq!(pod.token.as_deref(), Some("sa-token"));
    assert_eq!(pod.token_file.as_deref(), token.to_str());
    assert_eq!(pod.certificate_authority_path.as_deref(), ca.to_str());

    std::fs::write(&token, "  \n").unwrap();
    assert_eq!(
        common::message(in_cluster.load().await),
        "Service-account token is empty."
    );
    std::fs::write(&token, "t").unwrap();
    let no_ca =
        InClusterConfigLoader::new(token.to_str().unwrap(), "/nope/ca").with_service(Some("10.0.0.1"), Some("443"));
    assert_eq!(
        common::message(no_ca.load().await),
        "Service-account CA certificate not found at /nope/ca."
    );
    assert_eq!(
        InClusterConfigLoader::default()
            .with_service(None, None)
            .load()
            .await
            .map(drop)
            .map_err(|error| error.to_string()),
        Err("Not running in-cluster: KUBERNETES_SERVICE_HOST/PORT are not set.".to_owned())
    );

    let config = ClusterConfig {
        source: ClusterSource::KubeConfig,
        kubeconfig: Some(path.to_owned()),
        manager: Some("ops".into()),
        ..ClusterConfig::default()
    };
    let cluster = ResolveCluster::new().execute("local", &config).await?;
    assert_eq!(
        (cluster.url(), cluster.default_namespace(), cluster.manager_name()),
        ("https://kube.example", "team", Some("ops"))
    );
    let config = ClusterConfig {
        namespace: Some("override".into()),
        ..config
    };
    assert_eq!(
        ResolveCluster::new()
            .execute("local", &config)
            .await?
            .default_namespace(),
        "override"
    );
    let api = kubernetes().await?;
    assert_eq!(
        api.from_kube_config(Some(path), None).await?.url(),
        "https://kube.example"
    );
    assert!(api.in_cluster().await.is_err(), "not running in a pod");
    Ok(())
}

#[test]
fn inline_pem_data_lands_in_private_temporary_files() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        std::fs::write(
            &path,
            "current-context: a\nclusters:\n- name: a\n  cluster: {server: https://x, certificate-authority-data: Q0E=}\nusers:\n- name: a\n  user: {}\ncontexts:\n- name: a\n  context: {cluster: a, user: a}\n",
        )
        .unwrap();
        let loader = KubeConfigLoader::new().with_kubeconfig_env(None).with_home(None);
        let first = loader.load(path.to_str(), None).await.unwrap().certificate_authority_path.unwrap();
        let second = loader.load(path.to_str(), None).await.unwrap().certificate_authority_path.unwrap();
        assert_eq!(first, second, "the same contents share one file");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "CA");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&first).unwrap().permissions().mode() & 0o777, 0o600);
        }
        kubernetes_api_for_rust_laravel::remove_temporary_pem_files();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!std::path::Path::new(&first).exists());
    });
}
