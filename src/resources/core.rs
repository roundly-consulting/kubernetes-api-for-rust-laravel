//! Config, secrets, services, accounts, storage, networking and cluster objects.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use http::Method;
use serde_json::{Map, Value, json};

use super::{parse_time, with_mixin};
use crate::data::ServiceAccountToken;
use crate::kind::Kind;
use crate::kind::kinds::{
    ConfigMap, Endpoints, Event, HorizontalPodAutoscaler, Ingress, LimitRange, Namespace, NetworkPolicy, Node,
    PersistentVolume, PersistentVolumeClaim, ResourceQuota, Secret, Service, ServiceAccount, StorageClass,
};
use crate::transport::ApiRequest;
use crate::types::{Port, strings};
use crate::{Attributes, KubernetesError, Query, Resource, TokenRequestProblem, php};

with_mixin!(selectors: Service, PersistentVolumeClaim);
with_mixin!(storage: PersistentVolume, PersistentVolumeClaim);

/// The kinds a `TokenRequest` can bind a token to.
pub const TOKEN_BINDABLE_KINDS: [&str; 3] = ["Pod", "Secret", "Node"];

/// The shortest lifetime the apiserver accepts for a `TokenRequest`.
pub const MIN_TOKEN_EXPIRATION_SECONDS: i64 = 600;

/// The `PersistentVolumeSource` fields, set inline in `spec`.
pub const VOLUME_SOURCES: [&str; 22] = [
    "awsElasticBlockStore",
    "azureDisk",
    "azureFile",
    "cephfs",
    "cinder",
    "csi",
    "fc",
    "flexVolume",
    "flocker",
    "gcePersistentDisk",
    "glusterfs",
    "hostPath",
    "iscsi",
    "local",
    "nfs",
    "photonPersistentDisk",
    "portworxVolume",
    "quobyte",
    "rbd",
    "scaleIO",
    "storageos",
    "vsphereVolume",
];

fn string_map<N: Into<String>, V: Into<String>>(entries: impl IntoIterator<Item = (N, V)>) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(name, value)| (name.into(), Value::String(value.into())))
        .collect()
}

impl Resource<ConfigMap> {
    /// `data`.
    pub fn data(&self) -> Map<String, Value> {
        self.map_at("data")
    }

    /// One `data` entry.
    pub fn data_value(&self, key: &str) -> Option<String> {
        self.data().get(key).and_then(php::scalar_to_string)
    }

    /// Replaces `data`; an empty map removes the field.
    #[must_use]
    pub fn set_data<N: Into<String>, V: Into<String>>(self, data: impl IntoIterator<Item = (N, V)>) -> Self {
        let data = string_map(data);
        if data.is_empty() {
            self.remove_attribute("data")
        } else {
            self.set_attribute("data", data)
        }
    }

    /// Sets one `data` entry.
    #[must_use]
    pub fn add_data(self, name: &str, value: &str) -> Self {
        let mut data = self.data();
        data.insert(name.to_owned(), Value::String(value.to_owned()));
        self.set_attribute("data", data)
    }

    /// Removes one `data` entry (the field goes with the last one).
    #[must_use]
    pub fn remove_data(self, name: &str) -> Self {
        let mut data = self.data();
        data.shift_remove(name);
        if data.is_empty() {
            self.remove_attribute("data")
        } else {
            self.set_attribute("data", data)
        }
    }
}

/// PHP's strict `base64_decode`: whitespace skipped, padding optional.
fn decode_base64(value: &str) -> Option<Vec<u8>> {
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let compact: String = value
        .chars()
        .filter(|character| !matches!(character, ' ' | '\t' | '\n' | '\r'))
        .collect();
    LENIENT.decode(compact).ok()
}

impl Resource<Secret> {
    /// The decoded `data` (keys are file names, never dotted paths); a value that isn't
    /// valid base64 comes back as stored.
    pub fn data(&self) -> BTreeMap<String, Vec<u8>> {
        self.map_at("data")
            .into_iter()
            .map(|(key, value)| {
                let value = match &value {
                    Value::String(_) | Value::Number(_) | Value::Bool(_) => {
                        php::scalar_to_string(&value).unwrap_or_default()
                    }
                    _ => String::new(),
                };
                let decoded = decode_base64(&value).unwrap_or_else(|| value.into_bytes());
                (key, decoded)
            })
            .collect()
    }

    /// One decoded `data` value.
    pub fn data_value(&self, key: &str) -> Option<Vec<u8>> {
        self.data().remove(key)
    }

    /// Replaces `data`, base64-encoding each value; an empty map removes the field.
    #[must_use]
    pub fn set_data<N: Into<String>, V: AsRef<[u8]>>(self, data: impl IntoIterator<Item = (N, V)>) -> Self {
        let data: Map<String, Value> = data
            .into_iter()
            .map(|(name, value)| (name.into(), Value::String(STANDARD.encode(value))))
            .collect();
        if data.is_empty() {
            self.remove_attribute("data")
        } else {
            self.set_attribute("data", data)
        }
    }

    /// Sets one `data` entry (base64-encoded).
    #[must_use]
    pub fn add_data(self, name: &str, value: impl AsRef<[u8]>) -> Self {
        let mut data = self.map_at("data");
        data.insert(name.to_owned(), Value::String(STANDARD.encode(value)));
        self.set_attribute("data", data)
    }

    /// Removes one `data` entry (the field goes with the last one).
    #[must_use]
    pub fn remove_data(self, name: &str) -> Self {
        let mut data = self.map_at("data");
        data.shift_remove(name);
        if data.is_empty() {
            self.remove_attribute("data")
        } else {
            self.set_attribute("data", data)
        }
    }

    /// Sets `type` (`Opaque`, `kubernetes.io/tls`, …).
    #[must_use]
    pub fn set_type(self, secret_type: &str) -> Self {
        self.set_attribute("type", secret_type)
    }

    /// `type`.
    pub fn secret_type(&self) -> Option<String> {
        self.string_at("type")
    }

    /// A `kubernetes.io/tls` secret from a PEM certificate and private key.
    #[must_use]
    pub fn as_tls_certificate(self, certificate: &str, private_key: &str) -> Self {
        let secret = self.set_type("kubernetes.io/tls");
        let mut data = secret.map_at("data");
        data.insert("tls.crt".to_owned(), Value::String(STANDARD.encode(certificate)));
        data.insert("tls.key".to_owned(), Value::String(STANDARD.encode(private_key)));
        secret.set_attribute("data", data)
    }
}

impl Resource<Service> {
    /// `<name>.<namespace>.svc.cluster.local`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::MissingName`] for an unnamed service.
    pub fn cluster_dns(&self) -> Result<String, KubernetesError> {
        let name = self.name().ok_or(KubernetesError::MissingName)?;
        Ok(format!("{name}.{}.svc.cluster.local", self.namespace()))
    }

    /// Sets `spec.type` (`ClusterIP`, `NodePort`, `LoadBalancer`).
    #[must_use]
    pub fn set_type(self, service_type: &str) -> Self {
        self.set_spec("type", service_type)
    }

    /// `spec.type` (`ClusterIP` when unset).
    pub fn service_type(&self) -> String {
        self.string_at("spec.type").unwrap_or_else(|| "ClusterIP".to_owned())
    }

    /// `externalTrafficPolicy: Local`.
    #[must_use]
    pub fn use_local_traffic_policy(self) -> Self {
        self.set_spec("externalTrafficPolicy", "Local")
    }

    /// `externalTrafficPolicy: Cluster`.
    #[must_use]
    pub fn use_cluster_traffic_policy(self) -> Self {
        self.set_spec("externalTrafficPolicy", "Cluster")
    }

    /// `spec.externalTrafficPolicy` (`Cluster` when unset).
    pub fn traffic_policy(&self) -> String {
        self.string_at("spec.externalTrafficPolicy")
            .unwrap_or_else(|| "Cluster".to_owned())
    }

    /// `spec.ports`.
    pub fn ports(&self) -> Vec<Port> {
        self.list_at("spec.ports").into_iter().map(Port::from_value).collect()
    }

    /// Replaces `spec.ports`.
    #[must_use]
    pub fn set_ports(self, ports: impl IntoIterator<Item = Port>) -> Self {
        self.set_spec("ports", Value::Array(ports.into_iter().map(Value::from).collect()))
    }

    /// Adds a port.
    #[must_use]
    pub fn add_port(self, port: Port) -> Self {
        self.add_to_spec("ports", Value::from(port))
    }

    /// Adds ports.
    #[must_use]
    pub fn add_ports(self, ports: impl IntoIterator<Item = Port>) -> Self {
        ports.into_iter().fold(self, Self::add_port)
    }
}

impl Resource<ServiceAccount> {
    /// Adds a secret reference.
    #[must_use]
    pub fn add_secret(self, name: &str) -> Self {
        self.add_to_attribute("secrets", json!({ "name": name }))
    }

    /// `secrets`.
    pub fn secrets(&self) -> Vec<Value> {
        self.list_at("secrets")
    }

    /// Adds an image pull secret.
    #[must_use]
    pub fn add_image_pull_secret(self, name: &str) -> Self {
        self.add_to_attribute("imagePullSecrets", json!({ "name": name }))
    }

    /// `imagePullSecrets`.
    pub fn image_pull_secrets(&self) -> Vec<Value> {
        self.list_at("imagePullSecrets")
    }

    /// Sets `automountServiceAccountToken`.
    #[must_use]
    pub fn set_automount_service_account_token(self, automount: bool) -> Self {
        self.set_attribute("automountServiceAccountToken", automount)
    }

    /// `automountServiceAccountToken`.
    pub fn automount_service_account_token(&self) -> Option<bool> {
        self.attribute("automountServiceAccountToken").and_then(Value::as_bool)
    }

    /// Mints a short-lived token through the `token` subresource (`kubectl create token`).
    /// Only the fields given are sent; `bound_to` binds the token to an existing Pod, Secret
    /// or Node. A failure is always body-free (`HTTP 403 Forbidden`).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::TokenRequest`] for an unnamed account, a dry run, a lifetime under
    /// 600 seconds, a blank audience or an unbindable object; [`KubernetesError::Api`] when
    /// the apiserver refuses.
    pub async fn request_token<B: Kind, S: AsRef<str>>(
        &self,
        expiration_seconds: Option<i64>,
        audiences: impl IntoIterator<Item = S>,
        bound_to: Option<&Resource<B>>,
    ) -> Result<ServiceAccountToken, KubernetesError> {
        if self.name().is_none_or(str::is_empty) {
            return Err(KubernetesError::TokenRequest(TokenRequestProblem::Unnamed));
        }
        if self.dry_run {
            return Err(KubernetesError::TokenRequest(TokenRequestProblem::DryRun));
        }
        let mut spec = Map::new();
        let mut list = Vec::new();
        for audience in audiences {
            let audience = audience.as_ref();
            if php::trim(audience).is_empty() {
                return Err(KubernetesError::TokenRequest(TokenRequestProblem::BlankAudience));
            }
            list.push(Value::String(audience.to_owned()));
        }
        if !list.is_empty() {
            spec.insert("audiences".to_owned(), Value::Array(list));
        }
        if let Some(seconds) = expiration_seconds {
            if seconds < MIN_TOKEN_EXPIRATION_SECONDS {
                return Err(KubernetesError::TokenRequest(TokenRequestProblem::TooShort {
                    given: seconds,
                }));
            }
            spec.insert("expirationSeconds".to_owned(), json!(seconds));
        }
        if let Some(object) = bound_to {
            spec.insert("boundObjectRef".to_owned(), token_binding(object)?);
        }
        let payload = json!({
            "apiVersion": "authentication.k8s.io/v1",
            "kind": "TokenRequest",
            "spec": spec,
        });
        let cluster = self.cluster_for()?.clone().with_redacted_errors();
        let request = ApiRequest::new(
            Method::POST,
            self.subresource_path("token")?,
            Query::new(),
            php::json_encode(&payload, false),
        )
        .content_type("application/json");
        let response = cluster.send(request).await?;
        ServiceAccountToken::from_response(&response)
    }
}

fn token_binding<B: Kind>(object: &Resource<B>) -> Result<Value, KubernetesError> {
    let kind = object.kind();
    if !TOKEN_BINDABLE_KINDS.contains(&kind.as_str()) {
        return Err(KubernetesError::TokenRequest(TokenRequestProblem::UnbindableKind {
            kind,
        }));
    }
    let name = object.name().filter(|name| !name.is_empty());
    let uid = object.attribute_str("metadata.uid").filter(|uid| !uid.is_empty());
    let (Some(name), Some(uid)) = (name, uid) else {
        return Err(KubernetesError::TokenRequest(TokenRequestProblem::UnresolvedObject {
            kind,
        }));
    };
    Ok(json!({ "kind": kind, "apiVersion": object.api_version(), "name": name, "uid": uid }))
}

impl Resource<Endpoints> {
    /// `subsets`.
    pub fn subsets(&self) -> Vec<Value> {
        self.list_at("subsets")
    }

    /// One subset (an empty object when missing).
    pub fn subset(&self, index: usize) -> Value {
        match self.subsets().into_iter().nth(index) {
            Some(subset @ Value::Object(_)) => subset,
            Some(Value::Array(items)) => Value::Array(items),
            _ => Value::Array(Vec::new()),
        }
    }

    /// Every subset's address IPs.
    pub fn ready_addresses(&self) -> Vec<String> {
        self.subsets()
            .iter()
            .flat_map(|subset| crate::types::list(subset.get("addresses")))
            .filter_map(|address| address.get("ip").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }

    /// Every subset's integer ports.
    pub fn ports(&self) -> Vec<i64> {
        self.subsets()
            .iter()
            .flat_map(|subset| crate::types::list(subset.get("ports")))
            .filter_map(|port| port.get("port").and_then(Value::as_i64))
            .collect()
    }
}

impl Resource<Event> {
    /// `reason`.
    pub fn reason(&self) -> Option<String> {
        self.string_at("reason")
    }

    /// `message`.
    pub fn message(&self) -> Option<String> {
        self.string_at("message")
    }

    /// `type` (`Normal`, `Warning`).
    pub fn event_type(&self) -> Option<String> {
        self.string_at("type")
    }

    /// `count`.
    pub fn count(&self) -> i64 {
        self.int_at("count", 0)
    }

    /// `involvedObject`.
    pub fn involved_object(&self) -> Map<String, Value> {
        self.map_at("involvedObject")
    }

    /// A `Warning` event.
    pub fn is_warning(&self) -> bool {
        self.event_type().as_deref() == Some("Warning")
    }

    /// A `Normal` event.
    pub fn is_normal(&self) -> bool {
        self.event_type().as_deref() == Some("Normal")
    }

    /// `firstTimestamp`.
    pub fn first_timestamp(&self) -> Option<laravel::time::Timestamp> {
        self.attribute_str("firstTimestamp").and_then(parse_time)
    }

    /// `lastTimestamp`.
    pub fn last_timestamp(&self) -> Option<laravel::time::Timestamp> {
        self.attribute_str("lastTimestamp").and_then(parse_time)
    }
}

impl Resource<HorizontalPodAutoscaler> {
    /// Sets `spec.scaleTargetRef` (`apps/v1` by default in PHP).
    #[must_use]
    pub fn set_scale_target_ref(self, kind: &str, name: &str, api_version: &str) -> Self {
        self.set_spec(
            "scaleTargetRef",
            json!({ "apiVersion": api_version, "kind": kind, "name": name }),
        )
    }

    /// `spec.scaleTargetRef`.
    pub fn scale_target_ref(&self) -> Map<String, Value> {
        self.map_at("spec.scaleTargetRef")
    }

    /// Sets `spec.minReplicas`.
    #[must_use]
    pub fn set_min_replicas(self, min: i64) -> Self {
        self.set_spec("minReplicas", min)
    }

    /// `spec.minReplicas` (1 when unset).
    pub fn min_replicas(&self) -> i64 {
        self.int_at("spec.minReplicas", 1)
    }

    /// Sets `spec.maxReplicas`.
    #[must_use]
    pub fn set_max_replicas(self, max: i64) -> Self {
        self.set_spec("maxReplicas", max)
    }

    /// `spec.maxReplicas`.
    pub fn max_replicas(&self) -> i64 {
        self.int_at("spec.maxReplicas", 0)
    }

    /// `status.currentReplicas`.
    pub fn current_replicas(&self) -> i64 {
        self.int_at("status.currentReplicas", 0)
    }

    /// `status.desiredReplicas`.
    pub fn desired_replicas(&self) -> i64 {
        self.int_at("status.desiredReplicas", 0)
    }
}

impl Resource<Ingress> {
    /// Sets `spec.ingressClassName`.
    #[must_use]
    pub fn set_ingress_class_name(self, class_name: &str) -> Self {
        self.set_spec("ingressClassName", class_name)
    }

    /// `spec.ingressClassName`.
    pub fn ingress_class_name(&self) -> Option<String> {
        self.string_at("spec.ingressClassName")
    }

    /// Adds a rule routing `host` + `path` to a service port (`path_type`: `Prefix` by default
    /// in PHP).
    #[must_use]
    pub fn add_rule(self, host: &str, path: &str, service_name: &str, service_port: i64, path_type: &str) -> Self {
        self.add_to_spec(
            "rules",
            json!({
                "host": host,
                "http": { "paths": [{
                    "path": path,
                    "pathType": path_type,
                    "backend": { "service": { "name": service_name, "port": { "number": service_port } } },
                }] },
            }),
        )
    }

    /// `spec.rules`.
    pub fn rules(&self) -> Vec<Value> {
        self.list_at("spec.rules")
    }

    /// Adds a TLS entry.
    #[must_use]
    pub fn add_tls<S: Into<String>>(self, hosts: impl IntoIterator<Item = S>, secret_name: &str) -> Self {
        self.add_to_spec("tls", json!({ "hosts": strings(hosts), "secretName": secret_name }))
    }

    /// `spec.tls`.
    pub fn tls(&self) -> Vec<Value> {
        self.list_at("spec.tls")
    }

    /// `status.loadBalancer.ingress`.
    pub fn load_balancer_ingress(&self) -> Vec<Value> {
        self.list_at("status.loadBalancer.ingress")
    }
}

impl Resource<Namespace> {
    /// Whether the namespace is `Active`.
    pub fn is_active(&self) -> bool {
        self.status_phase_is("Active")
    }

    /// Whether the namespace is `Terminating`.
    pub fn is_terminating(&self) -> bool {
        self.status_phase_is("Terminating")
    }
}

impl Resource<LimitRange> {
    /// Adds a limit.
    #[must_use]
    pub fn add_limit(self, limit: Value) -> Self {
        self.add_to_spec("limits", limit)
    }

    /// `spec.limits`.
    pub fn limits(&self) -> Vec<Value> {
        self.list_at("spec.limits")
    }
}

impl Resource<NetworkPolicy> {
    /// Sets `spec.podSelector.matchLabels`; an empty map selects every pod (`{}`).
    #[must_use]
    pub fn set_pod_selector<N: Into<String>, V: Into<String>>(self, labels: impl IntoIterator<Item = (N, V)>) -> Self {
        let labels = string_map(labels);
        if labels.is_empty() {
            self.set_spec("podSelector", labels)
        } else {
            self.set_spec("podSelector.matchLabels", labels)
        }
    }

    /// `spec.podSelector.matchLabels`.
    pub fn pod_selector(&self) -> Map<String, Value> {
        self.map_at("spec.podSelector.matchLabels")
    }

    /// Sets `spec.policyTypes`.
    #[must_use]
    pub fn set_policy_types<S: Into<String>>(self, types: impl IntoIterator<Item = S>) -> Self {
        self.set_spec("policyTypes", strings(types))
    }

    /// `spec.policyTypes`.
    pub fn policy_types(&self) -> Vec<Value> {
        self.list_at("spec.policyTypes")
    }

    /// Adds an ingress rule.
    #[must_use]
    pub fn add_ingress_rule(self, rule: Value) -> Self {
        self.add_to_spec("ingress", rule)
    }

    /// Adds an egress rule.
    #[must_use]
    pub fn add_egress_rule(self, rule: Value) -> Self {
        self.add_to_spec("egress", rule)
    }
}

impl Resource<Node> {
    /// `status.nodeInfo`.
    pub fn info(&self) -> Map<String, Value> {
        self.map_at("status.nodeInfo")
    }

    /// `status.images`.
    pub fn images(&self) -> Vec<Value> {
        self.list_at("status.images")
    }

    /// `status.capacity`.
    pub fn capacity(&self) -> Map<String, Value> {
        self.map_at("status.capacity")
    }

    /// `status.allocatable`.
    pub fn allocatable_info(&self) -> Map<String, Value> {
        self.map_at("status.allocatable")
    }
}

impl Resource<PersistentVolume> {
    /// Sets the volume source (`nfs`, `csi`, …), replacing any other.
    #[must_use]
    pub fn set_source(self, name: &str, parameters: Value) -> Self {
        let volume = VOLUME_SOURCES
            .iter()
            .filter(|source| **source != name)
            .fold(self, |volume, source| volume.remove_spec(source));
        volume.set_spec(name, parameters)
    }

    /// One source's parameters.
    pub fn source(&self, name: &str) -> Option<&Value> {
        self.spec(name)
    }

    /// The source set on the volume, keyed by its type (`{"csi": {...}}`).
    pub fn sources(&self) -> Option<Map<String, Value>> {
        let spec = self.map_at("spec");
        let sources: Map<String, Value> = spec
            .into_iter()
            .filter(|(key, _)| VOLUME_SOURCES.contains(&key.as_str()))
            .collect();
        (!sources.is_empty()).then_some(sources)
    }

    /// Sets `spec.capacity.storage` (`size` + `measure`).
    #[must_use]
    pub fn set_capacity(self, size: i64, measure: &str) -> Self {
        self.set_spec("capacity.storage", format!("{size}{measure}"))
    }

    /// `spec.capacity.storage`.
    pub fn capacity(&self) -> Option<String> {
        self.string_at("spec.capacity.storage")
    }

    /// Sets `spec.mountOptions`.
    #[must_use]
    pub fn set_mount_options<S: Into<String>>(self, options: impl IntoIterator<Item = S>) -> Self {
        self.set_spec("mountOptions", strings(options))
    }

    /// `spec.mountOptions`.
    pub fn mount_options(&self) -> Vec<Value> {
        self.list_at("spec.mountOptions")
    }
}

impl Resource<PersistentVolumeClaim> {
    /// Sets `spec.resources.requests.storage`.
    #[must_use]
    pub fn set_capacity(self, size: i64, measure: &str) -> Self {
        self.set_spec("resources.requests.storage", format!("{size}{measure}"))
    }

    /// `spec.resources.requests.storage`.
    pub fn capacity(&self) -> Option<String> {
        self.string_at("spec.resources.requests.storage")
    }
}

impl Resource<ResourceQuota> {
    /// Sets `spec.hard`.
    #[must_use]
    pub fn set_hard<N: Into<String>, V: Into<String>>(self, hard: impl IntoIterator<Item = (N, V)>) -> Self {
        self.set_spec("hard", string_map(hard))
    }

    /// `spec.hard`.
    pub fn hard(&self) -> Map<String, Value> {
        self.map_at("spec.hard")
    }

    /// `status.used`.
    pub fn used(&self) -> Map<String, Value> {
        self.map_at("status.used")
    }
}

impl Resource<StorageClass> {
    /// Sets `mountOptions`.
    #[must_use]
    pub fn set_mount_options<S: Into<String>>(self, options: impl IntoIterator<Item = S>) -> Self {
        self.set_attribute("mountOptions", strings(options))
    }

    /// `mountOptions`.
    pub fn mount_options(&self) -> Vec<Value> {
        self.list_at("mountOptions")
    }

    /// Sets `parameters`.
    #[must_use]
    pub fn set_parameters<N: Into<String>, V: Into<String>>(
        self,
        parameters: impl IntoIterator<Item = (N, V)>,
    ) -> Self {
        self.set_attribute("parameters", string_map(parameters))
    }

    /// `parameters`.
    pub fn parameters(&self) -> Map<String, Value> {
        self.map_at("parameters")
    }
}
