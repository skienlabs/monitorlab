//! Generic access to every resource type (custom resources included): discovery, tables, YAML,
//! apply / replace / delete, rollouts, node drain, debug containers and merged workload logs.

use super::*;
use std::collections::HashMap;

/// Shown instead of Secret / ConfigMap values the user may not see.
pub const HIDDEN: &str = "<hidden>";
const TABLE: &str = "application/json;as=Table;v=v1;g=meta.k8s.io,application/json";
pub(super) const META: &str = "application/json;as=PartialObjectMetadataList;v=v1;g=meta.k8s.io,application/json";

#[derive(Debug, Clone)]
pub struct ApiRes {
    pub group: String,
    pub version: String,
    pub resource: String,
    pub kind: String,
    pub namespaced: bool,
    pub verbs: Vec<String>,
    pub short: Vec<String>,
}

/// One URL path segment. Only names Kubernetes itself would accept, so nothing can step out of the path.
fn seg(v: &str) -> Result<String> {
    if v.is_empty() || v == "." || v == ".." || v.len() > 253 || !v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b)) {
        bail!("'{v}' is not a valid name");
    }
    Ok(enc(v))
}

pub(super) fn res_path(group: &str, version: &str, resource: &str, ns: Option<&str>, name: Option<&str>) -> Result<String> {
    let mut p = if group.is_empty() { format!("/api/{}", seg(version)?) } else { format!("/apis/{}/{}", seg(group)?, seg(version)?) };
    if let Some(n) = ns.filter(|n| !n.is_empty()) {
        p.push_str(&format!("/namespaces/{}", seg(n)?));
    }
    p.push_str(&format!("/{}", seg(resource)?));
    if let Some(n) = name {
        p.push_str(&format!("/{}", seg(n)?));
    }
    Ok(p)
}

fn split_api(api: &str) -> (&str, &str) {
    api.split_once('/').unwrap_or(("", api))
}

fn holds_values(kind: &str) -> bool {
    matches!(kind, "Secret" | "ConfigMap")
}

/// Hide the values of a Secret or ConfigMap, including the copy kubectl keeps in an annotation.
pub(super) fn redact(v: &mut Value) -> bool {
    if !holds_values(s(v, &["kind"])) {
        return false;
    }
    for f in ["data", "stringData", "binaryData"] {
        if let Some(o) = v.get_mut(f).and_then(Value::as_object_mut) {
            for x in o.values_mut() {
                *x = json!(HIDDEN);
            }
        }
    }
    if let Some(a) = v.pointer_mut("/metadata/annotations").and_then(Value::as_object_mut) {
        a.remove("kubectl.kubernetes.io/last-applied-configuration");
    }
    true
}

/// For comparing two states of a Secret without showing it: equal values stay hidden, changed ones say so.
fn redact_pair(before: &mut Value, after: &mut Value) {
    if s(after, &["kind"]) != "Secret" && s(before, &["kind"]) != "Secret" {
        return;
    }
    for f in ["data", "stringData"] {
        let old = before.get(f).cloned().unwrap_or(Value::Null);
        if let Some(o) = after.get_mut(f).and_then(Value::as_object_mut) {
            for (k, x) in o.iter_mut() {
                *x = json!(if old.get(k) == Some(x) { HIDDEN } else { "<hidden, new value>" });
            }
        }
        if let Some(o) = before.get_mut(f).and_then(Value::as_object_mut) {
            for x in o.values_mut() {
                *x = json!(HIDDEN);
            }
        }
    }
    for v in [before, after] {
        if let Some(a) = v.pointer_mut("/metadata/annotations").and_then(Value::as_object_mut) {
            a.remove("kubectl.kubernetes.io/last-applied-configuration");
        }
    }
}

/// Drop server-managed fields, for comparing.
fn comparable(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(m) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        for k in ["managedFields", "resourceVersion", "uid", "creationTimestamp", "generation", "selfLink"] {
            m.remove(k);
        }
    }
    if let Some(o) = v.as_object_mut() {
        o.remove("status");
    }
    v
}

/// apiVersion, kind, metadata first, then the rest: the order people write.
pub(super) fn to_yaml(v: &Value) -> String {
    let Some(o) = v.as_object() else { return serde_yaml::to_string(v).unwrap_or_default() };
    let mut out = String::new();
    let first = ["apiVersion", "kind", "metadata"];
    for k in first.iter().map(|k| k.to_string()).chain(o.keys().filter(|k| !first.contains(&k.as_str()) && *k != "status").cloned()).chain(["status".to_string()]) {
        if let Some(x) = o.get(&k) {
            out.push_str(&serde_yaml::to_string(&json!({ k: x })).unwrap_or_default());
        }
    }
    out
}

/// Split and parse a multi-document YAML text; `kind: List` is unfolded.
fn documents(yaml: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for (i, d) in serde_yaml::Deserializer::from_str(yaml).enumerate() {
        let v = serde_yaml::Value::deserialize(d).map_err(|e| anyhow!("YAML error in document {}: {e}", i + 1))?;
        if v.is_null() {
            continue;
        }
        let v: Value = serde_json::to_value(&v).map_err(|e| anyhow!("document {}: {e}", i + 1))?;
        if !v.is_object() {
            bail!("document {} is not a Kubernetes object", i + 1);
        }
        if s(&v, &["kind"]).ends_with("List") && v.get("items").map(Value::is_array).unwrap_or(false) {
            out.extend(arr(&v, &["items"]).iter().cloned());
        } else {
            out.push(v);
        }
    }
    if out.is_empty() {
        bail!("there is nothing to apply");
    }
    if out.len() > 200 {
        bail!("at most 200 objects can be applied at once");
    }
    Ok(out)
}
use serde::Deserialize;

/// `spec.selector` of a workload as a label selector string.
pub(super) fn selector_of(w: &Value) -> String {
    let mut parts: Vec<String> = w
        .pointer("/spec/selector/matchLabels")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or(""))).collect())
        .unwrap_or_default();
    for e in arr(w, &["spec", "selector", "matchExpressions"]) {
        let k = s(e, &["key"]);
        let vals = arr(e, &["values"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",");
        match s(e, &["operator"]) {
            "In" => parts.push(format!("{k} in ({vals})")),
            "NotIn" => parts.push(format!("{k} notin ({vals})")),
            "Exists" => parts.push(k.to_string()),
            "DoesNotExist" => parts.push(format!("!{k}")),
            _ => {}
        }
    }
    parts.join(",")
}

impl Kube {
    pub(super) async fn get_as(&self, path: &str, accept: &str) -> Result<Value> {
        let mut r = self.http.request(reqwest::Method::GET, format!("{}{path}", self.base)).header("accept", accept);
        if let Some(t) = &self.token {
            r = r.bearer_auth(t);
        }
        self.send(r).await
    }

    /// Object, or None when it does not exist.
    async fn find(&self, path: &str) -> Result<Option<Value>> {
        match self.get(path).await {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.to_string().ends_with("(404)") => Ok(None),
            Err(e) => Err(e),
        }
    }

    // ------------------------------------------------------------------ discovery

    async fn group_resources(&self, group: &str, version: &str) -> Result<Vec<ApiRes>> {
        let path = if group.is_empty() { format!("/api/{version}") } else { format!("/apis/{group}/{version}") };
        let v = self.get(&path).await?;
        Ok(arr(&v, &["resources"])
            .iter()
            .filter(|r| !s(r, &["name"]).contains('/'))
            .map(|r| ApiRes {
                group: group.to_string(),
                version: version.to_string(),
                resource: s(r, &["name"]).to_string(),
                kind: s(r, &["kind"]).to_string(),
                namespaced: r.get("namespaced").and_then(Value::as_bool).unwrap_or(false),
                verbs: arr(r, &["verbs"]).iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                short: arr(r, &["shortNames"]).iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            })
            .collect())
    }

    async fn discover(&self) -> Result<Arc<Vec<ApiRes>>> {
        if let Some((at, v)) = self.discovery.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            if at.elapsed() < Duration::from_secs(60) {
                return Ok(v);
            }
        }
        let groups = self.get("/apis").await?;
        let mut list = vec![(String::new(), "v1".to_string())];
        for g in arr(&groups, &["groups"]) {
            list.push((s(g, &["name"]).to_string(), s(g, &["preferredVersion", "version"]).to_string()));
        }
        // An unavailable aggregated API (e.g. metrics) must not hide the others.
        let res = futures_util::future::join_all(list.iter().map(|(g, v)| self.group_resources(g, v))).await;
        let mut out = Vec::new();
        for (i, r) in res.into_iter().enumerate() {
            match r {
                Ok(mut v) => out.append(&mut v),
                Err(e) if i == 0 => return Err(e),
                Err(e) => tracing::debug!("kubernetes discovery of {}: {e:#}", list[i].0),
            }
        }
        let out = Arc::new(out);
        *self.discovery.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), out.clone()));
        Ok(out)
    }

    /// Resource type of an `apiVersion` + `kind`.
    async fn resolve(&self, api: &str, kind: &str) -> Result<ApiRes> {
        let (g, v) = split_api(api);
        if let Some(r) = self.discover().await?.iter().find(|r| r.group == g && r.version == v && r.kind == kind) {
            return Ok(r.clone());
        }
        // Not the preferred version, or created a moment ago (a CRD earlier in the same file).
        seg(v)?;
        if !g.is_empty() {
            seg(g)?;
        }
        self.group_resources(g, v)
            .await
            .ok()
            .and_then(|l| l.into_iter().find(|r| r.kind == kind))
            .ok_or_else(|| anyhow!("the cluster does not know {kind} in {api}"))
    }

    pub async fn api_resources(&self) -> Result<Value> {
        let rows: Vec<Value> = self
            .discover()
            .await?
            .iter()
            .filter(|r| r.verbs.iter().any(|v| v == "list"))
            .map(|r| json!({ "group": r.group, "version": r.version, "resource": r.resource, "kind": r.kind, "namespaced": r.namespaced, "verbs": r.verbs, "short": r.short }))
            .collect();
        Ok(Value::Array(rows))
    }

    // ------------------------------------------------------------------ tables and YAML

    pub async fn table(&self, group: &str, version: &str, resource: &str, ns: Option<&str>, selector: Option<&str>) -> Result<Value> {
        let mut path = format!("{}?limit=1000", res_path(group, version, resource, ns, None)?);
        if let Some(l) = selector.filter(|l| !l.trim().is_empty()) {
            path.push_str(&format!("&labelSelector={}", enc(l.trim())));
        }
        let t = self.get_as(&path, TABLE).await?;
        let more = t.pointer("/metadata/remainingItemCount").and_then(Value::as_u64).unwrap_or(0);
        let meta = |o: &Value| {
            json!({
                "namespace": s(o, &["metadata", "namespace"]), "name": s(o, &["metadata", "name"]),
                "created": ts_ms(s(o, &["metadata", "creationTimestamp"])),
                "labels": o.pointer("/metadata/labels").cloned().unwrap_or(json!({})),
                "deleting": !s(o, &["metadata", "deletionTimestamp"]).is_empty(),
            })
        };
        if s(&t, &["kind"]) == "Table" {
            // Age is shown from the timestamp; keep the rest of the server's columns.
            let cols: Vec<(usize, &Value)> = arr(&t, &["columnDefinitions"]).iter().enumerate().filter(|(_, c)| !matches!(s(c, &["name"]), "Name" | "Age" | "Created At")).collect();
            let rows: Vec<Value> = arr(&t, &["rows"])
                .iter()
                .map(|r| {
                    let mut m = meta(r.get("object").unwrap_or(&Value::Null));
                    let cells = arr(r, &["cells"]);
                    m["cells"] = cols.iter().map(|(i, _)| cells.get(*i).cloned().unwrap_or(Value::Null)).collect();
                    m
                })
                .collect();
            let columns: Vec<Value> = cols
                .iter()
                .map(|(_, c)| json!({ "name": s(c, &["name"]), "type": s(c, &["type"]), "wide": c.get("priority").and_then(Value::as_i64).unwrap_or(0) > 0, "help": s(c, &["description"]) }))
                .collect();
            return Ok(json!({ "columns": columns, "rows": rows, "more": more }));
        }
        // Aggregated APIs without table support answer with the plain list.
        let rows: Vec<Value> = arr(&t, &["items"])
            .iter()
            .map(|o| {
                let mut m = meta(o);
                m["cells"] = json!([]);
                m
            })
            .collect();
        Ok(json!({ "columns": [], "rows": rows, "more": more }))
    }

    pub async fn object(&self, group: &str, version: &str, resource: &str, ns: Option<&str>, name: &str, reveal: bool) -> Result<Value> {
        let mut v = self.get(&res_path(group, version, resource, ns, Some(name))?).await?;
        if let Some(m) = v.get_mut("metadata").and_then(Value::as_object_mut) {
            m.remove("managedFields");
        }
        let has_values = holds_values(s(&v, &["kind"]));
        if !reveal {
            redact(&mut v);
        }
        let mut q = format!("involvedObject.name={name}");
        let uid = s(&v, &["metadata", "uid"]);
        if !uid.is_empty() {
            q.push_str(&format!(",involvedObject.uid={uid}"));
        }
        let ev = match ns.filter(|n| !n.is_empty()) {
            Some(n) => format!("/api/v1/namespaces/{}/events?fieldSelector={}", seg(n)?, enc(&q)),
            None => format!("/api/v1/events?fieldSelector={}", enc(&q)),
        };
        let mut events: Vec<Value> = self
            .items(&ev)
            .await
            .unwrap_or_default()
            .iter()
            .map(|e| {
                let last = if s(e, &["lastTimestamp"]).is_empty() { s(e, &["eventTime"]) } else { s(e, &["lastTimestamp"]) };
                json!({ "type": s(e, &["type"]), "reason": s(e, &["reason"]), "message": s(e, &["message"]), "count": e.get("count").and_then(Value::as_u64).unwrap_or(1), "last": ts_ms(last) })
            })
            .collect();
        events.sort_by_key(|r| std::cmp::Reverse(r["last"].as_i64().unwrap_or(0)));
        let yaml = to_yaml(&v);
        Ok(json!({ "yaml": yaml, "object": v, "events": events, "hidden": has_values && !reveal, "has_values": has_values }))
    }

    // ------------------------------------------------------------------ apply / delete

    async fn apply_one(&self, mut doc: Value, ns_default: &str, dry_run: bool, replace: bool, force: bool) -> Result<Value> {
        let (api, kind) = (s(&doc, &["apiVersion"]).to_string(), s(&doc, &["kind"]).to_string());
        let name = s(&doc, &["metadata", "name"]).to_string();
        if api.is_empty() || kind.is_empty() {
            bail!("apiVersion and kind are required");
        }
        if name.is_empty() {
            bail!("{kind}: metadata.name is required");
        }
        if holds_values(&kind) && ["data", "stringData", "binaryData"].iter().any(|f| doc.get(*f).and_then(Value::as_object).map(|o| o.values().any(|v| v == HIDDEN)).unwrap_or(false)) {
            bail!("{kind} {name}: some values are hidden. Show the values before editing, otherwise they would be overwritten");
        }
        let res = self.resolve(&api, &kind).await?;
        let ns = if res.namespaced {
            let n = s(&doc, &["metadata", "namespace"]);
            let n = if n.is_empty() { ns_default.to_string() } else { n.to_string() };
            doc["metadata"]["namespace"] = json!(n);
            Some(n)
        } else {
            None
        };
        let path = res_path(&res.group, &res.version, &res.resource, ns.as_deref(), Some(&name))?;
        let before = self.find(&path).await?;
        if let Some(m) = doc.get_mut("metadata").and_then(Value::as_object_mut) {
            m.remove("managedFields");
            if !replace {
                for k in ["resourceVersion", "uid", "creationTimestamp", "generation", "selfLink"] {
                    m.remove(k);
                }
            }
        }
        let dry = if dry_run { "&dryRun=All" } else { "" };
        let after = if replace {
            if before.is_none() {
                bail!("{kind} {name} no longer exists");
            }
            self.send(self.req(reqwest::Method::PUT, &format!("{path}?fieldManager=monitorlab{dry}")).json(&doc)).await?
        } else {
            if let Some(o) = doc.as_object_mut() {
                o.remove("status");
            }
            let r = self
                .req(reqwest::Method::PATCH, &format!("{path}?fieldManager=monitorlab&force={force}{dry}"))
                .header("content-type", "application/apply-patch+yaml")
                .body(doc.to_string());
            self.send(r).await?
        };
        let mut b = before.as_ref().map(comparable).unwrap_or(Value::Null);
        let mut a = comparable(&after);
        let action = if before.is_none() {
            "created"
        } else if a == b {
            "unchanged"
        } else {
            "updated"
        };
        redact_pair(&mut b, &mut a);
        Ok(json!({
            "kind": kind, "namespace": ns, "name": name, "action": action,
            "group": res.group, "version": res.version, "resource": res.resource,
            "before": if b.is_null() { String::new() } else { to_yaml(&b) }, "after": to_yaml(&a),
        }))
    }

    pub async fn apply(&self, yaml: &str, ns: Option<&str>, dry_run: bool, replace: bool, force: bool) -> Result<Value> {
        let docs = documents(yaml)?;
        if replace && docs.len() != 1 {
            bail!("the editor saves one object at a time");
        }
        let ns = ns.filter(|n| !n.is_empty()).unwrap_or("default");
        let mut rows = Vec::new();
        let mut failed = 0;
        // Namespaces the same text creates: a dry run cannot see them, so say that instead of "not found".
        let new_ns: Vec<String> = docs.iter().filter(|d| s(d, &["kind"]) == "Namespace").map(|d| s(d, &["metadata", "name"]).to_string()).collect();
        for d in docs {
            let (kind, name) = (s(&d, &["kind"]).to_string(), s(&d, &["metadata", "name"]).to_string());
            let dns = if s(&d, &["metadata", "namespace"]).is_empty() { ns.to_string() } else { s(&d, &["metadata", "namespace"]).to_string() };
            let after = to_yaml(&d);
            let secret = kind == "Secret";
            match self.apply_one(d, ns, dry_run, replace, force).await {
                Ok(v) => rows.push(v),
                Err(e) if dry_run && new_ns.contains(&dns) && e.to_string().contains("namespaces \"") => {
                    rows.push(json!({ "kind": kind, "namespace": dns, "name": name, "action": "created", "before": "", "after": if secret { String::new() } else { after }, "note": "checked when its namespace exists" }));
                }
                Err(e) => {
                    failed += 1;
                    rows.push(json!({ "kind": kind, "namespace": dns, "name": name, "action": "failed", "error": format!("{e:#}"), "conflict": e.to_string().ends_with("(409)") }));
                }
            }
        }
        Ok(json!({ "results": rows, "failed": failed, "dry_run": dry_run }))
    }

    pub async fn delete_object(&self, group: &str, version: &str, resource: &str, ns: Option<&str>, name: &str, force: bool) -> Result<Value> {
        if group.is_empty() && resource == "namespaces" && matches!(name, "kube-system" | "kube-public" | "kube-node-lease" | "default") {
            bail!("{name} is a system namespace and cannot be deleted");
        }
        let mut body = json!({ "kind": "DeleteOptions", "apiVersion": "v1", "propagationPolicy": "Background" });
        if force {
            body["gracePeriodSeconds"] = json!(0);
        }
        self.send(self.req(reqwest::Method::DELETE, &res_path(group, version, resource, ns, Some(name))?).json(&body)).await?;
        Ok(json!({ "ok": true }))
    }

    // ------------------------------------------------------------------ rollouts

    fn workload_path(kind: K8sKind, ns: &str, name: &str) -> Result<String> {
        if !matches!(kind, K8sKind::Deployment | K8sKind::StatefulSet | K8sKind::DaemonSet) {
            bail!("only deployments, stateful sets and daemon sets have rollouts");
        }
        let (_, res, _) = kind_path(kind);
        res_path("apps", "v1", res, Some(ns), Some(name))
    }

    fn owned_by<'a>(list: &'a [Value], uid: &'a str) -> impl Iterator<Item = &'a Value> {
        list.iter().filter(move |r| arr(r, &["metadata", "ownerReferences"]).iter().any(|o| s(o, &["uid"]) == uid))
    }

    /// (revision number, object, pod template) of every kept revision.
    async fn revisions(&self, kind: K8sKind, ns: &str, w: &Value) -> Result<Vec<(i64, Value, Value)>> {
        let uid = s(w, &["metadata", "uid"]);
        let (res, dep) = if kind == K8sKind::Deployment { ("replicasets", true) } else { ("controllerrevisions", false) };
        let list = self.items(&res_path("apps", "v1", res, Some(ns), None)?).await?;
        let mut out: Vec<(i64, Value, Value)> = Self::owned_by(&list, uid)
            .map(|r| {
                if dep {
                    let rev = s(r, &["metadata", "annotations", "deployment.kubernetes.io/revision"]).parse().unwrap_or(0);
                    let mut t = r.pointer("/spec/template").cloned().unwrap_or(Value::Null);
                    if let Some(l) = t.pointer_mut("/metadata/labels").and_then(Value::as_object_mut) {
                        l.remove("pod-template-hash");
                    }
                    (rev, r.clone(), t)
                } else {
                    let mut t = r.pointer("/data/spec/template").cloned().unwrap_or(Value::Null);
                    if let Some(o) = t.as_object_mut() {
                        o.remove("$patch");
                    }
                    (r.get("revision").and_then(Value::as_i64).unwrap_or(0), r.clone(), t)
                }
            })
            .collect();
        out.sort_by_key(|x| std::cmp::Reverse(x.0));
        Ok(out)
    }

    pub async fn rollout_history(&self, kind: K8sKind, ns: &str, name: &str) -> Result<Value> {
        let w = self.get(&Self::workload_path(kind, ns, name)?).await?;
        let revs = self.revisions(kind, ns, &w).await?;
        let current = match kind {
            K8sKind::Deployment => s(&w, &["metadata", "annotations", "deployment.kubernetes.io/revision"]).parse().unwrap_or(0),
            K8sKind::StatefulSet => revs.iter().find(|r| s(&r.1, &["metadata", "name"]) == s(&w, &["status", "updateRevision"])).map(|r| r.0).unwrap_or(0),
            _ => revs.first().map(|r| r.0).unwrap_or(0),
        };
        let rows: Vec<Value> = revs
            .iter()
            .map(|(rev, r, t)| {
                json!({
                    "revision": rev, "current": *rev == current,
                    "created": ts_ms(s(r, &["metadata", "creationTimestamp"])),
                    "cause": s(r, &["metadata", "annotations", "kubernetes.io/change-cause"]),
                    "images": arr(t, &["spec", "containers"]).iter().map(|c| s(c, &["image"])).collect::<Vec<_>>(),
                    "replicas": r.pointer("/spec/replicas").and_then(Value::as_u64),
                    "template": to_yaml(t),
                })
            })
            .collect();
        Ok(json!({ "revisions": rows, "current": current, "paused": w.pointer("/spec/paused").and_then(Value::as_bool).unwrap_or(false) }))
    }

    pub async fn rollback(&self, kind: K8sKind, ns: &str, name: &str, revision: i64) -> Result<Value> {
        let path = Self::workload_path(kind, ns, name)?;
        let w = self.get(&path).await?;
        if w.pointer("/spec/paused").and_then(Value::as_bool).unwrap_or(false) {
            bail!("the rollout is paused; resume it before rolling back");
        }
        let revs = self.revisions(kind, ns, &w).await?;
        let (_, obj, tmpl) = revs.iter().find(|r| r.0 == revision).ok_or_else(|| anyhow!("revision {revision} is no longer kept by the cluster"))?;
        let r = if kind == K8sKind::Deployment {
            if !tmpl.is_object() {
                bail!("revision {revision} has no pod template");
            }
            self.req(reqwest::Method::PATCH, &path)
                .header("content-type", "application/json-patch+json")
                .body(json!([{ "op": "replace", "path": "/spec/template", "value": tmpl }]).to_string())
        } else {
            // Controller revisions store exactly the patch that restores them.
            let data = obj.get("data").cloned().ok_or_else(|| anyhow!("revision {revision} has no data"))?;
            self.req(reqwest::Method::PATCH, &path).header("content-type", "application/strategic-merge-patch+json").body(data.to_string())
        };
        self.send(r).await?;
        Ok(json!({ "ok": true }))
    }

    pub async fn rollout_pause(&self, ns: &str, name: &str, paused: bool) -> Result<Value> {
        let r = self
            .req(reqwest::Method::PATCH, &Self::workload_path(K8sKind::Deployment, ns, name)?)
            .header("content-type", "application/merge-patch+json")
            .body(json!({ "spec": { "paused": if paused { json!(true) } else { Value::Null } } }).to_string());
        self.send(r).await?;
        Ok(json!({ "ok": true }))
    }

    pub async fn set_image(&self, kind: K8sKind, ns: &str, name: &str, container: &str, image: &str) -> Result<Value> {
        let image = image.trim();
        if image.is_empty() || image.len() > 512 || image.contains(char::is_whitespace) {
            bail!("'{image}' is not an image name");
        }
        let path = Self::workload_path(kind, ns, name)?;
        let w = self.get(&path).await?;
        let list = if arr(&w, &["spec", "template", "spec", "containers"]).iter().any(|c| s(c, &["name"]) == container) {
            "containers"
        } else if arr(&w, &["spec", "template", "spec", "initContainers"]).iter().any(|c| s(c, &["name"]) == container) {
            "initContainers"
        } else {
            bail!("{name} has no container named {container}");
        };
        let body = json!({ "spec": { "template": { "spec": { list: [{ "name": container, "image": image }] } } } });
        self.send(self.req(reqwest::Method::PATCH, &path).header("content-type", "application/strategic-merge-patch+json").body(body.to_string())).await?;
        Ok(json!({ "ok": true }))
    }

    pub async fn cronjob_suspend(&self, ns: &str, name: &str, suspend: bool) -> Result<Value> {
        let r = self
            .req(reqwest::Method::PATCH, &res_path("batch", "v1", "cronjobs", Some(ns), Some(name))?)
            .header("content-type", "application/merge-patch+json")
            .body(json!({ "spec": { "suspend": suspend } }).to_string());
        self.send(r).await?;
        Ok(json!({ "ok": true }))
    }

    // ------------------------------------------------------------------ drain

    pub async fn drain(&self, name: &str, force: bool) -> Result<Value> {
        seg(name)?;
        let list_path = format!("/api/v1/pods?fieldSelector={}", enc(&format!("spec.nodeName={name}")));
        let pods = self.items(&list_path).await?;
        let id = |p: &Value| format!("{}/{}", s(p, &["metadata", "namespace"]), s(p, &["metadata", "name"]));
        let (mut todo, mut skipped, mut bare) = (Vec::new(), 0, Vec::new());
        for p in &pods {
            let owner = arr(p, &["metadata", "ownerReferences"]).iter().find(|o| o.get("controller").and_then(Value::as_bool).unwrap_or(false));
            let done = matches!(s(p, &["status", "phase"]), "Succeeded" | "Failed");
            if p.pointer("/metadata/annotations/kubernetes.io~1config.mirror").is_some() || owner.map(|o| s(o, &["kind"]) == "DaemonSet").unwrap_or(false) {
                skipped += 1;
                continue;
            }
            if owner.is_none() && !done {
                bare.push(id(p));
            }
            todo.push((s(p, &["metadata", "namespace"]).to_string(), s(p, &["metadata", "name"]).to_string(), s(p, &["metadata", "uid"]).to_string()));
        }
        if !bare.is_empty() && !force {
            bail!("nothing was changed: {} would be lost for good because no controller recreates them: {}", if bare.len() == 1 { "1 pod" } else { "some pods" }, bare.join(", "));
        }
        self.cordon(name, true).await?;
        let total = todo.len();
        let until = Instant::now() + Duration::from_secs(600);
        let mut blocked: HashMap<String, String> = HashMap::new();
        let mut waiting: Vec<(String, String, String)> = Vec::new();
        loop {
            let mut again = Vec::new();
            for (ns, pod, uid) in todo {
                let key = format!("{ns}/{pod}");
                let body = json!({ "apiVersion": "policy/v1", "kind": "Eviction", "metadata": { "name": pod, "namespace": ns }, "deleteOptions": { "preconditions": { "uid": uid } } });
                let r = self.req(reqwest::Method::POST, &format!("/api/v1/namespaces/{}/pods/{}/eviction", enc(&ns), enc(&pod))).json(&body);
                match self.send(r).await {
                    Ok(_) => {
                        blocked.remove(&key);
                        waiting.push((ns, pod, uid));
                    }
                    Err(e) => {
                        let m = e.to_string();
                        if m.ends_with("(404)") || m.ends_with("(409)") {
                            blocked.remove(&key); // already gone or replaced
                        } else {
                            blocked.insert(key, m);
                            again.push((ns, pod, uid));
                        }
                    }
                }
            }
            todo = again;
            if todo.is_empty() || Instant::now() > until {
                break;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        // Wait until the evicted pods have really stopped.
        while !waiting.is_empty() && Instant::now() < until {
            let left: std::collections::HashSet<String> = self.items(&list_path).await?.iter().map(|p| s(p, &["metadata", "uid"]).to_string()).collect();
            waiting.retain(|w| left.contains(&w.2));
            if !waiting.is_empty() {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
        if !blocked.is_empty() || !waiting.is_empty() {
            let mut why: Vec<String> = blocked.iter().map(|(k, v)| format!("{k}: {v}")).collect();
            why.extend(waiting.iter().map(|w| format!("{}/{}: still shutting down", w.0, w.1)));
            bail!("{name} is cordoned, but {} of {total} pods are still on it. {}", why.len(), why.join("; "));
        }
        Ok(json!({ "ok": true, "evicted": total, "skipped": skipped }))
    }

    // ------------------------------------------------------------------ debug container

    pub async fn debug(&self, ns: &str, pod: &str, image: &str, target: Option<&str>) -> Result<Value> {
        let image = image.trim();
        if image.is_empty() || image.contains(char::is_whitespace) {
            bail!("an image is required");
        }
        let path = res_path("", "v1", "pods", Some(ns), Some(pod))?;
        let cname = format!("debug-{}", now_ms() / 1000 % 10_000_000);
        // Sleeps for an hour: long enough to work in, and it ends by itself.
        let mut c = json!({ "name": cname, "image": image, "imagePullPolicy": "IfNotPresent", "command": ["sleep", "3600"], "stdin": true, "tty": true });
        if let Some(t) = target.filter(|t| !t.is_empty()) {
            c["targetContainerName"] = json!(t);
        }
        let r = self
            .req(reqwest::Method::PATCH, &format!("{path}/ephemeralcontainers"))
            .header("content-type", "application/strategic-merge-patch+json")
            .body(json!({ "spec": { "ephemeralContainers": [c] } }).to_string());
        self.send(r).await?;
        let mut last = String::from("starting");
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let p = self.get(&path).await?;
            if let Some(st) = arr(&p, &["status", "ephemeralContainerStatuses"]).iter().find(|x| s(x, &["name"]) == cname) {
                if st.pointer("/state/running").is_some() {
                    return Ok(json!({ "container": cname }));
                }
                if st.pointer("/state/terminated").is_some() {
                    bail!("the debug container stopped: {} {}", s(st, &["state", "terminated", "reason"]), s(st, &["state", "terminated", "message"]));
                }
                last = s(st, &["state", "waiting", "reason"]).to_string();
                if BAD_WAITING.contains(&last.as_str()) {
                    bail!("the debug container cannot start: {last}: {}", s(st, &["state", "waiting", "message"]));
                }
            }
        }
        bail!("the debug container did not start in time ({last})")
    }

    // ------------------------------------------------------------------ merged logs

    pub async fn workload_logs(self: Arc<Self>, kind: K8sKind, ns: &str, name: &str, tail: u32, since: Option<i64>, sid: u64, out: &mpsc::Sender<AgentMsg>) -> Result<()> {
        let w = self.get(&Self::workload_path(kind, ns, name)?).await?;
        let sel = selector_of(&w);
        if sel.is_empty() {
            bail!("{name} has no pod selector");
        }
        let pods_path = format!("{}?labelSelector={}", res_path("", "v1", "pods", Some(ns), None)?, enc(&sel));
        let (tx, mut rx) = mpsc::channel::<LogLine>(4096);
        struct Abort(HashMap<String, tokio::task::JoinHandle<()>>);
        impl Drop for Abort {
            fn drop(&mut self) {
                self.0.values().for_each(|h| h.abort());
            }
        }
        let mut tasks = Abort(HashMap::new());
        let started = now_ms() / 1000;
        let mut first = true;
        let mut refresh = tokio::time::interval(Duration::from_secs(5));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut batch: Vec<LogLine> = Vec::new();
        let hold_until = Instant::now() + Duration::from_millis(1200);
        loop {
            tokio::select! {
                _ = refresh.tick() => {
                    // New pods (a rollout, a scale-up) join; a restarted container is followed again.
                    let pods = self.items(&pods_path).await.unwrap_or_default();
                    if first && pods.is_empty() {
                        out.send(AgentMsg::Stream { sid, data: StreamData::Info { msg: format!("{name} has no pods right now; waiting for one to start") } }).await.map_err(|_| anyhow!("closed"))?;
                    }
                    for p in pods.iter().take(50) {
                        let pod = s(p, &["metadata", "name"]).to_string();
                        let many = arr(p, &["spec", "containers"]).len() > 1;
                        for c in arr(p, &["status", "containerStatuses"]) {
                            let cn = s(c, &["name"]).to_string();
                            let key = format!("{pod}/{cn}/{}", s(c, &["containerID"]));
                            if tasks.0.contains_key(&key) || c.pointer("/state/waiting").is_some() || s(c, &["containerID"]).is_empty() {
                                continue;
                            }
                            let (me, tx, ns2, pod) = (self.clone(), tx.clone(), ns.to_string(), pod.clone());
                            let src = if many { format!("{pod}/{cn}") } else { pod.clone() };
                            let since = if first { since } else { Some(started) };
                            tasks.0.insert(key, tokio::spawn(async move { me.pump(&ns2, &pod, &cn, tail, since, src, tx).await }));
                        }
                    }
                    first = false;
                }
                l = rx.recv() => if let Some(l) = l { batch.push(l) },
                _ = tick.tick() => {
                    if Instant::now() >= hold_until && !batch.is_empty() {
                        batch.sort_by(|a, b| a.ts.cmp(&b.ts));
                        for chunk in std::mem::take(&mut batch).chunks(1000) {
                            out.send(AgentMsg::Stream { sid, data: StreamData::Lines { lines: chunk.to_vec() } }).await.map_err(|_| anyhow!("closed"))?;
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn pump(&self, ns: &str, pod: &str, container: &str, tail: u32, since: Option<i64>, src: String, tx: mpsc::Sender<LogLine>) {
        let mut q = format!("timestamps=true&follow=true&container={}", enc(container));
        match since {
            Some(t) => q.push_str(&format!("&sinceSeconds={}", (now_ms() / 1000 - t).max(1))),
            None => q.push_str(&format!("&tailLines={}", tail.clamp(1, 20_000))),
        }
        let Ok(res) = self.req(reqwest::Method::GET, &format!("/api/v1/namespaces/{}/pods/{}/log?{q}", enc(ns), enc(pod))).send().await else { return };
        if !res.status().is_success() {
            let body: Value = res.json().await.unwrap_or(Value::Null);
            let text = format!("MonitorLab: this pod's log cannot be read: {}", s(&body, &["message"]));
            let _ = tx.send(LogLine { s: 2, text, src: Some(src), ..Default::default() }).await;
            return;
        }
        let mut st = res.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        while let Some(Ok(chunk)) = st.next().await {
            buf.extend_from_slice(&chunk);
            while let Some(i) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=i).collect();
                let mut l = crate::docker::parse_log_line(String::from_utf8_lossy(&line).trim_end_matches('\n'), 1);
                l.src = Some(src.clone());
                if tx.send(l).await.is_err() {
                    return;
                }
            }
            if buf.len() > 256 * 1024 {
                buf.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_escape() {
        assert_eq!(res_path("", "v1", "pods", Some("shop"), Some("web")).unwrap(), "/api/v1/namespaces/shop/pods/web");
        assert_eq!(res_path("apps", "v1", "deployments", None, None).unwrap(), "/apis/apps/v1/deployments");
        for bad in ["..", ".", "", "a/b", "a%2fb", "a?b", "a b"] {
            assert!(res_path("", "v1", "pods", Some("shop"), Some(bad)).is_err(), "{bad}");
            assert!(res_path("", "v1", bad, None, None).is_err(), "{bad}");
        }
        // RBAC names contain colons.
        assert!(res_path("rbac.authorization.k8s.io", "v1", "clusterroles", None, Some("system:node")).is_ok());
    }

    #[test]
    fn hides_values() {
        let mut v = json!({ "kind": "Secret", "metadata": { "annotations": { "kubectl.kubernetes.io/last-applied-configuration": "{\"stringData\":{\"p\":\"x\"}}", "keep": "1" } }, "data": { "p": "eA==" } });
        assert!(redact(&mut v));
        let t = v.to_string();
        assert!(!t.contains("eA==") && !t.contains("stringData") && t.contains("keep"));
        assert!(!redact(&mut json!({ "kind": "Pod" })));
        let (mut b, mut a) = (json!({ "kind": "Secret", "data": { "p": "eA==", "q": "eQ==" } }), json!({ "kind": "Secret", "data": { "p": "eA==", "q": "eg==" } }));
        redact_pair(&mut b, &mut a);
        assert_eq!(a["data"]["p"], HIDDEN);
        assert_ne!(a["data"]["q"], HIDDEN);
        assert!(!a.to_string().contains("eg==") && !b.to_string().contains("eQ=="));
    }

    #[test]
    fn yaml_documents() {
        let d = documents("apiVersion: v1\nkind: Namespace\nmetadata: {name: a}\n---\n---\napiVersion: v1\nkind: List\nitems:\n- {kind: ConfigMap}\n- {kind: Secret}\n").unwrap();
        assert_eq!(d.iter().map(|x| s(x, &["kind"])).collect::<Vec<_>>(), ["Namespace", "ConfigMap", "Secret"]);
        assert!(documents("---\n").is_err());
        assert!(documents("a: [1").is_err());
        assert!(documents("just text").is_err());
        let y = to_yaml(&json!({ "status": {}, "spec": { "a": 1 }, "kind": "K", "metadata": { "name": "n" }, "apiVersion": "v1" }));
        assert!(y.starts_with("apiVersion: v1\nkind: K\nmetadata:\n  name: n\nspec:\n"), "{y}");
    }

    #[test]
    fn selectors() {
        let w = json!({ "spec": { "selector": { "matchLabels": { "app": "web" }, "matchExpressions": [{ "key": "tier", "operator": "In", "values": ["a", "b"] }, { "key": "x", "operator": "DoesNotExist" }] } } });
        assert_eq!(selector_of(&w), "app=web,tier in (a,b),!x");
    }
}
