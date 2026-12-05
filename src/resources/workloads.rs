//! Pods and the workloads that run them.

use serde_json::{Map, Value, json};

use super::{parse_time, with_mixin};
use crate::data::{ExecResult, PodLogOptions};
use crate::kind::kinds::{CronJob, DaemonSet, Deployment, Job, Pod, ReplicaSet, ReplicationController, StatefulSet};
use crate::resource::LineStream;
use crate::types::{Container, ContainerStatus, PersistentVolumeClaimTemplate, Volume};
use crate::{Attributes, KubernetesError, Query, Resource, php};

with_mixin!(selectors: Deployment, DaemonSet, StatefulSet, ReplicaSet, Job);
with_mixin!(replicas: Deployment, StatefulSet, ReplicaSet, ReplicationController);
with_mixin!(template: Deployment, DaemonSet, StatefulSet, ReplicaSet, ReplicationController, Job);
with_mixin!(scale: Deployment, StatefulSet, ReplicaSet, ReplicationController);
with_mixin!(rollout_restart: Deployment, DaemonSet, StatefulSet);
with_mixin!(match_labels: Deployment, DaemonSet, ReplicaSet);

fn containers(value: Option<&Value>) -> Vec<Container> {
    crate::types::list(value)
        .into_iter()
        .map(Container::from_value)
        .collect()
}

fn statuses(value: Option<&Value>) -> Vec<ContainerStatus> {
    crate::types::list(value)
        .into_iter()
        .map(ContainerStatus::from_value)
        .collect()
}

impl Resource<Pod> {
    /// The pod's logs, as one string.
    ///
    /// # Errors
    ///
    /// As [`find`](Self::find).
    pub async fn logs(&self, options: Option<PodLogOptions>) -> Result<String, KubernetesError> {
        let options = options.unwrap_or_default();
        let response = self.send_get(self.subresource_path("log")?, options.to_query()).await?;
        Ok(response.text())
    }

    /// The pod's logs, line by line as they arrive (following by default). The stream ends
    /// when the container stops logging, the idle stream timeout passes, or you drop it.
    ///
    /// # Errors
    ///
    /// Opening the stream fails as [`find`](Self::find) does.
    pub async fn stream_logs(&self, options: Option<PodLogOptions>) -> Result<LineStream, KubernetesError> {
        let options = options.unwrap_or_else(PodLogOptions::following);
        self.open_lines(self.subresource_path("log")?, options.to_query()).await
    }

    /// Runs `command` in the pod over the `exec` WebSocket (`v4.channel.k8s.io`).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::WebSocket`] when the connection or the upgrade fails.
    pub async fn exec<S: AsRef<str>>(
        &self,
        command: impl IntoIterator<Item = S>,
        container: Option<&str>,
        tty: bool,
    ) -> Result<ExecResult, KubernetesError> {
        let path = self.exec_path(command, container, tty)?;
        self.cluster_for()?.execute(&path).await
    }

    /// The `exec` subresource path with its query (one `command` per argument).
    ///
    /// # Errors
    ///
    /// As [`resource_path`](Self::resource_path).
    pub fn exec_path<S: AsRef<str>>(
        &self,
        command: impl IntoIterator<Item = S>,
        container: Option<&str>,
        tty: bool,
    ) -> Result<String, KubernetesError> {
        let mut query = Query::new()
            .with("stdout", "true")
            .with("stderr", "true")
            .with("stdin", "false")
            .with("tty", if tty { "true" } else { "false" });
        if let Some(container) = container {
            query = query.with("container", container);
        }
        let mut query_string = query.to_query_string();
        for argument in command {
            query_string.push_str("&command=");
            query_string.push_str(&php::rawurlencode(argument.as_ref()));
        }
        Ok(format!("{}?{query_string}", self.subresource_path("exec")?))
    }

    /// Replaces `spec.containers`.
    #[must_use]
    pub fn set_containers(self, containers: impl IntoIterator<Item = Container>) -> Self {
        self.set_spec(
            "containers",
            Value::Array(containers.into_iter().map(Value::from).collect()),
        )
    }

    /// Replaces `spec.initContainers`.
    #[must_use]
    pub fn set_init_containers(self, containers: impl IntoIterator<Item = Container>) -> Self {
        self.set_spec(
            "initContainers",
            Value::Array(containers.into_iter().map(Value::from).collect()),
        )
    }

    /// `spec.containers`.
    pub fn containers(&self) -> Vec<Container> {
        containers(self.spec("containers"))
    }

    /// `spec.initContainers`.
    pub fn init_containers(&self) -> Vec<Container> {
        containers(self.spec("initContainers"))
    }

    /// Adds an image pull secret.
    #[must_use]
    pub fn add_image_pull_secret(self, name: &str) -> Self {
        self.add_to_spec("imagePullSecrets", json!({ "name": name }))
    }

    /// Adds image pull secrets.
    #[must_use]
    pub fn add_image_pull_secrets<S: AsRef<str>>(self, names: impl IntoIterator<Item = S>) -> Self {
        names
            .into_iter()
            .fold(self, |pod, name| pod.add_image_pull_secret(name.as_ref()))
    }

    /// `spec.imagePullSecrets`.
    pub fn image_pull_secrets(&self) -> Vec<Value> {
        self.list_at("spec.imagePullSecrets")
    }

    /// Adds a volume.
    #[must_use]
    pub fn add_volume(self, volume: Volume) -> Self {
        self.add_to_spec("volumes", Value::from(volume))
    }

    /// Adds volumes.
    #[must_use]
    pub fn add_volumes(self, volumes: impl IntoIterator<Item = Volume>) -> Self {
        volumes.into_iter().fold(self, Self::add_volume)
    }

    /// Replaces `spec.volumes`.
    #[must_use]
    pub fn set_volumes(self, volumes: impl IntoIterator<Item = Volume>) -> Self {
        self.set_spec("volumes", Value::Array(volumes.into_iter().map(Value::from).collect()))
    }

    /// `spec.volumes`.
    pub fn volumes(&self) -> Vec<Volume> {
        crate::types::list(self.spec("volumes"))
            .into_iter()
            .map(Volume::from_value)
            .collect()
    }

    /// `status.containerStatuses`.
    pub fn container_statuses(&self) -> Vec<ContainerStatus> {
        statuses(self.status("containerStatuses"))
    }

    /// `status.initContainerStatuses`.
    pub fn init_container_statuses(&self) -> Vec<ContainerStatus> {
        statuses(self.status("initContainerStatuses"))
    }

    /// The status of the container `name`.
    pub fn container_status(&self, name: &str) -> Option<ContainerStatus> {
        self.container_statuses()
            .into_iter()
            .find(|status| status.name() == Some(name))
    }

    /// The status of the init container `name`.
    pub fn init_container_status(&self, name: &str) -> Option<ContainerStatus> {
        self.init_container_statuses()
            .into_iter()
            .find(|status| status.name() == Some(name))
    }

    /// Whether every container is ready.
    pub fn containers_ready(&self) -> bool {
        self.container_statuses().iter().all(ContainerStatus::is_ready)
    }

    /// Whether every init container is ready.
    pub fn init_containers_ready(&self) -> bool {
        self.init_container_statuses().iter().all(ContainerStatus::is_ready)
    }

    /// `status.qosClass` (`BestEffort` when unset).
    pub fn qos(&self) -> String {
        self.string_at("status.qosClass")
            .unwrap_or_else(|| "BestEffort".to_owned())
    }

    /// `status.message`.
    pub fn status_message(&self) -> Option<String> {
        self.string_at("status.message")
    }

    /// Whether the pod is `Running`.
    pub fn is_running(&self) -> bool {
        self.status_phase_is("Running")
    }

    /// Whether the pod `Succeeded`.
    pub fn is_successful(&self) -> bool {
        self.status_phase_is("Succeeded")
    }

    /// Whether the pod `Failed`.
    pub fn has_failed(&self) -> bool {
        self.status_phase_is("Failed")
    }
}

impl Resource<Deployment> {
    /// Sets `spec.strategy`: `RollingUpdate` (with its surge limits) or `Recreate`.
    #[must_use]
    pub fn set_update_strategy(self, strategy: &str, max_unavailable: &str, max_surge: &str) -> Self {
        let mut deployment = self.remove_attribute("spec.strategy");
        if strategy == "RollingUpdate" {
            deployment = deployment
                .set_spec("strategy.rollingUpdate.maxUnavailable", max_unavailable)
                .set_spec("strategy.rollingUpdate.maxSurge", max_surge);
        }
        deployment.set_spec("strategy.type", strategy)
    }

    /// `spec.strategy`.
    pub fn update_strategy(&self) -> Map<String, Value> {
        self.map_at("spec.strategy")
    }

    /// `status.conditions`.
    pub fn conditions(&self) -> Vec<Value> {
        self.list_at("status.conditions")
    }

    /// Sets `spec.minReadySeconds`.
    #[must_use]
    pub fn set_min_ready_seconds(self, seconds: i64) -> Self {
        self.set_spec("minReadySeconds", seconds)
    }

    /// `spec.minReadySeconds`.
    pub fn min_ready_seconds(&self) -> i64 {
        self.int_at("spec.minReadySeconds", 0)
    }

    /// `status.availableReplicas`.
    pub fn available_replicas_count(&self) -> i64 {
        self.int_at("status.availableReplicas", 0)
    }

    /// `status.readyReplicas`.
    pub fn ready_replicas_count(&self) -> i64 {
        self.int_at("status.readyReplicas", 0)
    }

    /// `status.replicas`.
    pub fn desired_replicas_count(&self) -> i64 {
        self.int_at("status.replicas", 0)
    }

    /// `status.unavailableReplicas`.
    pub fn unavailable_replicas_count(&self) -> i64 {
        self.int_at("status.unavailableReplicas", 0)
    }
}

impl Resource<DaemonSet> {
    /// Sets `spec.updateStrategy`: `RollingUpdate` (with `maxUnavailable`) or `OnDelete`.
    #[must_use]
    pub fn set_update_strategy(self, strategy: &str, max_unavailable: &str) -> Self {
        let mut daemon_set = self.remove_attribute("spec.updateStrategy");
        if strategy == "RollingUpdate" {
            daemon_set = daemon_set.set_spec("updateStrategy.rollingUpdate.maxUnavailable", max_unavailable);
        }
        daemon_set.set_spec("updateStrategy.type", strategy)
    }

    /// `spec.updateStrategy`.
    pub fn update_strategy(&self) -> Map<String, Value> {
        self.map_at("spec.updateStrategy")
    }

    /// `status.desiredNumberScheduled`.
    pub fn desired_number_scheduled(&self) -> i64 {
        self.int_at("status.desiredNumberScheduled", 0)
    }

    /// `status.currentNumberScheduled`.
    pub fn current_number_scheduled(&self) -> i64 {
        self.int_at("status.currentNumberScheduled", 0)
    }

    /// `status.numberReady`.
    pub fn number_ready(&self) -> i64 {
        self.int_at("status.numberReady", 0)
    }

    /// `status.numberAvailable`.
    pub fn number_available(&self) -> i64 {
        self.int_at("status.numberAvailable", 0)
    }
}

impl Resource<StatefulSet> {
    /// Sets `spec.serviceName`.
    #[must_use]
    pub fn set_service_name(self, service_name: &str) -> Self {
        self.set_spec("serviceName", service_name)
    }

    /// `spec.serviceName`.
    pub fn service_name(&self) -> Option<String> {
        self.string_at("spec.serviceName")
    }

    /// Replaces `spec.volumeClaimTemplates`.
    #[must_use]
    pub fn set_volume_claim_templates(
        self,
        templates: impl IntoIterator<Item = PersistentVolumeClaimTemplate>,
    ) -> Self {
        self.set_spec(
            "volumeClaimTemplates",
            Value::Array(templates.into_iter().map(Value::from).collect()),
        )
    }

    /// `spec.volumeClaimTemplates`.
    pub fn volume_claim_templates(&self) -> Vec<PersistentVolumeClaimTemplate> {
        crate::types::list(self.spec("volumeClaimTemplates"))
            .into_iter()
            .map(PersistentVolumeClaimTemplate::from_value)
            .collect()
    }

    /// `status.readyReplicas`.
    pub fn ready_replicas_count(&self) -> i64 {
        self.int_at("status.readyReplicas", 0)
    }

    /// `status.currentReplicas`.
    pub fn current_replicas_count(&self) -> i64 {
        self.int_at("status.currentReplicas", 0)
    }

    /// `status.updatedReplicas`.
    pub fn updated_replicas_count(&self) -> i64 {
        self.int_at("status.updatedReplicas", 0)
    }
}

impl Resource<ReplicaSet> {
    /// `status.readyReplicas`.
    pub fn ready_replicas_count(&self) -> i64 {
        self.int_at("status.readyReplicas", 0)
    }

    /// `status.availableReplicas`.
    pub fn available_replicas_count(&self) -> i64 {
        self.int_at("status.availableReplicas", 0)
    }

    /// `status.fullyLabeledReplicas`.
    pub fn fully_labeled_replicas_count(&self) -> i64 {
        self.int_at("status.fullyLabeledReplicas", 0)
    }
}

impl Resource<ReplicationController> {
    /// Sets the flat `spec.selector` label map; an empty map is `{}` (all pods).
    #[must_use]
    pub fn set_pods_selectors<N: Into<String>, V: Into<String>>(
        self,
        selector: impl IntoIterator<Item = (N, V)>,
    ) -> Self {
        let map: Map<String, Value> = selector
            .into_iter()
            .map(|(name, value)| (name.into(), Value::String(value.into())))
            .collect();
        self.set_spec("selector", map)
    }

    /// `spec.selector`.
    pub fn pods_selectors(&self) -> Map<String, Value> {
        self.map_at("spec.selector")
    }

    /// `status.readyReplicas`.
    pub fn ready_replicas_count(&self) -> i64 {
        self.int_at("status.readyReplicas", 0)
    }

    /// `status.availableReplicas`.
    pub fn available_replicas_count(&self) -> i64 {
        self.int_at("status.availableReplicas", 0)
    }
}

impl Resource<Job> {
    /// Sets `spec.ttlSecondsAfterFinished` (100 in the PHP twin's default).
    #[must_use]
    pub fn set_ttl(self, ttl: i64) -> Self {
        self.set_spec("ttlSecondsAfterFinished", ttl)
    }

    /// `spec.ttlSecondsAfterFinished`.
    pub fn ttl(&self) -> Option<i64> {
        self.spec("ttlSecondsAfterFinished").and_then(Value::as_i64)
    }

    /// The selector of the job's pods: `job-name=<name>`.
    ///
    /// # Errors
    ///
    /// [`KubernetesError::MissingName`] for an unnamed job.
    pub fn pods_selectors(&self) -> Result<Map<String, Value>, KubernetesError> {
        let name = self.name().ok_or(KubernetesError::MissingName)?;
        let mut selector = Map::new();
        selector.insert("job-name".to_owned(), Value::String(name.to_owned()));
        Ok(selector)
    }

    /// `status.active`.
    pub fn active_pods_count(&self) -> i64 {
        self.int_at("status.active", 0)
    }

    /// `status.failed`.
    pub fn failed_pods_count(&self) -> i64 {
        self.int_at("status.failed", 0)
    }

    /// `status.succeeded`.
    pub fn succeeded_pods_count(&self) -> i64 {
        self.int_at("status.succeeded", 0)
    }

    /// `status.startTime`.
    pub fn start_time(&self) -> Option<laravel::time::Timestamp> {
        self.status("startTime").and_then(Value::as_str).and_then(parse_time)
    }

    /// `status.completionTime`.
    pub fn completion_time(&self) -> Option<laravel::time::Timestamp> {
        self.status("completionTime")
            .and_then(Value::as_str)
            .and_then(parse_time)
    }

    /// Seconds from start to completion (to now while it runs; 0 before it starts).
    pub fn duration_in_seconds(&self) -> i64 {
        let Some(start) = self.start_time() else {
            return 0;
        };
        let end = self.completion_time().unwrap_or_else(crate::support::now);
        end.duration_since(start).as_secs()
    }

    /// `status.message`.
    pub fn status_message(&self) -> Option<String> {
        self.string_at("status.message")
    }

    /// Whether the job has a completion time.
    pub fn has_completed(&self) -> bool {
        self.completion_time().is_some()
    }
}

impl Resource<CronJob> {
    /// Sets `spec.schedule`.
    #[must_use]
    pub fn set_schedule(self, schedule: &str) -> Self {
        self.set_spec("schedule", schedule)
    }

    /// `spec.schedule`.
    pub fn schedule(&self) -> Option<String> {
        self.string_at("spec.schedule")
    }

    /// Sets `spec.suspend`.
    #[must_use]
    pub fn suspend(self, suspend: bool) -> Self {
        self.set_spec("suspend", suspend)
    }

    /// `spec.suspend`.
    pub fn is_suspended(&self) -> bool {
        self.spec("suspend").is_some_and(php::truthy)
    }

    /// Sets `spec.concurrencyPolicy` (`Allow`, `Forbid`, `Replace`).
    #[must_use]
    pub fn set_concurrency_policy(self, policy: &str) -> Self {
        self.set_spec("concurrencyPolicy", policy)
    }

    /// `spec.concurrencyPolicy` (`Allow` when unset).
    pub fn concurrency_policy(&self) -> String {
        self.string_at("spec.concurrencyPolicy")
            .unwrap_or_else(|| "Allow".to_owned())
    }

    /// Sets `spec.successfulJobsHistoryLimit`.
    #[must_use]
    pub fn set_successful_jobs_history_limit(self, limit: i64) -> Self {
        self.set_spec("successfulJobsHistoryLimit", limit)
    }

    /// `spec.successfulJobsHistoryLimit` (3 when unset).
    pub fn successful_jobs_history_limit(&self) -> i64 {
        self.int_at("spec.successfulJobsHistoryLimit", 3)
    }

    /// Sets `spec.failedJobsHistoryLimit`.
    #[must_use]
    pub fn set_failed_jobs_history_limit(self, limit: i64) -> Self {
        self.set_spec("failedJobsHistoryLimit", limit)
    }

    /// `spec.failedJobsHistoryLimit` (1 when unset).
    pub fn failed_jobs_history_limit(&self) -> i64 {
        self.int_at("spec.failedJobsHistoryLimit", 1)
    }

    /// Uses the job's `metadata` and `spec` as the job template.
    #[must_use]
    pub fn set_job_template(self, job: &Resource<Job>) -> Self {
        self.set_spec("jobTemplate", super::template_of(job.to_value()))
    }

    /// The job template, as a job.
    pub fn job_template(&self) -> Resource<Job> {
        Resource::from_value(self.spec("jobTemplate").cloned().unwrap_or(Value::Null))
    }

    /// `status.lastScheduleTime`.
    pub fn last_schedule_time(&self) -> Option<laravel::time::Timestamp> {
        self.status("lastScheduleTime")
            .and_then(Value::as_str)
            .and_then(parse_time)
    }

    /// `status.lastSuccessfulTime`.
    pub fn last_successful_time(&self) -> Option<laravel::time::Timestamp> {
        self.status("lastSuccessfulTime")
            .and_then(Value::as_str)
            .and_then(parse_time)
    }
}
