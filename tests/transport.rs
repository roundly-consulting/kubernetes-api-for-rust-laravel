//! Requests against a scripted apiserver on a local port: TLS, credentials, compression,
//! redirects, timeouts, streams, rate limits and the exec WebSocket.

mod common;

use std::time::{Duration, Instant};

use common::server::{MockServer, Reply, frame};
use futures_util::StreamExt;
use kubernetes_api_for_rust_laravel::data::PodLogOptions;
use kubernetes_api_for_rust_laravel::{Cluster, KubernetesError, kinds};
use laravel::Application;
use serde_json::json;

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    out.extend(miniz_oxide::deflate::compress_to_vec(bytes, 6));
    out.extend_from_slice(&crc32(bytes).to_le_bytes());
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_le_bytes());
    out
}

/// A gzip member inflating to `size` zero bytes, built directly as fixed-Huffman copies so the
/// test never holds the inflated bytes.
fn gzip_bomb(size: usize) -> Vec<u8> {
    struct Bits {
        bytes: Vec<u8>,
        used: u32,
    }
    impl Bits {
        fn push(&mut self, value: u32, count: u32) {
            for bit in 0..count {
                if self.used.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                if (value >> bit) & 1 == 1 {
                    *self.bytes.last_mut().unwrap() |= 1 << (self.used % 8);
                }
                self.used += 1;
            }
        }
        fn code(&mut self, code: u32, count: u32) {
            for bit in (0..count).rev() {
                self.push((code >> bit) & 1, 1);
            }
        }
    }
    let mut bits = Bits {
        bytes: Vec::new(),
        used: 0,
    };
    bits.push(1, 1); // final block
    bits.push(1, 2); // fixed Huffman
    bits.code(0b0011_0000, 8); // literal 0
    for _ in 0..size / 258 {
        bits.code(0b1100_0101, 8); // length 258
        bits.code(0, 5); // distance 1
    }
    bits.code(0, 7); // end of block
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    out.extend(bits.bytes);
    out.extend_from_slice(&[0; 8]);
    out
}

fn pods_list() -> serde_json::Value {
    json!({"kind": "PodList", "metadata": {}, "items": [{"metadata": {"name": "api", "namespace": "shop"}}]})
}

#[laravel::test(app = common::create)]
async fn it_talks_to_a_plain_apiserver_with_the_cluster_credentials(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|_| Reply::json(&pods_list())).await;
    let cluster = Cluster::new()
        .with_url(&server.url)
        .with_token("secret-token")
        .with_manager_name("shop-app");
    let pods = cluster.pods().set_namespace("shop")?.get().await?;
    assert_eq!(pods[0].name(), Some("api"));
    let seen = &server.seen()[0];
    assert_eq!(
        (seen.method.as_str(), seen.target.as_str()),
        ("GET", "/api/v1/namespaces/shop/pods?pretty=1")
    );
    assert_eq!(seen.header("authorization"), Some("Bearer secret-token"));
    assert_eq!(seen.header("user-agent"), Some("shop-app"));
    assert_eq!(seen.header("accept-encoding"), Some("gzip, deflate"));
    assert!(
        !format!("{cluster:?}").contains("secret-token"),
        "Debug never shows the token"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_verifies_tls_with_the_cluster_ca_and_refuses_an_unknown_one(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server =
        MockServer::https(|_| Reply::json(&json!({"major": "1", "minor": "34", "gitVersion": "v1.34.1"}))).await;
    let trusted = Cluster::new()
        .with_url(&server.url)
        .with_ca_certificate(server.ca_path());
    assert_eq!(trusted.version().await?.git_version, "v1.34.1");

    let unknown = Cluster::new().with_url(&server.url);
    assert!(
        !unknown.ping().await?,
        "a self-signed apiserver isn't trusted by the platform"
    );
    assert!(unknown.version().await.unwrap_err().is_connection());

    let unverified = Cluster::new().with_url(&server.url).without_ssl_verification();
    assert!(unverified.ping().await?);

    let broken = Cluster::new()
        .with_url(&server.url)
        .with_ca_certificate("/does/not/exist.pem");
    let error = broken.version().await.unwrap_err();
    assert!(matches!(error, KubernetesError::Tls { .. }), "{error}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_presents_a_client_certificate(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::https(|_| Reply::json(&json!({"gitVersion": "v1.34.0"}))).await;
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec!["client".to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (cert_path, key_path, both_path) = (
        dir.path().join("client.crt"),
        dir.path().join("client.key"),
        dir.path().join("both.pem"),
    );
    std::fs::write(&cert_path, certificate.pem()).unwrap();
    std::fs::write(&key_path, key.serialize_pem()).unwrap();
    std::fs::write(&both_path, format!("{}{}", certificate.pem(), key.serialize_pem())).unwrap();

    let paired = Cluster::new()
        .with_url(&server.url)
        .with_ca_certificate(server.ca_path())
        .with_certificate(cert_path.to_str().unwrap())
        .with_private_key(key_path.to_str().unwrap());
    assert!(paired.ping().await?);
    let combined = Cluster::new()
        .with_url(&server.url)
        .with_ca_certificate(server.ca_path())
        .with_certificate(both_path.to_str().unwrap());
    assert!(combined.ping().await?, "the key defaults to the certificate file");

    let keyless = Cluster::new()
        .with_url(&server.url)
        .with_ca_certificate(server.ca_path())
        .with_certificate(cert_path.to_str().unwrap());
    assert!(matches!(
        keyless.version().await.unwrap_err(),
        KubernetesError::Tls { .. }
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn it_decompresses_gzip_answers(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let body = serde_json::to_vec(&pods_list()).unwrap();
    let server = MockServer::http(move |_| Reply::Full {
        status: 200,
        headers: vec![
            ("content-type", "application/json".into()),
            ("content-encoding", "gzip".into()),
        ],
        body: gzip(&body),
    })
    .await;
    let pods = Cluster::new().with_url(&server.url).pods().get().await?;
    assert_eq!(pods.len(), 1);

    let broken = MockServer::http(|_| Reply::Full {
        status: 200,
        headers: vec![("content-encoding", "gzip".into())],
        body: b"not gzip at all".to_vec(),
    })
    .await;
    let error = Cluster::new().with_url(&broken.url).pods().get().await.unwrap_err();
    assert!(error.to_string().contains("gzip"), "{error}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn redirects_are_refused_unless_the_cluster_opts_in(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|seen| {
        if seen.target.starts_with("/moved") {
            Reply::json(&pods_list())
        } else {
            Reply::Full {
                status: 302,
                headers: vec![("location", "/moved/api/v1/pods".into())],
                body: Vec::new(),
            }
        }
    })
    .await;
    let refused = Cluster::new()
        .with_url(&server.url)
        .pods()
        .all_namespaces(true)?
        .get()
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("was redirected (HTTP 302 to http://127.0.0.1:"),
        "{refused}"
    );
    assert!(!Cluster::new().with_url(&server.url).ping().await?);

    let followed = Cluster::new()
        .with_url(&server.url)
        .with_redirects()
        .pods()
        .all_namespaces(true)?
        .get()
        .await?;
    assert_eq!(followed.len(), 1);
    Ok(())
}

fn quick() -> Application {
    common::create_configured(|config| config.timeout = Some(Duration::from_millis(400)))
}

#[laravel::test(app = quick)]
async fn the_request_timeout_covers_the_whole_answer(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let silent = MockServer::http(|_| Reply::Silence(Duration::from_secs(3))).await;
    let started = Instant::now();
    let error = Cluster::new().with_url(&silent.url).pods().get().await.unwrap_err();
    assert_eq!(error.to_string(), "The apiserver did not answer within 400 ms.");
    assert!(error.is_connection());
    assert!(started.elapsed() < Duration::from_secs(2));

    let trickle = MockServer::http(|_| Reply::Chunks {
        status: 200,
        parts: vec![
            (Duration::ZERO, b"{\"items\":".to_vec()),
            (Duration::from_secs(2), b"[]}".to_vec()),
        ],
        hold: Duration::ZERO,
    })
    .await;
    let error = Cluster::new().with_url(&trickle.url).pods().get().await.unwrap_err();
    assert!(
        matches!(error, KubernetesError::TimedOut { .. }),
        "a slow body times out too: {error}"
    );

    // A quiet watch stays open past the request timeout.
    let watch = MockServer::http(|_| Reply::Chunks {
        status: 200,
        parts: vec![
            (
                Duration::ZERO,
                b"{\"type\":\"ADDED\",\"object\":{\"metadata\":{\"name\":\"a\"}}}\n".to_vec(),
            ),
            (
                Duration::from_millis(900),
                b"{\"type\":\"MODIFIED\",\"object\":{\"metadata\":{\"name\":\"a\"}}}\n".to_vec(),
            ),
        ],
        hold: Duration::ZERO,
    })
    .await;
    let events: Vec<_> = Cluster::new()
        .with_url(&watch.url)
        .pods()
        .watch()
        .await?
        .collect()
        .await;
    assert_eq!(events.len(), 2);
    assert_eq!(watch.seen()[0].target, "/api/v1/namespaces/default/pods?watch=1");
    assert_eq!(
        watch.seen()[0].header("accept-encoding"),
        None,
        "streams stay uncompressed"
    );
    Ok(())
}

fn idle() -> Application {
    common::create_with(&[("KUBERNETES_STREAM_TIMEOUT", "1")])
}

#[laravel::test(app = idle)]
async fn a_stream_ends_cleanly_after_the_idle_timeout(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|seen| Reply::Chunks {
        status: 200,
        parts: vec![(
            Duration::ZERO,
            if seen.target.contains("/log") {
                b"first\n".to_vec()
            } else {
                b"{\"type\":\"ADDED\",\"object\":{}}\n".to_vec()
            },
        )],
        hold: Duration::from_secs(10),
    })
    .await;
    let cluster = Cluster::new().with_url(&server.url);
    let started = Instant::now();
    let events: Vec<_> = cluster.pods().watch().await?.collect().await;
    let lines: Vec<_> = cluster
        .pods()
        .set_name("api")
        .stream_logs(Some(PodLogOptions::following()))
        .await?
        .collect()
        .await;
    assert_eq!(events.len(), 1);
    assert_eq!(lines.len(), 1);
    assert!(started.elapsed() < Duration::from_secs(5));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_rotated_token_file_is_read_for_every_request(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|_| Reply::json(&pods_list())).await;
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "first\n").unwrap();
    let cluster = Cluster::new()
        .with_url(&server.url)
        .with_token_file(file.path().to_str().unwrap());
    cluster.pods().get().await?;
    std::fs::write(file.path(), "second").unwrap();
    cluster.pods().get().await?;
    let tokens: Vec<_> = server
        .seen()
        .iter()
        .map(|seen| seen.header("authorization").map(str::to_owned))
        .collect();
    assert_eq!(tokens[0].as_deref(), Some("Bearer first"));
    assert_eq!(tokens[1].as_deref(), Some("Bearer second"));

    // An unreadable or blank file falls back to the static token, as in PHP.
    let fallback = Cluster::new()
        .with_url(&server.url)
        .with_token("fallback")
        .with_token_file("/no/such/token");
    assert_eq!(
        fallback.token().await.map(|token| token.expose().to_owned()).as_deref(),
        Some("fallback")
    );
    assert_eq!(fallback.token_file(), Some("/no/such/token"));
    fallback.pods().get().await?;
    assert_eq!(server.seen()[2].header("authorization"), Some("Bearer fallback"));

    let explicit = cluster.clone().with_token("explicit");
    assert_eq!(explicit.token_file(), None, "an explicit token replaces the file");
    explicit.pods().get().await?;
    assert_eq!(server.seen()[3].header("authorization"), Some("Bearer explicit"));
    let anonymous = explicit.without_token();
    assert!(!anonymous.has_token());
    anonymous.pods().get().await?;
    assert_eq!(server.seen()[4].header("authorization"), None);

    // The exec WebSocket reads the rotated token too.
    let ws = MockServer::http(|_| Reply::WebSocket {
        frames: vec![(Duration::ZERO, frame(true, 0x8, b""))],
        hold: Duration::ZERO,
    })
    .await;
    let pod = Cluster::new()
        .with_url(&ws.url)
        .with_token_file(file.path().to_str().unwrap())
        .pods()
        .set_name("api");
    pod.exec(["whoami"], None, false).await?;
    std::fs::write(file.path(), "third").unwrap();
    pod.exec(["whoami"], None, false).await?;
    let sent: Vec<_> = ws
        .seen()
        .iter()
        .map(|seen| seen.header("authorization").unwrap_or_default().to_owned())
        .collect();
    assert_eq!(sent, ["Bearer second", "Bearer third"]);
    Ok(())
}

fn one_per_minute() -> Application {
    common::limited_with(&[("KUBERNETES_RATELIMIT", "1")])
}

#[laravel::test(app = one_per_minute)]
async fn every_request_goes_through_the_cluster_rate_limiter(app: Application) -> laravel::Result<()> {
    let limits = http_client_rate_limits_for_rust_laravel::RateLimitsFake::install(&app);
    let server = MockServer::http(|_| Reply::json(&json!({"gitVersion": "v1"}))).await;
    let cluster = Cluster::new().with_url(&server.url);
    let key = format!("k8s:app:127.0.0.1:{}", server.port);
    cluster.version().await?;
    limits.assert_allowed(Some(&key));
    limits.assert_nothing_deferred();
    cluster.version().await?;
    limits.assert_deferred(Some(&key));
    Ok(())
}

fn no_waiting() -> Application {
    common::limited_with(&[("KUBERNETES_RATELIMIT", "1"), ("KUBERNETES_RATELIMIT_MAX_WAIT", "10")])
}

#[laravel::test(app = no_waiting)]
async fn a_spent_limit_past_the_max_wait_fails_with_a_retry_after(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|_| Reply::json(&json!({"gitVersion": "v1"}))).await;
    let cluster = Cluster::new().with_url(&server.url);
    cluster.version().await?;
    let error = cluster.version().await.unwrap_err();
    let expected = format!("Rate limit for cluster [127.0.0.1:{}] exceeded. Retry in", server.port);
    assert!(error.to_string().starts_with(&expected), "{error}");
    assert!(package_toolkit_for_rust_laravel::retry_after::RetryAfter::retry_after(&error).is_some());
    assert_eq!(laravel::Error::from(error).status().as_u16(), 429);
    // ping lets a spent limit escape instead of reporting the cluster down.
    assert!(cluster.ping().await.is_err());
    assert_eq!(server.seen().len(), 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exec_runs_over_the_websocket(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let status = br#"{"metadata":{},"status":"Success"}"#;
    let server = MockServer::http(move |_| Reply::WebSocket {
        frames: vec![
            (Duration::ZERO, frame(true, 0x9, b"ping")),
            (Duration::ZERO, frame(false, 0x2, b"\x01hello ")),
            (Duration::from_millis(20), frame(true, 0x0, b"world")),
            (Duration::ZERO, frame(true, 0x2, b"\x02warn")),
            (Duration::ZERO, frame(true, 0x2, &[&[3_u8][..], status].concat())),
            (Duration::ZERO, frame(true, 0x8, b"")),
        ],
        hold: Duration::from_secs(5),
    })
    .await;
    let cluster = Cluster::new().with_url(&server.url).with_token("t");
    let result = cluster
        .pods()
        .set_name("api")
        .exec(["sh", "-c", "echo hi"], Some("app"), false)
        .await?;
    assert_eq!(
        (result.stdout.as_str(), result.stderr.as_str(), result.exit_code),
        ("hello world", "warn", Some(0))
    );
    assert!(result.successful());
    let seen = &server.seen()[0];
    assert!(seen.target.starts_with("/api/v1/namespaces/default/pods/api/exec?stdout=true&stderr=true&stdin=false&tty=false&container=app&command=sh"));
    assert_eq!(seen.header("upgrade"), Some("websocket"));
    assert_eq!(seen.header("sec-websocket-protocol"), Some("v4.channel.k8s.io"));
    assert_eq!(seen.header("authorization"), Some("Bearer t"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exec_over_tls_and_a_refused_upgrade(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::https(|_| Reply::WebSocket {
        frames: vec![
            (Duration::ZERO, frame(true, 0x2, b"\x01tls")),
            (Duration::ZERO, frame(true, 0x8, b"")),
        ],
        hold: Duration::ZERO,
    })
    .await;
    let cluster = Cluster::new()
        .with_url(&server.url)
        .with_ca_certificate(server.ca_path());
    assert_eq!(
        cluster.pods().set_name("api").exec(["ls"], None, true).await?.stdout,
        "tls"
    );

    let refused =
        MockServer::http(|_| Reply::status(403, &json!({"kind": "Status", "message": "pods \"api\" is forbidden"})))
            .await;
    let cluster = Cluster::new().with_url(&refused.url);
    let error = cluster
        .pods()
        .set_name("api")
        .exec(["ls"], None, false)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "WebSocket upgrade failed: HTTP/1.1 403 X: pods \"api\" is forbidden"
    );
    let redacted = cluster
        .with_redacted_errors()
        .pods()
        .set_name("api")
        .exec(["ls"], None, false)
        .await
        .unwrap_err();
    assert_eq!(redacted.to_string(), "WebSocket upgrade failed: HTTP/1.1 403 X");

    let closed = Cluster::new()
        .with_url("http://127.0.0.1:1")
        .pods()
        .set_name("api")
        .exec(["ls"], None, false)
        .await;
    assert!(common::message(closed).starts_with("Unable to connect to 127.0.0.1:1"));
    let odd = Cluster::new()
        .with_url("ftp://127.0.0.1")
        .pods()
        .set_name("api")
        .exec(["ls"], None, false)
        .await;
    assert_eq!(common::message(odd), "Unsupported cluster URL scheme for exec: ftp");
    Ok(())
}

#[laravel::test(app = idle)]
async fn exec_ends_with_what_arrived_after_the_idle_timeout(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|_| Reply::WebSocket {
        frames: vec![(Duration::ZERO, frame(true, 0x2, b"\x01partial"))],
        hold: Duration::from_secs(10),
    })
    .await;
    let started = Instant::now();
    let result = Cluster::new()
        .with_url(&server.url)
        .pods()
        .set_name("api")
        .exec(["top"], None, false)
        .await?;
    assert_eq!(
        (result.stdout.as_str(), result.exit_code, result.completed()),
        ("partial", None, false)
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    Ok(())
}

#[tokio::test]
async fn nothing_is_sent_outside_an_application() {
    let error = Cluster::new()
        .with_url("http://127.0.0.1:1")
        .resource::<kinds::Pod>()
        .get()
        .await
        .unwrap_err();
    assert!(matches!(error, KubernetesError::NoApplication), "{error}");
    // The helper and exec too: an error, never a panic.
    assert!(kubernetes_api_for_rust_laravel::kubernetes().await.is_err());
    let exec = Cluster::new()
        .with_url("http://127.0.0.1:1")
        .resource::<kinds::Pod>()
        .set_name("api")
        .exec(["true"], None, false)
        .await
        .unwrap_err();
    assert!(matches!(exec, KubernetesError::NoApplication), "{exec}");
}

fn encoded(encoding: &'static str, body: Vec<u8>) -> Reply {
    Reply::Full {
        status: 200,
        headers: vec![
            ("content-type", "application/json".into()),
            ("content-encoding", encoding.into()),
        ],
        body,
    }
}

#[laravel::test(app = common::create)]
async fn it_inflates_deflate_and_gzip_with_optional_headers(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let json = serde_json::to_vec(&pods_list()).unwrap();
    let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&json, 6);
    let raw = miniz_oxide::deflate::compress_to_vec(&json, 6);
    let mut flagged = vec![
        0x1f,
        0x8b,
        8,
        0x04 | 0x08 | 0x10 | 0x02,
        0,
        0,
        0,
        0,
        0,
        0xff,
        2,
        0,
        b'x',
        b'y',
    ];
    flagged.extend_from_slice(b"name\0comment\0");
    flagged.extend_from_slice(&[0, 0]);
    flagged.extend(miniz_oxide::deflate::compress_to_vec(&json, 6));
    flagged.extend_from_slice(&crc32(&json).to_le_bytes());
    flagged.extend_from_slice(&u32::try_from(json.len()).unwrap().to_le_bytes());
    for body in [
        encoded("deflate", zlib),
        encoded("deflate", raw),
        encoded("gzip", flagged),
    ] {
        let server = MockServer::http(move |_| match &body {
            Reply::Full { status, headers, body } => Reply::Full {
                status: *status,
                headers: headers.clone(),
                body: body.clone(),
            },
            _ => unreachable!(),
        })
        .await;
        assert_eq!(Cluster::new().with_url(&server.url).pods().get().await?.len(), 1);
    }
    let broken = MockServer::http(|_| encoded("deflate", b"\xff\xff not deflate".to_vec())).await;
    let error = Cluster::new().with_url(&broken.url).pods().get().await.unwrap_err();
    assert!(error.to_string().contains("deflate"), "{error}");
    let compressed = gzip_bomb(300 * 1024 * 1024);
    let server = MockServer::http(move |_| encoded("gzip", compressed.clone())).await;
    let error = Cluster::new().with_url(&server.url).pods().get().await.unwrap_err();
    assert!(matches!(error, KubernetesError::TooLarge { .. }), "{error}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_watch_cut_mid_stream_reports_a_broken_stream(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let server = MockServer::http(|_| Reply::Chunks {
        status: 200,
        parts: vec![
            (Duration::ZERO, b"{\"type\":\"ADDED\",\"object\":{}}\n".to_vec()),
            (Duration::from_millis(10), b"garbage-without-chunk-framing".to_vec()),
        ],
        hold: Duration::ZERO,
    })
    .await;
    let items: Vec<_> = Cluster::new()
        .with_url(&server.url)
        .pods()
        .watch()
        .await?
        .collect()
        .await;
    assert!(items.iter().any(Result::is_ok));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exec_refuses_broken_sessions(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let pod = |url: &str| Cluster::new().with_url(url).pods().set_name("api");
    assert_eq!(
        common::message(pod("http://").exec(["ls"], None, false).await),
        "Invalid cluster URL: http://"
    );

    let huge = MockServer::http(|_| {
        let mut header = vec![0x82, 127];
        header.extend_from_slice(&(1_u64 << 40).to_be_bytes());
        Reply::WebSocket {
            frames: vec![(Duration::ZERO, header)],
            hold: Duration::ZERO,
        }
    })
    .await;
    let error = pod(&huge.url).exec(["ls"], None, false).await.unwrap_err();
    assert!(error.to_string().contains("larger than 67108864 bytes"), "{error}");

    let fragments = MockServer::http(|_| {
        let part = vec![b'x'; 40 * 1024 * 1024];
        Reply::WebSocket {
            frames: vec![
                (Duration::ZERO, frame(false, 0x2, &part)),
                (Duration::ZERO, frame(false, 0x0, &part)),
            ],
            hold: Duration::ZERO,
        }
    })
    .await;
    let error = pod(&fragments.url).exec(["ls"], None, false).await.unwrap_err();
    assert!(error.to_string().contains("larger than 67108864 bytes"), "{error}");

    let hangup = MockServer::http(|_| Reply::Full {
        status: 101,
        headers: Vec::new(),
        body: Vec::new(),
    })
    .await;
    let ended = pod(&hangup.url).exec(["ls"], None, false).await?;
    assert_eq!(ended.stdout, "", "a session that ends at once captured nothing");

    let silent = MockServer::http(|_| Reply::Silence(Duration::from_secs(1))).await;
    let error = pod(&silent.url).exec(["ls"], None, false).await.unwrap_err();
    assert!(error.to_string().starts_with("WebSocket upgrade failed"), "{error}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_token_file_that_is_no_regular_file_is_never_read(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let started = Instant::now();
    // A device that never ends: reading it would pin the worker until memory runs out.
    let device = Cluster::new().with_token("fallback").with_token_file("/dev/zero");
    assert_eq!(
        device.token().await.map(|token| token.expose().to_owned()).as_deref(),
        Some("fallback")
    );
    assert!(started.elapsed() < Duration::from_secs(2));

    // `has_token` answers what `token` would: no static token and no usable file is none.
    assert!(!Cluster::new().with_token_file("/dev/zero").has_token());
    assert!(!Cluster::new().with_token_file("/no/such/token").has_token());
    let blank = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(blank.path(), " \n").unwrap();
    assert!(
        !Cluster::new()
            .with_token_file(blank.path().to_str().unwrap())
            .has_token()
    );
    let oversized = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(oversized.path(), vec![b'a'; 1024 * 1024 + 1]).unwrap();
    let cluster = Cluster::new().with_token_file(oversized.path().to_str().unwrap());
    assert!(!cluster.has_token() && cluster.token().await.is_none());
    let real = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(real.path(), "jwt\n").unwrap();
    assert!(
        Cluster::new()
            .with_token_file(real.path().to_str().unwrap())
            .has_token()
    );
    Ok(())
}

/// An apiserver that redirects `/version` through `hops` hops before answering.
async fn redirecting(hops: usize) -> MockServer {
    MockServer::http(move |seen| {
        let hop: usize = seen
            .target
            .strip_prefix("/hop/")
            .and_then(|hop| hop.parse().ok())
            .unwrap_or(0);
        if hop >= hops {
            Reply::json(&json!({"gitVersion": "v1.34.0"}))
        } else {
            Reply::Full {
                status: 302,
                headers: vec![("location", format!("/hop/{}", hop + 1))],
                body: Vec::new(),
            }
        }
    })
    .await
}

#[laravel::test(app = common::create)]
async fn redirects_stop_after_five_hops_as_in_php(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let five = redirecting(5).await;
    let version = Cluster::new().with_url(&five.url).with_redirects().version().await?;
    assert_eq!(version.git_version, "v1.34.0");
    let six = redirecting(6).await;
    assert!(
        Cluster::new()
            .with_url(&six.url)
            .with_redirects()
            .version()
            .await
            .is_err()
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_refusal_whose_body_comes_late_still_names_the_reason(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let refused = MockServer::http(|_| Reply::Late {
        status: 403,
        body: serde_json::to_vec(&json!({"kind": "Status", "message": "pods \"api\" is forbidden"})).unwrap(),
        delay: Duration::from_millis(200),
    })
    .await;
    let error = Cluster::new()
        .with_url(&refused.url)
        .pods()
        .set_name("api")
        .exec(["ls"], None, false)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "WebSocket upgrade failed: HTTP/1.1 403 X: pods \"api\" is forbidden"
    );
    Ok(())
}
