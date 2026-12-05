//! Keeps opt-in live tests away from any cluster but a local `OrbStack` one.

use crate::KubernetesError;

/// Decides whether live integration tests may run against a cluster.
///
/// ```
/// use kubernetes_api_for_rust_laravel::IntegrationGuard;
///
/// let guard = IntegrationGuard::new(Some("1"), "orbstack", "https://127.0.0.1:26443");
/// assert!(guard.enabled());
/// assert!(guard.assert_safe().is_ok());
/// assert!(IntegrationGuard::new(Some("1"), "prod", "https://127.0.0.1").assert_safe().is_err());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationGuard {
    flag: Option<String>,
    context: String,
    server: String,
}

impl IntegrationGuard {
    /// The only kubeconfig context live tests may use.
    pub const ALLOWED_CONTEXT: &'static str = "orbstack";

    /// A guard for the opt-in `flag` (`K8S_INTEGRATION`), the kubeconfig context and the
    /// apiserver URL.
    pub fn new(flag: Option<&str>, context: impl Into<String>, server: impl Into<String>) -> Self {
        Self {
            flag: flag.map(str::to_owned),
            context: context.into(),
            server: server.into(),
        }
    }

    /// Whether the live tests were asked for (`1` or `true`).
    pub fn enabled(&self) -> bool {
        matches!(self.flag.as_deref(), Some("1" | "true"))
    }

    /// Refuses any context but `orbstack` and any apiserver host but loopback or
    /// `*.orb.local`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::IntegrationGuard`] naming what it refused.
    pub fn assert_safe(&self) -> Result<(), KubernetesError> {
        if self.context != Self::ALLOWED_CONTEXT {
            return Err(KubernetesError::IntegrationGuard(format!(
                "Refusing to run integration tests against context '{}'. Only the '{}' context is allowed.",
                self.context,
                Self::ALLOWED_CONTEXT
            )));
        }
        if !self.host_is_local() {
            return Err(KubernetesError::IntegrationGuard(format!(
                "Refusing to run integration tests against apiserver '{}'. The apiserver host must be loopback or *.orb.local.",
                self.server
            )));
        }
        Ok(())
    }

    /// Whether the apiserver host is loopback or `*.orb.local`.
    pub fn host_is_local(&self) -> bool {
        let Some(host) = url::Url::parse(&self.server)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
        else {
            return false;
        };
        if host.is_empty() {
            return false;
        }
        // An IPv6 host comes bracketed (`[::1]`).
        matches!(
            host.trim_start_matches('[').trim_end_matches(']'),
            "127.0.0.1" | "::1" | "localhost"
        ) || host.ends_with(".orb.local")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_disabled_unless_the_flag_is_set() {
        for (flag, enabled) in [
            (None, false),
            (Some("0"), false),
            (Some("1"), true),
            (Some("true"), true),
        ] {
            assert_eq!(
                IntegrationGuard::new(flag, "orbstack", "https://127.0.0.1:26443").enabled(),
                enabled
            );
        }
    }

    #[test]
    fn it_permits_only_local_orbstack_apiservers() {
        for server in [
            "https://127.0.0.1:26443",
            "https://localhost:26443",
            "https://k8s.orb.local:443",
            "https://[::1]:26443",
        ] {
            assert!(
                IntegrationGuard::new(Some("1"), "orbstack", server)
                    .assert_safe()
                    .is_ok(),
                "{server}"
            );
        }
        let aks = IntegrationGuard::new(Some("1"), "cm-aks", "https://cm-aks.hcp.westeurope.azmk8s.io:443");
        assert!(aks.assert_safe().unwrap_err().to_string().contains("context 'cm-aks'"));
        let remote = IntegrationGuard::new(Some("1"), "orbstack", "https://prod.example.com:6443");
        assert!(
            remote
                .assert_safe()
                .unwrap_err()
                .to_string()
                .contains("apiserver host must be loopback")
        );
        assert!(!IntegrationGuard::new(Some("1"), "orbstack", "not a url").host_is_local());
    }
}
