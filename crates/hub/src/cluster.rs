//! Kubernetes data the hub keeps or works out: the change timeline and sizing advice.
//! Also the small usage curves of the overview cards.

use std::collections::HashMap;

use anyhow::Result;
use axum::extract::{Path, Query, State};
use axum::Json;
use monitorlab_common::{K8sChange, Request};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::AuthUser;
use crate::db::Db;
use crate::history::KIND_POD;
use crate::rbac;
use crate::state::{ApiError, ApiResult, S};
use crate::util::now_ms;

const KEEP_DAYS: i64 = 30;

pub async fn insert_changes(db: &Db, agent_id: &str, list: &[K8sChange]) -> Result<()> {
    if list.is_empty() {
        return Ok(());
    }
    let (id, list) = (agent_id.to_string(), list.to_vec());
    db.run(move |c| {
        let tx = c.transaction()?;
        {
            let mut st = tx.prepare_cached("INSERT INTO k8s_changes (agent_id, ts, kind, namespace, object, name, title, detail) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)")?;
            for x in &list {
                st.execute(params![id, x.ts, x.kind, x.namespace, x.object, x.name, x.title, x.detail.chars().take(1000).collect::<String>()])?;
            }
        }
        tx.commit()?;
        Ok(())
    })
    .await
}

pub async fn maintenance(db: &Db) -> Result<()> {
    let cut = now_ms() - KEEP_DAYS * 86_400_000;
    db.run(move |c| {
        c.execute("DELETE FROM k8s_changes WHERE ts < ?1 OR agent_id NOT IN (SELECT id FROM agents)", [cut])?;
        Ok(())
    })
    .await
}

fn need(user: &AuthUser, id: &str) -> ApiResult<()> {
    user.require(rbac::K8S_VIEW)?;
    if !user.can_server(id) {
        return Err(ApiError::not_found("Server not found"));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct TimelineQuery {
    #[serde(default)]
    namespace: Option<String>,
    /// Workload name: its own entries and those of its pods.
    #[serde(default)]
    workload: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    days: Option<i64>,
}

pub async fn timeline(State(state): State<S>, user: AuthUser, Path(id): Path<String>, Query(q): Query<TimelineQuery>) -> ApiResult<Json<Value>> {
    need(&user, &id)?;
    let since = now_ms() - q.days.unwrap_or(7).clamp(1, KEEP_DAYS) * 86_400_000;
    let rows = state
        .db
        .run(move |c| {
            let mut st = c.prepare(
                "SELECT ts, kind, namespace, object, name, title, detail FROM k8s_changes WHERE agent_id = ?1 AND ts >= ?2 AND (?3 = '' OR namespace = ?3) AND (?4 = '' OR kind = ?4) \
                 AND (?5 = '' OR name = ?5 OR (object = 'Pod' AND substr(name, 1, length(?5) + 1) = ?5 || '-')) ORDER BY ts DESC, id DESC LIMIT 1000",
            )?;
            let v = st
                .query_map(params![id, since, q.namespace.unwrap_or_default(), q.kind.unwrap_or_default(), q.workload.unwrap_or_default()], |r| {
                    Ok(json!({ "ts": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "namespace": r.get::<_, String>(2)?, "object": r.get::<_, String>(3)?, "name": r.get::<_, String>(4)?, "title": r.get::<_, String>(5)?, "detail": r.get::<_, String>(6)? }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await?;
    Ok(Json(Value::Array(rows)))
}

// ------------------------------------------------------------------ sizing

fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// CPU: 95th percentile plus 15 %, in steps people write (5m up to 100m, then 10m, then 50m).
pub fn suggest_cpu(p95: f64) -> f64 {
    let v = (p95 * 1.15).max(10.0);
    let step = if v <= 100.0 { 5.0 } else if v <= 1000.0 { 10.0 } else { 50.0 };
    (v / step).ceil() * step
}

/// Memory: highest use plus 20 %, in steps of 16 MiB (64 MiB above 1 GiB).
pub fn suggest_mem(max: f64) -> f64 {
    const MI: f64 = 1_048_576.0;
    let v = (max * 1.2).max(32.0 * MI);
    let step = if v > 1024.0 * MI { 64.0 * MI } else { 16.0 * MI };
    (v / step).ceil() * step
}

/// Per workload: what its pods reserve, what they really used in the last 7 days, and what would fit.
pub async fn sizing(State(state): State<S>, user: AuthUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    need(&user, &id)?;
    let conn = state.reg.get(&id).ok_or_else(|| ApiError::unavailable("Server is offline"))?;
    let pods = conn.rpc(Request::K8sPods { namespace: None }, std::time::Duration::from_secs(30)).await.map_err(|e| ApiError(axum::http::StatusCode::BAD_GATEWAY, e.to_string()))?;
    let since = now_ms() - 7 * 86_400_000;
    let id2 = id.clone();
    let rows: Vec<(String, i64, f64, f64, f64)> = state
        .db
        .run(move |c| {
            let wm: i64 = c.query_row("SELECT COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'usage_rollup_watermark'), 0)", [], |r| r.get(0))?;
            let mut st = c.prepare(
                "SELECT grp, ts, cpu, cpu_max, mem_max FROM usage_15m WHERE agent_id = ?1 AND kind = ?2 AND ts >= ?3 \
                 UNION ALL SELECT grp, ts, cpu, cpu, mem FROM usage_raw WHERE agent_id = ?1 AND kind = ?2 AND ts >= ?4",
            )?;
            let v = st.query_map(params![id2, KIND_POD, since, wm.max(since)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await?;
    struct U {
        cpu: Vec<f64>,
        cpu_max: f64,
        mem_max: f64,
        first: i64,
    }
    let mut use_: HashMap<String, U> = HashMap::new();
    for (g, ts, cpu, cm, mm) in rows {
        let u = use_.entry(g).or_insert(U { cpu: Vec::new(), cpu_max: 0.0, mem_max: 0.0, first: ts });
        u.cpu.push(cpu);
        u.cpu_max = u.cpu_max.max(cm);
        u.mem_max = u.mem_max.max(mm);
        u.first = u.first.min(ts);
    }
    struct W {
        kind: String,
        pods: u32,
        v: [f64; 4],
        oom: bool,
    }
    let mut w: std::collections::BTreeMap<String, W> = Default::default();
    for p in pods["pods"].as_array().into_iter().flatten() {
        let owner = p["workload"].as_str().unwrap_or("");
        let kind = p["owner"]["kind"].as_str().unwrap_or("");
        if p["phase"] != "Running" || owner.is_empty() || kind == "Job" {
            continue;
        }
        let e = w.entry(format!("{}/{owner}", p["namespace"].as_str().unwrap_or(""))).or_insert(W { kind: if kind == "ReplicaSet" { "Deployment".into() } else { kind.into() }, pods: 0, v: [0.0; 4], oom: false });
        e.pods += 1;
        e.oom |= p["oom_killed"] == json!(true);
        for (i, k) in ["cpu_req", "cpu_lim", "mem_req", "mem_lim"].iter().enumerate() {
            e.v[i] = e.v[i].max(p[*k].as_f64().unwrap_or(0.0));
        }
    }
    let list: Vec<Value> = w
        .into_iter()
        .map(|(k, x)| {
            let (ns, name) = k.split_once('/').unwrap_or(("", &k));
            let mut o = json!({ "namespace": ns, "name": name, "kind": x.kind, "pods": x.pods, "cpu_req": x.v[0], "cpu_lim": x.v[1], "mem_req": x.v[2], "mem_lim": x.v[3], "oom": x.oom });
            if let Some(u) = use_.get_mut(&k) {
                let p95 = percentile(&mut u.cpu, 0.95);
                o["hours"] = json!((now_ms() - u.first) as f64 / 3_600_000.0);
                o["cpu_p95"] = json!(p95);
                o["cpu_max"] = json!(u.cpu_max);
                o["mem_max"] = json!(u.mem_max);
                o["cpu_suggest"] = json!(suggest_cpu(p95));
                // After an OOM kill the highest use seen is the limit, not the need.
                o["mem_suggest"] = json!(if x.oom { suggest_mem(u.mem_max.max(x.v[3]) * 1.25) } else { suggest_mem(u.mem_max) });
            }
            o
        })
        .collect();
    Ok(Json(json!({ "workloads": list, "metrics_available": pods["metrics_available"] })))
}

// ------------------------------------------------------------------ overview curves

/// CPU and memory of the last hour, 30 points per server.
pub async fn sparks(State(state): State<S>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_VIEW)?;
    const N: i64 = 30;
    const B: i64 = 120_000;
    let end = now_ms() / B * B;
    let start = end - (N - 1) * B;
    let rows: Vec<(String, i64, f64, f64)> = state
        .db
        .run(move |c| {
            let mut st = c.prepare_cached("SELECT agent_id, ts / ?2 * ?2 AS t, AVG(cpu), AVG(mem_pct) FROM metrics WHERE ts >= ?1 GROUP BY agent_id, t")?;
            let v = st.query_map(params![start, B], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await?;
    let mut m: serde_json::Map<String, Value> = Default::default();
    let blank = json!({ "cpu": vec![Value::Null; N as usize], "mem": vec![Value::Null; N as usize] });
    for (id, t, cpu, mem) in rows {
        let i = ((t - start) / B) as usize;
        if i >= N as usize || !user.can_server(&id) {
            continue;
        }
        let e = m.entry(id).or_insert_with(|| blank.clone());
        e["cpu"][i] = json!((cpu * 10.0).round() / 10.0);
        e["mem"][i] = json!((mem * 10.0).round() / 10.0);
    }
    Ok(Json(Value::Object(m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_round_and_above_use() {
        assert_eq!(suggest_cpu(1.0), 10.0);
        assert_eq!(suggest_cpu(40.0), 50.0);
        assert_eq!(suggest_cpu(300.0), 350.0);
        let mi = 1_048_576.0;
        assert_eq!(suggest_mem(1.0 * mi), 32.0 * mi);
        assert_eq!(suggest_mem(100.0 * mi), 128.0 * mi);
        assert!(suggest_mem(2000.0 * mi) > 2400.0 * mi - 1.0);
        assert_eq!(percentile(&mut [3.0, 1.0, 2.0], 0.95), 3.0);
        assert_eq!(percentile(&mut [], 0.95), 0.0);
    }
}
