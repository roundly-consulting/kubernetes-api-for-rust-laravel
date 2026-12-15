//! A Kubernetes object: its attributes, the cluster it is bound to, the listing filters, and
//! every operation the apiserver answers (list, find, create, update, patch, delete, watch).

use std::fmt;
use std::marker::PhantomData;
use std::pin::Pin;

use futures_util::{Stream, StreamExt, stream};
use http::Method;
use serde_json::{Map, Value};

use crate::attributes::{self, Attributes};
use crate::data::{KubernetesPatch, PatchType, ResourcePage, WatchEvent};
use crate::kind::{Kind, ResourceType, kinds};
use crate::support::{self, path_segment};
use crate::transport::lines::lines;
use crate::transport::{ApiRequest, ApiResponse, decode_object};
use crate::{Cluster, KubernetesError, Query, ScopeViolation, php};

/// The field manager a server-side apply falls back to when the cluster has none.
pub const DEFAULT_FIELD_MANAGER: &str = "kubernetes-api-for-laravel";

/// Resources as they stream in from [`Resource::lazy`].
pub type ResourceStream<K> = Pin<Box<dyn Stream<Item = Result<Resource<K>, KubernetesError>> + Send>>;

/// Events as they stream in from [`Resource::watch`].
pub type WatchStream<K> = Pin<Box<dyn Stream<Item = Result<WatchEvent<Resource<K>>, KubernetesError>> + Send>>;

/// Log lines as they stream in from `Resource<Pod>::stream_logs`.
pub type LineStream = Pin<Box<dyn Stream<Item = Result<String, KubernetesError>> + Send>>;

/// A Kubernetes object of kind `K`, bound to a cluster or not.
///
/// Build one from a cluster (`cluster.pods()`, `cluster.resource::<K>()`), set what you need
/// and send it:
///
/// ```no_run
/// # async fn example(cluster: kubernetes_api_for_rust_laravel::Cluster) -> Result<(), kubernetes_api_for_rust_laravel::KubernetesError> {
/// use kubernetes_api_for_rust_laravel::Attributes;
///
/// let running = cluster.pods().where_label("app", "web")?.limit(50).get().await?;
/// let config = cluster.config_maps().set_name("app").set_attribute("data.mode", "live").create().await?;
/// # Ok(()) }
/// ```
///
/// Kind-specific helpers live on `Resource<kinds::Pod>`, `Resource<kinds::Deployment>`, ….
#[allow(clippy::struct_excessive_bools, clippy::struct_field_names)] // the PHP twin's flags; `resource_type` reads best
pub struct Resource<K: Kind = kinds::Dynamic> {
    resource_type: ResourceType,
    attributes: Map<String, Value>,
    original: Map<String, Value>,
    cluster: Option<Cluster>,
    default_namespace: String,
    namespace_scope: Option<String>,
    exists: bool,
    recently_created: bool,
    label_selectors: Vec<String>,
    field_selectors: Vec<String>,
    limit: Option<i64>,
    continue_token: Option<String>,
    all_namespaces: bool,
    /// A namespaced kind made cluster-wide (`ignore_namespace(true)`): it can't be pinned.
    namespace_dropped: bool,
    pub(crate) dry_run: bool,
    kind: PhantomData<fn() -> K>,
}

impl<K: Kind> Clone for Resource<K> {
    fn clone(&self) -> Self {
        Self {
            resource_type: self.resource_type.clone(),
            attributes: self.attributes.clone(),
            original: self.original.clone(),
            cluster: self.cluster.clone(),
            default_namespace: self.default_namespace.clone(),
            namespace_scope: self.namespace_scope.clone(),
            exists: self.exists,
            recently_created: self.recently_created,
            label_selectors: self.label_selectors.clone(),
            field_selectors: self.field_selectors.clone(),
            limit: self.limit,
            continue_token: self.continue_token.clone(),
            all_namespaces: self.all_namespaces,
            namespace_dropped: self.namespace_dropped,
            dry_run: self.dry_run,
            kind: PhantomData,
        }
    }
}

impl<K: Kind> fmt::Debug for Resource<K> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Resource")
            .field("kind", &self.kind())
            .field("api_version", &self.api_version())
            .field("name", &self.name())
            .field("namespace", &self.namespace())
            .field("exists", &self.exists)
            .finish_non_exhaustive()
    }
}

impl<K: Kind> PartialEq for Resource<K> {
    fn eq(&self, other: &Self) -> bool {
        self.resource_type == other.resource_type && self.attributes == other.attributes
    }
}

impl<K: Kind> Default for Resource<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Kind> Attributes for Resource<K> {
    fn attributes(&self) -> &Map<String, Value> {
        &self.attributes
    }

    fn attributes_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.attributes
    }

    fn original_attributes(&self) -> &Map<String, Value> {
        &self.original
    }

    fn original_attributes_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.original
    }
}

impl<K: Kind> From<Resource<K>> for Value {
    fn from(resource: Resource<K>) -> Self {
        resource.to_value()
    }
}

impl Resource<kinds::Dynamic> {
    /// A resource of a type decided at run time.
    pub fn of_type(resource_type: ResourceType) -> Self {
        Self::with_type(resource_type, Map::new())
    }
}

impl<K: Kind> Resource<K> {
    /// A new, empty `K`.
    pub fn new() -> Self {
        Self::with_type(K::resource_type(), Map::new())
    }

    /// A `K` holding `attributes` (an object; anything else is empty), as loaded.
    pub fn from_value(attributes: Value) -> Self {
        Self::with_type(K::resource_type(), object(attributes))
    }

    pub(crate) fn with_type(resource_type: ResourceType, attributes: Map<String, Value>) -> Self {
        Self {
            resource_type,
            original: attributes.clone(),
            attributes,
            cluster: None,
            default_namespace: "default".to_owned(),
            namespace_scope: None,
            exists: false,
            recently_created: false,
            label_selectors: Vec::new(),
            field_selectors: Vec::new(),
            limit: None,
            continue_token: None,
            all_namespaces: false,
            namespace_dropped: false,
            dry_run: false,
            kind: PhantomData,
        }
    }

    /// The same object as another kind marker (for `Resource<Dynamic>` from a registry).
    pub fn cast<L: Kind>(self) -> Resource<L> {
        Resource {
            resource_type: self.resource_type,
            attributes: self.attributes,
            original: self.original,
            cluster: self.cluster,
            default_namespace: self.default_namespace,
            namespace_scope: self.namespace_scope,
            exists: self.exists,
            recently_created: self.recently_created,
            label_selectors: self.label_selectors,
            field_selectors: self.field_selectors,
            limit: self.limit,
            continue_token: self.continue_token,
            all_namespaces: self.all_namespaces,
            namespace_dropped: self.namespace_dropped,
            dry_run: self.dry_run,
            kind: PhantomData,
        }
    }

    // ---- kind, version, name -------------------------------------------------------------

    /// The type this resource was built as.
    pub fn resource_type(&self) -> &ResourceType {
        &self.resource_type
    }

    /// The `kind` attribute, else the type's kind.
    pub fn kind(&self) -> String {
        match self.attributes.get("kind") {
            Some(Value::String(kind)) => kind.clone(),
            _ => self.resource_type.kind.clone(),
        }
    }

    /// Sets the `kind` attribute.
    #[must_use]
    pub fn set_kind(self, kind: impl Into<String>) -> Self {
        self.set_attribute("kind", kind.into())
    }

    /// The URL plural: the type's, else the kind's English plural.
    pub fn plural(&self) -> String {
        self.resource_type
            .plural
            .clone()
            .unwrap_or_else(|| php::plural(&self.kind().to_lowercase()))
    }

    /// Sets the URL plural (`None`: derived from the kind).
    #[must_use]
    pub fn set_plural(mut self, plural: Option<String>) -> Self {
        self.resource_type.plural = plural;
        self
    }

    /// The `apiVersion` attribute, else the type's.
    pub fn api_version(&self) -> String {
        match self.attributes.get("apiVersion") {
            Some(Value::String(version)) => version.clone(),
            _ => self.resource_type.api_version.clone(),
        }
    }

    /// Sets the `apiVersion` attribute.
    #[must_use]
    pub fn set_api_version(self, version: impl Into<String>) -> Self {
        self.set_attribute("apiVersion", version.into())
    }

    /// `metadata.name`, when it is a string.
    pub fn name(&self) -> Option<&str> {
        self.attribute_str("metadata.name")
    }

    /// Sets `metadata.name`.
    #[must_use]
    pub fn set_name(self, name: impl Into<String>) -> Self {
        self.set_attribute("metadata.name", name.into())
    }

    // ---- labels and annotations ----------------------------------------------------------

    /// `metadata.labels`.
    pub fn labels(&self) -> Map<String, Value> {
        self.map_at("metadata.labels")
    }

    /// The label `name`.
    pub fn label(&self, name: &str) -> Option<&Value> {
        self.attribute("metadata.labels").and_then(|labels| labels.get(name))
    }

    /// Replaces `metadata.labels`; an empty map goes out as `{}`.
    #[must_use]
    pub fn set_labels<N: Into<String>, V: Into<Value>>(self, labels: impl IntoIterator<Item = (N, V)>) -> Self {
        self.set_attribute("metadata.labels", map_of(labels))
    }

    /// Sets one label.
    #[must_use]
    pub fn set_label(self, label: impl Into<String>, value: impl Into<String>) -> Self {
        let mut labels = self.labels();
        labels.insert(label.into(), Value::String(value.into()));
        self.set_attribute("metadata.labels", labels)
    }

    /// Removes one label.
    #[must_use]
    pub fn remove_label(self, name: &str) -> Self {
        let mut labels = self.labels();
        labels.shift_remove(name);
        self.set_attribute("metadata.labels", labels)
    }

    /// `metadata.annotations`.
    pub fn annotations(&self) -> Map<String, Value> {
        self.map_at("metadata.annotations")
    }

    /// The annotation `name`.
    pub fn annotation(&self, name: &str) -> Option<&Value> {
        self.attribute("metadata.annotations")
            .and_then(|annotations| annotations.get(name))
    }

    /// Replaces `metadata.annotations`; an empty map goes out as `{}`.
    #[must_use]
    pub fn set_annotations<N: Into<String>, V: Into<Value>>(
        self,
        annotations: impl IntoIterator<Item = (N, V)>,
    ) -> Self {
        self.set_attribute("metadata.annotations", map_of(annotations))
    }

    /// Sets one annotation.
    #[must_use]
    pub fn set_annotation(self, annotation: impl Into<String>, value: impl Into<String>) -> Self {
        let mut annotations = self.annotations();
        annotations.insert(annotation.into(), Value::String(value.into()));
        self.set_attribute("metadata.annotations", annotations)
    }

    /// Removes one annotation.
    #[must_use]
    pub fn remove_annotation(self, name: &str) -> Self {
        let mut annotations = self.annotations();
        annotations.shift_remove(name);
        self.set_attribute("metadata.annotations", annotations)
    }

    // ---- spec and status -----------------------------------------------------------------

    /// Sets `spec.<path>`.
    #[must_use]
    pub fn set_spec(self, path: &str, value: impl Into<Value>) -> Self {
        self.set_attribute(&format!("spec.{path}"), value)
    }

    /// Appends to the list at `spec.<path>`.
    #[must_use]
    pub fn add_to_spec(self, path: &str, value: impl Into<Value>) -> Self {
        self.add_to_attribute(&format!("spec.{path}"), value)
    }

    /// The value at `spec.<path>`.
    pub fn spec(&self, path: &str) -> Option<&Value> {
        self.attribute(&format!("spec.{path}"))
    }

    /// Removes `spec.<path>`.
    #[must_use]
    pub fn remove_spec(self, path: &str) -> Self {
        self.remove_attribute(&format!("spec.{path}"))
    }

    /// The value at `status.<path>`.
    pub fn status(&self, path: &str) -> Option<&Value> {
        self.attribute(&format!("status.{path}"))
    }

    /// `status.phase`.
    pub fn status_phase(&self) -> Option<&str> {
        self.status("phase").and_then(Value::as_str)
    }

    /// Whether `status.phase` is `phase`.
    pub fn status_phase_is(&self, phase: &str) -> bool {
        self.status_phase() == Some(phase)
    }

    pub(crate) fn map_at(&self, path: &str) -> Map<String, Value> {
        match self.attribute(path) {
            Some(Value::Object(map)) => map.clone(),
            Some(Value::Array(items)) => items
                .iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item.clone()))
                .collect(),
            _ => Map::new(),
        }
    }

    pub(crate) fn list_at(&self, path: &str) -> Vec<Value> {
        match self.attribute(path) {
            Some(Value::Array(items)) => items.clone(),
            Some(Value::Object(map)) => map.values().cloned().collect(),
            Some(Value::Null) | None => Vec::new(),
            Some(scalar) => vec![scalar.clone()],
        }
    }

    pub(crate) fn int_at(&self, path: &str, default: i64) -> i64 {
        self.attribute(path).map_or(default, php::int_cast)
    }

    pub(crate) fn string_at(&self, path: &str) -> Option<String> {
        self.attribute(path).and_then(Value::as_str).map(str::to_owned)
    }

    // ---- namespaces ----------------------------------------------------------------------

    /// Whether the kind lives in a namespace.
    pub fn uses_namespaces(&self) -> bool {
        self.resource_type.namespaced
    }

    /// The namespace requests go to: the scope, else `metadata.namespace`, else the default.
    pub fn namespace(&self) -> String {
        if let Some(scope) = &self.namespace_scope {
            return scope.clone();
        }
        match self
            .attributes
            .get("metadata")
            .and_then(|metadata| metadata.get("namespace"))
        {
            Some(Value::String(namespace)) => namespace.clone(),
            Some(other) if !other.is_null() => php::scalar_to_string(other).unwrap_or_default(),
            _ => self.default_namespace.clone(),
        }
    }

    /// Sets `metadata.namespace` (ignored for a cluster-wide kind).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] on a resource pinned to another namespace.
    pub fn set_namespace(self, namespace: &str) -> Result<Self, KubernetesError> {
        self.guard_scope(namespace)?;
        if !self.resource_type.namespaced {
            return Ok(self);
        }
        Ok(self.set_attribute("metadata.namespace", namespace))
    }

    /// Sets the namespace used when `metadata.namespace` is unset.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] on a resource pinned to another namespace.
    pub fn set_default_namespace(mut self, namespace: &str) -> Result<Self, KubernetesError> {
        self.guard_scope(namespace)?;
        namespace.clone_into(&mut self.default_namespace);
        Ok(self)
    }

    /// The default namespace.
    pub fn default_namespace(&self) -> &str {
        &self.default_namespace
    }

    /// Treats the resource as cluster-wide (`true`) or namespaced (`false`).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] when dropping the namespace of a pinned resource.
    pub fn ignore_namespace(self, ignore: bool) -> Result<Self, KubernetesError> {
        self.using_namespaces(!ignore)
    }

    /// Treats the resource as namespaced or not.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] when dropping the namespace of a pinned resource.
    pub fn using_namespaces(mut self, using: bool) -> Result<Self, KubernetesError> {
        if !using
            && self.resource_type.namespaced
            && let Some(scope) = &self.namespace_scope
        {
            return Err(KubernetesError::scope(scope, ScopeViolation::IgnoringNamespaces));
        }
        if using {
            self.namespace_dropped = false;
        } else if self.resource_type.namespaced {
            self.namespace_dropped = true;
        }
        self.resource_type.namespaced = using;
        Ok(self)
    }

    /// Pins the resource to `namespace`: requests go there, and leaving it fails.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] when already pinned to another namespace, or when the
    /// resource already lists across all namespaces or had its namespace dropped: pinning in
    /// either order is refused, so the scope can't be bypassed.
    pub fn scope_to_namespace(mut self, namespace: &str) -> Result<Self, KubernetesError> {
        self.guard_scope(namespace)?;
        if self.all_namespaces {
            return Err(KubernetesError::scope(namespace, ScopeViolation::AllNamespaces));
        }
        if self.namespace_dropped {
            return Err(KubernetesError::scope(namespace, ScopeViolation::IgnoringNamespaces));
        }
        self.namespace_scope = Some(namespace.to_owned());
        namespace.clone_into(&mut self.default_namespace);
        if self.resource_type.namespaced {
            self = self.set_attribute("metadata.namespace", namespace);
        }
        Ok(self)
    }

    /// The namespace this resource is pinned to.
    pub fn namespace_scope(&self) -> Option<&str> {
        self.namespace_scope.as_deref()
    }

    fn guard_scope(&self, namespace: &str) -> Result<(), KubernetesError> {
        match &self.namespace_scope {
            Some(scope) if scope != namespace => Err(KubernetesError::scope(
                scope,
                ScopeViolation::Rescope {
                    requested: namespace.to_owned(),
                },
            )),
            _ => Ok(()),
        }
    }

    // ---- cluster binding -----------------------------------------------------------------

    /// The cluster this resource is bound to.
    pub fn cluster(&self) -> Option<&Cluster> {
        self.cluster.as_ref()
    }

    /// Binds the resource to `cluster`; a namespace-scoped cluster pins it to its namespace.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] when the resource is pinned to another namespace, lists
    /// across all namespaces, or had its namespace dropped, and the cluster is scoped.
    pub fn set_cluster(mut self, cluster: &Cluster) -> Result<Self, KubernetesError> {
        if let Some(scope) = cluster.namespace_scope() {
            self = self.scope_to_namespace(scope)?;
        }
        self.cluster = Some(cluster.clone());
        Ok(self)
    }

    /// A fresh resource bound to `cluster` in its default namespace (can't fail: nothing is
    /// pinned yet).
    pub(crate) fn bound_to(mut self, cluster: &Cluster) -> Self {
        cluster.default_namespace().clone_into(&mut self.default_namespace);
        if let Some(scope) = cluster.namespace_scope() {
            self.namespace_scope = Some(scope.to_owned());
            scope.clone_into(&mut self.default_namespace);
            if self.resource_type.namespaced {
                attributes::set_path(
                    &mut self.attributes,
                    "metadata.namespace",
                    Value::String(scope.to_owned()),
                );
            }
        }
        self.cluster = Some(cluster.clone());
        self
    }

    fn require_cluster(&self) -> Result<&Cluster, KubernetesError> {
        self.cluster
            .as_ref()
            .ok_or_else(|| KubernetesError::Unbound { resource: self.kind() })
    }

    // ---- existence -----------------------------------------------------------------------

    /// Whether the object came from (or is on) the apiserver.
    pub fn exists(&self) -> bool {
        self.exists
    }

    /// Marks the object as existing or not.
    #[must_use]
    pub fn mark_as_existing(mut self, exists: bool) -> Self {
        self.exists = exists;
        self
    }

    /// Whether `create()` made it.
    pub fn was_recently_created(&self) -> bool {
        self.recently_created
    }

    /// Marks the object as just created or not.
    #[must_use]
    pub fn mark_as_recently_created(mut self, created: bool) -> Self {
        self.recently_created = created;
        self
    }

    // ---- listing filters -----------------------------------------------------------------

    /// Only objects whose label `key` is `value`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a key or value outside the label grammar.
    pub fn where_label(mut self, key: &str, value: &str) -> Result<Self, KubernetesError> {
        let selector = format!("{}={}", support::label_key(key)?, support::label_value(value)?);
        self.label_selectors.push(selector);
        Ok(self)
    }

    /// Only objects whose label `key` isn't `value`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a key or value outside the label grammar.
    pub fn where_label_not(mut self, key: &str, value: &str) -> Result<Self, KubernetesError> {
        let selector = format!("{}!={}", support::label_key(key)?, support::label_value(value)?);
        self.label_selectors.push(selector);
        Ok(self)
    }

    /// Only objects whose label `key` is one of `values`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a key or value outside the label grammar.
    pub fn where_label_in<S: AsRef<str>>(
        mut self,
        key: &str,
        values: impl IntoIterator<Item = S>,
    ) -> Result<Self, KubernetesError> {
        let selector = format!("{} in ({})", support::label_key(key)?, label_values(values)?);
        self.label_selectors.push(selector);
        Ok(self)
    }

    /// Only objects whose label `key` is none of `values`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a key or value outside the label grammar.
    pub fn where_label_not_in<S: AsRef<str>>(
        mut self,
        key: &str,
        values: impl IntoIterator<Item = S>,
    ) -> Result<Self, KubernetesError> {
        let selector = format!("{} notin ({})", support::label_key(key)?, label_values(values)?);
        self.label_selectors.push(selector);
        Ok(self)
    }

    /// Only objects with the label `key`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a key outside the label grammar.
    pub fn where_label_exists(mut self, key: &str) -> Result<Self, KubernetesError> {
        let selector = support::label_key(key)?.to_owned();
        self.label_selectors.push(selector);
        Ok(self)
    }

    /// Only objects without the label `key`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a key outside the label grammar.
    pub fn where_label_missing(mut self, key: &str) -> Result<Self, KubernetesError> {
        let selector = format!("!{}", support::label_key(key)?);
        self.label_selectors.push(selector);
        Ok(self)
    }

    /// Only objects whose field `key` is `value` (`status.phase`).
    #[must_use]
    pub fn where_field(mut self, key: &str, value: &str) -> Self {
        self.field_selectors.push(format!("{key}={value}"));
        self
    }

    /// Only objects whose field `key` isn't `value`.
    #[must_use]
    pub fn where_field_not(mut self, key: &str, value: &str) -> Self {
        self.field_selectors.push(format!("{key}!={value}"));
        self
    }

    /// At most `limit` objects per page.
    #[must_use]
    pub fn limit(mut self, limit: i64) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Starts listing from a `continue` token.
    #[must_use]
    pub fn continue_from(mut self, token: Option<String>) -> Self {
        self.continue_token = token;
        self
    }

    /// Lists across every namespace (or not).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::NamespaceScope`] on a resource pinned to a namespace.
    pub fn all_namespaces(mut self, all: bool) -> Result<Self, KubernetesError> {
        if all && let Some(scope) = &self.namespace_scope {
            return Err(KubernetesError::scope(scope, ScopeViolation::AllNamespaces));
        }
        self.all_namespaces = all;
        Ok(self)
    }

    /// Whether listing spans every namespace.
    pub fn lists_all_namespaces(&self) -> bool {
        self.all_namespaces
    }

    /// Whether any label filter is set.
    pub fn has_label_selectors(&self) -> bool {
        !self.label_selectors.is_empty()
    }

    /// The `labelSelector` parameter.
    pub fn label_selector(&self) -> Option<String> {
        (!self.label_selectors.is_empty()).then(|| self.label_selectors.join(","))
    }

    /// The `fieldSelector` parameter.
    pub fn field_selector(&self) -> Option<String> {
        (!self.field_selectors.is_empty()).then(|| self.field_selectors.join(","))
    }

    /// Validates writes without persisting them (`dryRun=All`).
    #[must_use]
    pub fn dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    fn listing_query(&self, base: Query) -> Query {
        let mut query = base;
        if let Some(labels) = self.label_selector() {
            query.set("labelSelector", labels);
        }
        if let Some(fields) = self.field_selector() {
            query.set("fieldSelector", fields);
        }
        if let Some(limit) = self.limit {
            query.set("limit", limit);
        }
        if let Some(token) = self.continue_token.as_deref().filter(|token| !token.is_empty()) {
            query.set("continue", token);
        }
        query
    }

    // ---- serialisation -------------------------------------------------------------------

    /// The manifest, always with `kind` and `apiVersion`, top-level keys sorted.
    pub fn to_value(&self) -> Value {
        let mut attributes = self.attributes.clone();
        attributes.insert("kind".to_owned(), Value::String(self.kind()));
        attributes.insert("apiVersion".to_owned(), Value::String(self.api_version()));
        Value::Object(attributes::sort_keys(&attributes))
    }

    fn json_value(&self) -> Value {
        let Value::Object(mut payload) = self.to_value() else {
            return Value::Null;
        };
        for path in ["metadata.labels", "metadata.annotations"]
            .into_iter()
            .chain(self.resource_type.object_paths.iter().map(String::as_str))
        {
            attributes::force_object(&mut payload, path);
        }
        Value::Object(payload)
    }

    /// The manifest as compact JSON (slashes escaped, as PHP's `toJson()`).
    pub fn to_json(&self) -> String {
        php::json_encode_escaped(&self.json_value())
    }

    /// The manifest as the pretty JSON sent to the apiserver.
    pub fn to_pretty_json(&self) -> String {
        php::json_encode(&self.json_value(), true)
    }

    // ---- paths ---------------------------------------------------------------------------

    /// The listing path (`/api/v1/namespaces/apps/pods`).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a segment outside its grammar.
    pub fn listing_path(&self, across_namespaces: bool) -> Result<String, KubernetesError> {
        let plural = self.plural();
        self.path_to(path_segment::plural(&plural)?, across_namespaces)
    }

    /// The object's path (`/api/v1/namespaces/apps/pods/web-0`).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::MissingName`] without a name, [`KubernetesError::InvalidSegment`]
    /// for a segment outside its grammar.
    pub fn resource_path(&self) -> Result<String, KubernetesError> {
        let name = path_segment::name(self.attribute("metadata.name"))?;
        let plural = self.plural();
        self.path_to(&format!("{}/{name}", path_segment::plural(&plural)?), false)
    }

    /// A subresource's path (`…/pods/web-0/log`).
    ///
    /// # Errors
    ///
    /// As [`resource_path`](Self::resource_path).
    pub fn subresource_path(&self, subresource: &str) -> Result<String, KubernetesError> {
        Ok(format!(
            "{}/{}",
            self.resource_path()?,
            path_segment::plural(subresource)?
        ))
    }

    fn path_to(&self, path: &str, across_namespaces: bool) -> Result<String, KubernetesError> {
        let version = self.api_version();
        let version = path_segment::api_version(&version)?;
        let mut base = if version == "v1" {
            "/api/v1".to_owned()
        } else {
            format!("/apis/{version}")
        };
        if self.resource_type.namespaced && !across_namespaces {
            let namespace = self.namespace();
            base.push_str("/namespaces/");
            base.push_str(path_segment::namespace(&namespace)?);
        }
        Ok(format!("{base}/{path}"))
    }

    // ---- operations ----------------------------------------------------------------------

    /// A sibling for a server payload: same cluster, default namespace, namespace pin, and
    /// the type this resource was told at run time (a dropped namespace included). The
    /// payload's own kind and apiVersion still win.
    #[must_use]
    pub fn new_instance(&self, attributes: Map<String, Value>) -> Self {
        let mut instance = Self::with_type(self.resource_type.clone(), attributes);
        instance.resource_type.kind = self.kind();
        instance.resource_type.api_version = self.api_version();
        instance.default_namespace.clone_from(&self.default_namespace);
        // A namespaced kind read cluster-wide stays unpinnable, as PHP's declared `$usesNamespaces`.
        instance.namespace_dropped = self.namespace_dropped;
        if let Some(cluster) = &self.cluster {
            instance = instance.bound_to(cluster);
            instance.default_namespace.clone_from(&self.default_namespace);
        }
        if let Some(scope) = &self.namespace_scope {
            instance.namespace_scope = Some(scope.clone());
            instance.default_namespace.clone_from(scope);
            if instance.resource_type.namespaced {
                attributes::set_path(
                    &mut instance.attributes,
                    "metadata.namespace",
                    Value::String(scope.clone()),
                );
            }
        }
        instance
    }

    fn instance_from(&self, response: &ApiResponse) -> Self {
        self.new_instance(decode_object(response.body())).mark_as_existing(true)
    }

    async fn request(&self, request: ApiRequest) -> Result<ApiResponse, KubernetesError> {
        self.require_cluster()?.send(request).await
    }

    /// Every matching object (one page; see [`lazy`](Self::lazy) for all of them).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::Unbound`] without a cluster, or anything the request fails with.
    pub async fn get(&self) -> Result<Vec<Self>, KubernetesError> {
        self.get_with(Query::pretty()).await
    }

    /// [`get`](Self::get) with your own query parameters.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub async fn get_with(&self, query: Query) -> Result<Vec<Self>, KubernetesError> {
        Ok(self.get_page_with(query).await?.items)
    }

    /// One page, with its `continue` token.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub async fn get_page(&self) -> Result<ResourcePage<Self>, KubernetesError> {
        self.get_page_with(Query::pretty()).await
    }

    /// [`get_page`](Self::get_page) with your own query parameters.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub async fn get_page_with(&self, query: Query) -> Result<ResourcePage<Self>, KubernetesError> {
        let request = ApiRequest::new(
            Method::GET,
            self.listing_path(self.all_namespaces)?,
            self.listing_query(query),
            self.to_pretty_json(),
        );
        let response = self.request(request).await?;
        let payload = response.object();
        let items = match payload.get("items") {
            Some(Value::Array(items)) => items.clone(),
            Some(Value::Object(map)) => map.values().cloned().collect(),
            Some(Value::Null) | None => Vec::new(),
            Some(scalar) => vec![scalar.clone()],
        };
        let items = items
            .into_iter()
            .map(|item| self.new_instance(object(item)).mark_as_existing(true))
            .collect();
        let metadata = response.json();
        let continue_token = metadata
            .pointer("/metadata/continue")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_owned);
        let remaining_item_count = metadata
            .pointer("/metadata/remainingItemCount")
            .and_then(php::numeric_int);
        Ok(ResourcePage {
            items,
            continue_token,
            remaining_item_count,
        })
    }

    /// Every matching object, page after page, as the apiserver hands them over. The
    /// builder's own `continue_from` token is the starting point.
    pub fn lazy(&self) -> ResourceStream<K> {
        self.lazy_with(Query::pretty())
    }

    /// [`lazy`](Self::lazy) with your own query parameters.
    pub fn lazy_with(&self, query: Query) -> ResourceStream<K> {
        struct State<K: Kind> {
            builder: Resource<K>,
            query: Query,
            token: Option<String>,
            buffer: std::vec::IntoIter<Resource<K>>,
            done: bool,
        }
        let state = State {
            token: self.continue_token.clone(),
            builder: self.clone(),
            query,
            buffer: Vec::new().into_iter(),
            done: false,
        };
        Box::pin(stream::unfold(state, |mut state| async move {
            loop {
                if let Some(item) = state.buffer.next() {
                    return Some((Ok(item), state));
                }
                if state.done {
                    return None;
                }
                let page = state.builder.clone().continue_from(state.token.clone());
                match page.get_page_with(state.query.clone()).await {
                    Ok(page) => {
                        state.done = !page.has_more();
                        state.token = page.continue_token;
                        state.buffer = page.items.into_iter();
                    }
                    Err(error) => {
                        state.done = true;
                        return Some((Err(error), state));
                    }
                }
            }
        }))
    }

    /// Calls `callback` for every matching object, page after page.
    ///
    /// # Errors
    ///
    /// The first request that fails.
    pub async fn each(&self, mut callback: impl FnMut(Self) + Send) -> Result<(), KubernetesError> {
        let mut items = self.lazy();
        while let Some(item) = items.next().await {
            callback(item?);
        }
        Ok(())
    }

    /// The object, fresh from the apiserver.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::MissingName`] without a name, [`KubernetesError::Api`] (404) when it
    /// doesn't exist, or anything the request fails with.
    pub async fn find(&self) -> Result<Self, KubernetesError> {
        self.find_with(Query::pretty()).await
    }

    /// [`find`](Self::find) with your own query parameters.
    ///
    /// # Errors
    ///
    /// As [`find`](Self::find).
    pub async fn find_with(&self, query: Query) -> Result<Self, KubernetesError> {
        let request = ApiRequest::new(Method::GET, self.resource_path()?, query, self.to_pretty_json());
        let response = self.request(request).await?;
        Ok(self.instance_from(&response))
    }

    /// Creates the object.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::Api`] (409) when it exists, or anything the request fails with.
    pub async fn create(&self) -> Result<Self, KubernetesError> {
        self.create_with(Query::pretty()).await
    }

    /// [`create`](Self::create) with your own query parameters.
    ///
    /// # Errors
    ///
    /// As [`create`](Self::create).
    pub async fn create_with(&self, query: Query) -> Result<Self, KubernetesError> {
        let query = self.with_field_manager(self.with_dry_run(query), false)?;
        let request = ApiRequest::new(Method::POST, self.listing_path(false)?, query, self.to_pretty_json());
        let response = self.request(request).await?;
        Ok(self.instance_from(&response).mark_as_recently_created(true))
    }

    /// Replaces the object.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::Api`] (404, 409), or anything the request fails with.
    pub async fn update(&self) -> Result<Self, KubernetesError> {
        self.update_with(Query::pretty()).await
    }

    /// [`update`](Self::update) with your own query parameters.
    ///
    /// # Errors
    ///
    /// As [`update`](Self::update).
    pub async fn update_with(&self, query: Query) -> Result<Self, KubernetesError> {
        let query = self.with_field_manager(self.with_dry_run(query), false)?;
        let request = ApiRequest::new(Method::PUT, self.resource_path()?, query, self.to_pretty_json());
        let response = self.request(request).await?;
        Ok(self.instance_from(&response))
    }

    /// Updates the object when it exists (carrying the server's `resourceVersion`, so a
    /// change in between is a 409), else creates it.
    ///
    /// # Errors
    ///
    /// As [`update`](Self::update) and [`create`](Self::create).
    pub async fn update_or_create(&self) -> Result<Self, KubernetesError> {
        self.update_or_create_with(Query::pretty()).await
    }

    /// [`update_or_create`](Self::update_or_create) with your own query parameters.
    ///
    /// # Errors
    ///
    /// As [`update_or_create`](Self::update_or_create).
    pub async fn update_or_create_with(&self, query: Query) -> Result<Self, KubernetesError> {
        let existing = match self.find_with(query.clone()).await {
            Ok(existing) => existing,
            Err(error) if error.is_not_found() => return self.create_with(query).await,
            Err(error) => return Err(error),
        };
        let mut this = self.clone();
        if this.attribute("metadata.resourceVersion").is_none_or(Value::is_null)
            && let Some(Value::String(version)) = existing.attribute("metadata.resourceVersion")
        {
            this = this.set_attribute("metadata.resourceVersion", version.clone());
        }
        this.update_with(query).await
    }

    /// Patches the object. A server-side apply always carries a `fieldManager`, and
    /// `force=true` when the patch asks for it.
    ///
    /// # Errors
    ///
    /// As [`update`](Self::update).
    pub async fn patch(&self, patch: &KubernetesPatch) -> Result<Self, KubernetesError> {
        self.patch_with(patch, Query::pretty()).await
    }

    /// [`patch`](Self::patch) with your own query parameters.
    ///
    /// # Errors
    ///
    /// As [`patch`](Self::patch).
    pub async fn patch_with(&self, patch: &KubernetesPatch, query: Query) -> Result<Self, KubernetesError> {
        let mut query = self.with_field_manager(self.with_dry_run(query), patch.patch_type == PatchType::Apply)?;
        if patch.forces() {
            query.set("force", "true");
        }
        let request = ApiRequest::new(Method::PATCH, self.resource_path()?, query, patch.encode())
            .content_type(patch.patch_type.content_type());
        let response = self.request(request).await?;
        Ok(self.instance_from(&response))
    }

    /// Deletes the object, with `propagationPolicy: Foreground`.
    ///
    /// # Errors
    ///
    /// As [`update`](Self::update).
    pub async fn delete(&self) -> Result<Self, KubernetesError> {
        self.delete_with(Query::pretty(), None).await
    }

    /// [`delete`](Self::delete) with your own query parameters and `DeleteOptions`.
    ///
    /// # Errors
    ///
    /// As [`delete`](Self::delete).
    pub async fn delete_with(&self, query: Query, options: Option<attributes::Type>) -> Result<Self, KubernetesError> {
        let options = options
            .unwrap_or_else(|| attributes::Type::new().set_attribute("propagationPolicy", "Foreground"))
            .set_attribute("kind", "DeleteOptions")
            .set_attribute("apiVersion", "v1");
        let request = ApiRequest::new(
            Method::DELETE,
            self.resource_path()?,
            self.with_dry_run(query),
            options.to_pretty_json(),
        );
        let response = self.request(request).await?;
        Ok(self
            .new_instance(decode_object(response.body()))
            .mark_as_existing(false))
    }

    /// Whether the object exists on the apiserver.
    ///
    /// # Errors
    ///
    /// Anything but a 404.
    pub async fn exists_on_cluster(&self) -> Result<bool, KubernetesError> {
        match self.find().await {
            Ok(_) => Ok(true),
            Err(error) if error.is_not_found() => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether the object is missing from the apiserver.
    ///
    /// # Errors
    ///
    /// Anything but a 404.
    pub async fn missing_on_cluster(&self) -> Result<bool, KubernetesError> {
        Ok(!self.exists_on_cluster().await?)
    }

    /// Watches the listing: every change, until the apiserver closes the watch, the idle
    /// stream timeout passes (none by default), or you drop the stream.
    ///
    /// # Errors
    ///
    /// Opening the watch fails as [`get`](Self::get) does.
    pub async fn watch(&self) -> Result<WatchStream<K>, KubernetesError> {
        self.watch_with(Query::new()).await
    }

    /// [`watch`](Self::watch) with your own query parameters (`resourceVersion`,
    /// `timeoutSeconds`, …).
    ///
    /// # Errors
    ///
    /// As [`watch`](Self::watch).
    pub async fn watch_with(&self, query: Query) -> Result<WatchStream<K>, KubernetesError> {
        let request = ApiRequest::new(
            Method::GET,
            self.listing_path(self.all_namespaces)?,
            self.listing_query(query.with("watch", 1)),
            self.to_pretty_json(),
        );
        let response = self.require_cluster()?.open_stream(request).await?;
        let template = self.clone();
        let events = lines(response.chunks, false).filter_map(move |line| {
            let template = template.clone();
            async move {
                match line {
                    Err(error) => Some(Err(error)),
                    Ok(line) if php::trim(&line).is_empty() => None,
                    Ok(line) => {
                        let decoded = decode_object(line.as_bytes());
                        let event_type = match decoded.get("type") {
                            Some(Value::String(event_type)) => event_type.clone(),
                            _ => "UNKNOWN".to_owned(),
                        };
                        let object = match decoded.get("object") {
                            Some(Value::Object(map)) => map.clone(),
                            _ => Map::new(),
                        };
                        Some(Ok(WatchEvent {
                            event_type,
                            object: template.new_instance(object).mark_as_existing(true),
                        }))
                    }
                }
            }
        });
        Ok(Box::pin(events))
    }

    pub(crate) fn with_field_manager(&self, query: Query, required: bool) -> Result<Query, KubernetesError> {
        let manager = self
            .require_cluster()?
            .manager_name()
            .filter(|manager| !manager.is_empty())
            .map(str::to_owned)
            .or_else(|| required.then(|| DEFAULT_FIELD_MANAGER.to_owned()));
        let mut query = query;
        if let Some(manager) = manager {
            query.set_if_absent("fieldManager", manager);
        }
        Ok(query)
    }

    pub(crate) fn with_dry_run(&self, query: Query) -> Query {
        if self.dry_run {
            query.with("dryRun", "All")
        } else {
            query
        }
    }

    pub(crate) async fn send_patch(
        &self,
        target: String,
        patch: &KubernetesPatch,
        query: Query,
    ) -> Result<ApiResponse, KubernetesError> {
        let query = self.with_field_manager(self.with_dry_run(query), false)?;
        let request =
            ApiRequest::new(Method::PATCH, target, query, patch.encode()).content_type(patch.patch_type.content_type());
        self.request(request).await
    }

    pub(crate) async fn send_get(&self, path: String, query: Query) -> Result<ApiResponse, KubernetesError> {
        self.request(ApiRequest::new(Method::GET, path, query, "")).await
    }

    pub(crate) async fn open_lines(&self, path: String, query: Query) -> Result<LineStream, KubernetesError> {
        let request = ApiRequest::new(Method::GET, path, query, "");
        let response = self.require_cluster()?.open_stream(request).await?;
        Ok(Box::pin(lines(response.chunks, true)))
    }

    pub(crate) fn cluster_for(&self) -> Result<&Cluster, KubernetesError> {
        self.require_cluster()
    }

    pub(crate) fn response_instance(&self, response: &ApiResponse) -> Self {
        self.instance_from(response)
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn map_of<N: Into<String>, V: Into<Value>>(entries: impl IntoIterator<Item = (N, V)>) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(name, value)| (name.into(), value.into()))
        .collect()
}

fn label_values<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Result<String, KubernetesError> {
    let values: Result<Vec<String>, KubernetesError> = values
        .into_iter()
        .map(|value| support::label_value(value.as_ref()).map(str::to_owned))
        .collect();
    Ok(values?.join(","))
}
