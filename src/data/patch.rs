//! Patches: strategic merge, JSON merge, JSON patch and server-side apply.

use enums_for_rust_laravel::Helpers;
use package_toolkit_for_rust_laravel::translation;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::php;

/// How a patch is applied; the value is its `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
pub enum PatchType {
    /// `application/strategic-merge-patch+json` (`kubectl patch`'s default).
    #[serde(rename = "application/strategic-merge-patch+json")]
    StrategicMerge,
    /// `application/merge-patch+json` (RFC 7386).
    #[serde(rename = "application/merge-patch+json")]
    Merge,
    /// `application/json-patch+json` (RFC 6902 operations).
    #[serde(rename = "application/json-patch+json")]
    Json,
    /// `application/apply-patch+yaml` (server-side apply).
    #[serde(rename = "application/apply-patch+yaml")]
    Apply,
}

impl PatchType {
    /// The request's `Content-Type`.
    pub fn content_type(self) -> &'static str {
        match self {
            Self::StrategicMerge => "application/strategic-merge-patch+json",
            Self::Merge => "application/merge-patch+json",
            Self::Json => "application/json-patch+json",
            Self::Apply => "application/apply-patch+yaml",
        }
    }

    /// A readable name from the case name (`Strategic Merge`), translated when the
    /// application has a line for it. The MIME value would read as nonsense.
    pub fn readable(self) -> String {
        let name = match self {
            Self::StrategicMerge => "StrategicMerge",
            Self::Merge => "Merge",
            Self::Json => "Json",
            Self::Apply => "Apply",
        };
        translation::trans(&php::headline(name))
    }
}

/// A patch for [`Resource::patch`](crate::Resource::patch).
///
/// ```
/// use kubernetes_api_for_rust_laravel::data::KubernetesPatch;
/// use serde_json::json;
///
/// let patch = KubernetesPatch::merge(json!({ "spec": { "replicas": 2 } }));
/// assert_eq!(patch.encode(), r#"{"spec":{"replicas":2}}"#);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct KubernetesPatch {
    /// How the patch is applied.
    pub patch_type: PatchType,
    /// The patch document (an object, or a list of JSON-patch operations).
    pub body: Value,
    /// `force=true` on a server-side apply (ignored for the other types).
    pub force: bool,
}

impl KubernetesPatch {
    /// A patch of any type.
    pub fn new(patch_type: PatchType, body: Value, force: bool) -> Self {
        Self {
            patch_type,
            body,
            force,
        }
    }

    /// A strategic merge patch.
    pub fn strategic_merge(body: Value) -> Self {
        Self::new(PatchType::StrategicMerge, body, false)
    }

    /// A JSON merge patch (`null` removes a field).
    pub fn merge(body: Value) -> Self {
        Self::new(PatchType::Merge, body, false)
    }

    /// A JSON patch: a list of operations.
    pub fn json(operations: Value) -> Self {
        Self::new(PatchType::Json, operations, false)
    }

    /// A server-side apply of a (partial) manifest. It always carries a field manager: the
    /// cluster's manager name, else `kubernetes-api-for-laravel`.
    pub fn apply(body: Value, force: bool) -> Self {
        Self::new(PatchType::Apply, body, force)
    }

    /// Whether `force=true` goes on the request: only for a server-side apply.
    pub fn forces(&self) -> bool {
        self.force && self.patch_type == PatchType::Apply
    }

    /// The body as sent: compact JSON, slashes unescaped.
    pub fn encode(&self) -> String {
        php::json_encode(&self.body, false)
    }
}
