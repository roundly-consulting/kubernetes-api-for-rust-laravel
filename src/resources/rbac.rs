//! Roles and bindings.

use serde_json::{Map, Value, json};

use crate::kind::kinds::{ClusterRole, ClusterRoleBinding, Role, RoleBinding};
use crate::types::strings;
use crate::{Attributes, KubernetesError, Resource};

const RBAC_GROUP: &str = "rbac.authorization.k8s.io";

fn rule<A: Into<String>, R: Into<String>, V: Into<String>>(
    api_groups: impl IntoIterator<Item = A>,
    resources: impl IntoIterator<Item = R>,
    verbs: impl IntoIterator<Item = V>,
) -> Value {
    json!({ "apiGroups": strings(api_groups), "resources": strings(resources), "verbs": strings(verbs) })
}

fn subject(kind: &str, name: &str) -> Map<String, Value> {
    let mut subject = Map::new();
    subject.insert("kind".to_owned(), json!(kind));
    subject.insert("name".to_owned(), json!(name));
    subject
}

impl Resource<ClusterRole> {
    /// Adds a policy rule.
    #[must_use]
    pub fn add_rule<A: Into<String>, R: Into<String>, V: Into<String>>(
        self,
        api_groups: impl IntoIterator<Item = A>,
        resources: impl IntoIterator<Item = R>,
        verbs: impl IntoIterator<Item = V>,
    ) -> Self {
        self.add_to_attribute("rules", rule(api_groups, resources, verbs))
    }

    /// `rules`.
    pub fn rules(&self) -> Vec<Value> {
        self.list_at("rules")
    }
}

impl Resource<Role> {
    /// Adds a policy rule.
    #[must_use]
    pub fn add_rule<A: Into<String>, R: Into<String>, V: Into<String>>(
        self,
        api_groups: impl IntoIterator<Item = A>,
        resources: impl IntoIterator<Item = R>,
        verbs: impl IntoIterator<Item = V>,
    ) -> Self {
        self.add_to_attribute("rules", rule(api_groups, resources, verbs))
    }

    /// `rules`.
    pub fn rules(&self) -> Vec<Value> {
        self.list_at("rules")
    }
}

impl Resource<ClusterRoleBinding> {
    /// Binds the `ClusterRole` `name`.
    #[must_use]
    pub fn set_role_ref(self, name: &str) -> Self {
        self.set_attribute(
            "roleRef",
            json!({ "apiGroup": RBAC_GROUP, "kind": "ClusterRole", "name": name }),
        )
    }

    /// `roleRef`.
    pub fn role_ref(&self) -> Map<String, Value> {
        self.map_at("roleRef")
    }

    /// Adds a `User` / `Group` subject, or a `ServiceAccount` subject (which needs a
    /// namespace on a cluster-wide binding).
    ///
    /// # Errors
    ///
    /// [`KubernetesError::SubjectNeedsNamespace`] for a `ServiceAccount` without one.
    pub fn add_subject(self, kind: &str, name: &str, namespace: Option<&str>) -> Result<Self, KubernetesError> {
        let mut entry = subject(kind, name);
        if kind == "ServiceAccount" {
            let namespace = namespace
                .filter(|namespace| !namespace.is_empty())
                .ok_or_else(|| KubernetesError::SubjectNeedsNamespace { name: name.to_owned() })?;
            entry.insert("namespace".to_owned(), json!(namespace));
        } else {
            entry.insert("apiGroup".to_owned(), json!(RBAC_GROUP));
        }
        Ok(self.add_to_attribute("subjects", entry))
    }

    /// `subjects`.
    pub fn subjects(&self) -> Vec<Value> {
        self.list_at("subjects")
    }
}

impl Resource<RoleBinding> {
    /// Binds the role `name` (`kind`: `Role`, or `ClusterRole`).
    #[must_use]
    pub fn set_role_ref(self, name: &str, kind: &str) -> Self {
        self.set_attribute("roleRef", json!({ "apiGroup": RBAC_GROUP, "kind": kind, "name": name }))
    }

    /// `roleRef`.
    pub fn role_ref(&self) -> Map<String, Value> {
        self.map_at("roleRef")
    }

    /// Adds a `User` / `Group` subject, or a `ServiceAccount` subject (its namespace defaults
    /// to the binding's own when left out).
    #[must_use]
    pub fn add_subject(self, kind: &str, name: &str, namespace: Option<&str>) -> Self {
        let mut entry = subject(kind, name);
        if kind == "ServiceAccount" {
            if let Some(namespace) = namespace {
                entry.insert("namespace".to_owned(), json!(namespace));
            }
        } else {
            entry.insert("apiGroup".to_owned(), json!(RBAC_GROUP));
        }
        self.add_to_attribute("subjects", entry)
    }

    /// `subjects`.
    pub fn subjects(&self) -> Vec<Value> {
        self.list_at("subjects")
    }
}
