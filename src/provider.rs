use std::sync::Arc;

use http_client_rate_limits_for_rust_laravel::RateLimitsApi;
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::{KubernetesApi, KubernetesConfig, KubernetesManager};

/// Registers the package: its settings, API and the `kubernetes:ping` command.
///
/// At boot it checks that the rate limits it paces requests with can run: with
/// `KUBERNETES_RATELIMIT_ENABLED` on (the default), `HttpClientRateLimitsServiceProvider`
/// must be registered too.
#[derive(Debug, Clone, Copy, Default)]
pub struct KubernetesServiceProvider;

impl ServiceProvider for KubernetesServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        package_toolkit_for_rust_laravel::configure(config, env);
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.instance_as(Arc::new(KubernetesManager::new()) as Arc<dyn KubernetesApi>);
        app.discover(env!("CARGO_CRATE_NAME"));
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        // A blank proxy is unset, as the transport reads it.
        if let Some(proxy) = &app.config().section::<KubernetesConfig>().proxy
            && !proxy.trim().is_empty()
            && laravel::http::client::reqwest::Proxy::all(proxy.as_str()).is_err()
        {
            return Err(laravel::Error::msg(format!(
                "The Kubernetes client proxy [{proxy}] is not a URL such as http://proxy.internal:3128."
            )));
        }
        if app.config().section::<KubernetesConfig>().rate_limit_enabled
            && app.resolve::<dyn RateLimitsApi>().await.is_err()
        {
            return Err(laravel::Error::msg(
                "Kubernetes rate limits need HttpClientRateLimitsServiceProvider: register it, or turn them off with \
                 KUBERNETES_RATELIMIT_ENABLED=false.",
            ));
        }
        Ok(())
    }
}
