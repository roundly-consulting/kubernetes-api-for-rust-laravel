# Changelog

All notable changes to `kubernetes-api-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## 0.2.0 - 2026-12-17

### Changed

- Builds on Laravel Rust 0.4 (`laravel-rust = "0.4"`) and the 0.2 line of package-toolkit, enums and
  http-client-rate-limits.
- TLS runs on `aws-lc-rs`, the crypto provider Laravel Rust 0.4 installs: `rustls` is built with
  `aws_lc_rs` instead of `ring` (`ring` left laravel-rust's tree).

## 0.1.0 - 2026-12-16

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

### Changed

- Builds on Laravel Rust 0.3 (`laravel-rust = "0.3"`).

### Fixed

- An object read through a resource with its namespace dropped (`ignore_namespace(true)`:
  listings, `find`, `create`, watch events) can no longer be pinned to a namespace scope; it
  listed every namespace before.
- `KubernetesFake::install` keeps the resource types registered in code or config; under the
  fake they were unknown, and a host type over a bundled name reverted to the bundled one.
- A cluster registered in code while the same name was still resolving from the configuration
  is no longer replaced in the cache by the stale configured one.
- A blank `proxy` is unset at boot too, as the transport already read it; it stopped the app
  from booting.
- `exec` honours `connect_timeout` for opening its connection (TCP and TLS), as the PHP twin now
  does; it waited up to 30 seconds whatever was set. It still connects without `proxy`, as in PHP.
- A namespace scope refuses `all_namespaces()` and `using_namespaces(false)` in either order,
  as the PHP twin now does.
- The kubeconfig reader refuses an alias bomb (100 000 aliased nodes) and nesting deeper than
  256 levels instead of expanding or overflowing the stack.
- `KUBECONFIG` splits on the platform's separator (`;` on Windows) and drops duplicate paths.
- Long watch and log chunks split into lines in linear time.
- A token file that is no regular file (a FIFO) is never opened, and one over 1 MiB is
  ignored; `has_token()` answers whether a token is actually readable.
- The client cache keeps one client per identity (a rewritten certificate file replaces it)
  and at most 64 in all.
- Redirects stop after 5 hops, as in PHP.
- `kubernetes()`, requests, streams and exec outside an application return
  `KubernetesError::NoApplication` instead of panicking.
- `kubernetes:ping` removes the PEM files an inline kubeconfig wrote, reports any resolve
  error with exit code 1, and prints a missing URL without the "Could not reach" prefix.
- Exec output is capped at 256 MiB: `ExecStreamParser::feed` returns
  `WebSocketError::OutputTooLarge` past it.
- A refused exec upgrade whose body arrives after its headers still names the apiserver's
  reason (the body is read up to its `Content-Length`, bounded at 5 s).
- `IntegrationGuard` accepts a bracketed IPv6 loopback apiserver (`https://[::1]:6443`).

### Removed

- `KubernetesError::Unavailable`, which nothing built.
