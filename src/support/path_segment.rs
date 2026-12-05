//! Every value that becomes a segment of an apiserver URL path is checked here, so no value
//! (a user-supplied name above all) can add, drop or climb a segment: `../../kube-system`
//! never walks a namespace-scoped client into another namespace.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::{KubernetesError, php};

const DNS_LABEL: &str = "[a-z0-9](?:[-a-z0-9]*[a-z0-9])?";

fn dns_label(value: &str) -> bool {
    static LABEL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(&format!("^{DNS_LABEL}$")).ok());
    value.len() <= 63 && LABEL.as_ref().is_some_and(|regex| regex.is_match(value))
}

/// An object name as one encoded path segment (RBAC names such as `system:controller:job`
/// keep their `:`; `@` too).
pub(crate) fn name(value: Option<&Value>) -> Result<String, KubernetesError> {
    let name = match value {
        None | Some(Value::Null) => return Err(KubernetesError::MissingName),
        Some(Value::String(name)) if name.is_empty() => return Err(KubernetesError::MissingName),
        Some(Value::String(name)) => name,
        Some(other) => {
            return Err(KubernetesError::InvalidSegmentType {
                what: "resource name",
                given_type: php::debug_type(other),
            });
        }
    };
    string_name(name)
}

/// A string name as one encoded path segment.
pub(crate) fn string_name(name: &str) -> Result<String, KubernetesError> {
    if name.is_empty() {
        return Err(KubernetesError::MissingName);
    }
    let forbidden = name.chars().any(|character| {
        matches!(character, '/' | '%') || character.is_ascii_whitespace() || character.is_ascii_control()
    });
    if name.len() > 253 || name == "." || name == ".." || forbidden {
        return Err(KubernetesError::segment("resource name", name));
    }
    Ok(php::rawurlencode(name).replace("%3A", ":").replace("%40", "@"))
}

/// A namespace: a DNS-1123 label of at most 63 characters.
pub(crate) fn namespace(namespace: &str) -> Result<&str, KubernetesError> {
    if !dns_label(namespace) {
        return Err(KubernetesError::segment("namespace", namespace));
    }
    Ok(namespace)
}

/// A REST plural (`deployments`) or subresource (`scale`).
pub(crate) fn plural(plural: &str) -> Result<&str, KubernetesError> {
    if !dns_label(plural) {
        return Err(KubernetesError::segment("resource plural", plural));
    }
    Ok(plural)
}

/// `v1` or `<group>/<version>`, the group being a DNS subdomain.
pub(crate) fn api_version(api_version: &str) -> Result<&str, KubernetesError> {
    static VERSION: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(&format!(r"^(?:{DNS_LABEL}(?:\.{DNS_LABEL})*/)?{DNS_LABEL}$")).ok());
    if api_version.len() > 317 || !VERSION.as_ref().is_some_and(|regex| regex.is_match(api_version)) {
        return Err(KubernetesError::segment("apiVersion", api_version));
    }
    Ok(api_version)
}

/// The checks as a public function, for the golden tests and hosts building paths.
#[doc(hidden)]
pub fn check(kind: &str, value: &str) -> Result<String, KubernetesError> {
    match kind {
        "name" => string_name(value),
        "namespace" => namespace(value).map(str::to_owned),
        "plural" => plural(value).map(str::to_owned),
        _ => api_version(value).map(str::to_owned),
    }
}
