//! The live suite against a local `OrbStack` cluster: opt-in with `K8S_INTEGRATION=1`, refused
//! by the [`IntegrationGuard`] for any context but `orbstack` and any non-local apiserver, and
//! isolated in a throwaway `k8s-it-<random>` namespace that is deleted afterwards.
//!
//! ```bash
//! K8S_INTEGRATION=1 cargo test --features sqlite --test integration -- --test-threads=1
//! ```

mod common;

use kubernetes_api_for_rust_laravel::kinds::Pod;
use kubernetes_api_for_rust_laravel::types::Container;
use kubernetes_api_for_rust_laravel::{Cluster, IntegrationGuard, KubeConfigLoader, Resource};
use laravel::Application;

/// The `orbstack` cluster, or `None` when the suite wasn't asked for.
async fn live() -> Option<Cluster> {
    let flag = std::env::var("K8S_INTEGRATION").ok();
    if !IntegrationGuard::new(flag.as_deref(), "orbstack", "https://127.0.0.1").enabled() {
        return None;
    }
    let context =
        std::env::var("K8S_INTEGRATION_CONTEXT").unwrap_or_else(|_| IntegrationGuard::ALLOWED_CONTEXT.to_owned());
    let config = KubeConfigLoader::new()
        .load(None, Some(&context))
        .await
        .expect("the orbstack kubeconfig context");
    IntegrationGuard::new(flag.as_deref(), &context, &config.server)
        .assert_safe()
        .expect("a safe target");
    Some(
        Cluster::new()
            .apply_config(config)
            .with_manager_name("k8s-integration-tests"),
    )
}

fn namespace() -> String {
    std::env::var("K8S_INTEGRATION_NAMESPACE")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("k8s-it-{:08x}", rand::random::<u32>()))
}

#[laravel::test(app = common::create)]
async fn the_live_crud_matrix(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let Some(cluster) = live().await else { return Ok(()) };
    let name = namespace();
    cluster.namespaces().set_name(&name).create().await?;
    let outcome = run(&cluster, &name).await;
    cluster.namespaces().set_name(&name).delete().await?;
    outcome
}

async fn run(cluster: &Cluster, name: &str) -> laravel::Result<()> {
    let scoped = cluster.namespace(name)?;
    assert!(scoped.ping().await?);
    assert_ne!(scoped.version().await?.git_version, "");

    let map = scoped
        .config_maps()
        .set_name("settings")
        .set_data([("mode", "live")])
        .create()
        .await?;
    assert_eq!(map.data().get("mode").and_then(|value| value.as_str()), Some("live"));
    let map = map.set_data([("mode", "changed")]).update().await?;
    assert_eq!(
        scoped.config_maps().set_name("settings").find().await?.data(),
        map.data()
    );
    assert_eq!(
        scoped
            .config_maps()
            .get()
            .await?
            .iter()
            .filter(|map| map.name() == Some("settings"))
            .count(),
        1
    );
    map.delete().await?;
    assert!(!scoped.config_maps().set_name("settings").exists_on_cluster().await?);

    let deployment = scoped
        .deployments()
        .set_name("web")
        .set_replicas(1)
        .set_pods_selectors([("app", "web")])
        .set_template(
            &Resource::<Pod>::new()
                .set_labels([("app", "web")])
                .set_containers([Container::new().set_name("web").set_image("nginx", Some("1.27-alpine"))]),
        )
        .create()
        .await?;
    assert_eq!(deployment.scale(2).await?.replicas, 2);
    deployment.rollout_restart().await?;
    assert_eq!(scoped.deployments().set_name("web").find().await?.replicas(), 2);

    let account = scoped.service_accounts().set_name("robot").create().await?;
    let token = account.request_token::<Pod, &str>(Some(600), [], None).await?;
    assert_ne!(token.token.expose(), "");
    assert!(!format!("{token:?}").contains(token.token.expose()));
    Ok(())
}
