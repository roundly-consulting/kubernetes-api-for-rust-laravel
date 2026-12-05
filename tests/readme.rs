//! The README's example runs as written (against the fake).

mod common;

use std::sync::Arc;

use kubernetes_api_for_rust_laravel::kinds::{Deployment, Pod};
use kubernetes_api_for_rust_laravel::types::Container;
use kubernetes_api_for_rust_laravel::{KubernetesFake, Resource, kubernetes};
use laravel::Application;

#[laravel::test(app = common::create)]
async fn the_readme_example_runs(app: Application) -> laravel::Result<()> {
    kubernetes().await?.register_cluster(
        "production",
        Arc::new(|cluster| Ok(cluster.with_url("https://prod.example"))),
    );
    let fake = KubernetesFake::install(&app).await;
    fake.seed_named(
        "pods",
        [serde_json::json!({"metadata": {"name": "web-0", "namespace": "shop", "labels": {"app": "web"}}})],
        None,
    )
    .await?;

    // --- README: Usage ---
    let shop = kubernetes().await?.namespace("shop").await?; // every request stays in `shop`

    let pods = shop.pods().where_label("app", "web")?.get().await?; // a Vec<Resource<Pod>>

    shop.deployments()
        .set_name("checkout")
        .set_replicas(3)
        .set_pods_selectors([("app", "checkout")])
        .set_template(
            &Resource::<Pod>::new()
                .set_labels([("app", "checkout")])
                .set_containers([Container::new().set_name("app").set_image("nginx", Some("1.27-alpine"))]),
        )
        .create()
        .await?;

    shop.deployments().set_name("checkout").scale(5).await?; // via the /scale subresource
    shop.deployments().set_name("checkout").rollout_restart().await?; // like `kubectl rollout restart`

    let api = kubernetes().await?;
    api.cluster(Some("production")).await?.nodes().get().await?; // a configured cluster
    api.from_kube_config(None, Some("staging")).await?.pods().get().await?; // a kubeconfig context
    api.ping().await?; // does the apiserver answer?
    // --- end README ---

    assert_eq!(pods.len(), 1);
    fake.assert_created::<Deployment>("checkout");
    fake.assert_scaled::<Deployment>("checkout", Some(5));
    fake.assert_restarted::<Deployment>("checkout");
    Ok(())
}
