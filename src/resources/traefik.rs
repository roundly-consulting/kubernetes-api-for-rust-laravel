//! Traefik's CRDs.

use serde_json::{Value, json};

use crate::kind::kinds::{
    TraefikIngressRoute, TraefikMiddleware, TraefikServersTransport, TraefikTlsOption, TraefikTlsStore,
};
use crate::types::{TraefikRoute, strings};
use crate::{Resource, php};

impl Resource<TraefikIngressRoute> {
    /// Sets `spec.entryPoints`.
    #[must_use]
    pub fn set_entry_points<S: Into<String>>(self, entry_points: impl IntoIterator<Item = S>) -> Self {
        self.set_spec("entryPoints", strings(entry_points))
    }

    /// `spec.entryPoints`.
    pub fn entry_points(&self) -> Vec<Value> {
        self.list_at("spec.entryPoints")
    }

    /// Adds a route.
    #[must_use]
    pub fn add_route(self, route: TraefikRoute) -> Self {
        self.add_to_spec("routes", Value::from(route))
    }

    /// `spec.routes`.
    pub fn routes(&self) -> Vec<TraefikRoute> {
        self.list_at("spec.routes")
            .into_iter()
            .map(TraefikRoute::from_value)
            .collect()
    }
}

impl Resource<TraefikMiddleware> {
    /// A `redirectScheme` middleware (`https`, permanent, by default in PHP).
    #[must_use]
    pub fn redirect_to_scheme(self, scheme: &str, permanent: bool) -> Self {
        self.set_spec("redirectScheme", json!({ "scheme": scheme, "permanent": permanent }))
    }
}

impl Resource<TraefikServersTransport> {
    /// Sets `spec.serverName`.
    #[must_use]
    pub fn set_server_name(self, server_name: &str) -> Self {
        self.set_spec("serverName", server_name)
    }

    /// `spec.serverName`.
    pub fn server_name(&self) -> Option<String> {
        self.string_at("spec.serverName")
    }

    /// Sets `spec.insecureSkipVerify`.
    #[must_use]
    pub fn insecure_skip_verify(self, skip: bool) -> Self {
        self.set_spec("insecureSkipVerify", skip)
    }

    /// `spec.insecureSkipVerify`.
    pub fn skips_verification(&self) -> bool {
        self.spec("insecureSkipVerify").is_some_and(php::truthy)
    }

    /// Sets `spec.rootCAsSecrets` (CA secrets by name).
    #[must_use]
    pub fn set_root_cas_secrets<S: Into<String>>(self, names: impl IntoIterator<Item = S>) -> Self {
        self.set_spec("rootCAsSecrets", strings(names))
    }

    /// `spec.rootCAsSecrets`.
    pub fn root_cas_secrets(&self) -> Vec<Value> {
        self.list_at("spec.rootCAsSecrets")
    }

    /// Sets `spec.certificatesSecrets` (mTLS client certificates by name).
    #[must_use]
    pub fn set_certificates_secrets<S: Into<String>>(self, names: impl IntoIterator<Item = S>) -> Self {
        self.set_spec("certificatesSecrets", strings(names))
    }

    /// `spec.certificatesSecrets`.
    pub fn certificates_secrets(&self) -> Vec<Value> {
        self.list_at("spec.certificatesSecrets")
    }
}

impl Resource<TraefikTlsOption> {
    /// Sets `spec.minVersion`.
    #[must_use]
    pub fn set_min_version(self, version: &str) -> Self {
        self.set_spec("minVersion", version)
    }

    /// `spec.minVersion`.
    pub fn min_version(&self) -> Option<String> {
        self.string_at("spec.minVersion")
    }

    /// Sets `spec.maxVersion`.
    #[must_use]
    pub fn set_max_version(self, version: &str) -> Self {
        self.set_spec("maxVersion", version)
    }

    /// `spec.maxVersion`.
    pub fn max_version(&self) -> Option<String> {
        self.string_at("spec.maxVersion")
    }

    /// Sets `spec.cipherSuites`.
    #[must_use]
    pub fn set_cipher_suites<S: Into<String>>(self, suites: impl IntoIterator<Item = S>) -> Self {
        self.set_spec("cipherSuites", strings(suites))
    }

    /// `spec.cipherSuites`.
    pub fn cipher_suites(&self) -> Vec<Value> {
        self.list_at("spec.cipherSuites")
    }
}

impl Resource<TraefikTlsStore> {
    /// Points the default certificate at a TLS secret.
    #[must_use]
    pub fn set_default_certificate(self, secret_name: &str) -> Self {
        self.set_spec("defaultCertificate.secretName", secret_name)
    }

    /// `spec.defaultCertificate.secretName`.
    pub fn default_certificate(&self) -> Option<String> {
        self.string_at("spec.defaultCertificate.secretName")
    }
}
