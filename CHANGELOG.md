# Changelog

All notable changes to `kubernetes-api-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## Unreleased

### Added

- Clusters from a URL, a kubeconfig (with `KUBECONFIG` merging like kubectl) or the pod's
  service account, configured from the PHP twin's `KUBERNETES_*` variables or in code; bearer
  tokens re-read from rotating token files, client certificates, CA bundles, redirects and
  error redaction, with no secret in `Debug`, logs or error messages.
- Typed resources for every kind the PHP twin ships (core, workloads, RBAC, networking,
  storage, Traefik) plus custom resources by type or registered name; CRUD, server-side
  dry runs, JSON / merge / strategic / apply patches, `update_or_create`, label and field
  selectors, pagination, `scale`, `rollout_restart`, service-account token requests, pod logs
  and exec over the `v4.channel.k8s.io` WebSocket.
- `watch()`, `stream_logs()` and `lazy()` as cancellable streams, bounded per line and ended
  cleanly by the idle timeout; ordinary requests time out over the whole body.
- `kubernetes().await?.namespace(..)` scopes that refuse any other namespace, and every request
  throttled per cluster through `http-client-rate-limits-for-rust-laravel`.
- `KubernetesFake`: an in-memory apiserver with recorded requests and `assert_*` helpers,
  `kubernetes:ping`, and the `IntegrationGuard` for the opt-in live suite.
- A kubeconfig YAML reader that parses as the PHP twin's Symfony parser does, anchors,
  aliases, merge keys, tags and multi-line scalars included.

### Fixed

- `IntegrationGuard` accepts a bracketed IPv6 loopback apiserver (`https://[::1]:6443`).
