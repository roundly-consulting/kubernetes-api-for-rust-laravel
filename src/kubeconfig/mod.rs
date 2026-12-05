//! Connection settings from a kubeconfig file (kubectl's rules) or from a pod's service
//! account.

mod in_cluster;
mod pem_files;
pub(crate) mod yaml;

use std::path::Path;

use base64::Engine;
use serde_json::{Map, Value};

pub use self::in_cluster::InClusterConfigLoader;
pub use self::pem_files::remove_temporary_pem_files;
use crate::data::KubeConfig;
use crate::{KubeConfigError, php};

/// Reads kubeconfig files: one path, or every file in `KUBECONFIG` merged the way kubectl
/// merges them, or `~/.kube/config`.
///
/// Relative file references resolve against the kubeconfig's own directory; inline
/// `*-data` PEMs go to private (`0600`) temp files, one per distinct PEM. A user that
/// authenticates with an exec plugin, an auth provider or a username and password is
/// refused rather than loaded without credentials.
#[derive(Debug, Clone, Default)]
#[allow(clippy::option_option)] // `None` reads the environment; `Some(None)` is an unset variable
pub struct KubeConfigLoader {
    kubeconfig: Option<Option<String>>,
    home: Option<Option<String>>,
}

impl KubeConfigLoader {
    /// A loader reading `KUBECONFIG` and `HOME` from the environment.
    pub fn new() -> Self {
        Self::default()
    }

    /// Uses this `KUBECONFIG` value instead of the environment's (`None`: unset).
    #[must_use]
    pub fn with_kubeconfig_env(mut self, value: Option<&str>) -> Self {
        self.kubeconfig = Some(value.map(str::to_owned));
        self
    }

    /// Uses this home directory instead of the environment's `HOME`.
    #[must_use]
    pub fn with_home(mut self, home: Option<&str>) -> Self {
        self.home = Some(home.map(str::to_owned));
        self
    }

    /// The connection for `context` (the file's `current-context` when `None`), from the
    /// file at `path`, or from `KUBECONFIG` / `~/.kube/config` when `path` is `None`.
    ///
    /// # Errors
    ///
    /// [`KubeConfigError`] for a missing or invalid file, an unknown context, cluster or
    /// user, an unsupported way to authenticate, an unreadable token file, invalid base64 or
    /// an invalid `insecure-skip-tls-verify`. No message quotes a credential.
    pub async fn load(&self, path: Option<&str>, context: Option<&str>) -> Result<KubeConfig, KubeConfigError> {
        let config = match path {
            Some(path) => read_file(path).await?,
            None => self.read_default().await?,
        };
        let context_name = match context {
            Some(context) => context.to_owned(),
            None => config
                .get("current-context")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        if context_name.is_empty() {
            return Err(KubeConfigError::NoContext);
        }
        let context_entry = find_named(&config, "contexts", &context_name)?;
        let context_data = as_map(context_entry.get("context"));
        let cluster_name = string_cast(context_data.get("cluster"));
        let user_name = string_cast(context_data.get("user"));
        let cluster_entry = find_named(&config, "clusters", &cluster_name)?;
        let cluster = as_map(cluster_entry.get("cluster"));
        let user_entry = find_named(&config, "users", &user_name)?;
        let user = as_map(user_entry.get("user"));
        let server = string_cast(cluster.get("server"));
        if server.is_empty() {
            return Err(KubeConfigError::NoServer { cluster: cluster_name });
        }
        guard_supported_authentication(&user, &user_name)?;
        let insecure = insecure_skip_tls_verify(&cluster, &cluster_name)?;
        let token_file = non_empty_string(user.get("tokenFile"));
        let token = match non_empty_string(user.get("token")) {
            Some(token) => Some(token),
            None => read_token_file(token_file.as_deref(), &user_name).await?,
        };
        Ok(KubeConfig {
            server,
            token,
            client_certificate_path: resolve_pem(&user, "client-certificate", "client-certificate-data", "crt").await?,
            client_key_path: resolve_pem(&user, "client-key", "client-key-data", "key").await?,
            certificate_authority_path: resolve_pem(
                &cluster,
                "certificate-authority",
                "certificate-authority-data",
                "ca",
            )
            .await?,
            verify: !insecure,
            token_file,
            namespace: non_empty_string(context_data.get("namespace")),
        })
    }

    async fn read_default(&self) -> Result<Map<String, Value>, KubeConfigError> {
        let env = match &self.kubeconfig {
            Some(value) => value.clone(),
            None => std::env::var("KUBECONFIG").ok(),
        };
        let Some(env) = env.filter(|env| !env.is_empty()) else {
            let home = match &self.home {
                Some(home) => home.clone(),
                None => std::env::var("HOME").ok(),
            };
            let home = home.unwrap_or_default();
            return read_file(&format!("{}/.kube/config", home.trim_end_matches('/'))).await;
        };
        let paths = kubeconfig_paths(&env);
        let mut existing = Vec::new();
        for path in &paths {
            if is_file(path).await {
                existing.push(path.as_str());
            }
        }
        if existing.is_empty() {
            return Err(KubeConfigError::NotFound { path: paths.join(", ") });
        }
        let mut configs = Vec::new();
        for path in existing {
            configs.push(read_file(path).await?);
        }
        Ok(merge(configs))
    }
}

/// `KUBECONFIG`'s paths, split on the platform's separator (`:`, or `;` on Windows, as PHP's
/// `PATH_SEPARATOR`), blanks and repeats dropped.
fn kubeconfig_paths(env: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for path in std::env::split_paths(env) {
        let path = path.to_string_lossy().into_owned();
        if !path.is_empty() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

async fn is_file(path: &str) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|metadata| metadata.is_file())
}

/// One file, its relative file references resolved against its own directory.
async fn read_file(path: &str) -> Result<Map<String, Value>, KubeConfigError> {
    if !is_file(path).await {
        return Err(KubeConfigError::NotFound { path: path.to_owned() });
    }
    let contents = tokio::fs::read(path)
        .await
        .map_err(|_| KubeConfigError::Unreadable { path: path.to_owned() })?;
    let contents = String::from_utf8(contents).map_err(|_| KubeConfigError::InvalidYaml {
        path: path.to_owned(),
        line: None,
    })?;
    // The reader's error carries the line number only, never the offending text.
    let parsed = yaml::parse(&contents).map_err(|error| KubeConfigError::InvalidYaml {
        path: path.to_owned(),
        line: (error.line > 0).then_some(error.line),
    })?;
    let mut config = match parsed {
        Value::Object(map) => map,
        Value::Null => Map::new(),
        other => {
            let mut map = Map::new();
            map.insert("0".to_owned(), other);
            map
        }
    };
    let directory = directory_of(path);
    for (section, key, references) in [
        ("clusters", "cluster", &["certificate-authority"][..]),
        ("users", "user", &["client-certificate", "client-key", "tokenFile"][..]),
    ] {
        let Some(Value::Array(entries)) = config.get_mut(section) else {
            continue;
        };
        for entry in entries {
            let Some(Value::Object(inner)) = entry.get_mut(key) else {
                continue;
            };
            for reference in references {
                if let Some(Value::String(file)) = inner.get_mut(*reference)
                    && !file.is_empty()
                {
                    *file = resolve_path(file, &directory);
                }
            }
        }
    }
    Ok(config)
}

/// kubectl's merge: the first `current-context` wins, and so does the first cluster, user
/// or context of a given name.
fn merge(configs: Vec<Map<String, Value>>) -> Map<String, Value> {
    let mut merged = Map::new();
    let mut sections: [(&str, Vec<Value>, Vec<String>); 3] = [
        ("clusters", Vec::new(), Vec::new()),
        ("users", Vec::new(), Vec::new()),
        ("contexts", Vec::new(), Vec::new()),
    ];
    let mut current = None;
    for config in configs {
        if current.is_none()
            && let Some(Value::String(context)) = config.get("current-context")
            && !context.is_empty()
        {
            current = Some(context.clone());
        }
        for (section, entries, seen) in &mut sections {
            for entry in list(config.get(*section)) {
                if let Some(name) = entry.get("name").and_then(Value::as_str)
                    && !seen.iter().any(|known| known == name)
                {
                    seen.push(name.to_owned());
                    entries.push(entry);
                }
            }
        }
    }
    for (section, entries, _) in sections {
        merged.insert(section.to_owned(), Value::Array(entries));
    }
    if let Some(current) = current {
        merged.insert("current-context".to_owned(), Value::String(current));
    }
    merged
}

/// A section's entries, as `(array)` would give them.
fn list(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Object(map)) => map.values().cloned().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![other.clone()],
    }
}

fn as_map(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        Some(Value::Null) | None => Map::new(),
        Some(other) => std::iter::once(("0".to_owned(), other.clone())).collect(),
    }
}

/// `(string) $value`.
fn string_cast(value: Option<&Value>) -> String {
    value.and_then(php::scalar_to_string).unwrap_or_default()
}

fn non_empty_string(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(string)) if !string.is_empty() => Some(string.clone()),
        _ => None,
    }
}

fn find_named(config: &Map<String, Value>, section: &str, name: &str) -> Result<Map<String, Value>, KubeConfigError> {
    list(config.get(section))
        .into_iter()
        .find_map(|entry| match entry {
            Value::Object(map) if map.get("name").and_then(Value::as_str) == Some(name) => Some(map),
            _ => None,
        })
        .ok_or_else(|| KubeConfigError::MissingEntry {
            name: name.to_owned(),
            section: section.to_owned(),
        })
}

/// `! empty($value)`.
fn present(value: Option<&Value>) -> bool {
    value.is_some_and(|value| match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::String(string) => !string.is_empty() && string != "0",
        other => php::truthy(other),
    })
}

fn guard_supported_authentication(user: &Map<String, Value>, user_name: &str) -> Result<(), KubeConfigError> {
    let method = if present(user.get("exec")) {
        "an exec credential plugin"
    } else if present(user.get("auth-provider")) {
        "an auth provider"
    } else if present(user.get("username")) || present(user.get("password")) {
        "a username and password"
    } else {
        return Ok(());
    };
    Err(KubeConfigError::UnsupportedAuthentication {
        user: user_name.to_owned(),
        method,
    })
}

/// The token file's content at load time; requests read it again (a rotated token).
async fn read_token_file(token_file: Option<&str>, user_name: &str) -> Result<Option<String>, KubeConfigError> {
    let Some(token_file) = token_file else {
        return Ok(None);
    };
    let unreadable = || KubeConfigError::TokenFileUnreadable {
        user: user_name.to_owned(),
        path: token_file.to_owned(),
    };
    if !is_file(token_file).await {
        return Err(unreadable());
    }
    let token = tokio::fs::read(token_file).await.map_err(|_| unreadable())?;
    let token = String::from_utf8_lossy(&token);
    let token = php::trim(&token);
    if token.is_empty() {
        return Err(unreadable());
    }
    Ok(Some(token.to_owned()))
}

/// `insecure-skip-tls-verify` as a boolean: a boolean, or a boolean word; anything else is
/// refused rather than guessed.
fn insecure_skip_tls_verify(cluster: &Map<String, Value>, cluster_name: &str) -> Result<bool, KubeConfigError> {
    let value = cluster.get("insecure-skip-tls-verify");
    let parsed = match value {
        None | Some(Value::Null) => return Ok(false),
        Some(Value::Bool(flag)) => return Ok(*flag),
        Some(Value::String(string)) => php::filter_bool(string),
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => php::filter_bool(&number.to_string()),
        _ => None,
    };
    parsed.ok_or_else(|| KubeConfigError::InvalidInsecureSkipTlsVerify {
        cluster: cluster_name.to_owned(),
        value: match value {
            Some(Value::Array(_) | Value::Object(_)) => "array".to_owned(),
            Some(other) => php::scalar_to_string(other).unwrap_or_default(),
            None => String::new(),
        },
    })
}

/// The kubeconfig's directory as an absolute path.
fn directory_of(path: &str) -> String {
    let directory = match Path::new(path)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
    {
        Some(parent) if !parent.is_empty() => parent,
        _ => ".".to_owned(),
    };
    if is_absolute(&directory) {
        return directory;
    }
    let cwd = std::env::current_dir().map_or_default(|cwd| cwd.to_string_lossy().into_owned());
    format!("{}/{directory}", cwd.trim_end_matches(['/', '\\']))
}

fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with(['/', '\\'])
        || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
}

/// A file reference: as given when absolute, else relative to the kubeconfig's directory.
fn resolve_path(file: &str, directory: &str) -> String {
    if is_absolute(file) {
        return file.to_owned();
    }
    let mut file = file;
    while let Some(rest) = file.strip_prefix("./") {
        file = rest;
    }
    format!("{}/{file}", directory.trim_end_matches(['/', '\\']))
}

/// A PEM from a file reference, or from an inline base64 `*-data` block written to a
/// private temp file.
async fn resolve_pem(
    source: &Map<String, Value>,
    file_key: &str,
    data_key: &str,
    suffix: &str,
) -> Result<Option<String>, KubeConfigError> {
    if let Some(Value::String(file)) = source.get(file_key)
        && !file.is_empty()
    {
        return Ok(Some(file.clone()));
    }
    let Some(Value::String(data)) = source.get(data_key) else {
        return Ok(None);
    };
    if data.is_empty() {
        return Ok(None);
    }
    let decoded = strict_base64(data).ok_or_else(|| KubeConfigError::InvalidBase64 {
        key: data_key.to_owned(),
    })?;
    pem_files::path_for(decoded, suffix).await.map(Some)
}

/// PHP's `base64_decode($data, true)`: whitespace skipped, padding optional, anything else
/// outside the alphabet refused.
fn strict_base64(data: &str) -> Option<Vec<u8>> {
    use base64::engine::DecodePaddingMode;
    use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let compact: String = data
        .chars()
        .filter(|character| !matches!(character, ' ' | '\t' | '\n' | '\r'))
        .collect();
    ENGINE.decode(compact).ok()
}

#[cfg(test)]
mod tests {
    use super::kubeconfig_paths;

    #[cfg(unix)]
    #[test]
    fn kubeconfig_paths_split_on_colons_here() {
        assert_eq!(kubeconfig_paths("/a::/b:/a"), vec!["/a", "/b"]);
    }

    #[cfg(windows)]
    #[test]
    fn kubeconfig_paths_split_on_semicolons_on_windows() {
        assert_eq!(kubeconfig_paths(r"C:\a;C:\b"), vec![r"C:\a", r"C:\b"]);
    }
}
