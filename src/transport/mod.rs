//! How requests reach an apiserver: over HTTP ([`http`]), or into the fake's in-memory
//! apiserver. A [`Cluster`](crate::Cluster) holds one and turns error statuses into
//! [`ApiError`](crate::ApiError)s.

pub(crate) mod http;
pub(crate) mod lines;
pub(crate) mod tls;

use std::pin::Pin;

use ::http::{HeaderMap, Method};
use bytes::Bytes;
use futures_util::Stream;
use package_toolkit_for_rust_laravel::async_trait;
use serde_json::{Map, Value};

use crate::data::ExecResult;
use crate::{Cluster, KubernetesError, Query};

/// A request to the apiserver.
#[derive(Debug, Clone)]
pub(crate) struct ApiRequest {
    pub method: Method,
    pub path: String,
    pub query: Query,
    pub body: String,
    pub content_type: Option<String>,
}

impl ApiRequest {
    pub(crate) fn new(method: Method, path: impl Into<String>, query: Query, body: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            query,
            body: body.into(),
            content_type: None,
        }
    }

    pub(crate) fn content_type(mut self, content_type: impl Into<String>) -> Self {
        self.content_type = Some(content_type.into());
        self
    }
}

/// An apiserver's answer, read in full.
#[derive(Clone)]
pub struct ApiResponse {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
}

impl std::fmt::Debug for ApiResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ApiResponse")
            .field("status", &self.status)
            .field("bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl ApiResponse {
    pub(crate) fn new(status: u16, headers: HeaderMap, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers,
            body: body.into(),
        }
    }

    /// The HTTP status.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// The body.
    pub fn body(&self) -> &Bytes {
        &self.body
    }

    /// The body as text (invalid UTF-8 replaced).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body decoded as a JSON object; anything else (no JSON, a list, a scalar) is an empty
    /// object, as the PHP twin's `JsonPayload::decode`.
    pub fn object(&self) -> Map<String, Value> {
        decode_object(&self.body)
    }

    /// The body decoded as JSON (`Value::Null` when it isn't JSON).
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// A JSON object, or an empty one.
pub(crate) fn decode_object(body: &[u8]) -> Map<String, Value> {
    match serde_json::from_slice(body) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Body chunks as they arrive.
pub(crate) type Chunks = Pin<Box<dyn Stream<Item = Result<Bytes, KubernetesError>> + Send>>;

/// A streamed answer: the status and headers, then the body as it comes.
pub(crate) struct ApiStream {
    pub status: u16,
    pub headers: HeaderMap,
    pub chunks: Chunks,
}

/// Sends requests for a cluster.
#[async_trait]
pub(crate) trait Transport: Send + Sync {
    /// Sends `request` and reads the whole answer.
    async fn send(&self, cluster: &Cluster, request: ApiRequest) -> Result<ApiResponse, KubernetesError>;

    /// Sends `request` and hands back the answer as it streams in.
    async fn stream(&self, cluster: &Cluster, request: ApiRequest) -> Result<ApiStream, KubernetesError>;

    /// Runs a command in a pod (`path` is the `exec` subresource with its query).
    async fn exec(&self, cluster: &Cluster, path: &str) -> Result<ExecResult, KubernetesError>;
}
