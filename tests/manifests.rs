//! The manifests the builders produce match the PHP twin's `manifests.json`, byte for byte.

mod common;

use kubernetes_api_for_rust_laravel::types::{
    Container, EnvVar, PersistentVolumeClaimTemplate, Port, Probe, TraefikRoute, TraefikService, Volume, VolumeMount,
};
use kubernetes_api_for_rust_laravel::{Attributes, Kind, Resource, ResourceType, Type, kinds};
use serde_json::{Map, Value, json};

struct Application;

impl Kind for Application {
    fn resource_type() -> ResourceType {
        ResourceType::custom("Application", "example.com/v1", true)
    }
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn template() -> Resource<kinds::Pod> {
    Resource::<kinds::Pod>::new()
        .set_labels([("app", "web")])
        .set_containers([Container::new().set_name("app").set_image("nginx", None)])
}

fn pod() -> Resource<kinds::Pod> {
    let container = Container::new()
        .set_name("app")
        .set_image("nginx", Some("1.27"))
        .add_port(80, "TCP", Some("http"))
        .add_port(9090, "TCP", None)
        .add_env("PLAIN", Some("value"))
        .add_env("NULL", None)
        .add_env_from_secret("DB_PASSWORD", "db", Some("password"))
        .add_env_from_secret("TOKEN", "token", None)
        .add_env_from_config_map("MODE", "cfg", "mode")
        .add_env_from_field_reference("POD_IP", "status.podIP")
        .set_minimum_memory(1, "Gi")
        .set_minimum_cpu("250m")
        .set_maximum_memory(512, "Mi")
        .set_maximum_cpu("1")
        .set_readiness_probe(Probe::http("/ready", 8080, [("X-Probe", "yes")], "HTTPS"))
        .set_liveness_probe(Probe::tcp(80, Some("localhost")))
        .set_startup_probe(Probe::make(Value::Null).command(["cat", "/tmp/ok"]))
        .add_volume_mount(VolumeMount::new().set_name("data").mount_to("/data", Some("sub")))
        .add_volume_mounts([VolumeMount::new().set_name("cfg").mount_to("/etc/cfg", None)]);
    let secret = Resource::<kinds::Secret>::new().set_name("tls.example.com");
    let config = Resource::<kinds::ConfigMap>::new().set_name(format!("{}end", "very-long-config-map-name.".repeat(4)));
    Resource::<kinds::Pod>::new()
        .set_name("web-0")
        .set_namespace("apps")
        .unwrap()
        .set_labels([("app", "web"), ("0", "zero")])
        .set_annotations([("note", "héllo")])
        .set_containers([container])
        .set_init_containers([Container::new()
            .set_name("init")
            .set_image("busybox@sha256:abc", Some("latest"))
            .set_env([
                EnvVar::plain("A", Some(1)),
                EnvVar::plain("B", None::<String>),
                EnvVar::Entry(json!({"name": "C", "value": "c"})),
            ])])
        .add_image_pull_secrets(["regcred", "other"])
        .add_volume(Volume::new().empty_directory("data", Map::new()))
        .add_volumes([
            Volume::new().empty_directory("cache", map(json!({"medium": "Memory"}))),
            Volume::new().from_secret(&secret, None).unwrap(),
            Volume::new().from_config_map(&config, None).unwrap(),
            Volume::new().from_secret(&secret, Some("explicit")).unwrap(),
        ])
}

#[expect(clippy::too_many_lines, reason = "one line per PHP case keeps the fixture readable")]
fn manifests() -> Vec<(&'static str, String)> {
    use kinds::*;
    let template = template();
    vec![
        ("pod", pod().to_pretty_json()),
        (
            "pod_empty_maps",
            Resource::<Pod>::new()
                .set_name("p")
                .set_labels(Vec::<(String, String)>::new())
                .set_annotations([("a", "b")])
                .remove_annotation("a")
                .to_pretty_json(),
        ),
        (
            "deployment",
            Resource::<Deployment>::new()
                .set_name("web")
                .set_namespace("apps")
                .unwrap()
                .set_replicas(3)
                .set_pods_selectors([("app", "web")])
                .set_template(&template)
                .set_update_strategy("RollingUpdate", "1", "50%")
                .set_min_ready_seconds(10)
                .to_pretty_json(),
        ),
        (
            "deployment_recreate",
            Resource::<Deployment>::new()
                .set_name("web")
                .set_update_strategy("Recreate", "25%", "25%")
                .set_pods_selectors(Vec::<(String, String)>::new())
                .to_pretty_json(),
        ),
        (
            "daemon_set",
            Resource::<DaemonSet>::new()
                .set_name("agent")
                .set_update_strategy("RollingUpdate", "2")
                .set_pods_selectors([("app", "agent")])
                .set_template(&template)
                .to_pretty_json(),
        ),
        (
            "stateful_set",
            Resource::<StatefulSet>::new()
                .set_name("db")
                .set_service_name("db")
                .set_replicas(2)
                .set_volume_claim_templates([PersistentVolumeClaimTemplate::new()
                    .set_name("data")
                    .set_access_modes(["ReadWriteOnce"])
                    .set_storage_class_name("fast")
                    .set_storage_request("10Gi")])
                .to_pretty_json(),
        ),
        (
            "replica_set",
            Resource::<ReplicaSet>::new()
                .set_name("web-1")
                .set_pods_selectors([("app", "web")])
                .set_selectors([("ignored", "no")])
                .to_pretty_json(),
        ),
        (
            "replication_controller",
            Resource::<ReplicationController>::new()
                .set_name("rc")
                .set_pods_selectors(Vec::<(String, String)>::new())
                .to_pretty_json(),
        ),
        ("job", Resource::<Job>::new().set_name("migrate").set_ttl(100).set_template(&template).to_pretty_json()),
        (
            "cron_job",
            Resource::<CronJob>::new()
                .set_name("nightly")
                .set_schedule("0 3 * * *")
                .suspend(true)
                .set_concurrency_policy("Forbid")
                .set_successful_jobs_history_limit(1)
                .set_failed_jobs_history_limit(2)
                .set_job_template(&Resource::<Job>::new().set_ttl(60).set_template(&template))
                .to_pretty_json(),
        ),
        (
            "service",
            Resource::<Service>::new()
                .set_name("web")
                .set_type("LoadBalancer")
                .set_ports([Port::http(8080)])
                .add_port(Port::new().set_attribute("name", "metrics").set_attribute("port", 9090))
                .use_local_traffic_policy()
                .set_selectors([("app", "web")])
                .add_selector("tier", "front")
                .to_pretty_json(),
        ),
        (
            "service_empty_selector",
            Resource::<Service>::new()
                .set_name("headless")
                .set_selectors(Vec::<(String, String)>::new())
                .use_cluster_traffic_policy()
                .to_pretty_json(),
        ),
        (
            "config_map",
            Resource::<ConfigMap>::new()
                .set_name("cfg")
                .set_data([("nginx.conf", "server {}"), ("0", "zero")])
                .add_data("extra", "yes")
                .remove_data("0")
                .to_pretty_json(),
        ),
        (
            "config_map_emptied",
            Resource::<ConfigMap>::new().set_name("cfg").add_data("a", "b").remove_data("a").to_pretty_json(),
        ),
        (
            "secret",
            Resource::<Secret>::new()
                .set_name("creds")
                .set_type("Opaque")
                .set_data([("password", "s3cret"), (".dockerconfigjson", "{}")])
                .add_data("user", "admin")
                .to_pretty_json(),
        ),
        (
            "secret_tls",
            Resource::<Secret>::new()
                .set_name("tls")
                .as_tls_certificate(
                    "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n",
                    "-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----\n",
                )
                .to_pretty_json(),
        ),
        (
            "ingress",
            Resource::<Ingress>::new()
                .set_name("web")
                .set_ingress_class_name("nginx")
                .add_rule("example.com", "/", "web", 80, "Prefix")
                .add_rule("api.example.com", "/v1", "api", 8080, "Exact")
                .add_tls(["example.com"], "web-tls")
                .to_pretty_json(),
        ),
        (
            "horizontal_pod_autoscaler",
            Resource::<HorizontalPodAutoscaler>::new()
                .set_name("web")
                .set_scale_target_ref("Deployment", "web", "apps/v1")
                .set_min_replicas(2)
                .set_max_replicas(10)
                .to_pretty_json(),
        ),
        (
            "network_policy",
            Resource::<NetworkPolicy>::new()
                .set_name("deny")
                .set_pod_selector(Vec::<(String, String)>::new())
                .set_policy_types(["Ingress", "Egress"])
                .add_ingress_rule(json!({"from": [{"podSelector": {"matchLabels": {"app": "web"}}}]}))
                .add_egress_rule(json!({"to": []}))
                .to_pretty_json(),
        ),
        (
            "network_policy_selector",
            Resource::<NetworkPolicy>::new().set_name("web").set_pod_selector([("app", "web")]).to_pretty_json(),
        ),
        (
            "resource_quota",
            Resource::<ResourceQuota>::new()
                .set_name("quota")
                .set_hard([("pods", "10"), ("requests.cpu", "4")])
                .to_pretty_json(),
        ),
        (
            "limit_range",
            Resource::<LimitRange>::new()
                .set_name("limits")
                .add_limit(json!({"type": "Container", "default": {"cpu": "500m"}}))
                .to_pretty_json(),
        ),
        (
            "persistent_volume",
            Resource::<PersistentVolume>::new()
                .set_name("pv")
                .set_source("hostPath", json!({"path": "/tmp"}))
                .set_source("nfs", json!({"server": "nfs.local", "path": "/exports"}))
                .set_capacity(5, "Gi")
                .set_access_modes(["ReadWriteMany"])
                .set_mount_options(["nfsvers=4.1"])
                .set_storage_class_name("nfs")
                .to_pretty_json(),
        ),
        (
            "persistent_volume_claim",
            Resource::<PersistentVolumeClaim>::new()
                .set_name("data")
                .set_capacity(500, "Mi")
                .set_access_modes(["ReadWriteOnce"])
                .set_storage_class_name("fast")
                .set_selectors([("tier", "gold")])
                .to_pretty_json(),
        ),
        (
            "storage_class",
            Resource::<StorageClass>::new()
                .set_name("fast")
                .set_attribute("provisioner", "kubernetes.io/no-provisioner")
                .set_mount_options(["debug"])
                .set_parameters([("type", "pd-ssd")])
                .to_pretty_json(),
        ),
        (
            "cluster_role",
            Resource::<ClusterRole>::new()
                .set_name("reader")
                .add_rule([""], ["pods"], ["get", "list"])
                .add_rule(["apps"], ["deployments"], ["*"])
                .to_pretty_json(),
        ),
        (
            "cluster_role_binding",
            Resource::<ClusterRoleBinding>::new()
                .set_name("reader")
                .set_role_ref("reader")
                .add_subject("User", "ada", None)
                .unwrap()
                .add_subject("ServiceAccount", "ci", Some("tools"))
                .unwrap()
                .to_pretty_json(),
        ),
        (
            "role",
            Resource::<Role>::new().set_name("reader").add_rule([""], ["configmaps"], ["get"]).to_pretty_json(),
        ),
        (
            "role_binding",
            Resource::<RoleBinding>::new()
                .set_name("reader")
                .set_role_ref("reader", "Role")
                .add_subject("Group", "devs", None)
                .add_subject("ServiceAccount", "ci", None)
                .add_subject("ServiceAccount", "deployer", Some("ops"))
                .to_pretty_json(),
        ),
        (
            "role_binding_cluster_role",
            Resource::<RoleBinding>::new().set_name("admin").set_role_ref("admin", "ClusterRole").to_pretty_json(),
        ),
        (
            "service_account",
            Resource::<ServiceAccount>::new()
                .set_name("ci")
                .add_secret("ci-token")
                .add_image_pull_secret("regcred")
                .set_automount_service_account_token(false)
                .to_pretty_json(),
        ),
        (
            "namespace",
            Resource::<Namespace>::new().set_name("prod").set_labels([("team", "core")]).to_pretty_json(),
        ),
        (
            "traefik_ingress_route",
            Resource::<TraefikIngressRoute>::new()
                .set_name("web")
                .set_entry_points(["websecure"])
                .add_route(
                    TraefikRoute::host_rule("example.com")
                        .unwrap()
                        .add_middleware("https", None)
                        .add_middleware("auth", Some("security"))
                        .add_service(TraefikService::to("web", "80"))
                        .add_service(TraefikService::to("web", "http")),
                )
                .add_route(TraefikRoute::path_rule("/api").unwrap().add_service(TraefikService::to("api", 8080)))
                .to_pretty_json(),
        ),
        (
            "traefik_middleware",
            Resource::<TraefikMiddleware>::new().set_name("https").redirect_to_scheme("https", true).to_pretty_json(),
        ),
        (
            "traefik_middleware_temporary",
            Resource::<TraefikMiddleware>::new().set_name("http").redirect_to_scheme("http", false).to_pretty_json(),
        ),
        (
            "traefik_servers_transport",
            Resource::<TraefikServersTransport>::new()
                .set_name("backend")
                .set_server_name("backend.local")
                .insecure_skip_verify(true)
                .set_root_cas_secrets(["ca"])
                .set_certificates_secrets(["client"])
                .to_pretty_json(),
        ),
        (
            "traefik_tls_option",
            Resource::<TraefikTlsOption>::new()
                .set_name("modern")
                .set_min_version("VersionTLS12")
                .set_max_version("VersionTLS13")
                .set_cipher_suites(["TLS_AES_128_GCM_SHA256"])
                .to_pretty_json(),
        ),
        (
            "traefik_tls_store",
            Resource::<TraefikTlsStore>::new().set_name("default").set_default_certificate("wildcard").to_pretty_json(),
        ),
        (
            "custom_resource",
            Resource::<Application>::new()
                .set_name("shop")
                .set_attribute("spec.replicas", 2)
                .add_to_attribute("spec.domains", "shop.example.com")
                .set_attribute("spec.ratio", 0.5)
                .set_attribute("spec.whole", 1.0)
                .set_attribute("spec.big", 1.0e25)
                .set_attribute("spec.tiny", 0.000_015)
                .set_attribute("spec.sum", 0.1 + 0.2)
                .set_attribute("spec.flag", true)
                .set_attribute("spec.none", Value::Null)
                .to_pretty_json(),
        ),
        (
            "generic_resource",
            Resource::<Dynamic>::from_value(
                json!({"kind": "Widget", "apiVersion": "example.com/v2", "metadata": {"name": "w"}, "spec": {}, "list": []}),
            )
            .to_pretty_json(),
        ),
        (
            "delete_options",
            Type::new()
                .set_attribute("propagationPolicy", "Foreground")
                .set_attribute("kind", "DeleteOptions")
                .set_attribute("apiVersion", "v1")
                .to_pretty_json(),
        ),
        (
            "decoded_round_trip",
            Resource::<Pod>::from_value(
                serde_json::from_str(
                    r#"{"metadata":{"name":"p","labels":{}},"spec":{"containers":[{"name":"a","resources":{},"ports":[]}],"securityContext":{}},"status":{}}"#,
                )
                .unwrap(),
            )
            .to_pretty_json(),
        ),
    ]
}

#[test]
fn every_manifest_matches_the_php_twin() {
    let golden = common::golden("manifests.json");
    let ours = manifests();
    let mut keys: Vec<&str> = ours.iter().map(|(key, _)| *key).collect();
    keys.sort_unstable();
    let mut theirs: Vec<&str> = golden.as_object().unwrap().keys().map(String::as_str).collect();
    theirs.sort_unstable();
    assert_eq!(keys, theirs, "every PHP case is ported");
    for (case, json) in ours {
        assert_eq!(json, golden[case].as_str().unwrap(), "{case}");
    }
}
