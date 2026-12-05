//! Query strings: an ordered list of parameters, encoded as PHP's
//! `http_build_query($query, '', '&', PHP_QUERY_RFC3986)` with repeated list keys unindexed.

use crate::php::{filter_bool, rawurlencode};

/// A query-string value, as PHP's `http_build_query` encodes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryValue {
    /// A string.
    String(String),
    /// An integer.
    Int(i64),
    /// A boolean (`1` / `0` on the wire).
    Bool(bool),
    /// A list, repeated as `key=a&key=b`.
    List(Vec<String>),
}

impl QueryValue {
    /// The value as the fake apiserver reads it (`$query['limit']`).
    pub(crate) fn as_string(&self) -> String {
        match self {
            Self::String(value) => value.clone(),
            Self::Int(value) => value.to_string(),
            Self::Bool(flag) => if *flag { "1" } else { "" }.to_owned(),
            Self::List(values) => values.join(","),
        }
    }

    pub(crate) fn truthy(&self) -> bool {
        match self {
            Self::String(value) => filter_bool(value).unwrap_or(false),
            Self::Int(value) => *value == 1,
            Self::Bool(flag) => *flag,
            Self::List(values) => !values.is_empty(),
        }
    }
}

impl From<&str> for QueryValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for QueryValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&String> for QueryValue {
    fn from(value: &String) -> Self {
        Self::String(value.clone())
    }
}

impl From<i64> for QueryValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for QueryValue {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<u32> for QueryValue {
    fn from(value: u32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<bool> for QueryValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<Vec<String>> for QueryValue {
    fn from(value: Vec<String>) -> Self {
        Self::List(value)
    }
}

impl From<Vec<&str>> for QueryValue {
    fn from(value: Vec<&str>) -> Self {
        Self::List(value.into_iter().map(str::to_owned).collect())
    }
}

/// `http_build_query($query, '', '&', PHP_QUERY_RFC3986)`, with repeated list keys unindexed.
fn build_query<'a>(entries: impl IntoIterator<Item = (&'a str, &'a QueryValue)>) -> String {
    let mut parts = Vec::new();
    for (key, value) in entries {
        let key = rawurlencode(key);
        match value {
            QueryValue::String(value) => parts.push(format!("{key}={}", rawurlencode(value))),
            QueryValue::Int(value) => parts.push(format!("{key}={value}")),
            QueryValue::Bool(flag) => parts.push(format!("{key}={}", u8::from(*flag))),
            QueryValue::List(values) => {
                for value in values {
                    parts.push(format!("{key}={}", rawurlencode(value)));
                }
            }
        }
    }
    parts.join("&")
}

/// The parameters of a request, in order.
///
/// Every list and read operation takes one; [`Query::pretty`] (`pretty=1`) is the PHP twin's
/// default. Setting a key that is already there replaces its value in place, as a PHP array
/// does.
///
/// ```
/// use kubernetes_api_for_rust_laravel::Query;
///
/// let query = Query::pretty().with("resourceVersion", "0").with("pretty", false);
/// assert_eq!(query.to_query_string(), "pretty=0&resourceVersion=0");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    entries: Vec<(String, QueryValue)>,
}

impl Query {
    /// No parameters.
    pub fn new() -> Self {
        Self::default()
    }

    /// `pretty=1`, the default of every read and write.
    pub fn pretty() -> Self {
        Self::new().with("pretty", 1)
    }

    /// The query with `key` set to `value`.
    #[must_use]
    pub fn with(mut self, key: impl Into<String>, value: impl Into<QueryValue>) -> Self {
        self.set(key, value);
        self
    }

    /// Sets `key` to `value`, in place when the key is already there.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<QueryValue>) {
        let key = key.into();
        let value = value.into();
        if let Some(entry) = self.entries.iter_mut().find(|(existing, _)| *existing == key) {
            entry.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    /// Sets `key` only when it isn't there yet (PHP's `??=`).
    pub fn set_if_absent(&mut self, key: impl Into<String>, value: impl Into<QueryValue>) {
        let key = key.into();
        if !self.contains(&key) {
            self.entries.push((key, value.into()));
        }
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&QueryValue> {
        self.entries
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value)
    }

    /// Whether `key` is set.
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Whether there are no parameters.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The parameters, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &QueryValue)> {
        self.entries.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// The encoded query string, without the leading `?`.
    pub fn to_query_string(&self) -> String {
        build_query(self.iter())
    }
}

impl<K: Into<String>, V: Into<QueryValue>> FromIterator<(K, V)> for Query {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut query = Self::new();
        for (key, value) in iter {
            query.set(key, value);
        }
        query
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_encodes_like_php() {
        let query = Query::new()
            .with("command", vec!["sh", "-c", "echo hi"])
            .with("stdout", "true")
            .with("a", true)
            .with("b", false)
            .with("q", "h\u{e9}llo 日本");
        assert_eq!(
            query.to_query_string(),
            "command=sh&command=-c&command=echo%20hi&stdout=true&a=1&b=0&q=h%C3%A9llo%20%E6%97%A5%E6%9C%AC"
        );
    }
}
