//! Helm releases. Reading decodes the release records Helm keeps in the cluster (no helm needed);
//! rollback, uninstall and install run the `helm` program with a temporary kubeconfig.

use super::manage::{res_path, to_yaml, META};
use super::*;
use std::io::Read;

const RELEASE: &str = "/api/v1/secrets";

fn decode(data: &str) -> Result<Value> {
    let std = base64::engine::general_purpose::STANDARD;
    let inner = std.decode(data).context("release record")?;
    let raw = std.decode(&inner).context("release record")?;
    let mut text = Vec::new();
    if raw.starts_with(&[0x1f, 0x8b]) {
        // Limit guards against a corrupt or hostile record blowing up memory.
        flate2::read::GzDecoder::new(&raw[..]).take(64 * 1024 * 1024).read_to_end(&mut text).context("release record")?;
    } else {
        text = raw;
    }
    serde_json::from_slice(&text).context("release record")
}

/// Values given to helm may not look like an option.
fn arg(label: &str, v: &str) -> Result<String> {
    let v = v.trim();
    if v.starts_with('-') || v.len() > 1000 || v.chars().any(|c| c.is_control()) {
        bail!("{label} is not valid");
    }
    Ok(v.to_string())
}

fn release_name(v: &str) -> Result<String> {
    let v = v.trim();
    if v.is_empty() || v.len() > 63 || !v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') || v.starts_with(['-', '.']) {
        bail!("'{v}' is not a valid name: use lower-case letters, digits and dashes");
    }
    Ok(v.to_string())
}

/// Private directory removed again when the command is done.
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Kube {
    fn helm_bin(&self) -> Option<PathBuf> {
        let exe = if cfg!(windows) { "helm.exe" } else { "helm" };
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        if !cfg!(windows) {
            for d in ["/usr/local/bin", "/usr/bin", "/snap/bin", "/opt/homebrew/bin"] {
                dirs.push(d.into());
                if self.host_root.is_some() {
                    dirs.push(with_root(self.host_root.as_deref(), d));
                }
            }
        }
        dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file())
    }

    async fn records(&self, ns: Option<&str>, name: Option<&str>) -> Result<Vec<Value>> {
        let mut sel = "owner=helm".to_string();
        if let Some(n) = name {
            sel.push_str(&format!(",name={}", release_name(n)?));
        }
        let path = match ns.filter(|n| !n.is_empty()) {
            Some(n) => res_path("", "v1", "secrets", Some(n), None)?,
            None => RELEASE.into(),
        };
        let v = self.get_as(&format!("{path}?labelSelector={}", enc(&sel)), META).await?;
        Ok(arr(&v, &["items"]).to_vec())
    }

    async fn record(&self, m: &Value) -> Result<Value> {
        let v = self.get(&res_path("", "v1", "secrets", Some(s(m, &["metadata", "namespace"])), Some(s(m, &["metadata", "name"])))?).await?;
        decode(s(&v, &["data", "release"]))
    }

    pub async fn helm_releases(&self) -> Result<Value> {
        let mut latest: std::collections::BTreeMap<(String, String), (i64, Value, u32)> = Default::default();
        for r in self.records(None, None).await? {
            let ver = s(&r, &["metadata", "labels", "version"]).parse::<i64>().unwrap_or(0);
            let key = (s(&r, &["metadata", "namespace"]).to_string(), s(&r, &["metadata", "labels", "name"]).to_string());
            let e = latest.entry(key).or_insert((ver, r.clone(), 0));
            e.2 += 1;
            if ver > e.0 {
                e.0 = ver;
                e.1 = r;
            }
        }
        let list: Vec<((String, String), (i64, Value, u32))> = latest.into_iter().collect();
        let mut rows: Vec<Value> = Vec::new();
        for part in list.chunks(8) {
            let recs = futures_util::future::join_all(part.iter().map(|x| self.record(&x.1 .1))).await;
            for (((ns, name), (rev, m, count)), d) in part.iter().zip(recs) {
                let d = d.unwrap_or(Value::Null);
                rows.push(json!({
                    "namespace": ns, "name": name, "revision": rev, "revisions": count,
                    "status": s(m, &["metadata", "labels", "status"]),
                    "chart": s(&d, &["chart", "metadata", "name"]), "version": s(&d, &["chart", "metadata", "version"]), "app_version": s(&d, &["chart", "metadata", "appVersion"]),
                    "description": s(&d, &["info", "description"]),
                    "updated": ts_ms(s(&d, &["info", "last_deployed"])),
                }));
            }
        }
        Ok(json!({ "releases": rows, "can_manage": self.helm_bin().is_some() }))
    }

    pub async fn helm_release(&self, ns: &str, name: &str, revision: Option<i64>, reveal: bool) -> Result<Value> {
        let mut recs = self.records(Some(ns), Some(name)).await?;
        recs.sort_by_key(|r| std::cmp::Reverse(s(r, &["metadata", "labels", "version"]).parse::<i64>().unwrap_or(0)));
        recs.truncate(20);
        if recs.is_empty() {
            bail!("release {name} was not found in {ns}");
        }
        let all: Vec<Value> = futures_util::future::join_all(recs.iter().map(|m| self.record(m))).await.into_iter().map(|r| r.unwrap_or(Value::Null)).collect();
        let history: Vec<Value> = all
            .iter()
            .zip(&recs)
            .map(|(d, m)| {
                json!({
                    "revision": s(m, &["metadata", "labels", "version"]).parse::<i64>().unwrap_or(0), "status": s(m, &["metadata", "labels", "status"]),
                    "chart": format!("{}-{}", s(d, &["chart", "metadata", "name"]), s(d, &["chart", "metadata", "version"])), "app_version": s(d, &["chart", "metadata", "appVersion"]),
                    "updated": ts_ms(s(d, &["info", "last_deployed"])), "description": s(d, &["info", "description"]),
                })
            })
            .collect();
        let i = match revision {
            Some(r) => history.iter().position(|h| h["revision"] == json!(r)).ok_or_else(|| anyhow!("revision {r} is no longer kept"))?,
            None => 0,
        };
        let d = &all[i];
        let meta = d.pointer("/chart/metadata").cloned().unwrap_or(Value::Null);
        let mut out = json!({
            "namespace": ns, "name": name, "revision": history[i]["revision"], "status": history[i]["status"], "history": history,
            "chart": { "name": s(&meta, &["name"]), "version": s(&meta, &["version"]), "app_version": s(&meta, &["appVersion"]), "description": s(&meta, &["description"]), "home": s(&meta, &["home"]) },
            "notes": s(d, &["info", "notes"]), "can_manage": self.helm_bin().is_some(),
        });
        if reveal {
            let cfg = d.get("config").cloned().unwrap_or(Value::Null);
            out["values"] = json!(if cfg.as_object().map(|o| o.is_empty()).unwrap_or(true) { String::new() } else { serde_yaml::to_string(&cfg).unwrap_or_default() });
            out["defaults"] = json!(d.pointer("/chart/values").map(to_yaml).unwrap_or_default());
            out["manifest"] = json!(s(d, &["manifest"]));
        }
        Ok(out)
    }

    async fn helm(&self, args: Vec<String>, values: Option<&str>) -> Result<String> {
        let bin = self.helm_bin().ok_or_else(|| anyhow!("helm is not installed on this server"))?;
        let dir = std::env::temp_dir().join(format!("monitorlab-helm-{}-{:08x}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir(&dir).context("temporary directory")?;
        let tmp = Tmp(dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp.0, std::fs::Permissions::from_mode(0o700))?;
        }
        let conf = tmp.0.join("kubeconfig");
        std::fs::write(&conf, self.kubeconfig().to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o600))?;
        }
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.args(&args).env("KUBECONFIG", &conf).env("HELM_CACHE_HOME", tmp.0.join("cache")).env("HELM_CONFIG_HOME", tmp.0.join("config")).env("HELM_DATA_HOME", tmp.0.join("data"));
        if let Some(v) = values {
            let f = tmp.0.join("values.yaml");
            std::fs::write(&f, v)?;
            cmd.arg("--values").arg(&f);
        }
        cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(600), cmd.output()).await.map_err(|_| anyhow!("helm did not finish within 10 minutes"))??;
        if !out.status.success() {
            let e = String::from_utf8_lossy(&out.stderr);
            let e: Vec<&str> = e.lines().filter(|l| !l.starts_with("WARNING:") && !l.trim().is_empty()).collect();
            bail!("{}", if e.is_empty() { "helm failed".to_string() } else { e.join("\n").trim_start_matches("Error: ").to_string() });
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().chars().take(4000).collect())
    }

    pub async fn helm_rollback(&self, ns: &str, name: &str, revision: i64) -> Result<Value> {
        let out = self.helm(vec!["rollback".into(), release_name(name)?, revision.max(1).to_string(), "--namespace".into(), release_name(ns)?], None).await?;
        Ok(json!({ "ok": true, "output": out }))
    }

    pub async fn helm_uninstall(&self, ns: &str, name: &str) -> Result<Value> {
        let out = self.helm(vec!["uninstall".into(), release_name(name)?, "--namespace".into(), release_name(ns)?], None).await?;
        Ok(json!({ "ok": true, "output": out }))
    }

    pub async fn helm_install(&self, ns: &str, name: &str, chart: &str, repo: &str, version: &str, values: &str) -> Result<Value> {
        let chart = arg("The chart", chart)?;
        // A bare path would read files on this server; charts come from a repository or registry.
        let remote = ["oci://", "https://", "http://"].iter().any(|p| chart.starts_with(p));
        if chart.is_empty() || (!remote && repo.trim().is_empty()) {
            bail!("give a chart name with its repository address, or an oci:// or https:// chart address");
        }
        if !remote && !chart.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
            bail!("'{chart}' is not a chart name");
        }
        let mut a = vec!["upgrade".into(), "--install".into(), release_name(name)?, chart, "--namespace".into(), release_name(ns)?, "--create-namespace".into()];
        if !repo.trim().is_empty() && !remote {
            let r = arg("The repository", repo)?;
            if !r.starts_with("https://") && !r.starts_with("http://") {
                bail!("the repository must be an http(s) address");
            }
            a.extend(["--repo".into(), r]);
        }
        if !version.trim().is_empty() {
            a.extend(["--version".into(), arg("The version", version)?]);
        }
        if !values.trim().is_empty() {
            serde_yaml::from_str::<serde_yaml::Value>(values).map_err(|e| anyhow!("values: {e}"))?;
        }
        let out = self.helm(a, Some(values).filter(|v| !v.trim().is_empty())).await?;
        Ok(json!({ "ok": true, "output": out }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn decodes_records() {
        let std = base64::engine::general_purpose::STANDARD;
        let mut z = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        z.write_all(br#"{"name":"site","version":2}"#).unwrap();
        let rec = std.encode(std.encode(z.finish().unwrap()));
        assert_eq!(decode(&rec).unwrap()["version"], 2);
        assert!(decode("!!").is_err());
    }

    #[test]
    fn arguments_are_checked() {
        assert!(arg("x", "--post-renderer=/bin/sh").is_err());
        assert!(arg("x", " 1.2.3 ").unwrap() == "1.2.3");
        assert!(release_name("site-1").is_ok());
        for bad in ["", "-x", "A", "a b", "a;b", "../x"] {
            assert!(release_name(bad).is_err(), "{bad}");
        }
    }
}
