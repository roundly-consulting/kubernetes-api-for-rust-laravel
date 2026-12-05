//! The fake's in-memory apiserver: objects per cluster, lists with selectors and pages,
//! watches, logs, creates (with `generateName`), replaces with conflict checks, merge, apply
//! and JSON patches, scale, deletes, token requests, dry runs and a recorded request log.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use futures_util::stream;
use http::{HeaderMap, HeaderValue};
use package_toolkit_for_rust_laravel::async_trait;
use rand::Rng;
use serde_json::{Map, Value, json};

use super::recorded::{ApiPath, RecordedRequest, RequestVerb};
use crate::data::{ExecResult, PatchType, VersionInfo};
use crate::transport::{ApiRequest, ApiResponse, ApiStream, Transport};
use crate::{Cluster, KubernetesError, KubernetesManager, Query, php};

/// How the fake answers an exec.
pub(crate) type ExecAnswer = Arc<dyn Fn(&RecordedRequest) -> ExecResult + Send + Sync>;

pub(crate) struct State {
    objects: HashMap<String, BTreeMap<String, Value>>,
    logs: HashMap<String, HashMap<String, String>>,
    pub(crate) recorded: Vec<RecordedRequest>,
    pub(crate) version: VersionInfo,
    pub(crate) exec: ExecAnswer,
    pub(crate) unreachable: bool,
    resource_version: i64,
    tokens: i64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            objects: HashMap::new(),
            logs: HashMap::new(),
            recorded: Vec::new(),
            version: VersionInfo::from_git_version("v1.34.0"),
            exec: Arc::new(|_| ExecResult {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: Some(0),
            }),
            unreachable: false,
            resource_version: 0,
            tokens: 0,
        }
    }
}

/// The in-memory apiserver, shared by every cluster the fake resolves.
#[derive(Default)]
pub(crate) struct FakeServer {
    state: Mutex<State>,
}

fn partition_of(cluster: Option<&str>) -> String {
    cluster.map_or_else(KubernetesManager::default_cluster_name, str::to_owned)
}

fn key(api_version: &str, plural: &str, namespace: Option<&str>, name: &str) -> String {
    format!("{api_version}|{plural}|{}|{name}", namespace.unwrap_or_default())
}

fn now_zulu() -> String {
    crate::support::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl FakeServer {
    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Stores a seeded object.
    pub(crate) fn put(
        &self,
        cluster: Option<&str>,
        api_version: &str,
        plural: &str,
        namespace: Option<&str>,
        name: &str,
        object: Value,
    ) {
        let mut state = self.state();
        let object = state.stamp(object);
        state
            .objects
            .entry(partition_of(cluster))
            .or_default()
            .insert(key(api_version, plural, namespace, name), object);
    }

    /// Stores a pod's logs.
    pub(crate) fn put_logs(&self, cluster: Option<&str>, namespace: &str, pod: &str, logs: &str) {
        self.state()
            .logs
            .entry(partition_of(cluster))
            .or_default()
            .insert(format!("{namespace}/{pod}"), logs.to_owned());
    }

    fn answer(&self, cluster: &Cluster, request: &ApiRequest) -> Result<ApiResponse, KubernetesError> {
        let api = ApiPath::parse(&request.path);
        let method = request.method.as_str().to_ascii_uppercase();
        let decoded = if request.body.is_empty() {
            Value::Object(Map::new())
        } else {
            match serde_json::from_str::<Value>(&request.body) {
                Ok(value @ (Value::Object(_) | Value::Array(_))) => value,
                Ok(Value::Null) | Err(_) => Value::Object(Map::new()),
                Ok(other) => Value::Array(vec![other]),
            }
        };
        let verb = verb_for(&method, &api, &request.query);
        let name = api.name.clone().or_else(|| {
            (method == "POST")
                .then(|| {
                    php::data_get(&decoded, "metadata.name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .flatten()
        });
        let recorded = RecordedRequest {
            cluster: cluster.name().map(str::to_owned),
            method: method.clone(),
            path: request.path.clone(),
            verb,
            api_version: api.api_version.clone(),
            plural: api.plural.clone(),
            namespace: api.namespace.clone(),
            name,
            subresource: api.subresource.clone(),
            query: request.query.clone(),
            body: decoded.clone(),
            content_type: request.content_type.clone(),
            command: Vec::new(),
            container: None,
        };
        let dry_run = recorded.is_dry_run();
        let mut state = self.state();
        state.recorded.push(recorded);
        state.guard_reachable(cluster)?;
        let partition = partition_of(cluster.name());
        Ok(match verb {
            RequestVerb::Version => json_response(&state.version_payload(), 200),
            RequestVerb::List => state.list(&partition, &api, &request.query),
            RequestVerb::Watch => state.watch(&partition, &api, &request.query),
            RequestVerb::Get => state.get(&partition, &api),
            RequestVerb::Logs => state.logs(&partition, &api, &request.query),
            RequestVerb::Create if api.subresource.as_deref() == Some("token") => {
                state.token_request(&partition, &api, &decoded, dry_run)
            }
            RequestVerb::Create => state.create(&partition, &api, decoded, dry_run),
            RequestVerb::Update => state.update(&partition, &api, decoded, dry_run),
            RequestVerb::Patch => state.patch(
                &partition,
                &api,
                &decoded,
                request.content_type.as_deref(),
                &request.query,
                dry_run,
            ),
            RequestVerb::Delete => state.delete(&partition, &api, dry_run),
            RequestVerb::Exec | RequestVerb::Unknown => status(
                404,
                "NotFound",
                &format!(
                    "the server could not find the requested resource ({method} {})",
                    request.path
                ),
            ),
        })
    }
}

fn verb_for(method: &str, api: &ApiPath, query: &Query) -> RequestVerb {
    if api.version {
        return RequestVerb::Version;
    }
    if !api.is_resource() {
        return RequestVerb::Unknown;
    }
    let named = api.name.is_some();
    match method {
        "GET" if !named => {
            if query.get("watch").is_some_and(crate::query::QueryValue::truthy) {
                RequestVerb::Watch
            } else {
                RequestVerb::List
            }
        }
        "GET" if api.subresource.as_deref() == Some("log") => RequestVerb::Logs,
        "GET" => RequestVerb::Get,
        "POST" if !named => RequestVerb::Create,
        "POST" if api.plural.as_deref() == Some("serviceaccounts") && api.subresource.as_deref() == Some("token") => {
            RequestVerb::Create
        }
        "PUT" if named => RequestVerb::Update,
        "PATCH" if named => RequestVerb::Patch,
        "DELETE" if named => RequestVerb::Delete,
        _ => RequestVerb::Unknown,
    }
}

impl State {
    fn guard_reachable(&self, cluster: &Cluster) -> Result<(), KubernetesError> {
        if self.unreachable {
            return Err(KubernetesError::Unreachable {
                cluster: cluster.name().unwrap_or("ad-hoc").to_owned(),
            });
        }
        Ok(())
    }

    fn stamp(&mut self, mut object: Value) -> Value {
        self.resource_version += 1;
        let version = self.resource_version.to_string();
        edit_metadata(&mut object, |metadata| {
            if metadata.get("uid").is_none_or(Value::is_null) {
                metadata.insert("uid".to_owned(), json!(uuid::Uuid::new_v4().to_string()));
            }
            if metadata.get("creationTimestamp").is_none_or(Value::is_null) {
                metadata.insert("creationTimestamp".to_owned(), json!(now_zulu()));
            }
            metadata.insert("resourceVersion".to_owned(), json!(version));
        });
        object
    }

    fn find(&self, partition: &str, api: &ApiPath) -> Option<Value> {
        self.objects.get(partition)?.get(&api_key(api)).cloned()
    }

    fn matching(&self, partition: &str, api: &ApiPath, query: &Query) -> Vec<Value> {
        let prefix = format!(
            "{}|{}|",
            api.api_version.as_deref().unwrap_or_default(),
            api.plural.as_deref().unwrap_or_default()
        );
        let labels = query
            .get("labelSelector")
            .map_or_default(crate::query::QueryValue::as_string);
        let fields = query
            .get("fieldSelector")
            .map_or_default(crate::query::QueryValue::as_string);
        self.objects
            .get(partition)
            .into_iter()
            .flat_map(|objects| objects.iter())
            .filter(|(key, _)| key.starts_with(&prefix))
            .map(|(_, object)| object)
            .filter(|object| {
                api.namespace.as_deref().is_none_or(|namespace| {
                    php::data_get(object, "metadata.namespace").and_then(Value::as_str) == Some(namespace)
                })
            })
            .filter(|object| matches_labels(object, &labels) && matches_fields(object, &fields))
            .cloned()
            .collect()
    }

    fn list(&self, partition: &str, api: &ApiPath, query: &Query) -> ApiResponse {
        let items = self.matching(partition, api, query);
        let offset = usize::try_from(
            query
                .get("continue")
                .map_or(0, |value| php::intval(&value.as_string()))
                .max(0),
        )
        .unwrap_or(0);
        let limit = query
            .get("limit")
            .map(|value| php::intval(&value.as_string()))
            .filter(|limit| *limit > 0)
            .and_then(|limit| usize::try_from(limit).ok());
        let page: Vec<Value> = items
            .iter()
            .skip(offset)
            .take(limit.unwrap_or(usize::MAX))
            .cloned()
            .collect();
        let mut metadata = Map::new();
        metadata.insert("resourceVersion".to_owned(), json!(self.resource_version.to_string()));
        if let Some(limit) = limit
            && offset + limit < items.len()
        {
            metadata.insert("continue".to_owned(), json!((offset + limit).to_string()));
            metadata.insert("remainingItemCount".to_owned(), json!(items.len() - offset - limit));
        }
        json_response(
            &json!({ "apiVersion": api.api_version, "kind": "List", "metadata": metadata, "items": page }),
            200,
        )
    }

    fn watch(&self, partition: &str, api: &ApiPath, query: &Query) -> ApiResponse {
        let lines: Vec<String> = self
            .matching(partition, api, query)
            .into_iter()
            .map(|object| php::json_encode_escaped(&json!({ "type": "ADDED", "object": object })))
            .collect();
        let body = if lines.is_empty() {
            String::new()
        } else {
            format!("{}\n", lines.join("\n"))
        };
        response(body, 200, "application/json")
    }

    fn get(&self, partition: &str, api: &ApiPath) -> ApiResponse {
        match self.find(partition, api) {
            None => not_found(api),
            Some(object) if api.subresource.as_deref() == Some("scale") => json_response(&scale_of(&object, api), 200),
            Some(object) => json_response(&object, 200),
        }
    }

    fn logs(&self, partition: &str, api: &ApiPath, query: &Query) -> ApiResponse {
        let pod = format!(
            "{}/{}",
            api.namespace.as_deref().unwrap_or("default"),
            api.name.as_deref().unwrap_or_default()
        );
        let mut logs = self
            .logs
            .get(partition)
            .and_then(|logs| logs.get(&pod))
            .cloned()
            .unwrap_or_default();
        if let Some(tail) = query.get("tailLines").map(crate::query::QueryValue::as_string)
            && php::is_numeric(&tail)
        {
            let trimmed = logs.trim_end_matches('\n').to_owned();
            let lines: Vec<&str> = trimmed.split('\n').collect();
            // `array_slice($lines, -0)` keeps every line.
            let keep = usize::try_from(php::intval(&tail).max(0)).unwrap_or(0);
            let from = if keep == 0 { 0 } else { lines.len().saturating_sub(keep) };
            logs = lines[from..].join("\n");
        }
        response(logs, 200, "text/plain")
    }

    fn create(&mut self, partition: &str, api: &ApiPath, mut body: Value, dry_run: bool) -> ApiResponse {
        let api_version = api.api_version.clone().unwrap_or_default();
        let plural = api.plural.clone().unwrap_or_default();
        let mut name = php::data_get(&body, "metadata.name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let generate = php::data_get(&body, "metadata.generateName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if name.is_empty() && !generate.is_empty() {
            let base: String = generate.chars().take(58).collect();
            loop {
                let suffix: String = (0..5)
                    .map(|_| {
                        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
                        char::from(ALPHABET[rand::rng().random_range(0..ALPHABET.len())])
                    })
                    .collect();
                name = format!("{base}{suffix}");
                let taken = self.objects.get(partition).is_some_and(|objects| {
                    objects.contains_key(&key(&api_version, &plural, api.namespace.as_deref(), &name))
                });
                if !taken {
                    break;
                }
            }
            let generated = name.clone();
            edit_metadata(&mut body, |metadata| {
                metadata.insert("name".to_owned(), json!(generated));
            });
        }
        if name.is_empty() {
            return status(
                422,
                "Invalid",
                &format!(
                    "{} is invalid: metadata.name: Required value: name or generateName is required",
                    api.label()
                ),
            );
        }
        let object_key = key(&api_version, &plural, api.namespace.as_deref(), &name);
        if self
            .objects
            .get(partition)
            .is_some_and(|objects| objects.contains_key(&object_key))
        {
            return status(
                409,
                "AlreadyExists",
                &format!("{} \"{name}\" already exists", api.label()),
            );
        }
        if let Some(namespace) = &api.namespace {
            edit_metadata(&mut body, |metadata| {
                metadata.insert("namespace".to_owned(), json!(namespace));
            });
        }
        let object = self.stamp(body);
        if !dry_run {
            self.objects
                .entry(partition.to_owned())
                .or_default()
                .insert(object_key, object.clone());
        }
        json_response(&object, 201)
    }

    fn token_request(&mut self, partition: &str, api: &ApiPath, body: &Value, dry_run: bool) -> ApiResponse {
        if self.find(partition, api).is_none() {
            return not_found(api);
        }
        let spec = body.get("spec").and_then(Value::as_object).cloned().unwrap_or_default();
        let seconds = spec.get("expirationSeconds").and_then(Value::as_i64).unwrap_or(3600);
        let audiences = match spec.get("audiences") {
            Some(Value::Array(items)) if !items.is_empty() => Value::Array(items.clone()),
            Some(Value::Object(map)) if !map.is_empty() => Value::Array(map.values().cloned().collect()),
            _ => json!(["https://kubernetes.default.svc.cluster.local"]),
        };
        let namespace = api.namespace.clone().unwrap_or_default();
        let name = api.name.clone().unwrap_or_default();
        let status = if dry_run {
            json!({ "token": "", "expirationTimestamp": null })
        } else {
            self.tokens += 1;
            let expires = crate::support::now()
                .checked_add(laravel::time::SignedDuration::from_secs(seconds))
                .unwrap_or_else(|_| crate::support::now());
            json!({
                "token": format!("fake-token-{namespace}.{name}.{}", self.tokens),
                "expirationTimestamp": expires.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
            })
        };
        let mut token_spec = Map::new();
        token_spec.insert("audiences".to_owned(), audiences);
        token_spec.insert("expirationSeconds".to_owned(), json!(seconds));
        if let Some(bound) = spec.get("boundObjectRef").filter(|bound| !bound.is_null()) {
            token_spec.insert("boundObjectRef".to_owned(), bound.clone());
        }
        json_response(
            &json!({
                "apiVersion": "authentication.k8s.io/v1",
                "kind": "TokenRequest",
                "metadata": { "name": api.name, "namespace": api.namespace, "creationTimestamp": now_zulu() },
                "spec": token_spec,
                "status": status,
            }),
            201,
        )
    }

    fn update(&mut self, partition: &str, api: &ApiPath, mut body: Value, dry_run: bool) -> ApiResponse {
        let Some(current) = self.find(partition, api) else {
            return not_found(api);
        };
        let sent = php::data_get(&body, "metadata.resourceVersion")
            .filter(|sent| !sent.is_null())
            .cloned();
        if let Some(sent) = sent
            && Some(&sent) != php::data_get(&current, "metadata.resourceVersion")
        {
            return status(
                409,
                "Conflict",
                &format!(
                    "Operation cannot be fulfilled on {} \"{}\": the object has been modified; please apply your changes to the latest version and try again",
                    api.label(),
                    api.name.as_deref().unwrap_or_default()
                ),
            );
        }
        edit_metadata(&mut body, |metadata| {
            metadata.insert(
                "uid".to_owned(),
                php::data_get(&current, "metadata.uid").cloned().unwrap_or(Value::Null),
            );
            metadata.insert(
                "creationTimestamp".to_owned(),
                php::data_get(&current, "metadata.creationTimestamp")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        });
        let kept = keep_status(body, &current);
        self.store(partition, api, kept, dry_run)
    }

    fn patch(
        &mut self,
        partition: &str,
        api: &ApiPath,
        body: &Value,
        content_type: Option<&str>,
        query: &Query,
        dry_run: bool,
    ) -> ApiResponse {
        let apply = content_type == Some(PatchType::Apply.content_type());
        let manager = query
            .get("fieldManager")
            .map_or_default(crate::query::QueryValue::as_string);
        if apply && manager.is_empty() {
            return status(
                422,
                "Invalid",
                "PatchOptions.meta.k8s.io \"\" is invalid: fieldManager: Required value: is required for apply patch",
            );
        }
        if !apply && query.contains("force") {
            return status(
                422,
                "Invalid",
                "PatchOptions.meta.k8s.io \"\" is invalid: force: Forbidden: may not be specified for non-apply patch",
            );
        }
        let Some(mut current) = self.find(partition, api) else {
            return not_found(api);
        };
        if api.subresource.as_deref() == Some("scale") {
            let replicas = php::data_get(body, "spec.replicas")
                .cloned()
                .or_else(|| php::data_get(&current, "spec.replicas").cloned())
                .unwrap_or(json!(1));
            edit_object(&mut current, "spec", |spec| {
                spec.insert("replicas".to_owned(), replicas);
            });
            let stored = self.store(partition, api, current, dry_run).json();
            return json_response(&scale_of(&stored, api), 200);
        }
        let patched = if content_type == Some(PatchType::Json.content_type()) {
            json_patch(current.clone(), body)
        } else {
            Some(merge_patch(current.clone(), body))
        };
        let Some(patched) = patched else {
            return status(
                422,
                "Invalid",
                &format!(
                    "the JSON patch for {} \"{}\" could not be applied",
                    api.label(),
                    api.name.as_deref().unwrap_or_default()
                ),
            );
        };
        let kept = keep_status(patched, &current);
        self.store(partition, api, kept, dry_run)
    }

    fn delete(&mut self, partition: &str, api: &ApiPath, dry_run: bool) -> ApiResponse {
        let Some(object) = self.find(partition, api) else {
            return not_found(api);
        };
        if !dry_run && let Some(objects) = self.objects.get_mut(partition) {
            objects.remove(&api_key(api));
        }
        json_response(&object, 200)
    }

    fn store(&mut self, partition: &str, api: &ApiPath, mut object: Value, dry_run: bool) -> ApiResponse {
        let version = (self.resource_version + 1).to_string();
        edit_metadata(&mut object, |metadata| {
            metadata.insert("name".to_owned(), json!(api.name));
            metadata.insert("resourceVersion".to_owned(), json!(version));
            if let Some(namespace) = &api.namespace {
                metadata.insert("namespace".to_owned(), json!(namespace));
            }
        });
        if !dry_run {
            self.resource_version += 1;
            self.objects
                .entry(partition.to_owned())
                .or_default()
                .insert(api_key(api), object.clone());
        }
        json_response(&object, 200)
    }

    fn version_payload(&self) -> Value {
        let version = &self.version;
        json!({
            "major": version.major,
            "minor": version.minor,
            "gitVersion": version.git_version,
            "gitCommit": version.git_commit,
            "gitTreeState": version.git_tree_state,
            "buildDate": version.build_date,
            "goVersion": version.go_version,
            "compiler": version.compiler,
            "platform": version.platform,
        })
    }
}

fn api_key(api: &ApiPath) -> String {
    key(
        api.api_version.as_deref().unwrap_or_default(),
        api.plural.as_deref().unwrap_or_default(),
        api.namespace.as_deref(),
        api.name.as_deref().unwrap_or_default(),
    )
}

/// Edits `$object[$key]`, made an object (as is `$object`) when it isn't one.
fn edit_object(object: &mut Value, key: &str, edit: impl FnOnce(&mut Map<String, Value>)) {
    if !object.is_object() {
        *object = Value::Object(Map::new());
    }
    if let Value::Object(map) = object {
        let entry = map.entry(key.to_owned()).or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Value::Object(inner) = entry {
            edit(inner);
        }
    }
}

fn edit_metadata(object: &mut Value, edit: impl FnOnce(&mut Map<String, Value>)) {
    edit_object(object, "metadata", edit);
}

fn keep_status(mut object: Value, current: &Value) -> Value {
    if let Value::Object(map) = &mut object {
        map.shift_remove("status");
        if let Some(status) = current.get("status") {
            map.insert("status".to_owned(), status.clone());
        }
    }
    object
}

fn scale_of(object: &Value, api: &ApiPath) -> Value {
    let replicas = php::data_get(object, "spec.replicas").cloned().unwrap_or(json!(1));
    let mut metadata = Map::new();
    for (field, value) in [
        ("name", api.name.clone().map(Value::String)),
        ("namespace", api.namespace.clone().map(Value::String)),
        (
            "resourceVersion",
            php::data_get(object, "metadata.resourceVersion").cloned(),
        ),
    ] {
        if let Some(value) = value.filter(php::truthy) {
            metadata.insert(field.to_owned(), value);
        }
    }
    json!({
        "apiVersion": "autoscaling/v1",
        "kind": "Scale",
        "metadata": metadata,
        "spec": { "replicas": replicas },
        "status": { "replicas": replicas },
    })
}

/// A selector's requirements: commas inside `( … )` don't split.
fn requirements(selector: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0_usize;
    for character in selector.chars() {
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(character);
    }
    parts.push(current);
    parts
        .into_iter()
        .map(|part| part.trim().to_owned())
        .filter(|part| !part.is_empty())
        .collect()
}

fn matches_labels(object: &Value, selector: &str) -> bool {
    let labels = php::data_get(object, "metadata.labels")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let read = |key: &str| labels.get(key).and_then(php::scalar_to_string);
    requirements(selector).iter().all(|requirement| {
        if let Some((key, operator, values)) = set_requirement(requirement) {
            let values: Vec<&str> = values.split(',').map(str::trim).collect();
            let present = labels
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|value| values.contains(&value));
            return if operator == "in" { present } else { !present };
        }
        matches_equality(requirement, read)
    })
}

/// `key in (a, b)` / `key notin (a, b)`.
fn set_requirement(requirement: &str) -> Option<(&str, &str, &str)> {
    let (key, rest) = requirement.split_once(char::is_whitespace)?;
    if key.is_empty() || key.contains(['!', '=']) {
        return None;
    }
    let rest = rest.trim_start();
    let (operator, rest) = rest.split_once(char::is_whitespace)?;
    if operator != "in" && operator != "notin" {
        return None;
    }
    let values = rest.trim_start().strip_prefix('(')?.strip_suffix(')')?;
    Some((key, operator, values))
}

fn matches_fields(object: &Value, selector: &str) -> bool {
    let read = |path: &str| {
        php::data_get(object, path).and_then(|value| match value {
            Value::Array(_) | Value::Object(_) | Value::Null => None,
            other => php::scalar_to_string(other),
        })
    };
    requirements(selector)
        .iter()
        .all(|requirement| matches_equality(requirement, read))
}

fn matches_equality(requirement: &str, read: impl Fn(&str) -> Option<String>) -> bool {
    if let Some(at) = requirement.find(['!', '='])
        && at > 0
    {
        let (key, rest) = requirement.split_at(at);
        let (negate, value) = if let Some(value) = rest.strip_prefix("!=") {
            (true, value)
        } else if let Some(value) = rest.strip_prefix("==") {
            (false, value)
        } else if let Some(value) = rest.strip_prefix('=') {
            (false, value)
        } else {
            return fallback_existence(requirement, &read);
        };
        let actual = read(key.trim());
        let expected = value.trim();
        return if negate {
            actual.as_deref() != Some(expected)
        } else {
            actual.as_deref() == Some(expected)
        };
    }
    fallback_existence(requirement, &read)
}

fn fallback_existence(requirement: &str, read: &impl Fn(&str) -> Option<String>) -> bool {
    match requirement.strip_prefix('!') {
        Some(key) => read(key).is_none(),
        None => read(requirement).is_some(),
    }
}

/// RFC 7386 merge patch, as the PHP fake applies it.
fn merge_patch(target: Value, patch: &Value) -> Value {
    let Value::Object(patch) = patch else {
        return target;
    };
    let mut target = match target {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    for (key, value) in patch {
        match value {
            Value::Null => {
                target.shift_remove(key);
            }
            Value::Object(inner) if !inner.is_empty() => {
                let existing = target
                    .get(key)
                    .filter(|existing| existing.as_object().is_some_and(|map| !map.is_empty()))
                    .cloned();
                target.insert(
                    key.clone(),
                    merge_patch(existing.unwrap_or(Value::Object(Map::new())), value),
                );
            }
            other => {
                target.insert(key.clone(), other.clone());
            }
        }
    }
    Value::Object(target)
}

/// RFC 6902 JSON patch (`add`, `replace`, `remove`, `test`); `None` when it can't apply.
fn json_patch(mut document: Value, operations: &Value) -> Option<Value> {
    let operations: Vec<Value> = match operations {
        Value::Array(items) => items.clone(),
        Value::Object(map) => map.values().cloned().collect(),
        _ => return None,
    };
    for operation in operations {
        let path = operation.get("path")?.as_str()?;
        let pointer: Vec<String> = path
            .trim_start_matches('/')
            .split('/')
            .map(|segment| segment.replace("~1", "/").replace("~0", "~"))
            .collect();
        let value = operation.get("value").cloned().unwrap_or(Value::Null);
        match operation.get("op").and_then(Value::as_str) {
            Some(op @ ("add" | "replace")) => pointer_set(&mut document, &pointer, value, op == "add"),
            Some("remove") => pointer_remove(&mut document, &pointer),
            Some("test") => {
                if php::data_get(&document, &pointer.join("."))
                    .cloned()
                    .unwrap_or(Value::Null)
                    != value
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(document)
}

fn pointer_set(document: &mut Value, pointer: &[String], value: Value, insert: bool) {
    let Some((segment, rest)) = pointer.split_first() else {
        return;
    };
    if !document.is_object() && !document.is_array() {
        *document = Value::Object(Map::new());
    }
    if rest.is_empty() {
        match document {
            Value::Array(items) => {
                if segment == "-" {
                    items.push(value);
                } else if let Ok(index) = segment.parse::<usize>()
                    && index <= items.len()
                {
                    if insert {
                        items.insert(index, value);
                    } else if index == items.len() {
                        items.push(value);
                    } else {
                        items[index] = value;
                    }
                } else {
                    let mut map: Map<String, Value> = std::mem::take(items)
                        .into_iter()
                        .enumerate()
                        .map(|(index, item)| (index.to_string(), item))
                        .collect();
                    map.insert(segment.clone(), value);
                    *document = Value::Object(map);
                }
            }
            Value::Object(map) => {
                let key = if segment == "-" {
                    map.len().to_string()
                } else {
                    segment.clone()
                };
                map.insert(key, value);
            }
            _ => {}
        }
        return;
    }
    let child = match document {
        Value::Array(items) => match segment.parse::<usize>().ok().and_then(|index| items.get_mut(index)) {
            Some(child) => child,
            None => return,
        },
        Value::Object(map) => map.entry(segment.clone()).or_insert_with(|| Value::Object(Map::new())),
        _ => return,
    };
    pointer_set(child, rest, value, insert);
}

fn pointer_remove(document: &mut Value, pointer: &[String]) {
    let Some((segment, rest)) = pointer.split_first() else {
        return;
    };
    if rest.is_empty() {
        match document {
            Value::Array(items) => {
                if let Ok(index) = segment.parse::<usize>()
                    && index < items.len()
                {
                    items.remove(index);
                }
            }
            Value::Object(map) => {
                map.shift_remove(segment);
            }
            _ => {}
        }
        return;
    }
    let child = match document {
        Value::Array(items) => segment.parse::<usize>().ok().and_then(|index| items.get_mut(index)),
        Value::Object(map) => map.get_mut(segment),
        _ => None,
    };
    if let Some(child) = child.filter(|child| child.is_object() || child.is_array()) {
        pointer_remove(child, rest);
    }
}

fn not_found(api: &ApiPath) -> ApiResponse {
    status(
        404,
        "NotFound",
        &format!(
            "{} \"{}\" not found",
            api.label(),
            api.name.as_deref().unwrap_or_default()
        ),
    )
}

fn status(code: u16, reason: &str, message: &str) -> ApiResponse {
    json_response(
        &json!({
            "kind": "Status",
            "apiVersion": "v1",
            "metadata": [],
            "status": "Failure",
            "message": message,
            "reason": reason,
            "code": code,
        }),
        code,
    )
}

fn json_response(payload: &Value, code: u16) -> ApiResponse {
    response(php::json_encode(payload, false), code, "application/json")
}

fn response(body: String, code: u16, content_type: &'static str) -> ApiResponse {
    let mut headers = HeaderMap::new();
    headers.insert(http::header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    ApiResponse::new(code, headers, body)
}

/// The fake as a transport.
pub(crate) struct FakeTransport(pub(crate) Arc<FakeServer>);

#[async_trait]
impl Transport for FakeTransport {
    async fn send(&self, cluster: &Cluster, request: ApiRequest) -> Result<ApiResponse, KubernetesError> {
        self.0.answer(cluster, &request)
    }

    async fn stream(&self, cluster: &Cluster, request: ApiRequest) -> Result<ApiStream, KubernetesError> {
        let response = self.0.answer(cluster, &request)?;
        let chunk: Result<Bytes, KubernetesError> = Ok(response.body.clone());
        Ok(ApiStream {
            status: response.status,
            headers: response.headers,
            chunks: Box::pin(stream::iter([chunk])),
        })
    }

    async fn exec(&self, cluster: &Cluster, path: &str) -> Result<ExecResult, KubernetesError> {
        let api = ApiPath::parse(path);
        let (path_only, query) = path.split_once('?').unwrap_or((path, ""));
        let mut command = Vec::new();
        let mut container = None;
        for pair in query.split('&') {
            if let Some(value) = pair.strip_prefix("command=") {
                command.push(php::rawurldecode(value));
            } else if container.is_none()
                && let Some(value) = pair.strip_prefix("container=")
            {
                container = Some(php::rawurldecode(value));
            }
        }
        let request = RecordedRequest {
            cluster: cluster.name().map(str::to_owned),
            method: "GET".to_owned(),
            path: path_only.to_owned(),
            verb: RequestVerb::Exec,
            api_version: api.api_version,
            plural: api.plural,
            namespace: api.namespace,
            name: api.name,
            subresource: api.subresource,
            query: Query::new(),
            body: Value::Object(Map::new()),
            content_type: None,
            command,
            container,
        };
        let answer = {
            let mut state = self.0.state();
            state.recorded.push(request.clone());
            state.guard_reachable(cluster)?;
            Arc::clone(&state.exec)
        };
        Ok(answer(&request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_match_like_the_apiserver() {
        let object = json!({"metadata": {"name": "web", "labels": {"app": "web", "tier": "front"}}, "status": {"phase": "Running"}});
        assert!(matches_labels(&object, "app=web,tier in (front, back)"));
        assert!(matches_labels(&object, "app,!missing,tier notin (db)"));
        assert!(!matches_labels(&object, "app!=web"));
        assert!(matches_fields(&object, "metadata.name=web,status.phase==Running"));
        assert!(!matches_fields(&object, "metadata.name!=web"));
    }

    #[test]
    fn patches_apply() {
        let merged = merge_patch(
            json!({"a": {"b": 1, "c": 2}, "d": 3}),
            &json!({"a": {"b": null, "e": 4}, "d": [1]}),
        );
        assert_eq!(merged, json!({"a": {"c": 2, "e": 4}, "d": [1]}));
        let patched = json_patch(
            json!({"spec": {"list": [1, 2]}}),
            &json!([{"op": "add", "path": "/spec/list/1", "value": 9}, {"op": "remove", "path": "/spec/list/0"}, {"op": "replace", "path": "/spec/x~1y", "value": true}, {"op": "test", "path": "/spec/x/y", "value": null}]),
        );
        assert_eq!(patched, Some(json!({"spec": {"list": [9, 2], "x/y": true}})));
        assert_eq!(json_patch(json!({}), &json!([{"op": "move", "path": "/a"}])), None);
    }

    #[test]
    fn paths_parse() {
        let api = ApiPath::parse("/apis/apps/v1/namespaces/prod/deployments/web/scale");
        assert_eq!(api.api_version.as_deref(), Some("apps/v1"));
        assert_eq!(api.namespace.as_deref(), Some("prod"));
        assert_eq!(api.subresource.as_deref(), Some("scale"));
        assert_eq!(api.label(), "deployments.apps");
        assert!(ApiPath::parse("/version").version);
        assert_eq!(ApiPath::parse("/api/v1/namespaces/prod").name.as_deref(), Some("prod"));
    }
}
