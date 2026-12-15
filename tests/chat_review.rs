//! Regressions from the claude.ai chat review (2026-12-15).

mod common;

use std::time::{Duration, Instant};

use kubernetes_api_for_rust_laravel::kinds::Pod;
use kubernetes_api_for_rust_laravel::{
    Cluster, KubernetesError, KubernetesFake, ResourceType, ScopeViolation, kubernetes,
};
use laravel::Application;
use serde_json::json;

fn dropped_namespace<T>(result: &Result<T, KubernetesError>) -> bool {
    matches!(
        result,
        Err(KubernetesError::NamespaceScope {
            violation: ScopeViolation::IgnoringNamespaces,
            ..
        })
    )
}

#[laravel::test(app = common::create)]
async fn f1_objects_read_with_the_namespace_dropped_cannot_be_pinned(app: Application) -> laravel::Result<()> {
    let fake = KubernetesFake::install(&app).await;
    fake.seed::<Pod>(
        [
            json!({"metadata": {"name": "a-pod", "namespace": "a"}}),
            json!({"metadata": {"name": "b-pod", "namespace": "b"}}),
        ],
        None,
    )
    .await?;
    let cluster = kubernetes().await?.cluster(None).await?;
    let wide = cluster.pods().ignore_namespace(true)?;
    let scoped = cluster.namespace("a")?;

    let listed = wide.get().await?;
    assert_eq!(listed.len(), 2);
    assert!(dropped_namespace(&listed[0].clone().set_cluster(&scoped)));
    assert!(dropped_namespace(&listed[0].clone().scope_to_namespace("a")));

    // find, create, update and watch events build their results the same way.
    let sibling = wide.new_instance(serde_json::Map::new());
    assert!(dropped_namespace(&sibling.clone().set_cluster(&scoped)));
    assert!(dropped_namespace(&sibling.cast::<Pod>().scope_to_namespace("a")));

    // Turning namespaces back on makes it pinnable again, as before.
    assert!(listed[0].clone().ignore_namespace(false)?.set_cluster(&scoped).is_ok());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn f2_the_fake_keeps_resources_registered_in_code(app: Application) -> laravel::Result<()> {
    let api = kubernetes().await?;
    api.register_resource(
        "certificates",
        ResourceType::custom("Certificate", "cert-manager.io/v1", true),
    )?;
    api.register_resource("pods", ResourceType::custom("Pod", "example.test/v9", true))?;
    KubernetesFake::install(&app).await;

    let cluster = kubernetes().await?.cluster(None).await?;
    assert!(cluster.has_resource("certificates"));
    assert_eq!(cluster.resource_named("certificates")?.kind(), "Certificate");
    assert_eq!(cluster.resource_named("pods")?.api_version(), "example.test/v9");
    Ok(())
}
