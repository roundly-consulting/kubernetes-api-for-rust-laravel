//! The helpers each bundled kind adds on top of [`Resource`](crate::Resource).

mod core;
mod rbac;
mod traefik;
mod workloads;

use laravel::time::Timestamp;

pub use self::core::{MIN_TOKEN_EXPIRATION_SECONDS, TOKEN_BINDABLE_KINDS, VOLUME_SOURCES};

/// A Kubernetes timestamp (RFC 3339), as Carbon parses it.
pub(crate) fn parse_time(value: &str) -> Option<Timestamp> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    value.parse().ok().or_else(|| value.to_ascii_uppercase().parse().ok())
}

/// Implements the shared helpers (`spec.selector`, `spec.replicas`, the pod template, …) on
/// the listed kinds.
macro_rules! with_mixin {
    ($mixin:ident: $($kind:ident),+) => {
        $( $crate::resources::$mixin!($kind); )+
    };
}

macro_rules! selectors {
    ($kind:ident) => {
        impl $crate::Resource<$crate::kinds::$kind> {
            /// Replaces `spec.selector`; an empty map is `{}` ("no selector").
            #[must_use]
            pub fn set_selectors<N: Into<String>, V: Into<String>>(
                self,
                selectors: impl IntoIterator<Item = (N, V)>,
            ) -> Self {
                let map: serde_json::Map<String, serde_json::Value> = selectors
                    .into_iter()
                    .map(|(name, value)| (name.into(), serde_json::Value::String(value.into())))
                    .collect();
                self.set_spec("selector", map)
            }

            /// Adds one `spec.selector` entry.
            #[must_use]
            pub fn add_selector(self, selector: &str, value: &str) -> Self {
                use $crate::Attributes;
                let mut entry = serde_json::Map::new();
                entry.insert(selector.to_owned(), serde_json::Value::String(value.to_owned()));
                self.merge_into_attribute("spec.selector", entry)
            }

            /// `spec.selector`.
            pub fn selectors(&self) -> serde_json::Map<String, serde_json::Value> {
                self.map_at("spec.selector")
            }
        }
    };
}

macro_rules! replicas {
    ($kind:ident) => {
        impl $crate::Resource<$crate::kinds::$kind> {
            /// Sets `spec.replicas`.
            #[must_use]
            pub fn set_replicas(self, replicas: i64) -> Self {
                self.set_spec("replicas", replicas)
            }

            /// `spec.replicas` (1 when unset).
            pub fn replicas(&self) -> i64 {
                self.spec("replicas").map_or(1, $crate::php::int_cast)
            }
        }
    };
}

macro_rules! template {
    ($kind:ident) => {
        impl $crate::Resource<$crate::kinds::$kind> {
            /// Uses the pod's `metadata` and `spec` as the pod template (no `kind` or
            /// `apiVersion`: a strict apiserver refuses them there).
            #[must_use]
            pub fn set_template(self, pod: &$crate::Resource<$crate::kinds::Pod>) -> Self {
                self.set_spec("template", $crate::resources::template_of(pod.to_value()))
            }

            /// The pod template, as a pod.
            pub fn template(&self) -> $crate::Resource<$crate::kinds::Pod> {
                $crate::Resource::from_value(self.spec("template").cloned().unwrap_or(serde_json::Value::Null))
            }
        }
    };
}

macro_rules! scale {
    ($kind:ident) => {
        impl $crate::Resource<$crate::kinds::$kind> {
            /// Sets the replicas through the `/scale` subresource (a merge patch), and returns
            /// the apiserver's `Scale` answer.
            ///
            /// # Errors
            ///
            /// As [`patch`](Self::patch).
            pub async fn scale(&self, replicas: i64) -> Result<$crate::data::Scale, $crate::KubernetesError> {
                self.scale_with(replicas, $crate::Query::pretty()).await
            }

            /// [`scale`](Self::scale) with your own query parameters.
            ///
            /// # Errors
            ///
            /// As [`patch`](Self::patch).
            pub async fn scale_with(&self, replicas: i64, query: $crate::Query) -> Result<$crate::data::Scale, $crate::KubernetesError> {
                let patch = $crate::data::KubernetesPatch::merge(serde_json::json!({ "spec": { "replicas": replicas } }));
                let response = self.send_patch(self.subresource_path("scale")?, &patch, query).await?;
                Ok($crate::data::Scale::from_response(&response.json()))
            }
        }
    };
}

macro_rules! rollout_restart {
    ($kind:ident) => {
        impl $crate::Resource<$crate::kinds::$kind> {
            /// Restarts the rollout as `kubectl rollout restart` does: the pod template's
            /// `kubectl.kubernetes.io/restartedAt` annotation set to now.
            ///
            /// # Errors
            ///
            /// As [`patch`](Self::patch).
            pub async fn rollout_restart(&self) -> Result<Self, $crate::KubernetesError> {
                self.rollout_restart_with($crate::Query::pretty()).await
            }

            /// [`rollout_restart`](Self::rollout_restart) with your own query parameters.
            ///
            /// # Errors
            ///
            /// As [`patch`](Self::patch).
            pub async fn rollout_restart_with(&self, query: $crate::Query) -> Result<Self, $crate::KubernetesError> {
                let patch = $crate::data::KubernetesPatch::strategic_merge(serde_json::json!({
                    "spec": { "template": { "metadata": { "annotations": {
                        "kubectl.kubernetes.io/restartedAt": $crate::resources::iso8601_now(),
                    } } } }
                }));
                let response = self.send_patch(self.resource_path()?, &patch, query).await?;
                Ok(self.response_instance(&response))
            }
        }
    };
}

macro_rules! match_labels {
    ($kind:ident) => {
        impl $crate::Resource<$crate::kinds::$kind> {
            /// `spec.selector.matchLabels`.
            pub fn pods_selectors(&self) -> serde_json::Map<String, serde_json::Value> {
                self.map_at("spec.selector.matchLabels")
            }

            /// Sets `spec.selector.matchLabels`; an empty map makes the selector `{}`.
            #[must_use]
            pub fn set_pods_selectors<N: Into<String>, V: Into<String>>(
                self,
                labels: impl IntoIterator<Item = (N, V)>,
            ) -> Self {
                let map: serde_json::Map<String, serde_json::Value> = labels
                    .into_iter()
                    .map(|(name, value)| (name.into(), serde_json::Value::String(value.into())))
                    .collect();
                if map.is_empty() {
                    self.set_spec("selector", map)
                } else {
                    self.set_spec("selector.matchLabels", map)
                }
            }
        }
    };
}

macro_rules! storage {
    ($kind:ident) => {
        impl $crate::Resource<$crate::kinds::$kind> {
            /// Sets `spec.accessModes`.
            #[must_use]
            pub fn set_access_modes<S: Into<String>>(self, modes: impl IntoIterator<Item = S>) -> Self {
                self.set_spec("accessModes", $crate::types::strings(modes))
            }

            /// `spec.accessModes`.
            pub fn access_modes(&self) -> Vec<serde_json::Value> {
                self.list_at("spec.accessModes")
            }

            /// Sets `spec.storageClassName`.
            #[must_use]
            pub fn set_storage_class_name(self, storage_class: &str) -> Self {
                self.set_spec("storageClassName", storage_class)
            }

            /// `spec.storageClassName`.
            pub fn storage_class_name(&self) -> Option<String> {
                self.string_at("spec.storageClassName")
            }

            /// Whether `status.phase` is `Available`.
            pub fn is_available(&self) -> bool {
                self.status_phase_is("Available")
            }

            /// Whether `status.phase` is `Bound`.
            pub fn is_bound(&self) -> bool {
                self.status_phase_is("Bound")
            }
        }
    };
}

pub(crate) use {match_labels, replicas, rollout_restart, scale, selectors, storage, template, with_mixin};

/// A pod's `metadata` and `spec` only (a `PodTemplateSpec`).
pub(crate) fn template_of(value: serde_json::Value) -> serde_json::Value {
    let mut template = serde_json::Map::new();
    if let serde_json::Value::Object(map) = value {
        for key in ["metadata", "spec"] {
            if let Some(part) = map.get(key) {
                template.insert(key.to_owned(), part.clone());
            }
        }
    }
    serde_json::Value::Object(template)
}

/// Now as Carbon's `toIso8601String()` prints it (`2026-01-02T03:04:05+00:00`).
pub(crate) fn iso8601_now() -> String {
    crate::support::now().strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

/// A timestamp as the goldens print it (`2026-01-02T03:04:05Z`).
#[doc(hidden)]
pub fn iso(time: Option<Timestamp>) -> Option<String> {
    time.map(|time| time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
}
