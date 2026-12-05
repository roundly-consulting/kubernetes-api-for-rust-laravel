//! Rules every request path, selector and derived name follows.

pub(crate) mod path_segment;

use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;

use crate::KubernetesError;

/// Now: Laravel's clock inside an application (a test's `travel` moves it), the system
/// clock outside one. Never panics.
pub(crate) fn now() -> laravel::time::Timestamp {
    if laravel::context::Context::current().is_some() {
        return laravel::now().timestamp();
    }
    laravel::time::Timestamp::now()
}

fn regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

fn matches(regex: &LazyLock<Option<Regex>>, value: &str) -> bool {
    regex.as_ref().is_some_and(|regex| regex.is_match(value))
}

/// A label key: an optional DNS-subdomain prefix and `/`, then a name of at most 63
/// characters, so no key can carry an operator, a comma or a space into a selector.
pub(crate) fn label_key(key: &str) -> Result<&str, KubernetesError> {
    static SUBDOMAIN: LazyLock<Option<Regex>> =
        LazyLock::new(|| regex(r"^[a-z0-9](?:[-a-z0-9]*[a-z0-9])?(?:\.[a-z0-9](?:[-a-z0-9]*[a-z0-9])?)*\z"));
    let (prefix, name) = match key.split_once('/') {
        Some((prefix, name)) => (Some(prefix), name),
        None => (None, key),
    };
    let bad_prefix = prefix.is_some_and(|prefix| prefix.len() > 253 || !matches(&SUBDOMAIN, prefix));
    if bad_prefix || !is_label_name(name) {
        return Err(KubernetesError::segment("label key", key));
    }
    Ok(key)
}

/// A label value: empty, or a name of at most 63 characters.
pub(crate) fn label_value(value: &str) -> Result<&str, KubernetesError> {
    if !value.is_empty() && !is_label_name(value) {
        return Err(KubernetesError::segment("label value", value));
    }
    Ok(value)
}

fn is_label_name(name: &str) -> bool {
    static NAME: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"^[A-Za-z0-9](?:[-A-Za-z0-9_.]*[A-Za-z0-9])?\z"));
    name.len() <= 63 && matches(&NAME, name)
}

/// The image tagged `tag`, unless it already carries a tag or a digest.
pub(crate) fn tagged_image(image: &str, tag: Option<&str>) -> String {
    let repository = image.rfind('/').map_or(image, |slash| &image[slash..]);
    let pinned = image.contains('@') || repository.contains(':');
    match tag {
        Some(tag) if !pinned => format!("{image}:{tag}"),
        _ => image.to_owned(),
    }
}

/// A pod volume name (a DNS-1123 label) derived from a secret's or config map's name.
pub(crate) fn derived_volume_name(name: &str, suffix: &str) -> String {
    static NOT_LABEL: LazyLock<Option<Regex>> = LazyLock::new(|| regex("[^a-z0-9-]+"));
    let lower = name.to_lowercase();
    let replaced = NOT_LABEL
        .as_ref()
        .map_or_else(|| lower.clone(), |regex| regex.replace_all(&lower, "-").into_owned());
    let base = replaced.trim_matches('-');
    let room = 63_usize.saturating_sub(suffix.len());
    let cut = if base.len() > room { &base[..room] } else { base };
    format!("{}{suffix}", cut.trim_end_matches('-'))
}

/// The key a cluster's client-side rate limit counts against: the apiserver's host,
/// non-default port and path prefix.
pub(crate) fn cluster_key(url: &str) -> String {
    let fallback = || {
        if url.is_empty() {
            "default".to_owned()
        } else {
            url.to_owned()
        }
    };
    let Ok(parsed) = url::Url::parse(url) else {
        return fallback();
    };
    let Some(host) = parsed.host_str().filter(|host| !host.is_empty()) else {
        return fallback();
    };
    let mut key = host.to_lowercase();
    // url::Url drops a scheme's default port, as the PHP twin's comparison does.
    if let Some(port) = parsed.port() {
        let _ = write!(key, ":{port}");
    }
    key.push_str(parsed.path().trim_end_matches('/'));
    key
}

/// A `Host()` rule for one RFC 1123 hostname.
pub(crate) fn traefik_host(host: &str) -> Result<String, KubernetesError> {
    static HOST: LazyLock<Option<Regex>> = LazyLock::new(|| {
        regex(r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*\z")
    });
    if host.len() > 253 || !matches(&HOST, host) {
        return Err(KubernetesError::segment("Traefik Host() hostname", host));
    }
    Ok(format!("Host(`{host}`)"))
}

/// A `PathPrefix()` rule for a path starting with `/`, holding no backtick, whitespace or
/// control character.
pub(crate) fn traefik_path(path: &str) -> Result<String, KubernetesError> {
    static PATH: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"^/[^\s`\x00-\x1F\x7F]*\z"));
    if !matches(&PATH, path) {
        return Err(KubernetesError::segment("Traefik PathPrefix() path", path));
    }
    Ok(format!("PathPrefix(`{path}`)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_names_follow_php() {
        assert_eq!(cluster_key("https://K8S.example:6443/"), "k8s.example:6443");
        assert_eq!(cluster_key("http://k8s.example:443"), "k8s.example:443");
        assert_eq!(cluster_key(""), "default");
        assert_eq!(
            derived_volume_name("-lead.trail-", "-secret-volume"),
            "lead-trail-secret-volume"
        );
        assert_eq!(tagged_image("registry:5000/app", Some("v1")), "registry:5000/app:v1");
        assert!(label_key("a/b/c").is_err());
    }
}
