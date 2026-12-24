//! Cluster health checks, the change timeline, the resource map and volume usage.

use super::manage::{res_path, META};
use super::*;
use monitorlab_common::{K8sChange, VolumeFill};
use std::collections::{HashMap, HashSet};

/// Namespaces run by the cluster itself: failures count, good-practice hints do not.
fn system_ns(ns: &str) -> bool {
    ns.starts_with("kube-") || matches!(ns, "cattle-system" | "local-path-storage" | "calico-system" | "tigera-operator" | "metallb-system" | "longhorn-system")
}

fn exit_meaning(code: i64) -> &'static str {
    match code {
        0 => "the program ended normally, but the pod expects it to keep running",
        1 | 2 => "the program reported an error; its last log lines usually say which",
        126 => "the command exists but cannot be executed (permissions)",
        127 => "the command was not found in the image",
        134 => "the program aborted itself",
        137 => "it was killed (SIGKILL): out of memory, or it did not stop in time",
        139 => "it crashed with a segmentation fault",
        143 => "it was asked to stop (SIGTERM)",
        _ => "see the previous container's log for the reason",
    }
}

struct Findings(Vec<Value>);

impl Findings {
    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, sev: &str, cat: &str, rule: &str, title: &str, fix: &str, kind: &str, ns: &str, name: &str, detail: String) {
        self.0.push(json!({ "severity": sev, "category": cat, "rule": rule, "title": title, "fix": fix, "kind": kind, "namespace": ns, "name": name, "detail": detail }));
    }
}

fn labels_match(sel: &Map<String, Value>, labels: Option<&Value>) -> bool {
    !sel.is_empty() && sel.iter().all(|(k, v)| labels.and_then(|l| l.get(k)) == Some(v))
}

fn cert_expiry(pem_b64: &str) -> Option<i64> {
    let pem = base64::engine::general_purpose::STANDARD.decode(pem_b64).ok()?;
    let der = CertificateDer::pem_slice_iter(&pem).next()?.ok()?;
    let (_, c) = x509_parser::parse_x509_certificate(&der).ok()?;
    Some(c.validity().not_after.timestamp() * 1000)
}

/// ConfigMap, Secret and claim names a pod spec refers to.
fn refs_of(spec: &Value) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let mut push = |k: &'static str, n: &str| {
        if !n.is_empty() {
            out.push((k, n.to_string()));
        }
    };
    for v in arr(spec, &["volumes"]) {
        push("ConfigMap", s(v, &["configMap", "name"]));
        push("Secret", s(v, &["secret", "secretName"]));
        push("PersistentVolumeClaim", s(v, &["persistentVolumeClaim", "claimName"]));
        for p in arr(v, &["projected", "sources"]) {
            push("ConfigMap", s(p, &["configMap", "name"]));
            push("Secret", s(p, &["secret", "name"]));
        }
        push("Secret", s(v, &["csi", "nodePublishSecretRef", "name"]));
    }
    for i in arr(spec, &["imagePullSecrets"]) {
        push("Secret", s(i, &["name"]));
    }
    for c in arr(spec, &["containers"]).iter().chain(arr(spec, &["initContainers"])) {
        for e in arr(c, &["envFrom"]) {
            push("ConfigMap", s(e, &["configMapRef", "name"]));
            push("Secret", s(e, &["secretRef", "name"]));
        }
        for e in arr(c, &["env"]) {
            push("ConfigMap", s(e, &["valueFrom", "configMapKeyRef", "name"]));
            push("Secret", s(e, &["valueFrom", "secretKeyRef", "name"]));
        }
    }
    out
}

impl Kube {
    async fn tls_certs(&self) -> Vec<(String, String, i64)> {
        let q = format!("/api/v1/secrets?fieldSelector={}", enc("type=kubernetes.io/tls"));
        self.items(&q)
            .await
            .unwrap_or_default()
            .iter()
            .filter_map(|x| Some((s(x, &["metadata", "namespace"]).to_string(), s(x, &["metadata", "name"]).to_string(), cert_expiry(s(x, &["data", "tls.crt"]))?)))
            .collect()
    }

    pub async fn health(&self, only: Option<&str>) -> Result<Value> {
        let ns = only.filter(|n| !n.is_empty());
        let p = |g: &str, v: &str, r: &str| res_path(g, v, r, ns, None);
        let (p_pod, p_dep, p_sts, p_ds, p_svc, p_ing, p_pvc, p_hpa, p_pdb, p_job, p_ep) = (
            p("", "v1", "pods")?, p("apps", "v1", "deployments")?, p("apps", "v1", "statefulsets")?, p("apps", "v1", "daemonsets")?, p("", "v1", "services")?,
            p("networking.k8s.io", "v1", "ingresses")?, p("", "v1", "persistentvolumeclaims")?, p("autoscaling", "v2", "horizontalpodautoscalers")?,
            p("policy", "v1", "poddisruptionbudgets")?, p("batch", "v1", "jobs")?, p("discovery.k8s.io", "v1", "endpointslices")?,
        );
        let (p_cj, p_cm, p_sec) = (p("batch", "v1", "cronjobs")?, p("", "v1", "configmaps")?, p("", "v1", "secrets")?);
        let (nodes, pods, deps, sts, dss, svcs) = tokio::join!(self.items("/api/v1/nodes"), self.items(&p_pod), self.items(&p_dep), self.items(&p_sts), self.items(&p_ds), self.items(&p_svc));
        let (ings, pvcs, hpas, pdbs, jobs, eps) = tokio::join!(self.items(&p_ing), self.items(&p_pvc), self.items(&p_hpa), self.items(&p_pdb), self.items(&p_job), self.items(&p_ep));
        let (cjs, pvs, cms, secs, certs, metrics, vols) =
            tokio::join!(self.items(&p_cj), self.items("/api/v1/persistentvolumes"), self.get_as(&p_cm, META), self.get_as(&p_sec, META), self.tls_certs(), self.pod_metrics(ns), self.volume_stats());
        let pods = pods?;
        let mut skipped: Vec<&str> = Vec::new();
        let mut ok = |name: &'static str, r: Result<Vec<Value>>| -> Vec<Value> {
            r.unwrap_or_else(|_| {
                skipped.push(name);
                Vec::new()
            })
        };
        let (nodes, deps, sts, dss, svcs) = (ok("nodes", nodes), ok("deployments", deps), ok("stateful sets", sts), ok("daemon sets", dss), ok("services", svcs));
        let (ings, pvcs, hpas, pdbs, jobs, cjs, pvs) =
            (ok("ingresses", ings), ok("volume claims", pvcs), ok("autoscalers", hpas), ok("disruption budgets", pdbs), ok("jobs", jobs), ok("cron jobs", cjs), ok("volumes", pvs));
        let eps_known = eps.is_ok();
        let eps = ok("endpoints", eps);
        let now = now_ms();
        let mut f = Findings(Vec::new());
        let nsn = |v: &Value| (s(v, &["metadata", "namespace"]).to_string(), s(v, &["metadata", "name"]).to_string());

        // ---- nodes
        for n in &nodes {
            let name = s(n, &["metadata", "name"]);
            if !node_ready(n) {
                let why = arr(n, &["status", "conditions"]).iter().find(|c| s(c, &["type"]) == "Ready").map(|c| s(c, &["message"]).to_string()).unwrap_or_default();
                f.add("critical", "Failures", "node-not-ready", "Node is not ready", "Check that the machine is up and that its kubelet (or k3s service) is running.", "Node", "", name, why);
            }
            for c in arr(n, &["status", "conditions"]).iter().filter(|c| s(c, &["type"]).ends_with("Pressure") && s(c, &["status"]) == "True") {
                f.add("critical", "Failures", "node-pressure", "Node is running out of resources", "Free disk space or memory on the node. Kubernetes evicts pods while this lasts.", "Node", "", name, format!("{}: {}", s(c, &["type"]), s(c, &["message"])));
            }
            if ns.is_none() {
                let (cap_c, cap_m) = (cpu_millis(s(n, &["status", "allocatable", "cpu"])), bytes_of(s(n, &["status", "allocatable", "memory"])));
                let on: Vec<&Value> = pods.iter().filter(|p| s(p, &["spec", "nodeName"]) == name && s(p, &["status", "phase"]) == "Running").collect();
                let (rc, lm): (f64, f64) = (on.iter().map(|p| res_sum(p, "requests", "cpu")).sum(), on.iter().map(|p| res_sum(p, "limits", "memory")).sum());
                if cap_c > 0.0 && rc / cap_c > 0.9 {
                    f.add("warning", "Capacity", "node-cpu-reserved", "Node has almost no CPU left to reserve", "New pods with CPU requests may stay pending. Lower oversized requests or add a node.", "Node", "", name, format!("{:.0}% of its CPU is reserved by requests", rc / cap_c * 100.0));
                }
                if cap_m > 0.0 && lm / cap_m > 1.5 {
                    f.add("info", "Capacity", "node-mem-overcommit", "Memory limits add up to more than the node has", "Fine while usage stays low; if pods use their limits at once, some are killed.", "Node", "", name, format!("limits are {:.0}% of its memory", lm / cap_m * 100.0));
                }
            }
        }

        // ---- pods
        for p in &pods {
            let (pns, pname) = nsn(p);
            let last = |c: &Value| {
                let t = c.pointer("/lastState/terminated").or_else(|| c.pointer("/state/terminated"));
                t.map(|t| (s(t, &["reason"]).to_string(), t.get("exitCode").and_then(Value::as_i64).unwrap_or(-1), ts_ms(s(t, &["finishedAt"]))))
            };
            let owner_job = arr(p, &["metadata", "ownerReferences"]).iter().any(|o| s(o, &["kind"]) == "Job");
            for c in arr(p, &["status", "initContainerStatuses"]).iter().chain(arr(p, &["status", "containerStatuses"])) {
                let cn = s(c, &["name"]);
                let w = s(c, &["state", "waiting", "reason"]);
                let msg = s(c, &["state", "waiting", "message"]);
                let restarts = c.get("restartCount").and_then(Value::as_u64).unwrap_or(0);
                let l = last(c);
                let oom = l.as_ref().map(|l| l.0 == "OOMKilled" && now - l.2 < 86_400_000).unwrap_or(false);
                if oom {
                    let lim = arr(p, &["spec", "containers"]).iter().find(|x| s(x, &["name"]) == cn).map(|x| s(x, &["resources", "limits", "memory"]).to_string()).filter(|x| !x.is_empty());
                    f.add("critical", "Failures", "oom-killed", "Container was killed for using too much memory", "Raise its memory limit, or find out why it needs more. The Sizing page shows what it really uses.", "Pod", &pns, &pname, format!("{cn}: limit {}, {restarts} restarts", lim.unwrap_or_else(|| "none (the node ran out)".into())));
                } else if w == "CrashLoopBackOff" || (restarts >= 3 && l.as_ref().map(|l| now - l.2 < 3_600_000).unwrap_or(false)) {
                    let d = l.map(|l| format!("{cn}: exit code {}, {}. {restarts} restarts", l.1, exit_meaning(l.1))).unwrap_or_else(|| format!("{cn}: {restarts} restarts"));
                    f.add("critical", "Failures", "crash-loop", "Container keeps crashing", "Open the pod's log with “Previous” ticked to see its last words before the crash.", "Pod", &pns, &pname, d);
                } else if matches!(w, "ImagePullBackOff" | "ErrImagePull" | "InvalidImageName" | "ErrImageNeverPull") {
                    let image = s(c, &["image"]);
                    f.add("critical", "Failures", "image-pull", "Image cannot be pulled", "Check the image name and tag, and that the registry login (imagePullSecrets) is right.", "Pod", &pns, &pname, format!("{cn}: {image}"));
                } else if matches!(w, "CreateContainerConfigError" | "CreateContainerError" | "RunContainerError") {
                    f.add("critical", "Failures", "container-config", "Container cannot be created", "Usually a ConfigMap, Secret or key the pod refers to does not exist.", "Pod", &pns, &pname, format!("{cn}: {msg}"));
                }
            }
            if s(p, &["status", "phase"]) == "Pending" {
                if let Some(c) = arr(p, &["status", "conditions"]).iter().find(|c| s(c, &["type"]) == "PodScheduled" && s(c, &["status"]) == "False") {
                    f.add("critical", "Failures", "unschedulable", "No node can run this pod", "Lower its CPU or memory requests, add a node, or check its node selector, taints and volumes.", "Pod", &pns, &pname, s(c, &["message"]).to_string());
                }
            }
            if s(p, &["status", "reason"]) == "Evicted" {
                f.add("info", "Leftovers", "evicted", "Evicted pod left behind", "It can be deleted; it no longer runs.", "Pod", &pns, &pname, s(p, &["status", "message"]).to_string());
            }
            // Close to the memory limit
            if let (Some(u), lim) = (metrics.as_ref().and_then(|m| m.get(&format!("{pns}/{pname}"))), res_sum(p, "limits", "memory")) {
                let all_limited = arr(p, &["spec", "containers"]).iter().all(|c| !s(c, &["resources", "limits", "memory"]).is_empty());
                if all_limited && lim > 0.0 && u.1 / lim >= 0.9 {
                    f.add("warning", "Capacity", "near-mem-limit", "Pod is close to its memory limit", "It is killed when it reaches the limit. Raise the limit or reduce its memory use.", "Pod", &pns, &pname, format!("{:.0}% of the limit in use", u.1 / lim * 100.0));
                }
            }
            if !owner_job && arr(p, &["metadata", "ownerReferences"]).is_empty() && s(p, &["status", "phase"]) == "Running" && !system_ns(&pns) {
                f.add("info", "Reliability", "bare-pod", "Pod has no controller", "If it or its node dies nothing starts it again. Run it as a Deployment.", "Pod", &pns, &pname, String::new());
            }
        }

        // ---- workloads
        let mut used: HashSet<(&'static str, String, String)> = HashSet::new();
        for p in &pods {
            for (k, n) in refs_of(p.get("spec").unwrap_or(&Value::Null)) {
                used.insert((k, s(p, &["metadata", "namespace"]).to_string(), n));
            }
        }
        for c in &cjs {
            for (k, n) in refs_of(c.pointer("/spec/jobTemplate/spec/template/spec").unwrap_or(&Value::Null)) {
                used.insert((k, s(c, &["metadata", "namespace"]).to_string(), n));
            }
        }
        for (kind, key, list) in [("Deployment", "deployment", &deps), ("StatefulSet", "stateful_set", &sts), ("DaemonSet", "daemon_set", &dss)] {
            for w in list {
                let (wns, wname) = nsn(w);
                let spec = w.pointer("/spec/template/spec").cloned().unwrap_or(Value::Null);
                for (k, n) in refs_of(&spec) {
                    used.insert((k, wns.clone(), n));
                }
                let (desired, ready, _, _) = replica_counts(key, w);
                if desired > 0 && ready == 0 {
                    f.add("critical", "Failures", "nothing-ready", "Nothing of this workload is running", "See the findings about its pods, or its events.", kind, &wns, &wname, format!("0 of {desired} replicas ready"));
                }
                if arr(w, &["status", "conditions"]).iter().any(|c| s(c, &["reason"]) == "ProgressDeadlineExceeded") {
                    f.add("critical", "Failures", "rollout-stuck", "Rollout is stuck", "The new version does not become ready. Roll back, or fix it and roll out again.", kind, &wns, &wname, format!("{ready} of {desired} replicas ready"));
                }
                if system_ns(&wns) || desired == 0 {
                    continue;
                }
                let mut no_lim = Vec::new();
                let mut no_req = Vec::new();
                let mut no_probe = Vec::new();
                let mut floating = Vec::new();
                let mut root = Vec::new();
                for c in arr(&spec, &["containers"]) {
                    let cn = s(c, &["name"]).to_string();
                    if s(c, &["resources", "limits", "memory"]).is_empty() {
                        no_lim.push(cn.clone());
                    }
                    if s(c, &["resources", "requests", "memory"]).is_empty() && s(c, &["resources", "limits", "memory"]).is_empty() || s(c, &["resources", "requests", "cpu"]).is_empty() && s(c, &["resources", "limits", "cpu"]).is_empty() {
                        no_req.push(cn.clone());
                    }
                    if c.get("readinessProbe").is_none() && !arr(c, &["ports"]).is_empty() {
                        no_probe.push(cn.clone());
                    }
                    let img = s(c, &["image"]);
                    let tag = img.rsplit('/').next().unwrap_or("");
                    if !img.contains('@') && (!tag.contains(':') || tag.ends_with(":latest")) {
                        floating.push(img.to_string());
                    }
                    if c.pointer("/securityContext/privileged").and_then(Value::as_bool).unwrap_or(false) {
                        root.push(format!("{cn} is privileged"));
                    }
                }
                for h in ["hostNetwork", "hostPID", "hostIPC"] {
                    if spec.get(h).and_then(Value::as_bool).unwrap_or(false) {
                        root.push(format!("uses {h}"));
                    }
                }
                if !no_lim.is_empty() {
                    f.add("warning", "Reliability", "no-mem-limit", "No memory limit", "Set one, so a leak cannot take the whole node down with it.", kind, &wns, &wname, no_lim.join(", "));
                }
                if !no_req.is_empty() {
                    f.add("info", "Reliability", "no-requests", "No CPU or memory request", "Requests let Kubernetes place pods on nodes that really have room.", kind, &wns, &wname, no_req.join(", "));
                }
                if !no_probe.is_empty() {
                    f.add("info", "Reliability", "no-readiness", "No readiness probe", "Without one, traffic reaches a new pod before it can answer, so deploys cause errors.", kind, &wns, &wname, no_probe.join(", "));
                }
                if !floating.is_empty() {
                    f.add("warning", "Reliability", "floating-tag", "Image has no fixed version", "“latest” can change between restarts and cannot be rolled back. Use a version tag.", kind, &wns, &wname, floating.join(", "));
                }
                if !root.is_empty() {
                    f.add("info", "Security", "host-access", "Has direct access to the node", "Expected for network and storage add-ons; anything else should not need it.", kind, &wns, &wname, root.join(", "));
                }
            }
        }

        // ---- networking
        let mut ready_eps: HashSet<(String, String)> = HashSet::new();
        for e in &eps {
            let svc = s(e, &["metadata", "labels", "kubernetes.io/service-name"]);
            if arr(e, &["endpoints"]).iter().any(|x| x.pointer("/conditions/ready").and_then(Value::as_bool).unwrap_or(true)) {
                ready_eps.insert((s(e, &["metadata", "namespace"]).to_string(), svc.to_string()));
            }
        }
        for v in &svcs {
            let (sns, sname) = nsn(v);
            let Some(sel) = v.pointer("/spec/selector").and_then(Value::as_object).filter(|m| !m.is_empty()) else { continue };
            if !eps_known || ready_eps.contains(&(sns.clone(), sname.clone())) {
                continue;
            }
            let matched = pods.iter().filter(|p| s(p, &["metadata", "namespace"]) == sns && labels_match(sel, p.pointer("/metadata/labels"))).count();
            let want = sel.iter().map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or(""))).collect::<Vec<_>>().join(", ");
            if matched == 0 {
                f.add("warning", "Networking", "service-no-pods", "Service has no pods", "Its selector matches nothing. Fix the selector, or delete the service if it is no longer used.", "Service", &sns, &sname, format!("looks for {want}"));
            } else {
                f.add("critical", "Networking", "service-not-ready", "None of the service's pods is ready", "Requests to it fail. See the findings about its pods.", "Service", &sns, &sname, format!("{matched} pods match {want}"));
            }
        }
        let svc_names: HashSet<(String, String)> = svcs.iter().map(nsn).collect();
        for i in &ings {
            let (ins, iname) = nsn(i);
            let mut missing: Vec<String> = Vec::new();
            for r in arr(i, &["spec", "rules"]) {
                for p in arr(r, &["http", "paths"]) {
                    let b = s(p, &["backend", "service", "name"]);
                    if !b.is_empty() && !svc_names.contains(&(ins.clone(), b.to_string())) {
                        missing.push(format!("{}{} → {b}", s(r, &["host"]), s(p, &["path"])));
                    }
                }
            }
            if !missing.is_empty() {
                f.add("critical", "Networking", "ingress-no-service", "Ingress points to a service that does not exist", "Visitors get an error page. Correct the service name or remove the rule.", "Ingress", &ins, &iname, missing.join(", "));
            }
            for t in arr(i, &["spec", "tls"]) {
                let n = s(t, &["secretName"]);
                used.insert(("Secret", ins.clone(), n.to_string()));
            }
        }
        for (cns, cname, exp) in &certs {
            if ns.map(|n| n != cns).unwrap_or(false) {
                continue;
            }
            let days = (exp - now).div_euclid(86_400_000);
            if days < 21 {
                let (sev, title) = if days < 0 { ("critical", "Certificate has expired") } else if days < 7 { ("critical", "Certificate expires very soon") } else { ("warning", "Certificate expires soon") };
                f.add(sev, "Networking", "cert-expiry", title, "Renew it. If cert-manager should do that, check its Certificate resource for errors.", "Secret", cns, cname, if days < 0 { format!("expired {} days ago", -days) } else { format!("{days} days left") });
            }
        }

        // ---- storage
        for v in &pvcs {
            let (vns, vname) = nsn(v);
            match s(v, &["status", "phase"]) {
                "Lost" => f.add("critical", "Storage", "pvc-lost", "Volume is lost", "The volume behind this claim is gone. Restore it from a backup.", "PersistentVolumeClaim", &vns, &vname, String::new()),
                "Pending" if used.contains(&("PersistentVolumeClaim", vns.clone(), vname.clone())) => {
                    f.add("critical", "Storage", "pvc-pending", "Claim has no volume yet", "Check that its storage class exists and can create volumes.", "PersistentVolumeClaim", &vns, &vname, format!("storage class {}", s(v, &["spec", "storageClassName"])))
                }
                _ if !used.contains(&("PersistentVolumeClaim", vns.clone(), vname.clone())) => {
                    f.add("info", "Leftovers", "pvc-unused", "Volume claim is not used by any pod", "If its data is not needed, delete it to free the space.", "PersistentVolumeClaim", &vns, &vname, s(v, &["spec", "resources", "requests", "storage"]).to_string())
                }
                _ => {}
            }
        }
        for v in vols.iter().filter(|v| !v.1).map(|v| &v.0).filter(|v| ns.map(|n| v.name.starts_with(&format!("{n}/"))).unwrap_or(true)) {
            let pct = v.used as f64 / v.capacity.max(1) as f64 * 100.0;
            if pct >= 85.0 {
                let (vns, vname) = v.name.split_once('/').unwrap_or(("", &v.name));
                f.add(if pct >= 95.0 { "critical" } else { "warning" }, "Storage", "pvc-full", "Volume is almost full", "Enlarge the claim if its storage class allows it, or delete old data.", "PersistentVolumeClaim", vns, vname, format!("{pct:.0}% used"));
            }
        }
        if ns.is_none() {
            for v in pvs.iter().filter(|v| matches!(s(v, &["status", "phase"]), "Released" | "Failed")) {
                f.add("info", "Leftovers", "pv-released", "Volume is kept, but its claim is gone", "Its data still takes space. Delete the volume when you are sure.", "PersistentVolume", "", s(v, &["metadata", "name"]), s(v, &["spec", "capacity", "storage"]).to_string());
            }
        }

        // ---- autoscaling, budgets, jobs
        for h in &hpas {
            let (hns, hname) = nsn(h);
            let (cur, max) = (h.pointer("/status/currentReplicas").and_then(Value::as_i64).unwrap_or(0), h.pointer("/spec/maxReplicas").and_then(Value::as_i64).unwrap_or(0));
            let cond = |t: &str| arr(h, &["status", "conditions"]).iter().find(|c| s(c, &["type"]) == t).cloned().unwrap_or(Value::Null);
            let active = cond("ScalingActive");
            if s(&active, &["status"]) == "False" && s(&active, &["reason"]) != "ScalingDisabled" {
                f.add("warning", "Capacity", "hpa-blind", "Autoscaler cannot read its metric", "It will not scale. For CPU or memory targets every container needs a request.", "HorizontalPodAutoscaler", &hns, &hname, s(&active, &["message"]).to_string());
            } else if max > 0 && cur >= max {
                f.add("warning", "Capacity", "hpa-max", "Autoscaler is at its maximum", "It cannot add more pods. Raise maxReplicas if the load is real.", "HorizontalPodAutoscaler", &hns, &hname, format!("{cur} of {max} replicas"));
            }
        }
        for b in &pdbs {
            let (bns, bname) = nsn(b);
            let g = |k: &str| b.pointer(&format!("/status/{k}")).and_then(Value::as_i64).unwrap_or(0);
            if g("expectedPods") > 0 && g("disruptionsAllowed") == 0 {
                f.add("info", "Reliability", "pdb-blocks", "Disruption budget allows no eviction", "Draining a node will wait on it. Run more replicas, or relax the budget.", "PodDisruptionBudget", &bns, &bname, format!("{} healthy, {} required", g("currentHealthy"), g("desiredHealthy")));
            }
        }
        for j in &jobs {
            let (jns, jname) = nsn(j);
            if let Some(c) = arr(j, &["status", "conditions"]).iter().find(|c| s(c, &["type"]) == "Failed" && s(c, &["status"]) == "True") {
                if now - ts_ms(s(c, &["lastTransitionTime"])) < 7 * 86_400_000 {
                    f.add("warning", "Failures", "job-failed", "Job failed", "Open its pod's log to see why. Delete the job once it is dealt with.", "Job", &jns, &jname, s(c, &["message"]).to_string());
                }
            }
        }

        // ---- leftovers
        let sa_secrets = |v: &Value| matches!(s(v, &["type"]), "kubernetes.io/service-account-token" | "helm.sh/release.v1" | "bootstrap.kubernetes.io/token");
        // The metadata-only list has no `type`, so recognise generated objects by owner, label or name.
        let generated = |v: &Value| {
            !arr(v, &["metadata", "ownerReferences"]).is_empty()
                || s(v, &["metadata", "labels", "owner"]) == "helm"
                || s(v, &["metadata", "name"]) == "kube-root-ca.crt"
                || s(v, &["metadata", "name"]).starts_with("sh.helm.release")
                || v.pointer("/metadata/annotations/kubernetes.io~1service-account.name").is_some()
                || v.pointer("/metadata/annotations/control-plane.alpha.kubernetes.io~1leader").is_some()
        };
        for (kind, list) in [("ConfigMap", &cms), ("Secret", &secs)] {
            let Ok(list) = list else { continue };
            for v in arr(list, &["items"]) {
                let (cns, cname) = nsn(v);
                if system_ns(&cns) || generated(v) || sa_secrets(v) || used.contains(&(kind, cns.clone(), cname.clone())) {
                    continue;
                }
                f.add("info", "Leftovers", if kind == "Secret" { "secret-unused" } else { "configmap-unused" }, if kind == "Secret" { "Secret is not used by any pod" } else { "ConfigMap is not used by any pod" }, "A program may still read it through the API; otherwise it can go.", kind, &cns, &cname, String::new());
            }
        }
        let rank = |x: &Value| match x["severity"].as_str() {
            Some("critical") => 0,
            Some("warning") => 1,
            _ => 2,
        };
        f.0.sort_by_key(|x| (rank(x), x["rule"].as_str().unwrap_or("").to_string(), x["namespace"].as_str().unwrap_or("").to_string(), x["name"].as_str().unwrap_or("").to_string()));
        let checked = pods.len() + deps.len() + sts.len() + dss.len() + svcs.len() + ings.len() + pvcs.len() + hpas.len() + pdbs.len() + jobs.len() + nodes.len();
        Ok(json!({ "findings": f.0, "checked": checked, "skipped": skipped, "at": now }))
    }

    // ------------------------------------------------------------------ map

    pub async fn topology(&self, ns: &str) -> Result<Value> {
        let p = |g: &str, v: &str, r: &str| res_path(g, v, r, Some(ns), None);
        let (a, b, c, d, e, g, h) = (
            p("networking.k8s.io", "v1", "ingresses")?, p("", "v1", "services")?, p("apps", "v1", "deployments")?, p("apps", "v1", "statefulsets")?,
            p("apps", "v1", "daemonsets")?, p("", "v1", "pods")?, p("", "v1", "persistentvolumeclaims")?,
        );
        let (ings, svcs, deps, sts, dss, pods, pvcs) = tokio::join!(self.items(&a), self.items(&b), self.items(&c), self.items(&d), self.items(&e), self.items(&g), self.items(&h));
        let (pods, now) = (pods?, now_ms());
        let mut nodes: Vec<Value> = Vec::new();
        let mut edges: Vec<Value> = Vec::new();
        let edge = |edges: &mut Vec<Value>, a: String, b: String| {
            let x = json!([a, b]);
            if !edges.contains(&x) {
                edges.push(x);
            }
        };
        let svcs = svcs.unwrap_or_default();
        let svc_names: HashSet<&str> = svcs.iter().map(|v| s(v, &["metadata", "name"])).collect();
        for i in ings.unwrap_or_default() {
            let n = s(&i, &["metadata", "name"]).to_string();
            let hosts: Vec<&str> = arr(&i, &["spec", "rules"]).iter().map(|r| s(r, &["host"])).filter(|h| !h.is_empty()).collect();
            let mut bad = false;
            for r in arr(&i, &["spec", "rules"]) {
                for p in arr(r, &["http", "paths"]) {
                    let t = s(p, &["backend", "service", "name"]);
                    if t.is_empty() {
                        continue;
                    }
                    if !svc_names.contains(t) {
                        bad = true;
                        if !nodes.iter().any(|x| x["id"] == json!(format!("svc/{t}"))) {
                            nodes.push(json!({ "id": format!("svc/{t}"), "col": 1, "kind": "Service", "name": t, "status": "crit", "note": "does not exist", "missing": true }));
                        }
                    }
                    edge(&mut edges, format!("ing/{n}"), format!("svc/{t}"));
                }
            }
            nodes.push(json!({ "id": format!("ing/{n}"), "col": 0, "kind": "Ingress", "name": n, "status": if bad { "warn" } else { "good" }, "note": hosts.join(", ") }));
        }
        for (kind, key, list) in [("Deployment", "deployment", deps), ("StatefulSet", "stateful_set", sts), ("DaemonSet", "daemon_set", dss)] {
            for w in list.unwrap_or_default() {
                let n = s(&w, &["metadata", "name"]).to_string();
                let (want, ready, _, _) = replica_counts(key, &w);
                let id = format!("{key}/{n}");
                let st = if want == 0 { "off" } else if ready == 0 { "crit" } else if ready < want { "warn" } else { "good" };
                nodes.push(json!({ "id": id, "col": 2, "kind": kind, "key": key, "name": n, "status": st, "note": format!("{ready}/{want} ready") }));
                let tl = w.pointer("/spec/template/metadata/labels");
                for v in &svcs {
                    if let Some(sel) = v.pointer("/spec/selector").and_then(Value::as_object) {
                        if labels_match(sel, tl) {
                            edge(&mut edges, format!("svc/{}", s(v, &["metadata", "name"])), id.clone());
                        }
                    }
                }
            }
        }
        for v in &svcs {
            let n = s(v, &["metadata", "name"]);
            let has = edges.iter().any(|e| e[0] == json!(format!("svc/{n}")));
            let ports: Vec<String> = arr(v, &["spec", "ports"]).iter().map(|p| p.get("port").map(|x| x.to_string()).unwrap_or_default()).collect();
            let no_sel = v.pointer("/spec/selector").map(|x| x.is_null()).unwrap_or(true);
            nodes.push(json!({ "id": format!("svc/{n}"), "col": 1, "kind": "Service", "name": n, "status": if has || no_sel { "good" } else { "warn" }, "note": if has || no_sel { format!("port {}", ports.join(", ")) } else { "matches no workload".into() } }));
        }
        let claims: HashSet<String> = pvcs.unwrap_or_default().iter().map(|v| {
            let n = s(v, &["metadata", "name"]).to_string();
            nodes.push(json!({ "id": format!("pvc/{n}"), "col": 4, "kind": "PersistentVolumeClaim", "name": n, "status": if s(v, &["status", "phase"]) == "Bound" { "good" } else { "warn" }, "note": s(v, &["spec", "resources", "requests", "storage"]) }));
            n
        }).collect();
        for p in &pods {
            let n = s(p, &["metadata", "name"]).to_string();
            let owner = arr(p, &["metadata", "ownerReferences"]).first().map(|o| s(o, &["kind"]).to_string()).unwrap_or_default();
            if matches!(s(p, &["status", "phase"]), "Succeeded") {
                continue;
            }
            let (st, failing) = pod_status(p, now);
            let id = format!("pod/{n}");
            nodes.push(json!({ "id": id, "col": 3, "kind": "Pod", "name": n, "status": if failing { "crit" } else if st == "Running" { "good" } else { "warn" }, "note": st }));
            let w = workload_of(p);
            let key = match owner.as_str() {
                "ReplicaSet" => "deployment",
                "StatefulSet" => "stateful_set",
                "DaemonSet" => "daemon_set",
                _ => "",
            };
            if !key.is_empty() {
                edge(&mut edges, format!("{key}/{w}"), id.clone());
            }
            for (k, r) in refs_of(p.get("spec").unwrap_or(&Value::Null)) {
                if k == "PersistentVolumeClaim" && claims.contains(&r) {
                    edge(&mut edges, id.clone(), format!("pvc/{r}"));
                }
            }
        }
        Ok(json!({ "nodes": nodes, "edges": edges }))
    }

    // ------------------------------------------------------------------ volumes

    /// Used / capacity of every mounted claim, from each kubelet's stats.
    ///
    /// The flag marks claims that are only a folder on the node's own disk (local-path, hostPath): their numbers
    /// are those of the whole disk, which has its own check.
    pub(super) async fn volume_stats(&self) -> Vec<(VolumeFill, bool)> {
        let nodes: Vec<String> = self.items("/api/v1/nodes").await.unwrap_or_default().iter().map(|n| s(n, &["metadata", "name"]).to_string()).collect();
        let paths: Vec<String> = nodes.iter().map(|n| format!("/api/v1/nodes/{}/proxy/stats/summary", enc(n))).collect();
        let res = futures_util::future::join_all(paths.iter().map(|p| self.get(p))).await;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for r in res.into_iter().flatten() {
            let disk = |p: &str| r.pointer(p).and_then(Value::as_u64).unwrap_or(0);
            let own = [disk("/node/fs/capacityBytes"), disk("/node/runtime/imageFs/capacityBytes")];
            for p in arr(&r, &["pods"]) {
                for v in arr(p, &["volume"]) {
                    let (ns, name) = (s(v, &["pvcRef", "namespace"]), s(v, &["pvcRef", "name"]));
                    let g = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
                    if !name.is_empty() && g("capacityBytes") > 0 && seen.insert(format!("{ns}/{name}")) {
                        out.push((VolumeFill { name: format!("{ns}/{name}"), used: g("usedBytes"), capacity: g("capacityBytes") }, own.contains(&g("capacityBytes"))));
                    }
                }
            }
        }
        out
    }

    pub async fn volumes(&self) -> Result<Value> {
        Ok(json!(self.volume_stats().await.into_iter().map(|(v, shared)| json!({ "name": v.name, "used": v.used, "capacity": v.capacity, "shared": shared })).collect::<Vec<_>>()))
    }

    /// Slow checks behind the metrics summary, refreshed every five minutes.
    pub(super) async fn slow_checks(&self) -> (Vec<VolumeFill>, Vec<(String, i64)>) {
        if let Some((at, v)) = self.slow.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            if at.elapsed() < Duration::from_secs(300) {
                return v;
            }
        }
        let (vols, certs) = tokio::join!(self.volume_stats(), self.tls_certs());
        let soon = now_ms() + 21 * 86_400_000;
        let v = (
            vols.into_iter().filter(|(v, shared)| !shared && v.used as f64 / v.capacity.max(1) as f64 >= 0.85).map(|v| v.0).collect::<Vec<_>>(),
            certs.into_iter().filter(|c| c.2 < soon).map(|c| (format!("{}/{}", c.0, c.1), c.2)).collect::<Vec<_>>(),
        );
        *self.slow.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), v.clone()));
        v
    }

    /// Changes since the last call.
    pub fn take_changes(&self) -> Vec<K8sChange> {
        std::mem::take(&mut self.watch.lock().unwrap_or_else(|e| e.into_inner()).queue)
    }
}

// ====================================================================== change timeline

#[derive(Default)]
pub struct Watch {
    ready: bool,
    workloads: HashMap<String, WState>,
    pods: HashMap<String, PState>,
    nodes: HashMap<String, (bool, bool)>,
    queue: Vec<K8sChange>,
}

#[derive(Clone)]
struct WState {
    kind: &'static str,
    ns: String,
    name: String,
    replicas: u64,
    template: Value,
    rolling: bool,
    stuck: bool,
}

#[derive(Clone, PartialEq)]
struct PState {
    failing: bool,
    reason: String,
    oom_at: i64,
}

/// What differs between two pod templates, in words. Values of environment variables are never included.
fn describe(old: &Value, new: &Value) -> (String, String) {
    let cont = |t: &Value| -> Vec<(String, Value)> {
        arr(t, &["spec", "containers"]).iter().chain(arr(t, &["spec", "initContainers"])).map(|c| (s(c, &["name"]).to_string(), c.clone())).collect()
    };
    let (o, n) = (cont(old), cont(new));
    let (mut images, mut other) = (Vec::new(), Vec::new());
    for (name, c) in &n {
        let Some((_, p)) = o.iter().find(|x| &x.0 == name) else {
            other.push(format!("container {name} added"));
            continue;
        };
        if p.get("image") != c.get("image") {
            images.push(format!("{} → {}", s(p, &["image"]), s(c, &["image"])));
        }
        let env = |c: &Value| arr(c, &["env"]).iter().map(|e| (s(e, &["name"]).to_string(), e.clone())).collect::<HashMap<_, _>>();
        let (eo, en) = (env(p), env(c));
        let mut names: Vec<&String> = eo.keys().chain(en.keys()).filter(|k| eo.get(*k) != en.get(*k)).collect();
        names.sort();
        names.dedup();
        if !names.is_empty() {
            other.push(format!("environment of {name}: {}", names.iter().map(|x| x.as_str()).collect::<Vec<_>>().join(", ")));
        }
        for (k, w) in [("resources", "requests and limits"), ("command", "command"), ("args", "arguments"), ("envFrom", "environment sources"), ("volumeMounts", "mounts"), ("ports", "ports"), ("readinessProbe", "readiness probe"), ("livenessProbe", "liveness probe"), ("startupProbe", "startup probe"), ("securityContext", "security settings")] {
            if p.get(k) != c.get(k) {
                other.push(format!("{w} of {name}"));
            }
        }
    }
    for (name, _) in &o {
        if !n.iter().any(|x| &x.0 == name) {
            other.push(format!("container {name} removed"));
        }
    }
    let ra = "/metadata/annotations/kubectl.kubernetes.io~1restartedAt";
    if !images.is_empty() {
        let d = images.iter().chain(other.iter()).cloned().collect::<Vec<_>>().join("; ");
        ("New image".into(), d)
    } else if !other.is_empty() {
        ("Configuration changed".into(), other.join("; "))
    } else if old.pointer(ra) != new.pointer(ra) {
        ("Restarted".into(), String::new())
    } else {
        ("Pod template changed".into(), String::new())
    }
}

impl Watch {
    pub fn observe(&mut self, nodes: &[Value], pods: &[Value], deps: &[Value], sts: &[Value], dss: &[Value], now: i64) {
        let first = !self.ready;
        self.ready = true;
        let mut out: Vec<K8sChange> = Vec::new();
        let mut push = |kind: &str, ns: &str, object: &str, name: &str, title: String, detail: String| {
            if !first {
                out.push(K8sChange { ts: now, kind: kind.into(), namespace: ns.into(), object: object.into(), name: name.into(), title, detail });
            }
        };
        let mut seen = HashSet::new();
        for (kind, key, list) in [("Deployment", "deployment", deps), ("StatefulSet", "stateful_set", sts), ("DaemonSet", "daemon_set", dss)] {
            for w in list {
                let uid = s(w, &["metadata", "uid"]).to_string();
                let (ns, name) = (s(w, &["metadata", "namespace"]).to_string(), s(w, &["metadata", "name"]).to_string());
                let (want, ready, _, updated) = replica_counts(key, w);
                let caught_up = w.pointer("/status/observedGeneration").and_then(Value::as_i64).unwrap_or(0) >= w.pointer("/metadata/generation").and_then(Value::as_i64).unwrap_or(0);
                let unfinished = !caught_up || updated < want || ready < want;
                let stuck = arr(w, &["status", "conditions"]).iter().any(|c| s(c, &["reason"]) == "ProgressDeadlineExceeded");
                let mut st = WState { kind, ns: ns.clone(), name: name.clone(), replicas: want, template: w.pointer("/spec/template").cloned().unwrap_or(Value::Null), rolling: false, stuck };
                match self.workloads.get(&uid) {
                    None => {
                        let imgs: Vec<&str> = arr(w, &["spec", "template", "spec", "containers"]).iter().map(|c| s(c, &["image"])).collect();
                        push("created", &ns, kind, &name, "Created".into(), imgs.join(", "));
                        st.rolling = !first && unfinished;
                    }
                    Some(p) => {
                        st.rolling = p.rolling;
                        if p.template != st.template {
                            let (t, d) = describe(&p.template, &st.template);
                            push("change", &ns, kind, &name, t, d);
                            st.rolling = true;
                        }
                        if kind != "DaemonSet" && p.replicas != want {
                            push("change", &ns, kind, &name, format!("Scaled from {} to {want}", p.replicas), String::new());
                        }
                        if stuck && !p.stuck {
                            push("problem", &ns, kind, &name, "Rollout is stuck".into(), format!("{ready} of {want} replicas ready"));
                        }
                        if st.rolling && !unfinished {
                            st.rolling = false;
                            push("recovered", &ns, kind, &name, "Rollout finished".into(), format!("{ready} of {want} replicas ready"));
                        }
                    }
                }
                seen.insert(uid.clone());
                self.workloads.insert(uid, st);
            }
        }
        let gone: Vec<String> = self.workloads.keys().filter(|k| !seen.contains(*k)).cloned().collect();
        for g in gone {
            if let Some(w) = self.workloads.remove(&g) {
                push("deleted", &w.ns, w.kind, &w.name, "Deleted".into(), String::new());
            }
        }

        let mut seen = HashSet::new();
        for p in pods {
            let uid = s(p, &["metadata", "uid"]).to_string();
            let (ns, name) = (s(p, &["metadata", "namespace"]), s(p, &["metadata", "name"]));
            let (reason, failing) = pod_status(p, now);
            let oom_at = arr(p, &["status", "containerStatuses"])
                .iter()
                .flat_map(|c| [c.pointer("/lastState/terminated"), c.pointer("/state/terminated")])
                .flatten()
                .filter(|t| s(t, &["reason"]) == "OOMKilled")
                .map(|t| ts_ms(s(t, &["finishedAt"])))
                .max()
                .unwrap_or(0);
            let prev = self.pods.get(&uid).cloned().unwrap_or(PState { failing: false, reason: String::new(), oom_at: 0 });
            if oom_at > prev.oom_at && prev.oom_at == 0 {
                push("problem", ns, "Pod", name, "Killed for using too much memory".into(), workload_of(p));
            } else if failing && !prev.failing {
                let why = arr(p, &["status", "containerStatuses"]).iter().map(|c| s(c, &["state", "waiting", "message"])).find(|m| !m.is_empty()).unwrap_or("");
                let why: String = why.chars().take(300).collect();
                push("problem", ns, "Pod", name, reason.clone(), why);
            } else if !failing && prev.failing && reason == "Running" {
                push("recovered", ns, "Pod", name, "Running again".into(), format!("was {}", prev.reason));
            }
            // A crash loop flips between waiting and running; only a pod whose containers are all ready has recovered.
            let settled = arr(p, &["status", "containerStatuses"]).iter().all(|c| c.get("ready").and_then(Value::as_bool).unwrap_or(false));
            let st = if prev.failing && !failing && (reason != "Running" || !settled) { prev } else { PState { failing, reason, oom_at: oom_at.max(prev.oom_at) } };
            seen.insert(uid.clone());
            self.pods.insert(uid, st);
        }
        self.pods.retain(|k, _| seen.contains(k));

        for n in nodes {
            let name = s(n, &["metadata", "name"]).to_string();
            let st = (node_ready(n), n.pointer("/spec/unschedulable").and_then(Value::as_bool).unwrap_or(false));
            match self.nodes.get(&name) {
                None => push("created", "", "Node", &name, "Node joined".into(), String::new()),
                Some(p) => {
                    if p.0 != st.0 {
                        push(if st.0 { "recovered" } else { "problem" }, "", "Node", &name, if st.0 { "Node is ready" } else { "Node is not ready" }.into(), String::new());
                    }
                    if p.1 != st.1 {
                        push("change", "", "Node", &name, if st.1 { "Cordoned: no new pods" } else { "Uncordoned" }.into(), String::new());
                    }
                }
            }
            self.nodes.insert(name, st);
        }
        let names: HashSet<&str> = nodes.iter().map(|n| s(n, &["metadata", "name"])).collect();
        let left: Vec<String> = self.nodes.keys().filter(|k| !names.contains(k.as_str())).cloned().collect();
        for l in left {
            self.nodes.remove(&l);
            push("deleted", "", "Node", &l, "Node left the cluster".into(), String::new());
        }
        self.queue.append(&mut out);
        let extra = self.queue.len().saturating_sub(500);
        self.queue.drain(..extra);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn dep(uid: &str, image: &str, env: &str, replicas: u64, ready: u64) -> Value {
        json!({ "metadata": { "uid": uid, "namespace": "shop", "name": "web", "generation": 1 }, "spec": { "replicas": replicas, "template": { "spec": { "containers": [{ "name": "c", "image": image, "env": [{ "name": "PASS", "value": env }] }] } } },
                "status": { "observedGeneration": 1, "readyReplicas": ready, "updatedReplicas": ready } })
    }
    fn pod(uid: &str, waiting: Option<&str>) -> Value {
        json!({ "metadata": { "uid": uid, "namespace": "shop", "name": "p", "creationTimestamp": "2026-01-01T00:00:00Z" }, "status": { "phase": "Running", "containerStatuses": [
            match waiting { Some(w) => json!({ "ready": false, "state": { "waiting": { "reason": w } } }), None => json!({ "ready": true, "state": { "running": {} } }) }] } })
    }

    #[test]
    fn timeline_follows_changes() {
        let mut w = Watch::default();
        w.observe(&[], &[pod("a", None)], &[dep("1", "web:1", "s3cret", 1, 1)], &[], &[], 1);
        assert!(w.queue.is_empty(), "the first look is only the baseline");
        w.observe(&[], &[pod("a", Some("CrashLoopBackOff"))], &[dep("1", "web:2", "other", 2, 1)], &[], &[], 2);
        let t: Vec<String> = w.queue.iter().map(|c| c.title.clone()).collect();
        assert_eq!(t, ["New image", "Scaled from 1 to 2", "CrashLoopBackOff"]);
        assert!(w.queue[0].detail.contains("web:1 → web:2") && w.queue[0].detail.contains("PASS"));
        assert!(!format!("{:?}", w.queue).contains("s3cret"), "values must not leak");
        w.queue.clear();
        w.observe(&[], &[pod("a", None)], &[dep("1", "web:2", "other", 2, 2)], &[], &[], 3);
        let t: Vec<&str> = w.queue.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(t, ["Rollout finished", "Running again"]);
        w.queue.clear();
        w.observe(&[], &[], &[], &[], &[], 4);
        assert_eq!(w.queue.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Deleted"]);
    }

    #[test]
    fn finds_references() {
        let spec = json!({ "volumes": [{ "configMap": { "name": "a" } }, { "secret": { "secretName": "b" } }, { "persistentVolumeClaim": { "claimName": "c" } }],
                           "containers": [{ "envFrom": [{ "secretRef": { "name": "d" } }], "env": [{ "valueFrom": { "configMapKeyRef": { "name": "e" } } }] }] });
        let r = refs_of(&spec);
        assert_eq!(r.len(), 5);
        assert!(r.contains(&("Secret", "d".into())) && r.contains(&("ConfigMap", "e".into())));
    }
}
