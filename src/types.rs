//! Typed parts of a manifest: containers, probes, ports, volumes, mounts, claim templates and
//! Traefik routes. Each is an attribute bag with helpers; anything without a helper is one
//! [`set_attribute`](crate::Attributes::set_attribute) away.

use serde_json::{Map, Value, json};

pub use crate::attributes::Type;
use crate::attributes::{Attributes, sort_keys};
use crate::kind::kinds;
use crate::{KubernetesError, Resource, php, support};

macro_rules! attribute_type {
    ($(#[$meta:meta])* $name:ident) => {
        attribute_type!($(#[$meta])* $name, Self::default());
    };
    ($(#[$meta:meta])* $name:ident, $new:expr) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Default, PartialEq)]
        pub struct $name {
            attributes: Map<String, Value>,
            original: Map<String, Value>,
        }

        impl $name {
            /// A new part (a probe starts with its default thresholds).
            pub fn new() -> Self {
                $new
            }

            /// A part holding `attributes` (an object; anything else is empty), as loaded.
            pub fn from_value(attributes: Value) -> Self {
                let attributes = match attributes {
                    Value::Object(map) => map,
                    _ => Map::new(),
                };
                Self { original: attributes.clone(), attributes }
            }

            /// The attributes, top-level keys sorted.
            pub fn to_value(&self) -> Value {
                Value::Object(sort_keys(&self.attributes))
            }

            /// `name`.
            pub fn name(&self) -> Option<&str> {
                self.attribute_str("name")
            }

            /// Sets `name`.
            #[must_use]
            pub fn set_name(self, name: impl Into<String>) -> Self {
                self.set_attribute("name", name.into())
            }
        }

        impl Attributes for $name {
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

        impl From<$name> for Value {
            fn from(part: $name) -> Self {
                part.to_value()
            }
        }
    };
}

attribute_type! {
    /// A container of a pod spec.
    ///
    /// ```
    /// use kubernetes_api_for_rust_laravel::types::{Container, Probe};
    ///
    /// let container = Container::new()
    ///     .set_name("app")
    ///     .set_image("nginx", Some("1.27"))
    ///     .add_port(80, "TCP", Some("http"))
    ///     .add_env("MODE", Some("live"))
    ///     .set_readiness_probe(Probe::http("/ready", 8080, [], "HTTP"));
    /// assert_eq!(container.image(), Some("nginx:1.27"));
    /// ```
    Container
}

attribute_type! {
    /// A container's status, as the apiserver reports it.
    ContainerStatus
}

attribute_type! {
    /// A health check (`readinessProbe`, `livenessProbe`, `startupProbe`). A new probe
    /// starts with `failureThreshold: 1` and `successThreshold: 1`.
    Probe, Self::make(Value::Null)
}

attribute_type! {
    /// A service port.
    Port
}

attribute_type! {
    /// A pod volume.
    Volume
}

attribute_type! {
    /// Where a volume is mounted in a container.
    VolumeMount
}

attribute_type! {
    /// A Traefik `IngressRoute` route.
    TraefikRoute
}

attribute_type! {
    /// A Traefik route's target service.
    TraefikService
}

/// A `StatefulSet`'s `volumeClaimTemplates` entry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PersistentVolumeClaimTemplate {
    attributes: Map<String, Value>,
    original: Map<String, Value>,
}

impl Attributes for PersistentVolumeClaimTemplate {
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

impl From<PersistentVolumeClaimTemplate> for Value {
    fn from(part: PersistentVolumeClaimTemplate) -> Self {
        part.to_value()
    }
}

impl PersistentVolumeClaimTemplate {
    /// An empty template.
    pub fn new() -> Self {
        Self::default()
    }

    /// A template holding `attributes`, as loaded.
    pub fn from_value(attributes: Value) -> Self {
        let attributes = match attributes {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        Self {
            original: attributes.clone(),
            attributes,
        }
    }

    /// The attributes, top-level keys sorted.
    pub fn to_value(&self) -> Value {
        Value::Object(sort_keys(&self.attributes))
    }

    /// `metadata.name`.
    pub fn name(&self) -> Option<&str> {
        self.attribute_str("metadata.name")
    }

    /// Sets `metadata.name`.
    #[must_use]
    pub fn set_name(self, name: impl Into<String>) -> Self {
        self.set_attribute("metadata.name", name.into())
    }

    /// `spec.accessModes`.
    pub fn access_modes(&self) -> Vec<Value> {
        list(self.attribute("spec.accessModes"))
    }

    /// Sets `spec.accessModes`.
    #[must_use]
    pub fn set_access_modes<S: Into<String>>(self, modes: impl IntoIterator<Item = S>) -> Self {
        self.set_attribute("spec.accessModes", strings(modes))
    }

    /// `spec.storageClassName`.
    pub fn storage_class_name(&self) -> Option<&str> {
        self.attribute_str("spec.storageClassName")
    }

    /// Sets `spec.storageClassName`.
    #[must_use]
    pub fn set_storage_class_name(self, name: impl Into<String>) -> Self {
        self.set_attribute("spec.storageClassName", name.into())
    }

    /// `spec.resources.requests.storage`.
    pub fn storage_request(&self) -> Option<&str> {
        self.attribute_str("spec.resources.requests.storage")
    }

    /// Sets `spec.resources.requests.storage` (`10Gi`).
    #[must_use]
    pub fn set_storage_request(self, request: impl Into<String>) -> Self {
        self.set_attribute("spec.resources.requests.storage", request.into())
    }
}

pub(crate) fn list(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Object(map)) => map.values().cloned().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(scalar) => vec![scalar.clone()],
    }
}

pub(crate) fn strings<S: Into<String>>(values: impl IntoIterator<Item = S>) -> Value {
    Value::Array(values.into_iter().map(|value| Value::String(value.into())).collect())
}

fn parts<T>(value: Option<&Value>, make: fn(Value) -> T) -> Vec<T> {
    list(value).into_iter().map(make).collect()
}

impl Container {
    /// The image, tagged `tag` (`None` leaves it untagged). A reference that already
    /// carries a tag (`nginx:1.27`) or a digest (`nginx@sha256:…`) is used as given.
    #[must_use]
    pub fn set_image(self, image: &str, tag: Option<&str>) -> Self {
        self.set_attribute("image", support::tagged_image(image, tag))
    }

    /// `image`.
    pub fn image(&self) -> Option<&str> {
        self.attribute_str("image")
    }

    /// Adds a container port (`protocol` is `TCP` or `UDP`).
    #[must_use]
    pub fn add_port(self, container_port: i64, protocol: &str, name: Option<&str>) -> Self {
        let mut port = Map::new();
        port.insert("protocol".to_owned(), json!(protocol));
        port.insert("containerPort".to_owned(), json!(container_port));
        if let Some(name) = name.filter(|name| !name.is_empty() && *name != "0") {
            port.insert("name".to_owned(), json!(name));
        }
        self.add_to_attribute("ports", port)
    }

    /// Adds a volume mount.
    #[must_use]
    pub fn add_volume_mount(self, mount: VolumeMount) -> Self {
        self.add_to_attribute("volumeMounts", Value::from(mount))
    }

    /// Adds volume mounts.
    #[must_use]
    pub fn add_volume_mounts(self, mounts: impl IntoIterator<Item = VolumeMount>) -> Self {
        mounts.into_iter().fold(self, Self::add_volume_mount)
    }

    /// Replaces the volume mounts.
    #[must_use]
    pub fn set_volume_mounts(self, mounts: impl IntoIterator<Item = VolumeMount>) -> Self {
        self.set_attribute(
            "volumeMounts",
            Value::Array(mounts.into_iter().map(Value::from).collect()),
        )
    }

    /// The volume mounts.
    pub fn volume_mounts(&self) -> Vec<VolumeMount> {
        parts(self.attribute("volumeMounts"), VolumeMount::from_value)
    }

    /// Adds a plain `name=value` variable (`None`: `value: null`).
    #[must_use]
    pub fn add_env(self, name: &str, value: Option<&str>) -> Self {
        self.add_env_entry(json!({ "name": name, "value": value }))
    }

    /// Adds a raw `env` entry (`{name, valueFrom: …}`).
    #[must_use]
    pub fn add_env_entry(self, entry: Value) -> Self {
        self.add_to_attribute("env", entry)
    }

    /// Adds a variable read from a secret's key (the secret's name when `key` is `None`).
    #[must_use]
    pub fn add_env_from_secret(self, name: &str, secret_name: &str, key: Option<&str>) -> Self {
        self.add_env_entry(json!({
            "name": name,
            "valueFrom": { "secretKeyRef": { "name": secret_name, "key": key.unwrap_or(secret_name) } },
        }))
    }

    /// Adds variables read from secrets: `(variable, secret, key)`.
    #[must_use]
    pub fn add_env_from_secrets<'a>(
        self,
        entries: impl IntoIterator<Item = (&'a str, &'a str, Option<&'a str>)>,
    ) -> Self {
        entries.into_iter().fold(self, |container, (name, secret, key)| {
            container.add_env_from_secret(name, secret, key)
        })
    }

    /// Adds a variable read from a config map's key.
    #[must_use]
    pub fn add_env_from_config_map(self, name: &str, config_map_name: &str, key: &str) -> Self {
        self.add_env_entry(json!({
            "name": name,
            "valueFrom": { "configMapKeyRef": { "name": config_map_name, "key": key } },
        }))
    }

    /// Adds variables read from config maps: `(variable, config map, key)`.
    #[must_use]
    pub fn add_env_from_config_maps<'a>(self, entries: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>) -> Self {
        entries.into_iter().fold(self, |container, (name, map, key)| {
            container.add_env_from_config_map(name, map, key)
        })
    }

    /// Adds a variable read from the pod's own fields (`status.podIP`).
    #[must_use]
    pub fn add_env_from_field_reference(self, name: &str, field_path: &str) -> Self {
        self.add_env_entry(json!({ "name": name, "valueFrom": { "fieldRef": { "fieldPath": field_path } } }))
    }

    /// Adds variables read from the pod's own fields: `(variable, field path)`.
    #[must_use]
    pub fn add_env_from_field_references<'a>(self, entries: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        entries.into_iter().fold(self, |container, (name, path)| {
            container.add_env_from_field_reference(name, path)
        })
    }

    /// Adds variables: plain `(name, value)` pairs, or raw entries.
    #[must_use]
    pub fn add_envs(self, values: impl IntoIterator<Item = EnvVar>) -> Self {
        values.into_iter().fold(self, |container, value| match value {
            EnvVar::Plain(name, value) => container.add_env(&name, value.as_deref()),
            EnvVar::Entry(entry) => container.add_env_entry(entry),
        })
    }

    /// Replaces every variable.
    #[must_use]
    pub fn set_env(self, values: impl IntoIterator<Item = EnvVar>) -> Self {
        self.remove_attribute("env").add_envs(values)
    }

    /// Sets the memory request (`size` + `measure`, `Gi` by default in PHP).
    #[must_use]
    pub fn set_minimum_memory(self, size: i64, measure: &str) -> Self {
        self.set_attribute("resources.requests.memory", format!("{size}{measure}"))
    }

    /// The memory request.
    pub fn minimum_memory(&self) -> Option<&str> {
        self.attribute_str("resources.requests.memory")
    }

    /// Sets the CPU request (`250m`).
    #[must_use]
    pub fn set_minimum_cpu(self, size: &str) -> Self {
        self.set_attribute("resources.requests.cpu", size)
    }

    /// The CPU request.
    pub fn minimum_cpu(&self) -> Option<&str> {
        self.attribute_str("resources.requests.cpu")
    }

    /// Sets the memory limit.
    #[must_use]
    pub fn set_maximum_memory(self, size: i64, measure: &str) -> Self {
        self.set_attribute("resources.limits.memory", format!("{size}{measure}"))
    }

    /// The memory limit.
    pub fn maximum_memory(&self) -> Option<&str> {
        self.attribute_str("resources.limits.memory")
    }

    /// Sets the CPU limit.
    #[must_use]
    pub fn set_maximum_cpu(self, size: &str) -> Self {
        self.set_attribute("resources.limits.cpu", size)
    }

    /// The CPU limit.
    pub fn maximum_cpu(&self) -> Option<&str> {
        self.attribute_str("resources.limits.cpu")
    }

    /// Sets the readiness probe.
    #[must_use]
    pub fn set_readiness_probe(self, probe: Probe) -> Self {
        self.set_attribute("readinessProbe", Value::from(probe))
    }

    /// The readiness probe.
    pub fn readiness_probe(&self) -> Probe {
        Probe::make(self.attribute("readinessProbe").cloned().unwrap_or(Value::Null))
    }

    /// Sets the liveness probe.
    #[must_use]
    pub fn set_liveness_probe(self, probe: Probe) -> Self {
        self.set_attribute("livenessProbe", Value::from(probe))
    }

    /// The liveness probe.
    pub fn liveness_probe(&self) -> Probe {
        Probe::make(self.attribute("livenessProbe").cloned().unwrap_or(Value::Null))
    }

    /// Sets the startup probe.
    #[must_use]
    pub fn set_startup_probe(self, probe: Probe) -> Self {
        self.set_attribute("startupProbe", Value::from(probe))
    }

    /// The startup probe.
    pub fn startup_probe(&self) -> Probe {
        Probe::make(self.attribute("startupProbe").cloned().unwrap_or(Value::Null))
    }

    /// `ready` (a container status field).
    pub fn is_ready(&self) -> bool {
        self.attribute("ready").is_some_and(php::truthy)
    }
}

/// One environment variable for [`Container::add_envs`] / [`Container::set_env`].
#[derive(Debug, Clone, PartialEq)]
pub enum EnvVar {
    /// `name=value` (`None`: `value: null`).
    Plain(String, Option<String>),
    /// A raw `env` entry.
    Entry(Value),
}

impl EnvVar {
    /// A plain variable.
    pub fn plain(name: impl Into<String>, value: Option<impl ToString>) -> Self {
        Self::Plain(name.into(), value.map(|value| value.to_string()))
    }
}

impl ContainerStatus {
    /// The state's name (`running`, `waiting`, `terminated`), or `unknown`.
    pub fn state(&self) -> String {
        match self.attribute("state") {
            Some(Value::Object(map)) => map.keys().next().cloned().unwrap_or_else(|| "unknown".to_owned()),
            Some(Value::Array(items)) if !items.is_empty() => "0".to_owned(),
            _ => "unknown".to_owned(),
        }
    }

    /// When the container started (running or terminated).
    pub fn started_at(&self) -> Option<laravel::time::Timestamp> {
        let key = match self.state().as_str() {
            "running" => "state.running.startedAt",
            "terminated" => "state.terminated.startedAt",
            _ => return None,
        };
        self.attribute_str(key).and_then(crate::resources::parse_time)
    }

    /// The state's reason (`CrashLoopBackOff`).
    pub fn state_reason(&self) -> Option<&str> {
        let state = self.state();
        self.attribute_str(&format!("state.{state}.reason"))
    }

    /// `ready`.
    pub fn is_ready(&self) -> bool {
        self.attribute("ready").is_some_and(php::truthy)
    }

    /// `started`.
    pub fn is_started(&self) -> bool {
        self.attribute("started").is_some_and(php::truthy)
    }

    /// `restartCount`.
    pub fn restarts(&self) -> i64 {
        self.attribute("restartCount").map_or(0, php::int_cast)
    }
}

impl Probe {
    /// A probe from loaded attributes, with the default thresholds underneath.
    pub fn make(attributes: Value) -> Self {
        let mut merged = Map::new();
        merged.insert("failureThreshold".to_owned(), json!(1));
        merged.insert("successThreshold".to_owned(), json!(1));
        if let Value::Object(map) = attributes {
            for (key, value) in map {
                merged.insert(key, value);
            }
        }
        Self {
            attributes: merged.clone(),
            original: merged,
        }
    }

    /// An `exec` probe running `command`.
    #[must_use]
    pub fn command<S: Into<String>>(self, command: impl IntoIterator<Item = S>) -> Self {
        self.set_attribute("exec.command", strings(command))
    }

    /// The `exec` command.
    pub fn exec_command(&self) -> Option<&Value> {
        self.attribute("exec.command")
    }

    /// An `httpGet` probe.
    pub fn http<'a>(
        path: &str,
        port: i64,
        headers: impl IntoIterator<Item = (&'a str, &'a str)>,
        scheme: &str,
    ) -> Self {
        let mut probe = Map::new();
        probe.insert("path".to_owned(), json!(path));
        probe.insert("port".to_owned(), json!(port));
        probe.insert("scheme".to_owned(), json!(scheme));
        let headers: Vec<Value> = headers
            .into_iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        if !headers.is_empty() {
            probe.insert("httpHeaders".to_owned(), Value::Array(headers));
        }
        Self::make(json!({ "httpGet": probe }))
    }

    /// The `httpGet` settings.
    pub fn http_get(&self) -> Option<&Value> {
        self.attribute("httpGet")
    }

    /// A `tcpSocket` probe.
    pub fn tcp(port: i64, host: Option<&str>) -> Self {
        let mut probe = Self::new();
        if let Some(host) = host.filter(|host| !host.is_empty() && *host != "0") {
            probe = probe.set_attribute("tcpSocket.host", host);
        }
        probe.set_attribute("tcpSocket.port", port)
    }

    /// The `tcpSocket` settings.
    pub fn tcp_socket(&self) -> Option<&Value> {
        self.attribute("tcpSocket")
    }
}

impl Port {
    /// Port 80 (TCP) to `container_port`.
    pub fn http(container_port: i64) -> Self {
        Self::new()
            .set_attribute("protocol", "TCP")
            .set_attribute("port", 80)
            .set_attribute("targetPort", container_port)
    }
}

impl Volume {
    /// A mount of this volume at `mount_path`.
    pub fn mount_to(&self, mount_path: &str, sub_path: Option<&str>) -> VolumeMount {
        let mount = VolumeMount::new();
        let mount = match self.attribute("name") {
            Some(name) => mount.set_attribute("name", name.clone()),
            None => mount.set_attribute("name", Value::Null),
        };
        mount.mount_to(mount_path, sub_path)
    }

    /// An `emptyDir` volume; no options is the empty object `{}`.
    #[must_use]
    pub fn empty_directory(self, name: &str, options: Map<String, Value>) -> Self {
        self.set_attribute("name", name).set_attribute("emptyDir", options)
    }

    /// A volume backed by `secret`, named `volume_name` or `<secret>-secret-volume`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::MissingName`] for an unnamed secret.
    pub fn from_secret(
        self,
        secret: &Resource<kinds::Secret>,
        volume_name: Option<&str>,
    ) -> Result<Self, KubernetesError> {
        let name = secret.name().ok_or(KubernetesError::MissingName)?.to_owned();
        let volume = volume_name.map_or_else(|| support::derived_volume_name(&name, "-secret-volume"), str::to_owned);
        Ok(self
            .set_attribute("name", volume)
            .set_attribute("secret", json!({ "secretName": name })))
    }

    /// A volume backed by `config_map`, named `volume_name` or `<map>-config-volume`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::MissingName`] for an unnamed config map.
    pub fn from_config_map(
        self,
        config_map: &Resource<kinds::ConfigMap>,
        volume_name: Option<&str>,
    ) -> Result<Self, KubernetesError> {
        let name = config_map.name().ok_or(KubernetesError::MissingName)?.to_owned();
        let volume = volume_name.map_or_else(|| support::derived_volume_name(&name, "-config-volume"), str::to_owned);
        Ok(self
            .set_attribute("name", volume)
            .set_attribute("configMap", json!({ "name": name })))
    }
}

impl VolumeMount {
    /// Mounted at `path` (and `sub_path` of the volume).
    #[must_use]
    pub fn mount_to(self, path: &str, sub_path: Option<&str>) -> Self {
        let mount = self.set_attribute("mountPath", path);
        match sub_path {
            Some(sub_path) => mount.set_attribute("subPath", sub_path),
            None => mount,
        }
    }
}

impl TraefikRoute {
    /// A `Host()` rule for one RFC 1123 hostname.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for anything else (a backtick or a space could
    /// close the matcher and add rules of its own).
    pub fn host_rule(host: &str) -> Result<Self, KubernetesError> {
        Ok(Self::match_rule(&support::traefik_host(host)?))
    }

    /// A `PathPrefix()` rule.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::InvalidSegment`] for a path not starting with `/`, or holding a
    /// backtick, whitespace or a control character.
    pub fn path_rule(path: &str) -> Result<Self, KubernetesError> {
        Ok(Self::match_rule(&support::traefik_path(path)?))
    }

    /// A raw Traefik rule, sent as given: never build one from untrusted input.
    pub fn match_rule(rule: &str) -> Self {
        Self::new().set_attribute("kind", "Rule").set_attribute("match", rule)
    }

    /// Adds a middleware (from `namespace` when given).
    #[must_use]
    pub fn add_middleware(self, name: &str, namespace: Option<&str>) -> Self {
        let mut middleware = Map::new();
        middleware.insert("name".to_owned(), json!(name));
        if let Some(namespace) = namespace {
            middleware.insert("namespace".to_owned(), json!(namespace));
        }
        self.add_to_attribute("middlewares", middleware)
    }

    /// The middlewares.
    pub fn middlewares(&self) -> Vec<Value> {
        list(self.attribute("middlewares"))
    }

    /// Adds a target service.
    #[must_use]
    pub fn add_service(self, service: TraefikService) -> Self {
        self.add_to_attribute("services", Value::from(service))
    }

    /// The target services.
    pub fn services(&self) -> Vec<TraefikService> {
        parts(self.attribute("services"), TraefikService::from_value)
    }
}

/// A Traefik service port: a number, or a port name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraefikPort {
    /// A port number.
    Number(i64),
    /// A port name, or a numeric string (sent as a number when all digits).
    Name(String),
}

impl From<i64> for TraefikPort {
    fn from(port: i64) -> Self {
        Self::Number(port)
    }
}

impl From<&str> for TraefikPort {
    fn from(port: &str) -> Self {
        Self::Name(port.to_owned())
    }
}

impl TraefikService {
    /// A route target: the service and its port. A numeric port (`80`, `"80"`) is sent as an
    /// integer, since Traefik reads a quoted port as a port name.
    pub fn to(service: &str, port: impl Into<TraefikPort>) -> Self {
        let port = match port.into() {
            TraefikPort::Number(port) => json!(port),
            TraefikPort::Name(name) if !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()) => {
                json!(php::intval(&name))
            }
            TraefikPort::Name(name) => json!(name),
        };
        Self::new()
            .set_attribute("kind", "Service")
            .set_attribute("name", service)
            .set_attribute("port", port)
    }
}
