//! A token minted through a service account's `token` subresource.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::config::Secret;
use regex::Regex;
use serde_json::Value;

use crate::transport::ApiResponse;
use crate::{ApiError, KubernetesError};

/// A short-lived service-account token (a `TokenRequest` answer). `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct ServiceAccountToken {
    /// The token.
    pub token: Secret,
    /// When it expires (UTC).
    pub expires_at: Timestamp,
    /// The audiences it is valid for.
    pub audiences: Vec<String>,
    /// The object it is bound to (`kind`, `apiVersion`, `name`, `uid`).
    pub bound_object_ref: Option<BTreeMap<String, String>>,
}

impl fmt::Debug for ServiceAccountToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ServiceAccountToken")
            .field("token", &"********")
            .field("expires_at", &self.expires_at)
            .field("audiences", &self.audiences)
            .field("bound_object_ref", &self.bound_object_ref)
            .finish()
    }
}

impl ServiceAccountToken {
    /// Maps a `TokenRequest` answer.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::Api`] (malformed) without a token or a valid expiry.
    pub fn from_response(response: &ApiResponse) -> Result<Self, KubernetesError> {
        let json = response.json();
        let token = json
            .pointer("/status/token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty());
        let expires_at = json.pointer("/status/expirationTimestamp").and_then(timestamp);
        let (Some(token), Some(expires_at)) = (token, expires_at) else {
            return Err(ApiError::malformed(
                response.status(),
                response.headers().clone(),
                response.body().clone(),
                "TokenRequest",
            )
            .into());
        };
        let audiences = match json.pointer("/spec/audiences") {
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            Some(Value::Object(map)) => map.values().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        let bound_object_ref = match json.pointer("/spec/boundObjectRef") {
            Some(Value::Object(map)) => Some(
                map.iter()
                    .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_owned())))
                    .collect(),
            ),
            Some(Value::Array(items)) if items.is_empty() => Some(BTreeMap::new()),
            _ => None,
        };
        Ok(Self {
            token: Secret::new(token),
            expires_at,
            audiences,
            bound_object_ref,
        })
    }

    /// Whether the token has expired by now (the application's clock).
    pub fn is_expired(&self) -> bool {
        self.is_expired_at(crate::support::now())
    }

    /// Whether the token has expired by `at`.
    pub fn is_expired_at(&self, at: Timestamp) -> bool {
        at >= self.expires_at
    }
}

fn timestamp(value: &Value) -> Option<Timestamp> {
    static FORMAT: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?i)^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$").ok());
    let value = value.as_str()?;
    if !FORMAT.as_ref().is_some_and(|regex| regex.is_match(value)) {
        return None;
    }
    value.to_ascii_uppercase().parse().ok()
}
