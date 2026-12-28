//! Agent self-update: when an agent older than the hub connects (and auto-update is on),
//! the hub asks it to download the bundled binary for its platform and restart into it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::Json;
use monitorlab_common::{AgentHello, OsFamily, Request, VERSION};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::{audit, AuditEntry, AuthUser};
use crate::rbac;
use crate::state::{ApiError, ApiResult, S};
use crate::util::now_ms;

/// Per agent: (last attempt ms, outcome). Failed automatic attempts are retried hourly.
static STATUS: Mutex<Option<HashMap<String, (i64, Result<String, String>)>>> = Mutex::new(None);
static HASHES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn set_status(id: &str, r: Result<String, String>) {
    STATUS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.to_string(), (now_ms(), r));
}

pub fn status(id: &str) -> Value {
    match STATUS.lock().unwrap().as_ref().and_then(|m| m.get(id).cloned()) {
        Some((at, Ok(v))) => json!({ "at": at, "ok": true, "message": v }),
        Some((at, Err(e))) => json!({ "at": at, "ok": false, "message": e }),
        None => Value::Null,
    }
}

/// `1.10.0` > `1.9.3`; non-numeric parts compare as 0.
pub fn newer(a: &str, b: &str) -> bool {
    let p = |v: &str| -> Vec<u64> { v.split(['.', '-', '+']).take(3).map(|x| x.parse().unwrap_or(0)).collect() };
    p(a) > p(b)
}

pub fn file_for(h: &AgentHello) -> Option<&'static str> {
    file_for_platform(h.os, &h.arch)
}

fn file_for_platform(os: OsFamily, arch: &str) -> Option<&'static str> {
    // The same processor has two names: macOS says arm64 where Linux says aarch64.
    let arm = match arch.to_ascii_lowercase().as_str() {
        "aarch64" | "arm64" => true,
        "x86_64" | "amd64" | "x64" => false,
        _ => return None,
    };
    match (os, arm) {
        (OsFamily::Linux, false) => Some("monitorlab-agent-linux-amd64"),
        (OsFamily::Linux, true) => Some("monitorlab-agent-linux-arm64"),
        (OsFamily::Windows, false) => Some("monitorlab-agent-windows-amd64.exe"),
        (OsFamily::MacOs, true) => Some("monitorlab-agent-macos-arm64"),
        (OsFamily::MacOs, false) => Some("monitorlab-agent-macos-amd64"),
        _ => None,
    }
}

/// Whether this binary is of the hub's own version (the version is a plain text constant in it).
/// Remembered per file and modification time: the files are large and rarely change.
fn is_current(path: &std::path::Path) -> bool {
    type Seen = HashMap<std::path::PathBuf, (std::time::SystemTime, bool)>;
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let Ok(at) = std::fs::metadata(path).and_then(|m| m.modified()) else { return false };
    if let Some((t, yes)) = SEEN.lock().unwrap().as_ref().and_then(|m| m.get(path).copied()) {
        if t == at {
            return yes;
        }
    }
    let yes = std::fs::read(path).map(|b| memchr::memmem::find(&b, VERSION.as_bytes()).is_some()).unwrap_or(false);
    SEEN.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (at, yes));
    yes
}

/// Agent binaries uploaded to the data volume win over the ones baked into the image, unless they were
/// built for an older version and the image has the right one.
pub fn agent_path(state: &S, file: &str) -> std::path::PathBuf {
    let uploaded = state.cfg.data_dir.join("agents").join(file);
    let bundled = state.cfg.agents_dir.join(file);
    if uploaded.is_file() && (!bundled.is_file() || is_current(&uploaded)) {
        uploaded
    } else {
        bundled
    }
}

pub const AGENT_FILES: &[&str] = &[
    "monitorlab-agent-linux-amd64",
    "monitorlab-agent-linux-arm64",
    "monitorlab-agent-windows-amd64.exe",
    "monitorlab-agent-macos-arm64",
    "monitorlab-agent-macos-amd64",
];

fn magic_ok(file: &str, b: &[u8]) -> bool {
    if file.contains("-macos-") {
        b.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]) || b.starts_with(&[0xca, 0xfe, 0xba, 0xbe])
    } else if file.ends_with(".exe") {
        b.starts_with(b"MZ")
    } else {
        b.starts_with(b"\x7fELF")
    }
}

/// Upload an agent binary built elsewhere (for example on a Mac). `PUT /api/agent-binaries/{file}`.
pub async fn upload_binary(State(state): State<S>, user: AuthUser, axum::extract::Path(file): axum::extract::Path<String>, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    if !AGENT_FILES.contains(&file.as_str()) {
        return Err(ApiError::bad("unknown agent file name"));
    }
    if body.len() < 1_000_000 || !magic_ok(&file, &body) {
        return Err(ApiError::bad("this does not look like a valid agent binary for that platform"));
    }
    let dir = state.cfg.data_dir.join("agents");
    tokio::fs::create_dir_all(&dir).await.map_err(|e| ApiError::bad(e.to_string()))?;
    let tmp = dir.join(format!("{file}.part"));
    tokio::fs::write(&tmp, &body).await.map_err(|e| ApiError::bad(e.to_string()))?;
    tokio::fs::rename(&tmp, dir.join(&file)).await.map_err(|e| ApiError::bad(e.to_string()))?;
    HASHES.lock().unwrap().take();
    let sha = hex::encode(Sha256::digest(&body));
    audit(&state, Some(&user), "", AuditEntry { action: "settings_changed", server: None, target: Some(format!("agent binary {file}")), detail: Some(sha.clone()), ok: true }).await;
    Ok(Json(json!({ "ok": true, "file": file, "bytes": body.len(), "sha256": sha })))
}

async fn sha256_of(state: &S, file: &str) -> Option<String> {
    if let Some(h) = HASHES.lock().unwrap().as_ref().and_then(|m| m.get(file).cloned()) {
        return Some(h);
    }
    let bytes = tokio::fs::read(agent_path(state, file)).await.ok()?;
    let h = hex::encode(Sha256::digest(&bytes));
    HASHES.lock().unwrap().get_or_insert_with(HashMap::new).insert(file.to_string(), h.clone());
    Some(h)
}

pub async fn auto_enabled(state: &S) -> bool {
    state.db.get_setting("agent_auto_update").await.ok().flatten().map(|v| v != "false").unwrap_or(true)
}

/// Ask one agent to update now. Returns a human-readable outcome.
pub async fn update_agent(state: &S, id: &str) -> Result<String, String> {
    let conn = state.reg.get(id).ok_or("server is offline")?;
    let hello = conn.hello.read().unwrap().clone().ok_or("agent has not said hello yet")?;
    if !hello.capabilities.self_update {
        return Err(if newer(VERSION, &hello.agent_version) {
            format!("agent {} cannot update itself; re-run the installer on the server once", hello.agent_version)
        } else {
            "this agent cannot be updated from the hub".into()
        });
    }
    if !newer(VERSION, &hello.agent_version) {
        return Ok(format!("already on {}", hello.agent_version));
    }
    let file = file_for(&hello).ok_or("no agent build for this platform")?;
    // macOS agents are uploaded separately and can lag behind; the agent would download one only to refuse it.
    let path = agent_path(state, file);
    if file.contains("-macos-") && path.is_file() && !is_current(&path) {
        return Err(format!("the macOS agent on this hub is older than {VERSION}. Build and upload the new one on a Mac with deploy/build-macos-agent.sh"));
    }
    let sha = sha256_of(state, file).await.ok_or("agent binary is not bundled with this hub")?;
    let req = Request::SelfUpdate { file: file.into(), sha256: sha, version: VERSION.into() };
    match conn.rpc(req, Duration::from_secs(900)).await {
        Ok(_) => Ok(format!("updating {} → {VERSION}; the agent restarts in a few seconds", hello.agent_version)),
        Err(e) => Err(e.to_string()),
    }
}

/// Called for every agent hello.
pub fn on_hello(state: &S, agent_id: &str, h: &AgentHello) {
    if !h.capabilities.self_update || !newer(VERSION, &h.agent_version) {
        return;
    }
    let recent_failure = STATUS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(agent_id).cloned())
        .map(|(at, r)| r.is_err() && now_ms() - at < 3_600_000)
        .unwrap_or(false);
    if recent_failure {
        return;
    }
    let (state, id, from) = (state.clone(), agent_id.to_string(), h.agent_version.clone());
    tokio::spawn(async move {
        if !auto_enabled(&state).await {
            return;
        }
        // Let the session settle (registration, first metrics) before asking.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let r = update_agent(&state, &id).await;
        match &r {
            Ok(m) => tracing::info!("agent {id}: {m}"),
            Err(e) => tracing::warn!("agent {id} update {from} → {VERSION} failed: {e}"),
        }
        audit(&state, None, "", AuditEntry {
            action: "agent_update",
            server: Some((&id, &id)),
            target: Some(format!("{from} → {VERSION}")),
            detail: Some(match &r { Ok(m) => m.clone(), Err(e) => e.clone() }),
            ok: r.is_ok(),
        })
        .await;
        set_status(&id, r);
    });
}

pub async fn update_now(State(state): State<S>, user: AuthUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    if !user.can_server(&id) {
        return Err(ApiError::not_found("Server not found"));
    }
    let r = update_agent(&state, &id).await;
    audit(&state, Some(&user), "", AuditEntry {
        action: "agent_update",
        server: Some((&id, &id)),
        target: Some(VERSION.to_string()),
        detail: Some(match &r { Ok(m) => m.clone(), Err(e) => e.clone() }),
        ok: r.is_ok(),
    })
    .await;
    set_status(&id, r.clone());
    match r {
        Ok(m) => Ok(Json(json!({ "ok": true, "message": m }))),
        Err(e) => Err(ApiError::bad(e)),
    }
}

pub async fn get_settings(State(state): State<S>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    Ok(Json(json!({ "auto_update": auto_enabled(&state).await, "hub_version": VERSION })))
}

#[derive(serde::Deserialize)]
pub struct UpdateSettings {
    auto_update: bool,
}

pub async fn put_settings(State(state): State<S>, user: AuthUser, Json(b): Json<UpdateSettings>) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    state.db.set_setting("agent_auto_update", if b.auto_update { "true".into() } else { "false".into() }).await?;
    audit(&state, Some(&user), "", AuditEntry { action: "settings_changed", server: None, target: Some("agent auto-update".into()), detail: Some(b.auto_update.to_string()), ok: true }).await;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::{file_for_platform, OsFamily};

    #[test]
    fn every_name_of_a_processor_finds_its_agent() {
        assert_eq!(file_for_platform(OsFamily::MacOs, "arm64"), Some("monitorlab-agent-macos-arm64"));
        assert_eq!(file_for_platform(OsFamily::MacOs, "x86_64"), Some("monitorlab-agent-macos-amd64"));
        assert_eq!(file_for_platform(OsFamily::Linux, "aarch64"), Some("monitorlab-agent-linux-arm64"));
        assert_eq!(file_for_platform(OsFamily::Linux, "x86_64"), Some("monitorlab-agent-linux-amd64"));
        assert_eq!(file_for_platform(OsFamily::Windows, "x86_64"), Some("monitorlab-agent-windows-amd64.exe"));
        assert_eq!(file_for_platform(OsFamily::Windows, "arm64"), None);
        assert_eq!(file_for_platform(OsFamily::Linux, "riscv64"), None);
    }

    #[test]
    fn versions() {
        assert!(super::newer("1.3.0", "1.2.0"));
        assert!(super::newer("1.10.0", "1.9.9"));
        assert!(!super::newer("1.2.0", "1.2.0"));
        assert!(!super::newer("1.2.0", "1.3.0"));
    }
}
