//! Background tasks: long operations (cleanup, image pulls, node drains, bulk deletes) run on the hub,
//! so the browser can move on, reload or close. Kept in memory; each user sees their own.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use axum::extract::{Path, State};
use axum::Json;
use futures_util::StreamExt;
use monitorlab_common::Request;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::AuthUser;
use crate::rbac;
use crate::state::{ApiError, ApiResult, S};
use crate::util::now_ms;

const KEEP: usize = 300;
const PER_USER_RUNNING: usize = 20;

#[derive(Debug, Clone, Serialize)]
pub struct Task {
    pub id: u64,
    #[serde(skip)]
    user: i64,
    pub server_id: String,
    pub server: String,
    pub label: String,
    /// Operation of the (first) step, e.g. `docker_prune`.
    pub op: &'static str,
    /// running | done | failed | stopped
    pub state: &'static str,
    pub total: usize,
    pub finished: usize,
    pub errors: Vec<String>,
    /// Replies of the steps; large ones are left out.
    pub results: Vec<Value>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    #[serde(skip)]
    stop: bool,
}

#[derive(Default)]
pub struct Tasks {
    list: Mutex<VecDeque<Task>>,
    next: AtomicU64,
}

impl Tasks {
    fn with<T>(&self, id: u64, f: impl FnOnce(&mut Task) -> T) -> Option<T> {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|t| t.id == id).map(f)
    }
}

#[derive(Deserialize)]
pub struct StartBody {
    label: String,
    steps: Vec<Request>,
    /// Steps running at the same time (1 to 4; default one after the other).
    #[serde(default)]
    parallel: Option<usize>,
}

/// Operations that may run without someone waiting for them.
fn allowed(r: &Request) -> bool {
    rbac::is_mutating(r) && !matches!(r, Request::SqlLogin { .. } | Request::SqlQuery { .. } | Request::K8sObject { .. } | Request::HelmRelease { .. } | Request::K8sDebug { .. })
}

pub async fn start(State(state): State<S>, user: AuthUser, Path(id): Path<String>, Json(b): Json<StartBody>) -> ApiResult<Json<Value>> {
    let (sid, sname) = crate::api::server_access(&state, &user, &id).await?;
    if b.steps.is_empty() || b.steps.len() > 500 {
        return Err(ApiError::bad("A task needs 1 to 500 steps"));
    }
    for r in &b.steps {
        user.require(rbac::for_request(r))?;
        if !allowed(r) {
            return Err(ApiError::bad(format!("{} cannot run in the background", r.name())));
        }
    }
    if state.reg.get(&sid).is_none() {
        return Err(ApiError::unavailable("Server is offline"));
    }
    let label: String = b.label.trim().chars().take(160).collect();
    let tid = state.tasks.next.fetch_add(1, Ordering::Relaxed) + 1;
    let task = Task {
        id: tid,
        user: user.id,
        server_id: sid.clone(),
        server: sname.clone(),
        label: if label.is_empty() { b.steps[0].name().replace('_', " ") } else { label },
        op: b.steps[0].name(),
        state: "running",
        total: b.steps.len(),
        finished: 0,
        errors: Vec::new(),
        results: Vec::new(),
        started_at: now_ms(),
        ended_at: None,
        stop: false,
    };
    {
        let mut l = state.tasks.list.lock().unwrap_or_else(|e| e.into_inner());
        if l.iter().filter(|t| t.user == user.id && t.state == "running").count() >= PER_USER_RUNNING {
            return Err(ApiError(axum::http::StatusCode::TOO_MANY_REQUESTS, "Too many tasks are already running".into()));
        }
        l.push_front(task.clone());
        while l.len() > KEEP {
            match l.iter().rposition(|t| t.state != "running") {
                Some(i) => {
                    l.remove(i);
                }
                None => break,
            }
        }
    }
    let st = state.clone();
    tokio::spawn(async move {
        let n = b.parallel.unwrap_or(1).clamp(1, 4);
        futures_util::stream::iter(b.steps)
            .for_each_concurrent(n, |req| {
                let (st, user, sid, sname) = (&st, &user, &sid, &sname);
                async move {
                    if st.tasks.with(tid, |t| t.stop).unwrap_or(true) {
                        return;
                    }
                    let what = target(&req);
                    let res = crate::api::run_request(st, user, sid, sname, req).await;
                    st.tasks.with(tid, |t| {
                        t.finished += 1;
                        match res {
                            Ok(v) => {
                                if let Some(e) = partial(&v) {
                                    t.errors.push(e);
                                }
                                if t.results.len() < 500 && v.to_string().len() < 4000 {
                                    t.results.push(v);
                                }
                            }
                            Err(e) => t.errors.push(if t.total > 1 && !what.is_empty() { format!("{what}: {}", e.1) } else { e.1 }),
                        }
                    });
                }
            })
            .await;
        st.tasks.with(tid, |t| {
            t.state = if t.finished < t.total { "stopped" } else if t.errors.is_empty() { "done" } else { "failed" };
            t.ended_at = Some(now_ms());
        });
    });
    Ok(Json(json!(task)))
}

/// Some replies are "ok" although parts failed (`{ failed: 2, results: [{ error }] }`).
fn partial(v: &Value) -> Option<String> {
    if v["failed"].as_u64().unwrap_or(0) == 0 {
        return None;
    }
    let list: Vec<String> = v["results"]
        .as_array()?
        .iter()
        .filter_map(|r| r["error"].as_str().map(|e| format!("{}: {e}", r["container"].as_str().or(r["name"].as_str()).unwrap_or("?"))))
        .collect();
    Some(list.join("; "))
}

/// Object a step works on, to say which of many failed.
fn target(r: &Request) -> String {
    let v = serde_json::to_value(r).unwrap_or(Value::Null);
    ["name", "id", "image", "project"].iter().find_map(|k| v[*k].as_str()).map(|s| s.trim_start_matches("sha256:").chars().take(80).collect()).unwrap_or_default()
}

pub async fn list(State(state): State<S>, user: AuthUser) -> Json<Value> {
    let l = state.tasks.list.lock().unwrap_or_else(|e| e.into_inner());
    Json(json!(l.iter().filter(|t| t.user == user.id).take(50).collect::<Vec<_>>()))
}

/// Finished: remove from the list. Running: stop before the next step.
pub async fn remove(State(state): State<S>, user: AuthUser, Path(id): Path<u64>) -> ApiResult<Json<Value>> {
    let mut l = state.tasks.list.lock().unwrap_or_else(|e| e.into_inner());
    let i = l.iter().position(|t| t.id == id && t.user == user.id).ok_or_else(|| ApiError::not_found("Task not found"))?;
    if l[i].state == "running" {
        l[i].stop = true;
    } else {
        l.remove(i);
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn clear(State(state): State<S>, user: AuthUser) -> Json<Value> {
    state.tasks.list.lock().unwrap_or_else(|e| e.into_inner()).retain(|t| t.user != user.id || t.state == "running");
    Json(json!({ "ok": true }))
}
