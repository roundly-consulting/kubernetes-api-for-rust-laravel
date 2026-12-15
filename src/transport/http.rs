//! Requests over HTTP(S) through Laravel's HTTP client: authenticated, rate limited, with
//! the cluster's TLS settings, a timeout that covers the whole answer, and a bounded body.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::future::Future;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use http::HeaderMap;
use http_client_rate_limits_for_rust_laravel::{Limit, RateLimit, RateLimitError, rate_limits};
use laravel::context::Context;
use laravel::http::client::{self, Client, PendingRequest, reqwest};
use package_toolkit_for_rust_laravel::async_trait;

use super::{ApiRequest, ApiResponse, ApiStream, Transport, tls};
use crate::data::ExecResult;
use crate::websocket::connection::ExecConnection;
use crate::{Cluster, KubernetesConfig, KubernetesError, support};

/// The most of an answer read into memory (256 MiB, after decompression).
pub(crate) const MAX_BODY_BYTES: usize = 256 * 1024 * 1024;

/// Sends requests to a real apiserver.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HttpTransport;

#[async_trait]
impl Transport for HttpTransport {
    async fn send(&self, cluster: &Cluster, request: ApiRequest) -> Result<ApiResponse, KubernetesError> {
        let config = KubernetesConfig::current();
        let pending = prepare(cluster, &config, &request, false).await?;
        let timeout = config.request_timeout();
        let read = async move {
            let streamed = pending.timeout(timeout).stream().await.map_err(connection)?;
            read_all(streamed, timeout).await
        };
        Box::pin(throttled(
            cluster,
            &config,
            within(timeout, read),
            |response: &ApiResponse| response.headers.clone(),
        ))
        .await
    }

    async fn stream(&self, cluster: &Cluster, request: ApiRequest) -> Result<ApiStream, KubernetesError> {
        let config = KubernetesConfig::current();
        let pending = prepare(cluster, &config, &request, true).await?;
        let idle = config.stream_idle_timeout();
        let open = async move {
            let streamed = pending.timeout(idle).stream().await.map_err(connection)?;
            Ok(streamed)
        };
        let streamed = Box::pin(throttled(
            cluster,
            &config,
            within(config.request_timeout(), open),
            |streamed: &client::StreamedResponse| streamed.headers().clone(),
        ))
        .await?;
        let status = streamed.status().as_u16();
        let headers = streamed.headers().clone();
        let chunks = stream::unfold(Some(streamed.chunks()), |chunks| async move {
            let mut chunks = chunks?;
            match chunks.next().await {
                Some(Ok(chunk)) => Some((Ok(chunk), Some(chunks))),
                // The idle stream timeout passed: the stream ends cleanly.
                Some(Err(error)) if error.is_timeout() => None,
                Some(Err(error)) => Some((
                    Err(KubernetesError::StreamBroken {
                        reason: error.to_string(),
                    }),
                    None,
                )),
                None => None,
            }
        });
        Ok(ApiStream {
            status,
            headers,
            chunks: Box::pin(chunks),
        })
    }

    async fn exec(&self, cluster: &Cluster, path: &str) -> Result<ExecResult, KubernetesError> {
        if Context::current().is_none() {
            return Err(KubernetesError::NoApplication);
        }
        let config = KubernetesConfig::current();
        ExecConnection::new(cluster, Duration::from_secs(30), config.stream_idle_timeout())
            .with_socket_timeout(config.connect_timeout)
            .send(path)
            .await
    }
}

fn connection(error: client::Error) -> KubernetesError {
    if error.is_timeout() {
        KubernetesError::TimedOut { after: Duration::ZERO }
    } else {
        KubernetesError::Connection(error)
    }
}

async fn within<T>(
    timeout: Duration,
    work: impl Future<Output = Result<T, KubernetesError>>,
) -> Result<T, KubernetesError> {
    let result = if timeout.is_zero() {
        work.await
    } else {
        tokio::time::timeout(timeout, work)
            .await
            .map_err(|_| KubernetesError::TimedOut { after: timeout })?
    };
    result.map_err(|error| match error {
        KubernetesError::TimedOut { after } if after.is_zero() => KubernetesError::TimedOut { after: timeout },
        other => other,
    })
}

/// The request with the cluster's URL, credentials, TLS, user agent and body.
async fn prepare(
    cluster: &Cluster,
    config: &KubernetesConfig,
    request: &ApiRequest,
    stream: bool,
) -> Result<PendingRequest, KubernetesError> {
    if Context::current().is_none() {
        return Err(KubernetesError::NoApplication);
    }
    if cluster.url().is_empty() {
        return Err(KubernetesError::MissingUrl {
            cluster: cluster.name().map(str::to_owned),
        });
    }
    let follow = cluster.follows_redirects() || config.allow_redirects;
    let client = client_for(cluster, follow, config).await?;
    let query = request.query.to_query_string();
    let url = join(cluster.url(), &request.path);
    let url = if query.is_empty() {
        url
    } else {
        format!("{url}?{query}")
    };
    let mut pending = client.request(request.method.clone(), url);
    // The client's own headers (token, user agent, content type, encoding) are never replaced.
    for (name, value) in config
        .headers
        .iter()
        .filter(|(name, _)| !OWN_HEADERS.iter().any(|own| own.eq_ignore_ascii_case(name)))
    {
        pending = pending.header(name, value);
    }
    // Streams stay uncompressed: a decoder in front of a watch would hold its events back.
    if !stream {
        pending = pending.header("Accept-Encoding", "gzip, deflate");
    }
    if let Some(manager) = cluster.manager_name().filter(|manager| !manager.is_empty()) {
        pending = pending.user_agent(manager);
    }
    if let Some(token) = cluster.token().await {
        pending = pending.token(token.expose());
    }
    let content_type = request.content_type.as_deref().unwrap_or("application/json");
    Ok(pending.body(Bytes::from(request.body.clone()), content_type))
}

/// `Http::baseUrl($url)->send($method, $path)`: one slash between them.
fn join(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// The headers the client sets itself, which `KubernetesConfig::headers` can't replace.
const OWN_HEADERS: [&str; 4] = ["authorization", "user-agent", "content-type", "accept-encoding"];

/// Redirects a cluster that opted in follows, as Guzzle's default `allow_redirects` (5).
const MAX_REDIRECTS: usize = 5;

/// Clients kept at once; past it the cache starts over (each holds a connection pool).
const MAX_CLIENTS: usize = 64;

/// Identity (TLS settings, file paths, redirect policy) → (file stamps, client).
static CLIENTS: LazyLock<RwLock<HashMap<String, (String, Client)>>> = LazyLock::new(|| RwLock::new(HashMap::new()));

/// A client per TLS identity and redirect policy, so connections are shared. A certificate
/// file rewritten since (its mtime moved) replaces the identity's client, never adds one.
async fn client_for(
    cluster: &Cluster,
    follow_redirects: bool,
    config: &KubernetesConfig,
) -> Result<Client, KubernetesError> {
    let proxy = config.proxy.clone().filter(|proxy| !proxy.trim().is_empty());
    let connect_timeout = config.connect_timeout.filter(|timeout| !timeout.is_zero());
    let mut identity = format!(
        "{}|{follow_redirects}|{}|{connect_timeout:?}",
        cluster.verifies(),
        proxy.as_deref().unwrap_or_default()
    );
    let mut stamps = String::new();
    for path in [cluster.ca_certificate(), cluster.certificate(), cluster.private_key()] {
        identity.push('|');
        stamps.push('|');
        if let Some(path) = path {
            let modified = tokio::fs::metadata(path)
                .await
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_nanos());
            identity.push_str(path);
            let _ = write!(stamps, "{modified}");
        }
    }
    if let Some(client) = CLIENTS.read().ok().and_then(|clients| {
        clients
            .get(&identity)
            .filter(|(current, _)| *current == stamps)
            .map(|(_, client)| client.clone())
    }) {
        return Ok(client);
    }
    let tls = tls::client_config(cluster).await?;
    let client = Client::new().configure_transport(move |transport| {
        let policy = if follow_redirects {
            reqwest::redirect::Policy::limited(MAX_REDIRECTS)
        } else {
            reqwest::redirect::Policy::none()
        };
        let mut transport = transport
            .tls_backend_preconfigured(rustls::ClientConfig::clone(&tls))
            .redirect(policy)
            .retry(reqwest::retry::never());
        // Checked at boot, so a proxy here is a URL.
        if let Some(proxy) = proxy.as_deref().and_then(|proxy| reqwest::Proxy::all(proxy).ok()) {
            transport = transport.proxy(proxy);
        }
        if let Some(timeout) = connect_timeout {
            transport = transport.connect_timeout(timeout);
        }
        transport
    });
    if let Ok(mut clients) = CLIENTS.write() {
        if clients.len() >= MAX_CLIENTS && !clients.contains_key(&identity) {
            clients.clear();
        }
        clients.insert(identity, (stamps, client.clone()));
    }
    Ok(client)
}

/// Reads the whole body, at most [`MAX_BODY_BYTES`], decompressing gzip or deflate.
async fn read_all(streamed: client::StreamedResponse, timeout: Duration) -> Result<ApiResponse, KubernetesError> {
    let status = streamed.status().as_u16();
    let headers = streamed.headers().clone();
    let mut body = Vec::new();
    let mut chunks = streamed.chunks();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| match connection(error) {
            KubernetesError::TimedOut { .. } => KubernetesError::TimedOut { after: timeout },
            other => other,
        })?;
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(KubernetesError::TooLarge { limit: MAX_BODY_BYTES });
        }
        body.extend_from_slice(&chunk);
    }
    let body = decompress(&headers, body)?;
    Ok(ApiResponse::new(status, headers, body))
}

fn decompress(headers: &HeaderMap, body: Vec<u8>) -> Result<Vec<u8>, KubernetesError> {
    let encoding = headers
        .get(http::header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map_or_default(|value| value.trim().to_ascii_lowercase());
    let broken = |what: &str| KubernetesError::StreamBroken {
        reason: format!("the {what} body can't be decoded"),
    };
    let too_large = |error: &miniz_oxide::inflate::DecompressError| {
        matches!(error.status, miniz_oxide::inflate::TINFLStatus::HasMoreOutput)
    };
    match encoding.as_str() {
        "gzip" | "x-gzip" => {
            let deflated = gzip_payload(&body).ok_or_else(|| broken("gzip"))?;
            miniz_oxide::inflate::decompress_to_vec_with_limit(deflated, MAX_BODY_BYTES).map_err(|error| {
                if too_large(&error) {
                    KubernetesError::TooLarge { limit: MAX_BODY_BYTES }
                } else {
                    broken("gzip")
                }
            })
        }
        "deflate" => miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&body, MAX_BODY_BYTES)
            .or_else(|_| miniz_oxide::inflate::decompress_to_vec_with_limit(&body, MAX_BODY_BYTES))
            .map_err(|error| {
                if too_large(&error) {
                    KubernetesError::TooLarge { limit: MAX_BODY_BYTES }
                } else {
                    broken("deflate")
                }
            }),
        _ => Ok(body),
    }
}

/// The raw deflate stream inside a gzip member (RFC 1952).
fn gzip_payload(body: &[u8]) -> Option<&[u8]> {
    if body.len() < 18 || body[0] != 0x1f || body[1] != 0x8b || body[2] != 8 {
        return None;
    }
    let flags = body[3];
    let mut offset = 10_usize;
    if flags & 0x04 != 0 {
        let extra = usize::from(u16::from_le_bytes([*body.get(offset)?, *body.get(offset + 1)?]));
        offset = offset.checked_add(2 + extra)?;
    }
    for flag in [0x08_u8, 0x10] {
        if flags & flag != 0 {
            let end = body.get(offset..)?.iter().position(|byte| *byte == 0)?;
            offset += end + 1;
        }
    }
    if flags & 0x02 != 0 {
        offset += 2;
    }
    body.get(offset..body.len().checked_sub(8)?)
}

/// The rate limiter for `cluster` (`None` when throttling is off).
async fn limiter(cluster: &Cluster, config: &KubernetesConfig) -> Result<Option<RateLimit>, KubernetesError> {
    if !config.rate_limit_enabled {
        return Ok(None);
    }
    let api = rate_limits()
        .await
        .map_err(|_| KubernetesError::RateLimitsUnavailable)?;
    let owner = if config.rate_limit_owner.trim().is_empty() {
        "app"
    } else {
        config.rate_limit_owner.as_str()
    };
    let max = u32::try_from(i64::from(config.rate_limit)).unwrap_or(u32::MAX);
    let mut limit = api
        .make(Limit::new(max, config.rate_limit_timespan))
        .by(format!("k8s:{owner}:{}", support::cluster_key(cluster.url())))
        .adaptive(config.rate_limit_adaptive);
    if let Some(wait) = config.rate_limit_max_wait {
        limit = limit.max_wait(Duration::from_millis(wait));
    }
    if let Some(jitter) = config.rate_limit_jitter {
        limit = limit.jitter(Duration::from_millis(jitter));
    }
    Ok(Some(limit))
}

/// Runs `work` inside a rate-limit slot, then feeds the answer's headers back (a 429's
/// `Retry-After`).
async fn throttled<T>(
    cluster: &Cluster,
    config: &KubernetesConfig,
    work: impl Future<Output = Result<T, KubernetesError>> + Send,
    headers: impl Fn(&T) -> HeaderMap,
) -> Result<T, KubernetesError> {
    let Some(limiter) = limiter(cluster, config).await? else {
        return work.await;
    };
    let outcome = limiter
        .handle(work)
        .await
        .map_err(|error| rate_limit_error(cluster, error))?;
    if let Ok(answer) = &outcome {
        limiter
            .adapt(&headers(answer))
            .await
            .map_err(|error| rate_limit_error(cluster, error))?;
    }
    outcome
}

fn rate_limit_error(cluster: &Cluster, error: RateLimitError) -> KubernetesError {
    match error {
        RateLimitError::RateLimitExceeded { delay_ms, .. } => KubernetesError::RateLimitExceeded {
            cluster: cluster
                .name()
                .map_or_else(|| support::cluster_key(cluster.url()), str::to_owned),
            retry_after_seconds: u64::try_from(delay_ms.max(0)).unwrap_or(0).div_ceil(1000),
        },
        other => KubernetesError::RateLimits(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_rewritten_certificate_file_replaces_its_client() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap().to_owned();
        let cluster = Cluster::new()
            .with_url("https://k8s.test")
            .without_ssl_verification()
            .with_ca_certificate(&path);
        let entries = || {
            CLIENTS
                .read()
                .unwrap()
                .keys()
                .filter(|identity| identity.contains(&path))
                .count()
        };
        for second in 1..=3 {
            let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + second);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
            client_for(&cluster, false, &KubernetesConfig::current()).await.unwrap();
        }
        assert_eq!(entries(), 1);
    }

    #[test]
    fn urls_join_like_laravel() {
        assert_eq!(
            join("https://rancher.test/k8s/clusters/c-1/", "/api/v1/pods"),
            "https://rancher.test/k8s/clusters/c-1/api/v1/pods"
        );
        assert_eq!(
            join("https://k8s.test:6443", "/version"),
            "https://k8s.test:6443/version"
        );
    }

    #[test]
    fn bodies_decompress() {
        let mut headers = HeaderMap::new();
        assert_eq!(decompress(&headers, b"plain".to_vec()).unwrap(), b"plain");
        headers.insert(
            http::header::CONTENT_ENCODING,
            http::HeaderValue::from_static("deflate"),
        );
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(b"hello", 6);
        assert_eq!(decompress(&headers, compressed).unwrap(), b"hello");
        headers.insert(http::header::CONTENT_ENCODING, http::HeaderValue::from_static("gzip"));
        let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
        gzip.extend(miniz_oxide::deflate::compress_to_vec(b"zipped", 6));
        gzip.extend([0; 8]);
        assert_eq!(decompress(&headers, gzip).unwrap(), b"zipped");
        assert!(decompress(&headers, b"junk".to_vec()).is_err());
    }
}
