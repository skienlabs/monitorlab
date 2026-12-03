//! Tags: named, coloured groups of servers ("Production", "Customer: Softop") used to organise the overview.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::Json;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{audit, AuditEntry, AuthUser};
use crate::rbac;
use crate::state::{ApiError, ApiResult, S};

const ICONS: &[&str] = &["tag", "server", "cloud", "flask", "shield", "users", "building", "globe", "database", "cpu", "rocket", "wrench", "star", "home", "laptop", "box"];

/// server id -> tag ids, for decorating server JSON.
pub async fn server_tag_map(state: &S) -> HashMap<String, Vec<i64>> {
    let rows: Vec<(String, i64)> = state
        .db
        .run(|c| {
            let mut st = c.prepare("SELECT server_id, tag_id FROM server_tags ORDER BY tag_id")?;
            let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let mut m: HashMap<String, Vec<i64>> = HashMap::new();
    for (s, t) in rows {
        m.entry(s).or_default().push(t);
    }
    m
}

pub async fn list(State(state): State<S>, user: AuthUser) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_VIEW)?;
    let tags: Vec<(i64, String, String, String)> = state
        .db
        .run(|c| {
            let mut st = c.prepare("SELECT id, name, color, icon FROM tags ORDER BY name COLLATE NOCASE")?;
            let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await?;
    let map = server_tag_map(&state).await;
    let mon_rows: Vec<(i64, i64)> = state
        .db
        .run(|c| {
            let mut st = c.prepare("SELECT tag_id, monitor_id FROM monitor_tags")?;
            let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let out: Vec<Value> = tags
        .into_iter()
        .map(|(id, name, color, icon)| {
            let servers: Vec<&String> = map.iter().filter(|(s, t)| t.contains(&id) && user.can_server(s)).map(|(s, _)| s).collect();
            let monitors: Vec<i64> = mon_rows.iter().filter(|(t, _)| *t == id).map(|(_, m)| *m).collect();
            json!({ "id": id, "name": name, "color": color, "icon": icon, "servers": servers, "monitors": monitors })
        })
        .collect();
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
pub struct TagBody {
    name: String,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    /// Servers carrying this tag (replaces the current set when given).
    #[serde(default)]
    servers: Option<Vec<String>>,
    /// Uptime monitors carrying this tag (replaces the current set when given).
    #[serde(default)]
    monitors: Option<Vec<i64>>,
}

fn clean(b: &TagBody) -> ApiResult<(String, String, String)> {
    let name = b.name.trim();
    if name.is_empty() || name.chars().count() > 32 {
        return Err(ApiError::bad("Tag names must be 1–32 characters"));
    }
    let color = b.color.clone().unwrap_or_else(|| "#6366f1".into());
    if color.len() != 7 || !color.starts_with('#') || !color[1..].chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ApiError::bad("Colour must look like #6366f1"));
    }
    let icon = b.icon.clone().unwrap_or_else(|| "tag".into());
    if !ICONS.contains(&icon.as_str()) {
        return Err(ApiError::bad("Unknown icon"));
    }
    Ok((name.to_string(), color, icon))
}

fn set_monitors(c: &rusqlite::Connection, tag: i64, monitors: &[i64]) -> rusqlite::Result<()> {
    c.execute("DELETE FROM monitor_tags WHERE tag_id = ?1", [tag])?;
    for m in monitors {
        c.execute("INSERT OR IGNORE INTO monitor_tags (monitor_id, tag_id) SELECT id, ?2 FROM monitors WHERE id = ?1", params![m, tag])?;
    }
    Ok(())
}

fn set_servers(c: &rusqlite::Connection, tag: i64, servers: &[String]) -> rusqlite::Result<()> {
    c.execute("DELETE FROM server_tags WHERE tag_id = ?1", [tag])?;
    for s in servers {
        c.execute("INSERT OR IGNORE INTO server_tags (server_id, tag_id) SELECT id, ?2 FROM agents WHERE id = ?1", params![s, tag])?;
    }
    Ok(())
}

pub async fn create(State(state): State<S>, user: AuthUser, Json(b): Json<TagBody>) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    let (name, color, icon) = clean(&b)?;
    let servers = b.servers.clone().unwrap_or_default();
    let monitors = b.monitors.clone().unwrap_or_default();
    let n2 = name.clone();
    let id = state
        .db
        .run(move |c| {
            if c.query_row("SELECT 1 FROM tags WHERE name = ?1 COLLATE NOCASE", [&n2], |_| Ok(())).is_ok() {
                return Ok(None);
            }
            c.execute("INSERT INTO tags (name, color, icon) VALUES (?1,?2,?3)", params![n2, color, icon])?;
            let id = c.last_insert_rowid();
            set_servers(c, id, &servers)?;
            set_monitors(c, id, &monitors)?;
            Ok(Some(id))
        })
        .await?
        .ok_or_else(|| ApiError::bad("A tag with that name already exists"))?;
    audit(&state, Some(&user), "", AuditEntry { action: "tag_created", server: None, target: Some(name), detail: None, ok: true }).await;
    Ok(Json(json!({ "id": id })))
}

pub async fn update(State(state): State<S>, user: AuthUser, Path(id): Path<i64>, Json(b): Json<TagBody>) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    let (name, color, icon) = clean(&b)?;
    let servers = b.servers.clone();
    let monitors = b.monitors.clone();
    let n2 = name.clone();
    let found = state
        .db
        .run(move |c| {
            if c.query_row("SELECT 1 FROM tags WHERE name = ?1 COLLATE NOCASE AND id <> ?2", params![n2, id], |_| Ok(())).is_ok() {
                return Ok(Some(false));
            }
            let n = c.execute("UPDATE tags SET name=?1, color=?2, icon=?3 WHERE id=?4", params![n2, color, icon, id])?;
            if n == 0 {
                return Ok(None);
            }
            if let Some(s) = servers {
                set_servers(c, id, &s)?;
            }
            if let Some(m) = monitors {
                set_monitors(c, id, &m)?;
            }
            Ok(Some(true))
        })
        .await?;
    match found {
        None => return Err(ApiError::not_found("No such tag")),
        Some(false) => return Err(ApiError::bad("A tag with that name already exists")),
        _ => {}
    }
    audit(&state, Some(&user), "", AuditEntry { action: "tag_updated", server: None, target: Some(name), detail: None, ok: true }).await;
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete(State(state): State<S>, user: AuthUser, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    let name: Option<String> = state
        .db
        .run(move |c| {
            let n = c.query_row("SELECT name FROM tags WHERE id = ?1", [id], |r| r.get::<_, String>(0)).ok();
            c.execute("DELETE FROM tags WHERE id = ?1", [id])?;
            Ok(n)
        })
        .await?;
    let name = name.ok_or_else(|| ApiError::not_found("No such tag"))?;
    audit(&state, Some(&user), "", AuditEntry { action: "tag_deleted", server: None, target: Some(name), detail: None, ok: true }).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct ServerTagsBody {
    tags: Vec<i64>,
}

/// Replace the tags of one server.
pub async fn set_for_server(State(state): State<S>, user: AuthUser, Path(id): Path<String>, Json(b): Json<ServerTagsBody>) -> ApiResult<Json<Value>> {
    user.require(rbac::SERVERS_MANAGE)?;
    if !user.can_server(&id) {
        return Err(ApiError::not_found("No such server"));
    }
    let id2 = id.clone();
    state
        .db
        .run(move |c| {
            c.execute("DELETE FROM server_tags WHERE server_id = ?1", [&id2])?;
            for t in &b.tags {
                c.execute("INSERT OR IGNORE INTO server_tags (server_id, tag_id) SELECT ?1, id FROM tags WHERE id = ?2", params![id2, t])?;
            }
            Ok(())
        })
        .await?;
    audit(&state, Some(&user), "", AuditEntry { action: "server_tags_changed", server: Some((&id, "")), target: None, detail: None, ok: true }).await;
    Ok(Json(json!({ "ok": true })))
}

/// Replace the tags of one uptime monitor.
pub async fn set_for_monitor(State(state): State<S>, user: AuthUser, Path(id): Path<i64>, Json(b): Json<ServerTagsBody>) -> ApiResult<Json<Value>> {
    user.require(rbac::ALERTS_MANAGE)?;
    state
        .db
        .run(move |c| {
            c.execute("DELETE FROM monitor_tags WHERE monitor_id = ?1", [id])?;
            for t in &b.tags {
                c.execute("INSERT OR IGNORE INTO monitor_tags (monitor_id, tag_id) SELECT ?1, id FROM tags WHERE id = ?2", params![id, t])?;
            }
            Ok(())
        })
        .await?;
    Ok(Json(json!({ "ok": true })))
}
