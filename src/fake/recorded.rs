//! What the fake apiserver saw.

use serde_json::Value;

use crate::{Query, php};

/// What a request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestVerb {
    /// `GET /version`.
    Version,
    /// A list.
    List,
    /// A watch.
    Watch,
    /// A get (or a subresource get, such as `scale`).
    Get,
    /// Pod logs.
    Logs,
    /// A create (or a `TokenRequest`).
    Create,
    /// A replace.
    Update,
    /// A patch (or a scale).
    Patch,
    /// A delete.
    Delete,
    /// An exec.
    Exec,
    /// Anything else.
    Unknown,
}

impl RequestVerb {
    /// The PHP twin's value (`create`, `patch`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::List => "list",
            Self::Watch => "watch",
            Self::Get => "get",
            Self::Logs => "logs",
            Self::Create => "create",
            Self::Update => "update",
            Self::Patch => "patch",
            Self::Delete => "delete",
            Self::Exec => "exec",
            Self::Unknown => "unknown",
        }
    }

    /// Whether the verb changes the cluster.
    pub fn mutates(self) -> bool {
        matches!(
            self,
            Self::Create | Self::Update | Self::Patch | Self::Delete | Self::Exec
        )
    }
}

/// An apiserver path, taken apart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ApiPath {
    pub api_version: Option<String>,
    pub namespace: Option<String>,
    pub plural: Option<String>,
    pub name: Option<String>,
    pub subresource: Option<String>,
    pub version: bool,
}

impl ApiPath {
    pub(crate) fn parse(path: &str) -> Self {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
        if segments == ["version"] {
            return Self {
                version: true,
                ..Self::default()
            };
        }
        let (api_version, mut rest) = match segments.as_slice() {
            ["api", version, rest @ ..] => ((*version).to_owned(), rest.to_vec()),
            ["apis", group, version, rest @ ..] => (format!("{group}/{version}"), rest.to_vec()),
            _ => return Self::default(),
        };
        let mut namespace = None;
        if rest.first() == Some(&"namespaces") && rest.len() >= 3 {
            namespace = Some(php::rawurldecode(rest[1]));
            rest.drain(..2);
        }
        Self {
            api_version: Some(api_version),
            namespace,
            plural: rest.first().map(|plural| (*plural).to_owned()),
            name: rest.get(1).map(|name| php::rawurldecode(name)),
            subresource: rest.get(2).map(|subresource| (*subresource).to_owned()),
            version: false,
        }
    }

    pub(crate) fn is_resource(&self) -> bool {
        self.api_version.is_some() && self.plural.is_some()
    }

    /// `pods`, or `deployments.apps`.
    pub(crate) fn label(&self) -> String {
        let plural = self.plural.clone().unwrap_or_default();
        match self.api_version.as_deref().and_then(|version| version.split_once('/')) {
            Some((group, _)) if !group.is_empty() => format!("{plural}.{group}"),
            _ => plural,
        }
    }
}

/// One request the fake apiserver received.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedRequest {
    /// The cluster's name (`None` for an ad-hoc cluster).
    pub cluster: Option<String>,
    /// `GET`, `POST`, …
    pub method: String,
    /// The path, without the query.
    pub path: String,
    /// What the request did.
    pub verb: RequestVerb,
    /// `v1`, `apps/v1`, …
    pub api_version: Option<String>,
    /// `pods`, `deployments`, …
    pub plural: Option<String>,
    /// The namespace in the path.
    pub namespace: Option<String>,
    /// The object's name (from the path, or a create's body).
    pub name: Option<String>,
    /// `scale`, `log`, `token`, `exec`, …
    pub subresource: Option<String>,
    /// The query parameters.
    pub query: Query,
    /// The decoded JSON body (an empty object when there was none).
    pub body: Value,
    /// The `Content-Type` sent.
    pub content_type: Option<String>,
    /// An exec's command.
    pub command: Vec<String>,
    /// An exec's container.
    pub container: Option<String>,
}

impl RecordedRequest {
    /// Whether it was a dry run (`dryRun=All`).
    pub fn is_dry_run(&self) -> bool {
        self.query.get("dryRun").is_some_and(|value| value.as_string() == "All")
    }

    /// A body value by dotted path (`spec.replicas`).
    pub fn input(&self, key: &str) -> Option<&Value> {
        php::data_get(&self.body, key)
    }

    /// Whether it was a `kubectl rollout restart` patch.
    pub fn is_rollout_restart(&self) -> bool {
        self.verb == RequestVerb::Patch
            && self.subresource.is_none()
            && self
                .input("spec.template.metadata.annotations")
                .and_then(Value::as_object)
                .is_some_and(|annotations| annotations.contains_key("kubectl.kubernetes.io/restartedAt"))
    }
}
