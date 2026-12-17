<!-- roundly-hero:start -->
<p align="center">
  <a href="https://roundly-consulting.com/open-source/docs/kubernetes-api-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=kubernetes-api-for-rust-laravel">
    <img src="https://raw.githubusercontent.com/roundly-consulting/kubernetes-api-for-rust-laravel/main/art/hero.png" alt="Kubernetes API for Rust Laravel — Roundly open source" width="100%">
  </a>
</p>
<!-- roundly-hero:end -->

<!-- roundly-badges:start -->
<p align="center">
  <a href="https://crates.io/crates/kubernetes-api-for-rust-laravel"><img src="https://img.shields.io/crates/v/kubernetes-api-for-rust-laravel?style=flat-square&label=release" alt="Latest release"></a>
  <a href="https://docs.rs/kubernetes-api-for-rust-laravel"><img src="https://img.shields.io/docsrs/kubernetes-api-for-rust-laravel?style=flat-square&label=docs.rs" alt="docs.rs"></a>
  <a href="https://github.com/roundly-consulting/kubernetes-api-for-rust-laravel/actions/workflows/run-tests.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/kubernetes-api-for-rust-laravel/run-tests.yml?branch=main&style=flat-square&label=tests" alt="Tests"></a>
  <a href="https://github.com/roundly-consulting/kubernetes-api-for-rust-laravel/actions/workflows/lint.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/kubernetes-api-for-rust-laravel/lint.yml?branch=main&style=flat-square&label=lint" alt="Lint"></a>
  <a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/donate-support%20our%20open%20source-F24E29?style=flat-square&logo=stripe&logoColor=white" alt="Donate"></a>
  <a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/patreon-become%20a%20patron-F96854?style=flat-square&logo=patreon&logoColor=white" alt="Patreon"></a>
  <a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=kubernetes-api-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=flat-square&logo=bitcoin&logoColor=white" alt="Crypto"></a>
</p>
<!-- roundly-badges:end -->

# Kubernetes API for Rust Laravel

A Kubernetes client for Laravel Rust: typed resources, kubeconfig and in-cluster auth, watch,
logs, exec, patches, scale and service-account tokens, with per-cluster rate limits and a fake
apiserver for your tests.

## Installation

Requires Rust 1.99 and Laravel Rust 0.4.

```bash
cargo add kubernetes-api-for-rust-laravel
cargo add http-client-rate-limits-for-rust-laravel
```

Your application's own `laravel-rust` driver feature (`database-sqlite`, `database-postgres` or
`database-mysql`) completes the build: the crate's `sqlite` / `postgres` / `mysql` features are for
standalone builds, tests and docs.rs only.

Register `HttpClientRateLimitsServiceProvider` and `KubernetesServiceProvider`, then point
`KUBERNETES_URL` and `KUBERNETES_TOKEN` (or `KUBERNETES_SOURCE=kubeconfig` / `in-cluster`) at
your cluster.

## Usage

List, create, scale and restart resources in one namespace of the default cluster:

```rust
use kubernetes_api_for_rust_laravel::kubernetes;
use kubernetes_api_for_rust_laravel::kinds::Pod;
use kubernetes_api_for_rust_laravel::types::Container;
use kubernetes_api_for_rust_laravel::Resource;

let shop = kubernetes().await?.namespace("shop").await?;          // every request stays in `shop`

let pods = shop.pods().where_label("app", "web")?.get().await?;   // a Vec<Resource<Pod>>

shop.deployments()
    .set_name("checkout")
    .set_replicas(3)
    .set_pods_selectors([("app", "checkout")])
    .set_template(&Resource::<Pod>::new()
        .set_labels([("app", "checkout")])
        .set_containers([Container::new().set_name("app").set_image("nginx", Some("1.27-alpine"))]))
    .create()
    .await?;

shop.deployments().set_name("checkout").scale(5).await?;         // via the /scale subresource
shop.deployments().set_name("checkout").rollout_restart().await?; // like `kubectl rollout restart`
```

Reach any other cluster the same way:

```rust
let api = kubernetes().await?;
api.cluster(Some("production")).await?.nodes().get().await?;               // a configured cluster
api.from_kube_config(None, Some("staging")).await?.pods().get().await?;    // a kubeconfig context
api.ping().await?;                                                          // does the apiserver answer?
```

<!-- roundly-docs:start -->
## Documentation

The full documentation (configuration, every feature and its API, and testing) lives on our
website: **[roundly-consulting.com/open-source/docs/kubernetes-api-for-rust-laravel](https://roundly-consulting.com/open-source/docs/kubernetes-api-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=kubernetes-api-for-rust-laravel)**

Release notes are in [CHANGELOG.md](CHANGELOG.md). To contribute, see the
[contributing guide](https://github.com/roundly-consulting/.github/blob/main/CONTRIBUTING.md).
<!-- roundly-docs:end -->

<!-- roundly-support:start -->
## Support our work

This crate is free and open source, built and maintained by
[Roundly Consulting](https://roundly-consulting.com/open-source?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=kubernetes-api-for-rust-laravel).
If it saves you time, please consider supporting our open-source work — a one-time donation, a
monthly pledge on Patreon or a crypto donation helps fund maintenance, new features and new
packages.

<a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/Donate-Support%20Roundly%20open%20source-F24E29?style=for-the-badge&logo=stripe&logoColor=white" alt="Donate to Roundly open source"></a>
<a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/Patreon-Become%20a%20patron-F96854?style=for-the-badge&logo=patreon&logoColor=white" alt="Become a patron on Patreon"></a>
<a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=kubernetes-api-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/Crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=for-the-badge&logo=bitcoin&logoColor=white" alt="Donate crypto: BTC, ETH, BNB or SOL"></a>
<!-- roundly-support:end -->

## License

The MIT License (MIT). See [LICENSE.md](LICENSE.md).
