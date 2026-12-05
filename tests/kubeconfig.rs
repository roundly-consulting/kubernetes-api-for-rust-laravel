//! Kubeconfig files resolve like the PHP twin resolves them (`kubeconfig.json`): contexts,
//! relative paths, inline PEM data, token files, the guards and the `KUBECONFIG` merge.

use kubernetes_api_for_rust_laravel::data::KubeConfig;
use kubernetes_api_for_rust_laravel::{KubeConfigError, KubeConfigLoader};
use serde_json::{Value, json};

mod common;

fn describe(config: Result<KubeConfig, KubeConfigError>, dir: &str) -> Value {
    let config = match config {
        Ok(config) => config,
        Err(error) => return json!({"error": error.to_string().replace(dir, "{dir}")}),
    };
    let file = |path: &Option<String>| -> Value {
        match path {
            None => Value::Null,
            Some(path) if path.starts_with(dir) || path.starts_with("/abs") => json!(path.replace(dir, "{dir}")),
            Some(path) => json!(format!("temp:{}", std::fs::read_to_string(path).unwrap_or_default())),
        }
    };
    json!({
        "server": config.server,
        "token": config.token,
        "tokenFile": config.token_file.as_ref().map(|path| path.replace(dir, "{dir}")),
        "clientCertificate": file(&config.client_certificate_path),
        "clientKey": file(&config.client_key_path),
        "certificateAuthority": file(&config.certificate_authority_path),
        "verify": config.verify,
        "namespace": config.namespace,
        "hasClientCertificate": config.has_client_certificate(),
    })
}

fn loader() -> KubeConfigLoader {
    KubeConfigLoader::new().with_kubeconfig_env(None).with_home(None)
}

#[tokio::test]
async fn kubeconfig_files_resolve_like_the_php_twin() {
    let golden = common::golden("kubeconfig.json");
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_str().unwrap().to_owned();
    std::fs::create_dir_all(temp.path().join("sub")).unwrap();
    std::fs::write(temp.path().join("token.txt"), "  file-token\n").unwrap();
    std::fs::write(temp.path().join("sub/client.crt"), "CERT-FILE").unwrap();

    let cases: Vec<&String> = golden
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, case)| case.get("yaml").is_some())
        .map(|(name, _)| name)
        .collect();
    assert_eq!(cases.len(), 15);
    for case in cases {
        let yaml = golden[case]["yaml"].as_str().unwrap();
        let path = format!("{dir}/{case}.yaml");
        std::fs::write(&path, yaml).unwrap();
        let resolved = describe(loader().load(Some(&path), None).await, &dir);
        assert_eq!(resolved, golden[case]["resolved"], "{case}");
    }

    let token = format!("{dir}/token.yaml");
    let other = describe(loader().load(Some(&token), Some("other")).await, &dir);
    assert_eq!(other, golden["token"]["other_context"]);
    let unknown = describe(loader().load(Some(&token), Some("ghost")).await, &dir);
    assert_eq!(unknown, golden["token"]["unknown_context"]);
    let missing = describe(loader().load(Some(&format!("{dir}/ghost.yaml")), None).await, &dir);
    assert_eq!(json!({"resolved": missing}), golden["missing_file"]);

    // KUBECONFIG merge: the first current-context and the first entry of a name win; missing
    // files are skipped.
    let files = ["ghost.yaml", "token_file.yaml", "token.yaml", "token_file.yaml"];
    let env = files
        .iter()
        .map(|file| format!("{dir}/{file}"))
        .collect::<Vec<_>>()
        .join(":");
    let merged = KubeConfigLoader::new().with_kubeconfig_env(Some(&env)).with_home(None);
    let ours = json!({
        "files": files,
        "resolved": describe(merged.load(None, None).await, &dir),
        "prod": describe(merged.load(None, Some("prod")).await, &dir),
    });
    assert_eq!(ours, golden["merged"]);
}
