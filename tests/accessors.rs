//! The typed getters and setters on every kind and part, round-tripped through attributes.

use kubernetes_api_for_rust_laravel::kinds::*;
use kubernetes_api_for_rust_laravel::types::{
    Container, ContainerStatus, PersistentVolumeClaimTemplate, Probe, TraefikRoute, TraefikService, Volume, VolumeMount,
};
use kubernetes_api_for_rust_laravel::{Attributes, Resource};
use serde_json::{Map, Value, json};

fn from<K: kubernetes_api_for_rust_laravel::Kind>(value: Value) -> Resource<K> {
    Resource::from_value(value)
}

#[test]
fn core_kinds() {
    let map = Resource::<ConfigMap>::new()
        .set_data([("a", "1"), ("b", "2")])
        .remove_data("a");
    assert_eq!(map.data_value("b").as_deref(), Some("2"));
    assert!(map.clone().remove_data("b").attribute("data").is_none());

    let account = Resource::<ServiceAccount>::new()
        .add_secret("s")
        .add_image_pull_secret("pull")
        .set_automount_service_account_token(false);
    assert_eq!(account.secrets(), [json!({"name": "s"})]);
    assert_eq!(account.image_pull_secrets(), [json!({"name": "pull"})]);
    assert_eq!(account.automount_service_account_token(), Some(false));

    let service = Resource::<Service>::new().add_ports([kubernetes_api_for_rust_laravel::types::Port::http(80)]);
    assert_eq!(service.ports().len(), 1);

    let hpa = Resource::<HorizontalPodAutoscaler>::new()
        .set_scale_target_ref("Deployment", "web", "apps/v1")
        .set_max_replicas(5);
    assert_eq!(hpa.scale_target_ref().get("name"), Some(&json!("web")));
    assert_eq!((hpa.max_replicas(), hpa.desired_replicas()), (5, 0));
    assert_eq!(
        from::<HorizontalPodAutoscaler>(json!({"status": {"desiredReplicas": 3}})).desired_replicas(),
        3
    );

    let ingress = Resource::<Ingress>::new()
        .set_ingress_class_name("nginx")
        .add_rule("a.test", "/", "web", 80, "Prefix")
        .add_tls(["a.test"], "tls");
    assert_eq!(ingress.ingress_class_name().as_deref(), Some("nginx"));
    assert_eq!((ingress.rules().len(), ingress.tls().len()), (1, 1));
    let balanced = from::<Ingress>(json!({"status": {"loadBalancer": {"ingress": [{"ip": "1.2.3.4"}]}}}));
    assert_eq!(balanced.load_balancer_ingress(), [json!({"ip": "1.2.3.4"})]);

    assert_eq!(
        Resource::<LimitRange>::new()
            .add_limit(json!({"type": "Container"}))
            .limits()
            .len(),
        1
    );
    let policy = Resource::<NetworkPolicy>::new()
        .set_pod_selector([("app", "web")])
        .set_policy_types(["Ingress"]);
    assert_eq!(policy.pod_selector().get("app"), Some(&json!("web")));
    assert_eq!(policy.policy_types(), [json!("Ingress")]);

    let node = from::<Node>(
        json!({"status": {"images": [{"names": ["x"]}], "capacity": {"cpu": "4"}, "allocatable": {"cpu": "3"}}}),
    );
    assert_eq!(node.images().len(), 1);
    assert_eq!(node.capacity().get("cpu"), Some(&json!("4")));
    assert_eq!(node.allocatable_info().get("cpu"), Some(&json!("3")));

    let claim = Resource::<PersistentVolumeClaim>::new().set_capacity(5, "Gi");
    assert_eq!(claim.capacity().as_deref(), Some("5Gi"));
    let quota = Resource::<ResourceQuota>::new().set_hard([("pods", "10")]);
    assert_eq!(quota.hard().get("pods"), Some(&json!("10")));
    assert!(quota.used().is_empty());
    let volume = Resource::<PersistentVolume>::new().set_mount_options(["ro"]);
    assert_eq!(volume.mount_options(), [json!("ro")]);
    let class = Resource::<StorageClass>::new()
        .set_mount_options(["debug"])
        .set_parameters([("type", "gp3")]);
    assert_eq!(class.mount_options(), [json!("debug")]);
    assert_eq!(class.parameters().get("type"), Some(&json!("gp3")));
}

#[test]
fn workload_kinds() {
    let pod = Resource::<Pod>::new().set_volumes([Volume::new().empty_directory("cache", Map::new())]);
    assert_eq!(pod.volumes().len(), 1);

    let daemon = from::<DaemonSet>(json!({"spec": {"updateStrategy": {"type": "OnDelete"}}, "status": {
        "desiredNumberScheduled": 3, "currentNumberScheduled": 2, "numberReady": 1, "numberAvailable": 1}}));
    assert_eq!(daemon.update_strategy().get("type"), Some(&json!("OnDelete")));
    assert_eq!(
        (
            daemon.desired_number_scheduled(),
            daemon.current_number_scheduled(),
            daemon.number_ready(),
            daemon.number_available()
        ),
        (3, 2, 1, 1)
    );

    let stateful = Resource::<StatefulSet>::new()
        .set_service_name("db")
        .set_volume_claim_templates([PersistentVolumeClaimTemplate::new()
            .set_name("data")
            .set_access_modes(["ReadWriteOnce"])
            .set_storage_class_name("fast")
            .set_storage_request("1Gi")]);
    assert_eq!(stateful.service_name().as_deref(), Some("db"));
    let template = &stateful.volume_claim_templates()[0];
    assert_eq!(template.name(), Some("data"));
    assert_eq!(template.access_modes(), [json!("ReadWriteOnce")]);
    assert_eq!(
        (template.storage_class_name(), template.storage_request()),
        (Some("fast"), Some("1Gi"))
    );
    let counted = json!({"status": {"readyReplicas": 1, "currentReplicas": 2, "updatedReplicas": 3, "availableReplicas": 4, "fullyLabeledReplicas": 5}});
    let stateful = from::<StatefulSet>(counted.clone());
    assert_eq!(
        (
            stateful.ready_replicas_count(),
            stateful.current_replicas_count(),
            stateful.updated_replicas_count()
        ),
        (1, 2, 3)
    );
    let replicas = from::<ReplicaSet>(counted.clone());
    assert_eq!(
        (
            replicas.ready_replicas_count(),
            replicas.available_replicas_count(),
            replicas.fully_labeled_replicas_count()
        ),
        (1, 4, 5)
    );
    let controller = from::<ReplicationController>(counted).set_pods_selectors([("app", "old")]);
    assert_eq!(controller.pods_selectors().get("app"), Some(&json!("old")));
    assert_eq!(
        (controller.ready_replicas_count(), controller.available_replicas_count()),
        (1, 4)
    );

    let cron = Resource::<CronJob>::new().set_job_template(&Resource::<Job>::new().set_name("nightly"));
    assert_eq!(cron.job_template().name(), Some("nightly"));
}

#[test]
fn rbac_and_traefik_kinds() {
    let role = Resource::<ClusterRole>::new().add_rule([""], ["pods"], ["get"]);
    assert_eq!(role.rules().len(), 1);
    let role = Resource::<Role>::new().add_rule([""], ["pods"], ["list"]);
    assert_eq!(role.rules().len(), 1);
    let binding = Resource::<ClusterRoleBinding>::new()
        .set_role_ref("admin")
        .add_subject("User", "jane", None)
        .unwrap();
    assert_eq!(binding.role_ref().get("name"), Some(&json!("admin")));
    assert_eq!(binding.subjects().len(), 1);
    let binding =
        Resource::<RoleBinding>::new()
            .set_role_ref("edit", "Role")
            .add_subject("ServiceAccount", "bot", Some("apps"));
    assert_eq!(binding.role_ref().get("kind"), Some(&json!("Role")));
    assert_eq!(binding.subjects().len(), 1);

    let route = Resource::<TraefikIngressRoute>::new().set_entry_points(["websecure"]);
    assert_eq!(route.entry_points(), [json!("websecure")]);
    let transport = Resource::<TraefikServersTransport>::new()
        .set_server_name("backend")
        .set_root_cas_secrets(["ca"])
        .set_certificates_secrets(["cert"]);
    assert_eq!(transport.server_name().as_deref(), Some("backend"));
    assert_eq!(
        (transport.root_cas_secrets(), transport.certificates_secrets()),
        (vec![json!("ca")], vec![json!("cert")])
    );
    let tls = Resource::<TraefikTlsOption>::new()
        .set_min_version("VersionTLS12")
        .set_max_version("VersionTLS13")
        .set_cipher_suites(["TLS_AES_128_GCM_SHA256"]);
    assert_eq!(
        (tls.min_version().as_deref(), tls.max_version().as_deref()),
        (Some("VersionTLS12"), Some("VersionTLS13"))
    );
    assert_eq!(tls.cipher_suites().len(), 1);
    assert_eq!(
        Resource::<TraefikTlsStore>::new()
            .set_default_certificate("wild")
            .default_certificate()
            .as_deref(),
        Some("wild")
    );

    let traefik = TraefikRoute::host_rule("a.test")
        .unwrap()
        .add_middleware("auth", None)
        .add_service(TraefikService::to("web", 80));
    assert_eq!(traefik.middlewares().len(), 1);
    assert_eq!(traefik.services().len(), 1);
}

#[test]
fn container_parts() {
    let container = Container::new()
        .set_volume_mounts([VolumeMount::new().mount_to("/data", None)])
        .add_env_from_secrets([("PASSWORD", "db", Some("password"))])
        .add_env_from_config_maps([("MODE", "settings", "mode")])
        .add_env_from_field_references([("NODE", "spec.nodeName")])
        .set_minimum_memory(64, "Mi")
        .set_minimum_cpu("100m")
        .set_maximum_memory(128, "Mi")
        .set_maximum_cpu("1")
        .set_readiness_probe(Probe::tcp(80, None))
        .set_liveness_probe(Probe::http("/up", 80, [], "HTTP"))
        .set_startup_probe(Probe::new().command(["true"]));
    assert_eq!(container.volume_mounts().len(), 1);
    assert_eq!(
        container.attribute("env").and_then(Value::as_array).map(Vec::len),
        Some(3)
    );
    assert_eq!(
        (container.minimum_memory(), container.minimum_cpu()),
        (Some("64Mi"), Some("100m"))
    );
    assert_eq!(
        (container.maximum_memory(), container.maximum_cpu()),
        (Some("128Mi"), Some("1"))
    );
    assert!(container.readiness_probe().tcp_socket().is_some());
    assert!(container.liveness_probe().http_get().is_some());
    assert!(container.startup_probe().exec_command().is_some());

    let unnamed = Volume::new().mount_to("/x", None);
    assert_eq!(unnamed.attribute("name"), Some(&Value::Null));
    let named = Volume::new()
        .empty_directory("cache", Map::new())
        .mount_to("/cache", Some("sub"));
    assert_eq!(named.attribute("name"), Some(&json!("cache")));

    assert_eq!(ContainerStatus::from_value(json!({"state": ["odd"]})).state(), "0");
    assert_eq!(ContainerStatus::from_value(json!("scalar")).state(), "unknown");
}

#[test]
fn resource_basics() {
    use kubernetes_api_for_rust_laravel::{Cluster, ClusterConfig, ClusterSource, RequestVerb, ResourceType};

    let pod = Resource::<Pod>::default()
        .set_name("api")
        .set_kind("Pod")
        .set_api_version("v1")
        .set_label("app", "web")
        .set_label("tier", "front")
        .remove_label("tier")
        .set_annotation("note", "x");
    assert_eq!(pod.labels().len(), 1);
    assert_eq!(pod.annotations().get("note"), Some(&json!("x")));
    assert!(format!("{pod:?}").contains("api"));
    assert_eq!(pod, pod.clone());
    assert_eq!(pod.resource_type(), &ResourceType::of::<Pod>());
    assert!(pod.resource_type().is_namespaced());
    assert_eq!(pod.default_namespace(), "default");
    assert!(pod.cluster().is_none() && !pod.lists_all_namespaces() && !pod.has_label_selectors());
    let custom = pod.clone().cast::<ConfigMap>().set_plural(Some("things".into()));
    assert_eq!(custom.plural(), "things");
    assert_eq!(custom.name(), Some("api"));

    let cluster = Cluster::new().with_url("https://x");
    let registry = cluster.registry().clone();
    assert_eq!(registry.names(), cluster.registry().names());

    let config = ClusterConfig::url("https://k8s")
        .token("t")
        .manager("m")
        .namespace("ns");
    assert_eq!(
        (
            config.url.as_deref(),
            config.manager.as_deref(),
            config.namespace.as_deref()
        ),
        (Some("https://k8s"), Some("m"), Some("ns"))
    );
    assert!(!format!("{config:?}").contains("\"t\""));
    let kube = ClusterConfig::kubeconfig(Some("/k".into()), Some("ctx".into()));
    assert_eq!(
        (kube.source, kube.context.as_deref()),
        (ClusterSource::KubeConfig, Some("ctx"))
    );
    assert_eq!(ClusterConfig::in_cluster().source, ClusterSource::InCluster);
    for (source, text) in [
        (ClusterSource::Url, "url"),
        (ClusterSource::KubeConfig, "kubeconfig"),
        (ClusterSource::InCluster, "in-cluster"),
    ] {
        assert_eq!((source.as_str(), source.to_string()), (text, text.to_owned()));
        assert_eq!(text.parse::<ClusterSource>().ok(), Some(source));
    }
    assert!("ftp".parse::<ClusterSource>().is_err());

    let verbs = [
        RequestVerb::Version,
        RequestVerb::List,
        RequestVerb::Watch,
        RequestVerb::Get,
        RequestVerb::Logs,
        RequestVerb::Create,
        RequestVerb::Update,
        RequestVerb::Patch,
        RequestVerb::Delete,
        RequestVerb::Exec,
        RequestVerb::Unknown,
    ];
    let names: Vec<_> = verbs.iter().map(|verb| verb.as_str()).collect();
    assert_eq!(
        names,
        [
            "version", "list", "watch", "get", "logs", "create", "update", "patch", "delete", "exec", "unknown"
        ]
    );

    let part = kubernetes_api_for_rust_laravel::Type::from_value(json!({"name": "x", "mountPath": "/a/b"}));
    assert_eq!(part.to_json(), r#"{"mountPath":"\/a\/b","name":"x"}"#);
    assert_eq!(Value::from(part.clone()), part.to_value());
    assert!(
        kubernetes_api_for_rust_laravel::Type::from_value(json!(1))
            .to_value()
            .as_object()
            .is_some_and(Map::is_empty)
    );
    assert!(
        VolumeMount::from_value(json!(1))
            .to_value()
            .as_object()
            .is_some_and(Map::is_empty)
    );
    let toggled = Container::new()
        .when(true, |container| container.set_name("on"))
        .when(false, |container| container.set_name("off"));
    assert_eq!(toggled.attribute_str("name"), Some("on"));
}
