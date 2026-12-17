//! Answers are parsed like the PHP twin parses them (`responses.json`): list pages, scales,
//! versions, tokens, watch and log streams, the exec channels, WebSocket frames and the getters.

mod common;

use std::fmt::Write as _;

use futures_util::StreamExt;
use kubernetes_api_for_rust_laravel::data::{Scale, VersionInfo};
use kubernetes_api_for_rust_laravel::types::{Container, Probe};
use kubernetes_api_for_rust_laravel::websocket::frame::{self, OPCODE_BINARY, OPCODE_PONG};
use kubernetes_api_for_rust_laravel::websocket::parser::ExecStreamParser;
use kubernetes_api_for_rust_laravel::{Attributes, Resource, iso, kinds};

use laravel::Application;
use laravel::http::client::{self, FakeResponse};
use serde_json::{Map, Value, json};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
        .collect()
}

fn sha1(bytes: &[u8]) -> String {
    hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY, bytes).as_ref())
}

fn answer(status: u16, body: &str) -> FakeResponse {
    client::response()
        .status(status)
        .header("content-type", "application/json")
        .body(body.to_owned())
}

fn decode(body: &str) -> Value {
    serde_json::from_str(body).unwrap()
}

#[laravel::test(app = common::create)]
async fn list_pages_parse_like_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let golden = common::golden("responses.json");
    let cluster = common::cluster();
    for (case, expected) in golden["pages"].as_object().unwrap() {
        let body = expected["body"].as_str().unwrap();
        let _http = client::fake().with("*", answer(200, body));
        let page = cluster.deployments().get_page().await?;
        let items: Vec<Value> = page
            .items
            .iter()
            .map(|item| {
                json!({
                    "name": item.name(),
                    "namespace": item.namespace(),
                    "kind": item.kind(),
                    "apiVersion": item.api_version(),
                    "exists": item.exists(),
                })
            })
            .collect();
        let ours = json!({
            "body": body,
            "items": items,
            "continue": page.continue_token,
            "remainingItemCount": page.remaining_item_count,
            "hasMore": page.has_more(),
        });
        assert_eq!(ours, *expected, "{case}");
    }
    Ok(())
}

#[test]
fn scales_and_versions_parse_like_the_php_twin() {
    let golden = common::golden("responses.json");
    for (case, expected) in golden["scales"].as_object().unwrap() {
        let scale = Scale::from_response(&expected["payload"]);
        let ours = json!({
            "name": scale.name,
            "namespace": scale.namespace,
            "replicas": scale.replicas,
            "currentReplicas": scale.current_replicas,
            "selector": scale.selector,
            "resourceVersion": scale.resource_version,
        });
        assert_eq!(ours, expected["scale"], "{case}");
    }
    let shape = |version: VersionInfo| {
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
    };
    for (case, expected) in golden["versions"].as_object().unwrap() {
        let payload = decode(expected["body"].as_str().unwrap());
        let version = VersionInfo::from_response(payload.as_object().unwrap());
        assert_eq!(shape(version), expected["version"], "{case}");
    }
    for (git_version, expected) in golden["git_versions"].as_object().unwrap() {
        assert_eq!(
            shape(VersionInfo::from_git_version(git_version)),
            *expected,
            "{git_version}"
        );
    }
}

#[laravel::test(app = common::create)]
async fn tokens_parse_like_the_php_twin(app: Application) -> laravel::Result<()> {
    app.travel_to(common::fixture_time());
    let golden = common::golden("responses.json");
    let cluster = common::cluster();
    for (case, expected) in golden["tokens"].as_object().unwrap() {
        let body = expected["body"].as_str().unwrap();
        let _http = client::fake().with("*", answer(201, body));
        let requested = cluster
            .service_accounts()
            .set_name("ci")
            .request_token::<kinds::Pod, &str>(None, [], None)
            .await;
        let result = match requested {
            Ok(token) => json!({
                "token": token.token.expose(),
                "expiresAt": token.expires_at.strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string(),
                "audiences": token.audiences,
                "boundObjectRef": token.bound_object_ref,
                "expiredNow": token.is_expired(),
                "expiredLater": token.is_expired_at("2026-01-03T00:00:00Z".parse().unwrap()),
            }),
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(json!({"body": body, "result": result}), *expected, "{case}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn watch_and_log_streams_parse_like_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let golden = common::golden("responses.json");
    let cluster = common::cluster();
    for (case, expected) in golden["watches"].as_object().unwrap() {
        let body = expected["body"].as_str().unwrap();
        let _http = client::fake().with("*", answer(200, body));
        let events: Vec<Value> = cluster
            .pods()
            .watch()
            .await?
            .map(|event| {
                let event = event.unwrap();
                json!({
                    "type": event.event_type,
                    "name": event.object.name(),
                    "kind": event.object.kind(),
                    "added": event.is_added(),
                    "modified": event.is_modified(),
                    "deleted": event.is_deleted(),
                })
            })
            .collect()
            .await;
        assert_eq!(json!({"body": body, "events": events}), *expected, "{case}");
    }

    let body = golden["stream_logs"]["body"].as_str().unwrap();
    let _http = client::fake().with(
        "*",
        client::response()
            .status(200)
            .header("content-type", "text/plain")
            .body(body.to_owned()),
    );
    let lines: Vec<String> = cluster
        .pods()
        .set_name("web-0")
        .stream_logs(None)
        .await?
        .map(|line| line.unwrap())
        .collect()
        .await;
    assert_eq!(json!({"body": body, "lines": lines}), golden["stream_logs"]);
    Ok(())
}

#[test]
fn exec_channels_and_frames_parse_like_the_php_twin() {
    let golden = common::golden("responses.json");
    for (case, expected) in golden["exec"].as_object().unwrap() {
        let mut parser = ExecStreamParser::new();
        for message in expected["messages"].as_array().unwrap() {
            parser.feed(&unhex(message.as_str().unwrap())).unwrap();
        }
        let result = parser.result();
        let ours = json!({
            "messages": expected["messages"],
            "stdout": result.stdout,
            "stderr": result.stderr,
            "exitCode": result.exit_code,
            "successful": result.successful(),
            "completed": result.completed(),
        });
        assert_eq!(ours, *expected, "{case}");
    }

    for (case, expected) in golden["frames"].as_object().unwrap() {
        let buffer = match &expected["buffer"] {
            Value::String(hex) => unhex(hex),
            long => {
                let prefix = unhex(long["prefix"].as_str().unwrap());
                let length = usize::try_from(long["length"].as_u64().unwrap()).unwrap();
                let filler = if case == "length_126" { b'a' } else { b'b' };
                let mut buffer = prefix[..10.min(prefix.len())].to_vec();
                buffer.truncate(if case == "length_126" { 4 } else { 10 });
                buffer.resize(length, filler);
                buffer
            }
        };
        let decoded = frame::decode(&buffer).map(|frame| {
            json!({
                "fin": frame.fin,
                "opcode": frame.opcode,
                "payload": if frame.payload.len() > 64 {
                    json!({"length": frame.payload.len(), "sha1": sha1(&frame.payload)})
                } else {
                    json!(hex(&frame.payload))
                },
                "consumed": frame.consumed,
            })
        });
        assert_eq!(json!(decoded), expected["frame"], "{case}");
    }

    for (length, expected) in golden["frame_headers"].as_object().unwrap() {
        let (payload, opcode) = match length.as_str() {
            "pong" => (b"hi".to_vec(), OPCODE_PONG),
            length => (vec![b'x'; length.parse().unwrap()], OPCODE_BINARY),
        };
        let encoded = frame::encode(&payload, opcode);
        let header = match payload.len() {
            0..=125 => 2,
            126..=65535 => 4,
            _ => 10,
        };
        let total = if length == "pong" {
            json!(8)
        } else {
            json!(encoded.len())
        };
        assert_eq!(
            json!({"header": hex(&encoded[..header]), "total": total}),
            *expected,
            "{length}"
        );
        assert_eq!(encoded.len(), header + 4 + payload.len(), "client frames are masked");
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one block per PHP getter group keeps the fixture readable"
)]
fn getters() -> Value {
    use kinds::*;
    let pod = Resource::<Pod>::from_value(json!({
        "metadata": {"name": "web-0", "namespace": "apps", "labels": {"app": "web"}, "annotations": {"a": "b"}},
        "spec": {
            "containers": [{"name": "app", "image": "nginx:1", "ready": true}],
            "initContainers": [{"name": "init"}],
            "volumes": [{"name": "data", "emptyDir": {}}],
            "imagePullSecrets": [{"name": "regcred"}],
        },
        "status": {
            "phase": "Running",
            "qosClass": "Guaranteed",
            "message": "ok",
            "containerStatuses": [
                {"name": "app", "ready": true, "started": true, "restartCount": 2, "state": {"running": {"startedAt": "2026-01-01T10:00:00Z"}}},
                {"name": "side", "ready": false, "state": {"terminated": {"startedAt": "2026-01-01T09:00:00+01:00", "reason": "Completed"}}},
                {"name": "wait", "state": {"waiting": {"reason": "CrashLoopBackOff"}}},
                {"name": "none"},
            ],
            "initContainerStatuses": [{"name": "init", "ready": true, "state": {"terminated": {"reason": "Completed"}}}],
        },
    }));
    let statuses: Vec<Value> = pod
        .container_statuses()
        .iter()
        .map(|status| {
            json!({
                "name": status.name(),
                "state": status.state(),
                "startedAt": iso(status.started_at()),
                "stateReason": status.state_reason(),
                "ready": status.is_ready(),
                "started": status.is_started(),
                "restarts": status.restarts(),
            })
        })
        .collect();
    let job = Resource::<Job>::from_value(
        json!({"metadata": {"name": "migrate"}, "status": {"active": 1, "failed": 2, "succeeded": 3, "startTime": "2026-01-01T10:00:00Z", "completionTime": "2026-01-01T10:02:05Z", "message": "done"}}),
    );
    let running = Resource::<Job>::from_value(
        json!({"metadata": {"name": "run"}, "status": {"startTime": "2026-01-01T10:00:00Z"}}),
    );
    let cron = Resource::<CronJob>::from_value(
        json!({"spec": {"schedule": "* * * * *"}, "status": {"lastScheduleTime": "2026-01-01T10:00:00Z", "lastSuccessfulTime": "2026-01-01T09:00:00Z"}}),
    );
    let event = Resource::<Event>::from_value(
        json!({"reason": "BackOff", "message": "Back-off", "type": "Warning", "count": 5, "involvedObject": {"kind": "Pod", "name": "web-0"}, "firstTimestamp": "2026-01-01T10:00:00Z", "lastTimestamp": "2026-01-01T11:00:00Z"}),
    );
    let endpoints = Resource::<Endpoints>::from_value(
        json!({"subsets": [{"addresses": [{"ip": "10.0.0.1"}, {"hostname": "x"}, {"ip": "10.0.0.2"}], "ports": [{"port": 80}, {"port": "81"}]}, {"addresses": [{"ip": "10.0.0.3"}]}]}),
    );
    let deployment = Resource::<Deployment>::from_value(
        json!({"spec": {"replicas": 3, "strategy": {"type": "Recreate"}, "selector": {"matchLabels": {"app": "web"}}, "template": {"metadata": {"labels": {"app": "web"}}, "spec": {"containers": [{"name": "app"}]}}}, "status": {"availableReplicas": 2, "readyReplicas": 1, "replicas": 3, "unavailableReplicas": 1, "conditions": [{"type": "Available", "status": "True"}]}}),
    );
    let secret = Resource::<Secret>::from_value(
        json!({"type": "kubernetes.io/tls", "data": {"tls.crt": "Q0VSVA==", "plain": "not base64!", "0": "emVybw=="}}),
    );
    let pv = Resource::<PersistentVolume>::from_value(
        json!({"spec": {"nfs": {"server": "x"}, "capacity": {"storage": "5Gi"}, "accessModes": ["ReadWriteOnce"], "storageClassName": "nfs", "mountOptions": ["ro"]}, "status": {"phase": "Bound"}}),
    );
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();

    let dirty = {
        let pod = Resource::<Pod>::from_value(json!({"metadata": {"name": "a"}}));
        let clean = pod.is_dirty();
        let pod = pod.set_name("b");
        let dirty = pod.is_dirty();
        let original = pod.original_attribute("metadata.name").cloned();
        let pod = pod.discard_changes();
        let discarded = pod.name().map(str::to_owned);
        let pod = pod.set_name("c").sync();
        let keeps_clean = pod.to_value().as_object().is_some_and(|map| !map.is_empty()) && !pod.is_dirty();
        json!({"clean": clean, "dirty": dirty, "original": original, "discarded": discarded, "synced": pod.is_dirty(), "toArrayKeepsClean": keeps_clean})
    };

    json!({
        "pod": {
            "containers": pod.containers().iter().map(Container::to_value).collect::<Vec<_>>(),
            "initContainers": pod.init_containers().len(),
            "volumes": pod.volumes().iter().map(|volume| serde_json::to_string(&volume.to_value()).unwrap()).collect::<Vec<_>>(),
            "imagePullSecrets": pod.image_pull_secrets(),
            "statuses": statuses,
            "initStatuses": pod.init_container_statuses().len(),
            "containerStatus": pod.container_status("side").map(|status| status.name().map(str::to_owned)),
            "missingStatus": pod.container_status("ghost").map(|status| status.name().map(str::to_owned)),
            "initContainerStatus": pod.init_container_status("init").map(|status| status.state()),
            "containersReady": pod.containers_ready(),
            "initContainersReady": pod.init_containers_ready(),
            "qos": pod.qos(),
            "qosDefault": Resource::<Pod>::new().qos(),
            "statusMessage": pod.status_message(),
            "running": pod.is_running(),
            "successful": pod.is_successful(),
            "failed": pod.has_failed(),
            "phase": pod.status_phase(),
            "phaseDefault": Resource::<Pod>::new().status_phase().unwrap_or("Pending"),
            "labels": pod.labels(),
            "label": pod.label("app"),
            "labelDefault": pod.label("ghost").cloned().unwrap_or(json!("none")),
            "annotation": pod.annotation("a"),
            "containerReady": pod.containers()[0].is_ready(),
        },
        "job": {
            "active": job.active_pods_count(),
            "failed": job.failed_pods_count(),
            "succeeded": job.succeeded_pods_count(),
            "start": iso(job.start_time()),
            "completion": iso(job.completion_time()),
            "duration": job.duration_in_seconds(),
            "message": job.status_message(),
            "completed": job.has_completed(),
            "runningDuration": running.duration_in_seconds(),
            "runningCompleted": running.has_completed(),
            "podsSelectors": job.pods_selectors().unwrap(),
            "ttl": job.ttl(),
        },
        "cronJob": {
            "schedule": cron.schedule(),
            "suspended": cron.is_suspended(),
            "policy": cron.concurrency_policy(),
            "successfulLimit": cron.successful_jobs_history_limit(),
            "failedLimit": cron.failed_jobs_history_limit(),
            "lastSchedule": iso(cron.last_schedule_time()),
            "lastSuccessful": iso(cron.last_successful_time()),
        },
        "event": {
            "reason": event.reason(),
            "message": event.message(),
            "type": event.event_type(),
            "count": event.count(),
            "involvedObject": event.involved_object(),
            "warning": event.is_warning(),
            "normal": event.is_normal(),
            "first": iso(event.first_timestamp()),
            "last": iso(event.last_timestamp()),
        },
        "endpoints": {
            "subsets": endpoints.subsets().len(),
            "subset": endpoints.subset(1),
            "missingSubset": endpoints.subset(9),
            "readyAddresses": endpoints.ready_addresses(),
            "ports": endpoints.ports(),
        },
        "deployment": {
            "replicas": deployment.replicas(),
            "replicasDefault": Resource::<Deployment>::new().replicas(),
            "strategy": deployment.update_strategy(),
            "conditions": deployment.conditions(),
            "minReadySeconds": deployment.min_ready_seconds(),
            "podsSelectors": deployment.pods_selectors(),
            "template": deployment.template().to_json(),
            "available": deployment.available_replicas_count(),
            "ready": deployment.ready_replicas_count(),
            "desired": deployment.desired_replicas_count(),
            "unavailable": deployment.unavailable_replicas_count(),
        },
        "secret": {
            "data": secret.data().into_iter().map(|(key, value)| (key, json!(text(value)))).collect::<Map<_, _>>(),
            "one": secret.data_value("tls.crt").map(text),
            "missing": secret.data_value("ghost").map_or_else(|| "default".to_owned(), text),
            "type": secret.secret_type(),
        },
        "persistentVolume": {
            "source": pv.sources(),
            "nfs": pv.source("nfs"),
            "noSource": Resource::<PersistentVolume>::new().sources(),
            "capacity": pv.capacity(),
            "accessModes": pv.access_modes(),
            "storageClass": pv.storage_class_name(),
            "mountOptions": pv.mount_options(),
            "bound": pv.is_bound(),
            "available": pv.is_available(),
        },
        "service": {
            "clusterDns": Resource::<Service>::from_value(json!({"metadata": {"name": "web", "namespace": "prod"}})).cluster_dns().unwrap(),
            "type": Resource::<Service>::new().service_type(),
            "trafficPolicy": Resource::<Service>::new().traffic_policy(),
            "ports": Resource::<Service>::from_value(json!({"spec": {"ports": [{"port": 80, "targetPort": "http"}]}})).ports().iter().map(kubernetes_api_for_rust_laravel::types::Port::to_value).collect::<Vec<_>>(),
        },
        "namespace": {
            "active": Resource::<Namespace>::from_value(json!({"status": {"phase": "Active"}})).is_active(),
            "terminating": Resource::<Namespace>::from_value(json!({"status": {"phase": "Terminating"}})).is_terminating(),
        },
        "node": {
            "info": Resource::<Node>::from_value(json!({"status": {"nodeInfo": {"kubeletVersion": "v1.34.0"}, "capacity": {"cpu": "4"}, "allocatable": {"cpu": "3800m"}, "images": [{"names": ["nginx"]}]}})).info(),
        },
        "hpa": {
            "current": Resource::<HorizontalPodAutoscaler>::from_value(json!({"status": {"currentReplicas": 2, "desiredReplicas": 3}})).current_replicas(),
            "min": Resource::<HorizontalPodAutoscaler>::new().min_replicas(),
        },
        "traefik": {
            "routes": Resource::<TraefikIngressRoute>::from_value(json!({"spec": {"routes": [{"match": "Host(`a`)", "services": [{"name": "web", "port": 80}]}]}})).routes().iter().map(kubernetes_api_for_rust_laravel::types::TraefikRoute::to_value).collect::<Vec<_>>(),
            "insecure": Resource::<TraefikServersTransport>::new().skips_verification(),
        },
        "probe": {
            "default": Probe::make(Value::Null).to_value(),
            "command": Probe::make(Value::Null).command(["true"]).exec_command(),
            "http": Probe::http("/healthz", 8080, [], "HTTP").http_get(),
            "tcp": Probe::tcp(5432, None).tcp_socket(),
        },
        "dirty": dirty,
    })
}

#[laravel::test(app = common::create)]
#[allow(clippy::unused_async)] // the test harness runs async tests only
async fn getters_read_like_the_php_twin(app: Application) -> laravel::Result<()> {
    app.travel_to(common::fixture_time());
    let golden = common::golden("responses.json");
    let ours = getters();
    for (group, expected) in golden["getters"].as_object().unwrap() {
        assert_eq!(ours[group], *expected, "{group}");
    }
    assert_eq!(
        ours.as_object().unwrap().len(),
        golden["getters"].as_object().unwrap().len()
    );
    Ok(())
}
