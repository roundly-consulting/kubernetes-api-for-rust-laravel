//! The internal halves of `support.json`: the path, selector and naming rules the PHP twin
//! recorded (the public halves are pinned from `tests/`), and `yaml.json`: the YAML a
//! kubeconfig may use, as Symfony parses it.

use serde_json::{Map, Value, json};

use crate::fake::recorded::ApiPath;
use crate::kind::kinds;
use crate::query::Query;
use crate::resource::Resource;
use crate::support::{cluster_key, path_segment};
use crate::types::{Container, TraefikRoute, TraefikService, Volume};
use crate::{Cluster, KubernetesError, php};

fn golden() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/goldens/contract/support.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn shown<T: ToString>(result: Result<T, KubernetesError>) -> String {
    match result {
        Ok(value) => value.to_string(),
        Err(error) => php_spelling(&error.to_string()),
    }
}

/// The messages name Rust methods where PHP names its own (a documented deviation).
fn php_spelling(message: &str) -> String {
    message.replace("set_name()", "setName()")
}

fn object(entries: Vec<(String, Value)>) -> Value {
    Value::Object(entries.into_iter().collect::<Map<_, _>>())
}

#[test]
fn names_namespaces_and_api_versions_match() {
    let golden = golden();
    let names: Vec<Value> = golden["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let name = entry["name"].as_str().unwrap();
            json!({"name": name, "segment": shown(path_segment::string_name(name))})
        })
        .collect();
    assert_eq!(Value::Array(names), golden["names"]);

    let namespaces = golden["namespaces"].as_object().unwrap();
    let ours = namespaces
        .keys()
        .map(|namespace| (namespace.clone(), json!(shown(path_segment::namespace(namespace)))))
        .collect();
    assert_eq!(object(ours), golden["namespaces"]);

    let versions = golden["api_versions"].as_object().unwrap();
    let ours = versions
        .keys()
        .map(|version| (version.clone(), json!(shown(path_segment::api_version(version)))))
        .collect();
    assert_eq!(object(ours), golden["api_versions"]);
}

#[test]
fn label_selectors_match() {
    let golden = golden();
    for entry in golden["labels"].as_array().unwrap() {
        let (key, value) = (entry["key"].as_str().unwrap(), entry["value"].as_str().unwrap());
        let selector = Resource::<kinds::Pod>::new()
            .where_label(key, value)
            .map(|pod| pod.label_selector().unwrap_or_default());
        assert_eq!(json!(shown(selector)), entry["selector"], "{key}={value}");
    }
}

#[test]
fn rate_limit_keys_and_query_strings_match() {
    let golden = golden();
    for (url, key) in golden["rate_limit_keys"].as_object().unwrap() {
        assert_eq!(json!(cluster_key(url)), *key, "{url}");
    }
    let cases = [
        (
            "selector",
            Query::new()
                .with("labelSelector", "env in (prod,stage),!canary")
                .with("pretty", 1),
        ),
        ("special", Query::new().with("x", "a b&c#d+e/f?g=h~i").with("empty", "")),
        (
            "repeated",
            Query::new()
                .with("command", vec!["sh", "-c", "echo hi"])
                .with("stdout", "true"),
        ),
        // PHP drops the `null` parameter; a Rust query has no null to drop.
        ("bools", Query::new().with("a", true).with("b", false)),
        ("unicode", Query::new().with("q", "héllo 日本")),
    ];
    for (case, query) in cases {
        assert_eq!(json!(query.to_query_string()), golden["query_strings"][case], "{case}");
    }
}

#[test]
fn images_volume_names_and_traefik_rules_match() {
    let golden = golden();
    for entry in golden["images"].as_array().unwrap() {
        let container = Container::new().set_image(entry["image"].as_str().unwrap(), entry["tag"].as_str());
        assert_eq!(json!(container.image()), entry["result"]);
    }
    for (name, expected) in golden["volume_names"].as_object().unwrap() {
        let secret = Resource::<kinds::Secret>::new().set_name(name.as_str());
        let config_map = Resource::<kinds::ConfigMap>::new().set_name(name.as_str());
        let secret = Volume::new().from_secret(&secret, None).unwrap();
        let config_map = Volume::new().from_config_map(&config_map, None).unwrap();
        assert_eq!(
            json!({"secret": secret.name(), "configMap": config_map.name()}),
            *expected,
            "{name}"
        );
    }
    for (host, expected) in golden["traefik_hosts"].as_object().unwrap() {
        let rule = TraefikRoute::host_rule(host).map(|route| route.to_value()["match"].as_str().unwrap().to_owned());
        assert_eq!(json!(shown(rule)), *expected, "{host}");
    }
    for (path, expected) in golden["traefik_paths"].as_object().unwrap() {
        let rule = TraefikRoute::path_rule(path).map(|route| route.to_value()["match"].as_str().unwrap().to_owned());
        assert_eq!(json!(shown(rule)), *expected, "{path}");
    }
    for entry in golden["traefik_ports"].as_array().unwrap() {
        let service = match &entry["port"] {
            Value::Number(port) => TraefikService::to("web", port.as_i64().unwrap()),
            port => TraefikService::to("web", port.as_str().unwrap()),
        };
        assert_eq!(service.to_value()["port"], entry["sent"], "{}", entry["port"]);
    }
}

#[test]
fn api_paths_match() {
    let golden = golden();
    for (path, expected) in golden["api_paths"].as_object().unwrap() {
        let api = ApiPath::parse(path);
        let ours = json!({
            "apiVersion": api.api_version,
            "namespace": api.namespace,
            "plural": api.plural,
            "name": api.name,
            "subresource": api.subresource,
            "version": api.version,
            "isResource": api.is_resource(),
            "label": api.label(),
        });
        assert_eq!(ours, *expected, "{path}");
    }
}

#[test]
fn accessor_kinds_plurals_and_exec_paths_match() {
    let golden = golden();
    let cluster = Cluster::new().with_url("https://k8s.test:6443");
    let mut kinds = Vec::new();
    macro_rules! describe {
        ($($method:ident => $name:literal => $kind:ident;)*) => {
            $(
                let resource = cluster.$method();
                kinds.push(($name.to_owned(), json!({
                    "kind": resource.kind(),
                    "apiVersion": resource.api_version(),
                    "plural": resource.plural(),
                    "namespaced": resource.uses_namespaces(),
                })));
            )*
        };
    }
    crate::cluster::accessors!(describe);
    assert_eq!(object(kinds), golden["kinds"]);

    for (word, plural) in golden["plurals"].as_object().unwrap() {
        assert_eq!(json!(php::plural(&word.to_lowercase())), *plural, "{word}");
    }

    let pod = Resource::<kinds::Pod>::from_value(json!({"metadata": {"name": "web-0", "namespace": "apps"}}));
    let path = pod
        .exec_path(["sh", "-c", "echo \"a b\" && ls ~/x"], None, false)
        .unwrap();
    assert_eq!(json!([path]), golden["exec_paths"]);
}

#[test]
fn a_non_string_name_is_a_type_error() {
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/goldens/contract/errors.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let error = path_segment::name(Some(&json!(42))).unwrap_err();
    assert_eq!(json!(error.to_string()), golden["resource"]["segment_name_type"]);
    assert!(matches!(
        path_segment::name(Some(&json!(""))),
        Err(KubernetesError::MissingName)
    ));
    assert!(matches!(path_segment::name(None), Err(KubernetesError::MissingName)));
}

/// Equal as PHP sees them: numbers by value (`1000.0` is `1000`), and an empty map is an
/// empty list (both are PHP's `[]`).
fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|((ka, va), (kb, vb))| ka == kb && same(va, vb))
        }
        (Value::Object(map), Value::Array(list)) | (Value::Array(list), Value::Object(map)) => {
            map.is_empty() && list.is_empty()
        }
        _ => left == right,
    }
}

#[test]
fn yaml_parses_like_symfony() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/goldens/contract/yaml.json");
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut failures = Vec::new();
    for case in &cases {
        let yaml = case["yaml"].as_str().unwrap();
        let got = crate::kubeconfig::yaml::parse(yaml);
        let ok = match (&got, case.get("parsed"), case.get("error_line")) {
            (Ok(value), Some(expected), None) => same(value, expected),
            (Err(error), None, Some(line)) => line.as_u64() == Some(error.line as u64),
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "{yaml:?}: rust {:?}, php {}",
                got.map_err(|error| error.line),
                case
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// Hostile or broken kubeconfigs never panic the reader: every prefix of each golden
/// document, each document with one character dropped or swapped for a YAML indicator, and
/// deep flow / block nesting all end in a value or an error.
#[test]
fn yaml_never_panics_on_mangled_input() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/goldens/contract/yaml.json");
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let indicators = [
        '-', ':', '[', ']', '{', '}', '\'', '"', '|', '>', '&', '*', '!', '#', '\n', ' ', '\t', '%', '<',
    ];
    let mut count = 0_usize;
    for case in &cases {
        let yaml = case["yaml"].as_str().unwrap();
        let boundaries: Vec<usize> = yaml.char_indices().map(|(at, _)| at).chain([yaml.len()]).collect();
        for pair in boundaries.windows(2) {
            let (at, next) = (pair[0], pair[1]);
            let _ = crate::kubeconfig::yaml::parse(&yaml[..at]);
            let _ = crate::kubeconfig::yaml::parse(&format!("{}{}", &yaml[..at], &yaml[next..]));
            for indicator in indicators {
                let _ = crate::kubeconfig::yaml::parse(&format!("{}{indicator}{}", &yaml[..at], &yaml[next..]));
                count += 1;
            }
        }
    }
    assert!(count > 10_000, "only {count} mutations");
    let _ = crate::kubeconfig::yaml::parse(&format!("a: {}", "[".repeat(512)));
    let _ = crate::kubeconfig::yaml::parse(&format!("a: {}", "{a: ".repeat(512)));
    let (mut nested, mut listed) = (String::new(), String::new());
    for depth in 0..512 {
        nested.push_str(&" ".repeat(depth));
        nested.push_str("k:\n");
        listed.push_str(&" ".repeat(depth * 2));
        listed.push_str("- \n");
    }
    let _ = crate::kubeconfig::yaml::parse(&nested);
    let _ = crate::kubeconfig::yaml::parse(&listed);
}
