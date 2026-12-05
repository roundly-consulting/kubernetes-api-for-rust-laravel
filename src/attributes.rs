//! The attribute bag every resource and typed part keeps: a JSON object read and written with
//! dotted paths (`metadata.name`, `spec.template.spec.containers`), with the original values
//! kept for [`Attributes::is_dirty`] and [`Attributes::discard_changes`].
//!
//! The paths behave like Laravel's `Arr::get` / `Arr::set` / `Arr::forget`, which the PHP twin
//! uses, so manifests come out the same.

use serde_json::{Map, Value};

use crate::php;

/// Dotted-path access to a resource's or a typed part's JSON.
///
/// Every resource ([`Resource`](crate::Resource)) and typed part ([`Container`](crate::types::Container),
/// [`Probe`](crate::types::Probe), …) implements it. The setters consume and return the value,
/// so they chain:
///
/// ```
/// use kubernetes_api_for_rust_laravel::{Attributes, Resource, kinds::ConfigMap};
/// use serde_json::json;
///
/// let config = Resource::<ConfigMap>::new()
///     .set_attribute("metadata.name", "app")
///     .set_attribute("data", json!({ "mode": "live" }))
///     .add_to_attribute("metadata.finalizers", "example.com/cleanup");
///
/// assert_eq!(config.attribute_str("data.mode"), Some("live"));
/// assert_eq!(config.attribute("metadata.finalizers.0"), Some(&json!("example.com/cleanup")));
/// ```
pub trait Attributes: Sized {
    /// The current attributes.
    fn attributes(&self) -> &Map<String, Value>;

    #[doc(hidden)]
    fn attributes_mut(&mut self) -> &mut Map<String, Value>;

    #[doc(hidden)]
    fn original_attributes(&self) -> &Map<String, Value>;

    #[doc(hidden)]
    fn original_attributes_mut(&mut self) -> &mut Map<String, Value>;

    /// Sets the value at a dotted `path`, creating the objects on the way.
    #[must_use]
    fn set_attribute(mut self, path: &str, value: impl Into<Value>) -> Self {
        set_path(self.attributes_mut(), path, value.into());
        self
    }

    /// Appends `value` to the list at `path` (creating it).
    #[must_use]
    fn add_to_attribute(mut self, path: &str, value: impl Into<Value>) -> Self {
        add_to_path(self.attributes_mut(), path, value.into(), true);
        self
    }

    /// Merges the entries of `value` (an object or a list) into the value at `path`, as PHP's
    /// `array_merge` (`addToAttribute($path, $value, wrap: false)`).
    #[must_use]
    fn merge_into_attribute(mut self, path: &str, value: impl Into<Value>) -> Self {
        add_to_path(self.attributes_mut(), path, value.into(), false);
        self
    }

    /// The value at a dotted `path`.
    fn attribute(&self, path: &str) -> Option<&Value> {
        get_path(self.attributes(), path)
    }

    /// The string at `path`.
    fn attribute_str(&self, path: &str) -> Option<&str> {
        self.attribute(path).and_then(Value::as_str)
    }

    /// Removes the value at a dotted `path`.
    #[must_use]
    fn remove_attribute(mut self, path: &str) -> Self {
        remove_path(self.attributes_mut(), path);
        self
    }

    /// Replaces every attribute.
    #[must_use]
    fn set_attributes(mut self, attributes: Map<String, Value>) -> Self {
        *self.attributes_mut() = attributes;
        self
    }

    /// The value at `path` as it was loaded (or last synced).
    fn original_attribute(&self, path: &str) -> Option<&Value> {
        get_path(self.original_attributes(), path)
    }

    /// Whether the attributes changed since they were loaded (or last synced).
    fn is_dirty(&self) -> bool {
        self.attributes() != self.original_attributes()
    }

    /// Takes the current attributes as the original ones.
    #[must_use]
    fn sync(mut self) -> Self {
        let current = self.attributes().clone();
        *self.original_attributes_mut() = current;
        self
    }

    /// Puts the original attributes back.
    #[must_use]
    fn discard_changes(mut self) -> Self {
        let original = self.original_attributes().clone();
        *self.attributes_mut() = original;
        self
    }

    /// Runs `apply` when `condition` holds (PHP's `when()`).
    #[must_use]
    fn when(self, condition: bool, apply: impl FnOnce(Self) -> Self) -> Self {
        if condition { apply(self) } else { self }
    }
}

/// `Arr::get`: the whole key first, then the dotted walk.
pub(crate) fn get_path<'a>(map: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    if let Some(value) = map.get(path) {
        return Some(value);
    }
    let (first, rest) = path.split_once('.')?;
    php::data_get(map.get(first)?, rest)
}

/// `Arr::set`.
pub(crate) fn set_path(map: &mut Map<String, Value>, path: &str, value: Value) {
    let mut segments = path.split('.');
    let Some(first) = segments.next() else {
        return;
    };
    let rest: Vec<&str> = segments.collect();
    if rest.is_empty() {
        map.insert(first.to_owned(), value);
        return;
    }
    let slot = map.entry(first.to_owned()).or_insert(Value::Null);
    set_in(slot, &rest, value);
}

fn set_in(slot: &mut Value, segments: &[&str], value: Value) {
    let Some((segment, rest)) = segments.split_first() else {
        *slot = value;
        return;
    };
    if let Value::Array(items) = slot {
        match segment.parse::<usize>() {
            Ok(index) if index < items.len() => {
                if let Some(child) = items.get_mut(index) {
                    set_in(child, rest, value);
                }
                return;
            }
            Ok(index) if index == items.len() => {
                items.push(Value::Null);
                if let Some(child) = items.last_mut() {
                    set_in(child, rest, value);
                }
                return;
            }
            _ => *slot = list_to_object(std::mem::take(items)),
        }
    }
    if !slot.is_object() {
        *slot = Value::Object(Map::new());
    }
    if let Value::Object(map) = slot {
        let child = map.entry((*segment).to_owned()).or_insert(Value::Null);
        set_in(child, rest, value);
    }
}

fn list_to_object(items: Vec<Value>) -> Value {
    Value::Object(
        items
            .into_iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
    )
}

/// `Arr::forget`. A PHP array emptied this way is a JSON `[]`, so an object left empty becomes
/// an empty list.
pub(crate) fn remove_path(map: &mut Map<String, Value>, path: &str) {
    if map.shift_remove(path).is_some() {
        return;
    }
    let segments: Vec<&str> = path.split('.').collect();
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        return;
    }
    if let Some(slot) = map.get_mut(*first) {
        remove_in(slot, rest);
    }
}

fn remove_in(slot: &mut Value, segments: &[&str]) {
    let Some((segment, rest)) = segments.split_first() else {
        return;
    };
    match slot {
        Value::Object(map) => {
            if rest.is_empty() {
                if map.shift_remove(*segment).is_some() && map.is_empty() {
                    *slot = Value::Array(Vec::new());
                }
            } else if let Some(child) = map.get_mut(*segment) {
                remove_in(child, rest);
            }
        }
        Value::Array(items) => {
            let Ok(index) = segment.parse::<usize>() else {
                return;
            };
            if index >= items.len() {
                return;
            }
            if !rest.is_empty() {
                if let Some(child) = items.get_mut(index) {
                    remove_in(child, rest);
                }
                return;
            }
            if index + 1 == items.len() {
                items.pop();
            } else {
                // PHP's unset() leaves the other indexes as keys: the list becomes an object.
                let mut object = Map::new();
                for (position, item) in std::mem::take(items).into_iter().enumerate() {
                    if position != index {
                        object.insert(position.to_string(), item);
                    }
                }
                *slot = Value::Object(object);
            }
        }
        _ => {}
    }
}

/// `addToAttribute`: `array_merge((array) $current, $wrap ? [$value] : $value)`.
pub(crate) fn add_to_path(map: &mut Map<String, Value>, path: &str, value: Value, wrap: bool) {
    let current = get_path(map, path).cloned().unwrap_or(Value::Null);
    let merged = array_merge(current, if wrap { Value::Array(vec![value]) } else { value });
    set_path(map, path, merged);
}

fn array_merge(current: Value, addition: Value) -> Value {
    let current = match current {
        Value::Null => Value::Array(Vec::new()),
        Value::Object(map) if map.is_empty() => Value::Array(Vec::new()),
        Value::Array(items) => Value::Array(items),
        Value::Object(map) => Value::Object(map),
        scalar => Value::Array(vec![scalar]),
    };
    let addition = match addition {
        Value::Object(map) if map.is_empty() => Value::Array(Vec::new()),
        Value::Null => Value::Array(Vec::new()),
        Value::Array(items) => Value::Array(items),
        Value::Object(map) => Value::Object(map),
        scalar => Value::Array(vec![scalar]),
    };
    match (current, addition) {
        (Value::Array(mut items), Value::Array(more)) => {
            items.extend(more);
            Value::Array(items)
        }
        (current, addition) => {
            let mut merged = Map::new();
            let mut next = 0_usize;
            for source in [current, addition] {
                let entries: Vec<(String, Value)> = match source {
                    Value::Object(map) => map.into_iter().collect(),
                    Value::Array(items) => items
                        .into_iter()
                        .enumerate()
                        .map(|(index, item)| (index.to_string(), item))
                        .collect(),
                    _ => Vec::new(),
                };
                for (key, item) in entries {
                    if key.parse::<usize>().is_ok() {
                        merged.insert(next.to_string(), item);
                        next += 1;
                    } else {
                        merged.insert(key, item);
                    }
                }
            }
            Value::Object(merged)
        }
    }
}

/// PHP's `collect($attributes)->sortKeys()`: the top-level keys sorted.
pub(crate) fn sort_keys(map: &Map<String, Value>) -> Map<String, Value> {
    let mut entries: Vec<(&String, &Value)> = map.iter().collect();
    entries.sort_by(|left, right| compare_keys(left.0, right.0));
    entries
        .into_iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// PHP 8's `SORT_REGULAR` for array keys: integers numerically, before and against strings as
/// strings.
fn compare_keys(left: &str, right: &str) -> std::cmp::Ordering {
    match (left.parse::<i64>(), right.parse::<i64>()) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        _ => left.cmp(right),
    }
}

/// Turns a non-empty list at `path` into an object (`labels`, `annotations`, `data`: always
/// maps on the wire).
pub(crate) fn force_object(map: &mut Map<String, Value>, path: &str) {
    let Some(Value::Array(items)) = get_path(map, path) else {
        return;
    };
    if items.is_empty() {
        return;
    }
    let object = list_to_object(items.clone());
    set_path(map, path, object);
}

/// A plain attribute bag (the PHP twin's `Type`): sub-objects such as `DeleteOptions`.
///
/// ```
/// use kubernetes_api_for_rust_laravel::{Attributes, types::Type};
///
/// let options = Type::new().set_attribute("propagationPolicy", "Background").set_attribute("gracePeriodSeconds", 0);
/// assert_eq!(options.to_json(), r#"{"gracePeriodSeconds":0,"propagationPolicy":"Background"}"#);
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Type {
    attributes: Map<String, Value>,
    original: Map<String, Value>,
}

impl Type {
    /// An empty part.
    pub fn new() -> Self {
        Self::default()
    }

    /// A part holding `attributes` (an object; anything else is empty).
    pub fn from_value(attributes: Value) -> Self {
        let attributes = match attributes {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        Self {
            original: attributes.clone(),
            attributes,
        }
    }

    /// The attributes with the top-level keys sorted (PHP's `toArray()`).
    pub fn to_value(&self) -> Value {
        Value::Object(sort_keys(&self.attributes))
    }

    /// The JSON PHP's `toJson()` prints: compact, slashes escaped.
    pub fn to_json(&self) -> String {
        php::json_encode_escaped(&self.to_value())
    }

    /// Pretty JSON with unescaped slashes, as the PHP twin sends it.
    pub fn to_pretty_json(&self) -> String {
        php::json_encode(&self.to_value(), true)
    }
}

impl Attributes for Type {
    fn attributes(&self) -> &Map<String, Value> {
        &self.attributes
    }

    fn attributes_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.attributes
    }

    fn original_attributes(&self) -> &Map<String, Value> {
        &self.original
    }

    fn original_attributes_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.original
    }
}

impl From<Type> for Value {
    fn from(part: Type) -> Self {
        part.to_value()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    #[test]
    fn paths_behave_like_laravel_arr() {
        let mut attributes = map(json!({"a": {"b": 1}, "x.y": 2, "list": [{"n": 1}]}));
        assert_eq!(get_path(&attributes, "x.y"), Some(&json!(2)));
        assert_eq!(get_path(&attributes, "list.0.n"), Some(&json!(1)));
        set_path(&mut attributes, "a.c.d", json!(3));
        set_path(&mut attributes, "list.0.m", json!(4));
        assert_eq!(attributes.get("a"), Some(&json!({"b": 1, "c": {"d": 3}})));
        remove_path(&mut attributes, "a.c.d");
        assert_eq!(attributes.get("a"), Some(&json!({"b": 1, "c": []})));
        remove_path(&mut attributes, "x.y");
        assert!(!attributes.contains_key("x.y"));
        set_path(&mut attributes, "s", json!("scalar"));
        set_path(&mut attributes, "s.t", json!(1));
        assert_eq!(attributes.get("s"), Some(&json!({"t": 1})));
    }

    #[test]
    fn merging_is_array_merge() {
        assert_eq!(array_merge(json!(null), json!([1])), json!([1]));
        assert_eq!(array_merge(json!({}), json!({"a": 1})), json!({"a": 1}));
        assert_eq!(array_merge(json!({"a": 1}), json!([2])), json!({"a": 1, "0": 2}));
        assert_eq!(array_merge(json!("x"), json!([2])), json!(["x", 2]));
        assert_eq!(
            array_merge(json!([1, 2]), json!({"k": 3})),
            json!({"0": 1, "1": 2, "k": 3})
        );
    }

    #[test]
    fn removing_from_a_list_keeps_php_keys() {
        let mut attributes = map(json!({"l": [1, 2, 3]}));
        remove_path(&mut attributes, "l.1");
        assert_eq!(attributes.get("l"), Some(&json!({"0": 1, "2": 3})));
        let mut attributes = map(json!({"l": [1, 2]}));
        remove_path(&mut attributes, "l.1");
        remove_path(&mut attributes, "l.9");
        assert_eq!(attributes.get("l"), Some(&json!([1])));
    }

    #[test]
    fn keys_sort_like_php() {
        let sorted = sort_keys(&map(json!({"b": 1, "10": 2, "9": 3, "a": 4})));
        assert_eq!(sorted.keys().cloned().collect::<Vec<_>>(), vec!["9", "10", "a", "b"]);
        let mut forced = map(json!({"m": {"l": ["x"]}}));
        force_object(&mut forced, "m.l");
        assert_eq!(forced.get("m"), Some(&json!({"l": {"0": "x"}})));
    }
}
