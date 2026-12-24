//! SQL Server client: sign in with a SQL login, browse databases and objects, run queries.
//! Connections and passwords live in memory only and are dropped 30 minutes after their last use.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use futures_util::TryStreamExt;
use serde_json::{json, Value};
use tiberius::{AuthMethod, Client, ColumnData, Config, QueryItem, Row, SqlBrowser};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

type Conn = Client<Compat<TcpStream>>;

const IDLE: Duration = Duration::from_secs(30 * 60);
const MAX_CELL: usize = 20_000;
/// Reply size guard: the hub accepts messages up to 16 MiB.
const MAX_BYTES: usize = 8 * 1024 * 1024;

struct Sess {
    host: String,
    port: u16,
    instance: Option<String>,
    user: String,
    password: String,
    conn: Option<Conn>,
    /// Database the connection is in.
    db: String,
}

#[derive(Clone)]
struct Entry {
    used: Instant,
    s: Arc<tokio::sync::Mutex<Sess>>,
}

#[derive(Default)]
pub struct SqlSessions {
    map: Mutex<HashMap<String, Entry>>,
}

/// `[name]` with closing brackets doubled.
fn quote(n: &str) -> String {
    format!("[{}]", n.replace(']', "]]"))
}

fn sql_err(e: tiberius::error::Error) -> anyhow::Error {
    match e {
        tiberius::error::Error::Server(t) => anyhow!("Msg {}, line {}: {}", t.code(), t.line(), t.message()),
        tiberius::error::Error::Io { message, .. } => anyhow!("connection problem: {message}"),
        e => anyhow!("{e}"),
    }
}

fn clip(mut s: String) -> String {
    if s.len() > MAX_CELL {
        let mut i = MAX_CELL;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
        s.push('…');
    }
    s
}

fn hex(b: &[u8]) -> String {
    let mut o = String::from("0x");
    for x in b.iter().take(256) {
        o.push_str(&format!("{x:02X}"));
    }
    if b.len() > 256 {
        o.push('…');
    }
    o
}

/// One cell as JSON. Integers beyond JavaScript's exact range travel as text.
fn cell(row: &Row, i: usize, d: &ColumnData<'static>) -> Value {
    let int = |v: Option<i64>| v.map(|v| if v.unsigned_abs() > 9_007_199_254_740_991 { json!(v.to_string()) } else { json!(v) }).unwrap_or(Value::Null);
    match d {
        ColumnData::U8(v) => int(v.map(|x| x as i64)),
        ColumnData::I16(v) => int(v.map(|x| x as i64)),
        ColumnData::I32(v) => int(v.map(|x| x as i64)),
        ColumnData::I64(v) => int(*v),
        ColumnData::F32(v) => v.map(|x| json!(x)).unwrap_or(Value::Null),
        ColumnData::F64(v) => v.map(|x| json!(x)).unwrap_or(Value::Null),
        ColumnData::Bit(v) => v.map(|x| json!(x as u8)).unwrap_or(Value::Null),
        ColumnData::String(v) => v.as_ref().map(|x| json!(clip(x.to_string()))).unwrap_or(Value::Null),
        ColumnData::Guid(v) => v.map(|x| json!(x.to_string().to_uppercase())).unwrap_or(Value::Null),
        ColumnData::Binary(v) => v.as_ref().map(|x| json!(hex(x))).unwrap_or(Value::Null),
        ColumnData::Numeric(v) => v.map(|x| json!(numeric(x.value(), x.scale()))).unwrap_or(Value::Null),
        ColumnData::Xml(v) => v.as_ref().map(|x| json!(clip(x.to_string()))).unwrap_or(Value::Null),
        ColumnData::DateTime(None) | ColumnData::SmallDateTime(None) | ColumnData::Time(None) | ColumnData::Date(None) | ColumnData::DateTime2(None) | ColumnData::DateTimeOffset(None) => Value::Null,
        ColumnData::Date(_) => row.try_get::<chrono::NaiveDate, _>(i).ok().flatten().map(|x| json!(x.to_string())).unwrap_or(Value::Null),
        ColumnData::Time(_) => row.try_get::<chrono::NaiveTime, _>(i).ok().flatten().map(|x| json!(short_frac(x.to_string()))).unwrap_or(Value::Null),
        ColumnData::DateTimeOffset(_) => row.try_get::<chrono::DateTime<chrono::FixedOffset>, _>(i).ok().flatten().map(|x| json!(format!("{} {}", short_frac(x.format("%Y-%m-%d %H:%M:%S%.f").to_string()), x.format("%:z")))).unwrap_or(Value::Null),
        _ => row.try_get::<chrono::NaiveDateTime, _>(i).ok().flatten().map(|x| json!(short_frac(x.format("%Y-%m-%d %H:%M:%S%.f").to_string()))).unwrap_or(Value::Null),
    }
}

/// Exact decimal text; a float would lose digits of money amounts.
fn numeric(value: i128, scale: u8) -> String {
    let neg = value < 0;
    let mut d = value.unsigned_abs().to_string();
    let sc = scale as usize;
    if sc > 0 {
        if d.len() <= sc {
            d = format!("{}{d}", "0".repeat(sc + 1 - d.len()));
        }
        d.insert(d.len() - sc, '.');
    }
    if neg {
        d.insert(0, '-');
    }
    d
}

/// Words of a batch outside comments, strings and quoted names, upper-cased.
fn words(sql: &str) -> Vec<String> {
    let c: Vec<char> = sql.chars().collect();
    let (mut i, mut out, mut cur) = (0, Vec::new(), String::new());
    let mut flush = |cur: &mut String| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur).to_uppercase());
        }
    };
    while i < c.len() {
        let two = |a: char, b: char| c[i] == a && c.get(i + 1) == Some(&b);
        if two('-', '-') {
            flush(&mut cur);
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if two('/', '*') {
            flush(&mut cur);
            let mut depth = 1;
            i += 2;
            while i < c.len() && depth > 0 {
                if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 1;
                } else if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 1;
                }
                i += 1;
            }
        } else if matches!(c[i], '\'' | '"' | '[') {
            flush(&mut cur);
            let end = if c[i] == '[' { ']' } else { c[i] };
            i += 1;
            while i < c.len() {
                if c[i] == end {
                    if c.get(i + 1) == Some(&end) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                i += 1;
            }
            i += 1;
        } else {
            if c[i].is_alphanumeric() || matches!(c[i], '_' | '@' | '#' | '$') {
                cur.push(c[i]);
            } else {
                flush(&mut cur);
            }
            i += 1;
        }
    }
    flush(&mut cur);
    out
}

const CHANGES: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "MERGE", "TRUNCATE", "DROP", "ALTER", "CREATE", "INTO", "EXEC", "EXECUTE", "GRANT", "REVOKE", "DENY", "BACKUP", "RESTORE", "KILL", "SHUTDOWN", "DBCC", "COMMIT", "ROLLBACK", "BULK", "RECONFIGURE",
    "WRITETEXT", "UPDATETEXT", "ENABLE", "DISABLE", "OPENROWSET", "OPENQUERY", "OPENDATASOURCE", "RECEIVE", "SEND",
];

/// First statement word that would change something.
fn changes(sql: &str) -> Option<String> {
    let w = words(sql);
    // `sp_rename 'a','b'` runs without EXEC when it starts a batch.
    if let Some(f) = w.first().filter(|f| f.starts_with("SP_") || f.starts_with("XP_")) {
        return Some(f.to_lowercase());
    }
    w.into_iter().find(|x| CHANGES.contains(&x.as_str()))
}

/// Split at lines holding only `GO`, like sqlcmd and Management Studio.
fn batches(sql: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for l in sql.lines() {
        if l.trim().trim_end_matches(';').eq_ignore_ascii_case("go") {
            out.push(String::new());
        } else {
            let b = out.last_mut().unwrap();
            b.push_str(l);
            b.push('\n');
        }
    }
    out.retain(|b| !b.trim().is_empty());
    out
}

impl Sess {
    async fn open(&self) -> Result<Conn> {
        let mut c = Config::new();
        c.host(&self.host);
        c.authentication(AuthMethod::sql_server(&self.user, &self.password));
        c.application_name("MonitorLab");
        // SQL Server's default certificate is self-signed; the traffic is still encrypted.
        c.trust_cert();
        let connect = async {
            let tcp = match &self.instance {
                Some(i) => {
                    c.instance_name(i);
                    TcpStream::connect_named(&c).await.map_err(|e| anyhow!("instance {i} was not found (is the SQL Server Browser service running?): {e}"))?
                }
                None => {
                    c.port(self.port);
                    TcpStream::connect((self.host.as_str(), self.port)).await.map_err(|e| anyhow!("no SQL Server at {}:{} ({e})", self.host, self.port))?
                }
            };
            tcp.set_nodelay(true)?;
            Client::connect(c, tcp.compat_write()).await.map_err(sql_err)
        };
        tokio::time::timeout(Duration::from_secs(12), connect).await.map_err(|_| anyhow!("{}:{} did not answer", self.host, self.port))?
    }

    async fn conn(&mut self) -> Result<&mut Conn> {
        if self.conn.is_none() {
            self.conn = Some(self.open().await?);
            self.db.clear();
        }
        Ok(self.conn.as_mut().unwrap())
    }

    async fn use_db(&mut self, db: &str) -> Result<()> {
        if db.is_empty() || self.db == db {
            self.conn().await?;
            return Ok(());
        }
        let q = format!("USE {}", quote(db));
        self.batch(&q).await?;
        self.db = db.to_string();
        Ok(())
    }

    /// Run a batch and ignore its rows.
    async fn batch(&mut self, sql: &str) -> Result<()> {
        let c = self.conn().await?;
        let r = async { c.simple_query(sql).await?.into_results().await }.await;
        self.check(r).map(|_| ())
    }

    async fn rows(&mut self, sql: &str, p: &[&dyn tiberius::ToSql]) -> Result<Vec<Row>> {
        let c = self.conn().await?;
        let r = async { c.query(sql, p).await?.into_first_result().await }.await;
        self.check(r)
    }

    /// A lost connection is dropped, so the next call opens a new one.
    fn check<T>(&mut self, r: tiberius::Result<T>) -> Result<T> {
        r.map_err(|e| {
            if !matches!(e, tiberius::error::Error::Server(_)) {
                self.conn = None;
            }
            sql_err(e)
        })
    }
}

fn txt(r: &Row, i: usize) -> Value {
    r.try_get::<&str, _>(i).ok().flatten().map(|s| json!(s)).unwrap_or(Value::Null)
}
fn num(r: &Row, i: usize) -> Value {
    r.try_get::<i64, _>(i).ok().flatten().map(|s| json!(s)).unwrap_or(Value::Null)
}
fn flag(r: &Row, i: usize) -> bool {
    r.try_get::<bool, _>(i).ok().flatten().unwrap_or(false)
}

impl SqlSessions {
    fn get(&self, id: &str) -> Result<Arc<tokio::sync::Mutex<Sess>>> {
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, e| e.used.elapsed() < IDLE || Arc::strong_count(&e.s) > 1);
        let e = m.get_mut(id).ok_or_else(|| anyhow!("sql_session_expired"))?;
        e.used = Instant::now();
        Ok(e.s.clone())
    }

    pub async fn login(&self, host: &str, port: Option<u16>, instance: Option<String>, user: String, password: String, host_root: Option<&str>) -> Result<Value> {
        if user.trim().is_empty() {
            bail!("a login name is required");
        }
        let instance = instance.filter(|i| !i.trim().is_empty() && !i.eq_ignore_ascii_case("MSSQLSERVER"));
        let host = host.trim();
        // "This server" from inside a container is the Docker host, not the container itself.
        let mut hosts = vec![if host.is_empty() { "127.0.0.1".to_string() } else { host.to_string() }];
        if host.is_empty() && crate::hostnet::detect(host_root).is_some() {
            if let Some(gw) = crate::k8s::default_gateway() {
                hosts.push(gw.to_string());
            }
        }
        let mut err = anyhow!("no SQL Server found");
        for h in hosts {
            let mut s = Sess { host: h, port: port.unwrap_or(1433), instance: instance.clone(), user: user.trim().to_string(), password: password.clone(), conn: None, db: String::new() };
            match s.open().await {
                Ok(c) => {
                    s.conn = Some(c);
                    let r = s.rows("SELECT CAST(@@VERSION AS NVARCHAR(400)), CAST(@@SERVERNAME AS NVARCHAR(256)), CAST(SUSER_SNAME() AS NVARCHAR(256)), CAST(IS_SRVROLEMEMBER('sysadmin') AS BIGINT)", &[]).await?;
                    let info = r.first().map(|r| json!({ "version": txt(r, 0), "server_name": txt(r, 1), "login": txt(r, 2), "sysadmin": num(r, 3) == json!(1) })).unwrap_or(json!({}));
                    let id: String = (0..4).map(|_| format!("{:08x}", rand::random::<u32>())).collect();
                    let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
                    m.retain(|_, e| e.used.elapsed() < IDLE);
                    if m.len() >= 50 {
                        bail!("too many open SQL sessions on this agent");
                    }
                    m.insert(id.clone(), Entry { used: Instant::now(), s: Arc::new(tokio::sync::Mutex::new(s)) });
                    return Ok(json!({ "session": id, "info": info }));
                }
                Err(e) => {
                    // The server answered and refused: trying another address would only hide that.
                    let refused = e.to_string().starts_with("Msg ");
                    err = e;
                    if refused {
                        break;
                    }
                }
            }
        }
        Err(err)
    }

    pub async fn logout(&self, id: &str) -> Result<Value> {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        Ok(json!({ "ok": true }))
    }

    pub async fn databases(&self, id: &str) -> Result<Value> {
        let s = self.get(id)?;
        let mut s = s.lock().await;
        let rows = s
            .rows(
                "SELECT d.name, d.state_desc, d.recovery_model_desc, CAST(d.compatibility_level AS BIGINT), CAST(d.is_read_only AS BIT), \
                 CONVERT(NVARCHAR(19), d.create_date, 120), CAST(ISNULL(HAS_DBACCESS(d.name), 0) AS BIT), CAST(CASE WHEN d.database_id <= 4 THEN 1 ELSE 0 END AS BIT), \
                 (SELECT SUM(CAST(f.size AS BIGINT)) * 8192 FROM sys.master_files f WHERE f.database_id = d.database_id AND f.type <> 1), \
                 (SELECT SUM(CAST(f.size AS BIGINT)) * 8192 FROM sys.master_files f WHERE f.database_id = d.database_id AND f.type = 1), \
                 CAST(d.log_reuse_wait_desc AS NVARCHAR(60)) FROM sys.databases d ORDER BY CASE WHEN d.database_id <= 4 THEN 1 ELSE 0 END, d.name",
                &[],
            )
            .await?;
        // Backup history needs rights in msdb; the list is still useful without it.
        let backups = s
            .rows(
                "SELECT database_name, CONVERT(NVARCHAR(19), MAX(CASE WHEN type = 'D' THEN backup_finish_date END), 120), CONVERT(NVARCHAR(19), MAX(CASE WHEN type = 'L' THEN backup_finish_date END), 120) \
                 FROM msdb.dbo.backupset GROUP BY database_name",
                &[],
            )
            .await;
        // Readable but empty means "no backup was ever made", which is worth showing.
        let known = backups.is_ok();
        let backups: HashMap<String, (Value, Value)> = backups
            .unwrap_or_default()
            .iter()
            .map(|r| (r.try_get::<&str, _>(0).ok().flatten().unwrap_or("").to_string(), (txt(r, 1), txt(r, 2))))
            .collect();
        let list: Vec<Value> = rows
            .iter()
            .map(|r| {
                let n = r.try_get::<&str, _>(0).ok().flatten().unwrap_or("").to_string();
                let b = backups.get(&n);
                json!({ "name": n, "state": txt(r, 1), "recovery": txt(r, 2), "compat": num(r, 3), "read_only": flag(r, 4), "created": txt(r, 5), "access": flag(r, 6), "system": flag(r, 7),
                        "data": num(r, 8), "log": num(r, 9), "log_wait": txt(r, 10), "backup_full": b.map(|b| b.0.clone()), "backup_log": b.map(|b| b.1.clone()) })
            })
            .collect();
        Ok(json!({ "databases": list, "backups_known": known }))
    }

    pub async fn objects(&self, id: &str, db: &str) -> Result<Value> {
        let s = self.get(id)?;
        let mut s = s.lock().await;
        s.use_db(db).await?;
        let rows = s
            .rows(
                "SELECT sc.name, o.name, RTRIM(o.type), CONVERT(NVARCHAR(19), o.modify_date, 120), p.n, p.b FROM sys.objects o JOIN sys.schemas sc ON sc.schema_id = o.schema_id \
                 LEFT JOIN (SELECT p.object_id, SUM(CASE WHEN p.index_id IN (0,1) AND a.type = 1 THEN p.rows ELSE 0 END) AS n, SUM(CAST(a.total_pages AS BIGINT)) * 8192 AS b \
                   FROM sys.partitions p JOIN sys.allocation_units a ON a.container_id = p.partition_id GROUP BY p.object_id) p ON p.object_id = o.object_id \
                 WHERE o.type IN ('U','V','P','FN','IF','TF','TR') AND o.is_ms_shipped = 0 ORDER BY sc.name, o.name",
                &[],
            )
            .await?;
        let list: Vec<Value> = rows.iter().map(|r| json!({ "schema": txt(r, 0), "name": txt(r, 1), "type": txt(r, 2), "modified": txt(r, 3), "rows": num(r, 4), "bytes": num(r, 5) })).collect();
        // Column names of every table and view, for completion in the editor.
        let cols = s
            .rows("SELECT TOP 20000 sc.name, o.name, c.name FROM sys.columns c JOIN sys.objects o ON o.object_id = c.object_id JOIN sys.schemas sc ON sc.schema_id = o.schema_id WHERE o.type IN ('U','V') AND o.is_ms_shipped = 0 ORDER BY o.object_id, c.column_id", &[])
            .await
            .unwrap_or_default();
        let mut map: serde_json::Map<String, Value> = Default::default();
        for r in &cols {
            let k = format!("{}.{}", txt(r, 0).as_str().unwrap_or(""), txt(r, 1).as_str().unwrap_or(""));
            if let Some(a) = map.entry(k).or_insert_with(|| json!([])).as_array_mut() {
                a.push(txt(r, 2));
            }
        }
        Ok(json!({ "objects": list, "columns": map }))
    }

    pub async fn object(&self, id: &str, db: &str, schema: &str, name: &str) -> Result<Value> {
        let s = self.get(id)?;
        let mut s = s.lock().await;
        s.use_db(db).await?;
        let full = format!("{}.{}", quote(schema), quote(name));
        let cols = s
            .rows(
                "SELECT c.name, t.name, CAST(c.max_length AS BIGINT), CAST(c.precision AS BIGINT), CAST(c.scale AS BIGINT), c.is_nullable, c.is_identity, c.is_computed, \
                 CAST(d.definition AS NVARCHAR(4000)), CAST(cc.definition AS NVARCHAR(4000)), \
                 CAST(CASE WHEN EXISTS (SELECT 1 FROM sys.index_columns ic JOIN sys.indexes i ON i.object_id = ic.object_id AND i.index_id = ic.index_id WHERE i.is_primary_key = 1 AND ic.object_id = c.object_id AND ic.column_id = c.column_id) THEN 1 ELSE 0 END AS BIT) \
                 FROM sys.columns c JOIN sys.types t ON t.user_type_id = c.user_type_id LEFT JOIN sys.default_constraints d ON d.object_id = c.default_object_id \
                 LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id WHERE c.object_id = OBJECT_ID(@P1) ORDER BY c.column_id",
                &[&full],
            )
            .await?;
        let columns: Vec<Value> = cols
            .iter()
            .map(|r| {
                let t = r.try_get::<&str, _>(1).ok().flatten().unwrap_or("");
                let g = |i| r.try_get::<i64, _>(i).ok().flatten().unwrap_or(0);
                json!({ "name": txt(r, 0), "type": type_name(t, g(2), g(3), g(4)), "nullable": flag(r, 5), "identity": flag(r, 6), "computed": txt(r, 9), "default": txt(r, 8), "pk": flag(r, 10) })
            })
            .collect();
        let idx = s
            .rows(
                "SELECT i.name, i.type_desc, i.is_unique, i.is_primary_key, i.is_disabled, \
                 STUFF((SELECT ', ' + c.name + CASE WHEN ic.is_descending_key = 1 THEN ' DESC' ELSE '' END FROM sys.index_columns ic JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id WHERE ic.object_id = i.object_id AND ic.index_id = i.index_id AND ic.is_included_column = 0 ORDER BY ic.key_ordinal FOR XML PATH(''), TYPE).value('.', 'NVARCHAR(MAX)'), 1, 2, ''), \
                 STUFF((SELECT ', ' + c.name FROM sys.index_columns ic JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id WHERE ic.object_id = i.object_id AND ic.index_id = i.index_id AND ic.is_included_column = 1 FOR XML PATH(''), TYPE).value('.', 'NVARCHAR(MAX)'), 1, 2, '') \
                 FROM sys.indexes i WHERE i.object_id = OBJECT_ID(@P1) AND i.index_id > 0 ORDER BY i.index_id",
                &[&full],
            )
            .await?;
        let indexes: Vec<Value> = idx.iter().map(|r| json!({ "name": txt(r, 0), "type": txt(r, 1), "unique": flag(r, 2), "pk": flag(r, 3), "disabled": flag(r, 4), "columns": txt(r, 5), "included": txt(r, 6) })).collect();
        let fk = s
            .rows(
                "SELECT f.name, OBJECT_SCHEMA_NAME(f.parent_object_id), OBJECT_NAME(f.parent_object_id), OBJECT_SCHEMA_NAME(f.referenced_object_id), OBJECT_NAME(f.referenced_object_id), \
                 STUFF((SELECT ', ' + COL_NAME(k.parent_object_id, k.parent_column_id) + N' → ' + COL_NAME(k.referenced_object_id, k.referenced_column_id) FROM sys.foreign_key_columns k WHERE k.constraint_object_id = f.object_id FOR XML PATH(''), TYPE).value('.', 'NVARCHAR(MAX)'), 1, 2, ''), \
                 CAST(CASE WHEN f.parent_object_id = OBJECT_ID(@P1) THEN 1 ELSE 0 END AS BIT), f.delete_referential_action_desc \
                 FROM sys.foreign_keys f WHERE f.parent_object_id = OBJECT_ID(@P1) OR f.referenced_object_id = OBJECT_ID(@P1) ORDER BY f.name",
                &[&full],
            )
            .await?;
        let keys: Vec<Value> = fk
            .iter()
            .map(|r| {
                let j = |a: usize, b: usize| format!("{}.{}", txt(r, a).as_str().unwrap_or("?"), txt(r, b).as_str().unwrap_or("?"));
                json!({ "name": txt(r, 0), "from": j(1, 2), "to": j(3, 4), "columns": txt(r, 5), "outgoing": flag(r, 6), "on_delete": txt(r, 7) })
            })
            .collect();
        let def = s.rows("SELECT CAST(OBJECT_DEFINITION(OBJECT_ID(@P1)) AS NVARCHAR(MAX))", &[&full]).await?;
        Ok(json!({ "columns": columns, "indexes": indexes, "foreign_keys": keys, "definition": def.first().map(|r| txt(r, 0)) }))
    }

    pub async fn activity(&self, id: &str) -> Result<Value> {
        let s = self.get(id)?;
        let mut s = s.lock().await;
        let run = s
            .rows(
                "SELECT CAST(r.session_id AS BIGINT), CAST(r.blocking_session_id AS BIGINT), r.status, r.command, CAST(r.total_elapsed_time AS BIGINT), CAST(r.cpu_time AS BIGINT), CAST(r.logical_reads AS BIGINT), \
                 r.wait_type, DB_NAME(r.database_id), se.login_name, se.host_name, se.program_name, CAST(SUBSTRING(t.text, r.statement_start_offset / 2 + 1, (CASE WHEN r.statement_end_offset = -1 THEN DATALENGTH(t.text) ELSE r.statement_end_offset END - r.statement_start_offset) / 2 + 1) AS NVARCHAR(4000)) \
                 FROM sys.dm_exec_requests r JOIN sys.dm_exec_sessions se ON se.session_id = r.session_id OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t WHERE se.is_user_process = 1 AND r.session_id <> @@SPID ORDER BY r.total_elapsed_time DESC",
                &[],
            )
            .await?;
        let running: Vec<Value> = run
            .iter()
            .map(|r| json!({ "id": num(r, 0), "blocked_by": num(r, 1), "status": txt(r, 2), "command": txt(r, 3), "elapsed_ms": num(r, 4), "cpu_ms": num(r, 5), "reads": num(r, 6), "wait": txt(r, 7), "database": txt(r, 8), "login": txt(r, 9), "host": txt(r, 10), "program": txt(r, 11), "sql": txt(r, 12) }))
            .collect();
        let top = s
            .rows(
                "SELECT TOP 25 CAST(q.execution_count AS BIGINT), CAST(q.total_worker_time / 1000 AS BIGINT), CAST(q.total_elapsed_time / 1000 AS BIGINT), CAST(q.total_logical_reads AS BIGINT), CONVERT(NVARCHAR(19), q.last_execution_time, 120), DB_NAME(t.dbid), \
                 CAST(SUBSTRING(t.text, q.statement_start_offset / 2 + 1, (CASE WHEN q.statement_end_offset = -1 THEN DATALENGTH(t.text) ELSE q.statement_end_offset END - q.statement_start_offset) / 2 + 1) AS NVARCHAR(4000)) \
                 FROM sys.dm_exec_query_stats q CROSS APPLY sys.dm_exec_sql_text(q.sql_handle) t ORDER BY q.total_worker_time DESC",
                &[],
            )
            .await?;
        let top: Vec<Value> = top.iter().map(|r| json!({ "count": num(r, 0), "cpu_ms": num(r, 1), "elapsed_ms": num(r, 2), "reads": num(r, 3), "last": txt(r, 4), "database": txt(r, 5), "sql": txt(r, 6) })).collect();
        Ok(json!({ "running": running, "top": top }))
    }

    pub async fn query(&self, id: &str, db: &str, sql: &str, read_only: bool, max_rows: Option<u32>, timeout: Option<u32>) -> Result<Value> {
        let list = batches(sql);
        if list.is_empty() {
            bail!("there is nothing to run");
        }
        if read_only {
            if let Some(w) = list.iter().find_map(|b| changes(b)) {
                bail!("read-only is on, and this contains {w}. Turn on “Allow changes” to run it");
            }
        }
        let max = max_rows.unwrap_or(500).clamp(1, 10_000) as usize;
        let limit = Duration::from_secs(timeout.unwrap_or(60).clamp(1, 600) as u64);
        let s = self.get(id)?;
        let mut s = s.try_lock_owned().map_err(|_| anyhow!("another query is still running in this session"))?;
        s.use_db(db).await?;
        if read_only {
            s.batch("IF @@TRANCOUNT = 0 BEGIN TRANSACTION").await?;
        }
        let t0 = Instant::now();
        let res = tokio::time::timeout(limit, async {
            let mut sets: Vec<Value> = Vec::new();
            let mut size = 0;
            let mut affected: Option<i64> = None;
            let mut cut = false;
            for b in &list {
                let before = sets.len();
                let c = s.conn().await?;
                let r = collect(c, b, max, &mut sets, &mut size).await;
                let full = s.check(r)?;
                if full {
                    // Reading the rest of a huge result only to throw it away could take minutes.
                    s.conn = None;
                    cut = true;
                    break;
                }
                if sets.len() == before {
                    if let Some(n) = s.rows("SELECT CAST(@@ROWCOUNT AS BIGINT)", &[]).await?.first().and_then(|r| r.try_get::<i64, _>(0).ok().flatten()) {
                        *affected.get_or_insert(0) += n;
                    }
                }
            }
            anyhow::Ok((sets, affected, cut))
        })
        .await;
        let ms = t0.elapsed().as_millis() as u64;
        let out = match res {
            Ok(r) => r,
            Err(_) => {
                // Closing the connection makes the server cancel the query and roll back.
                s.conn = None;
                bail!("stopped after {} s: the query took too long", limit.as_secs());
            }
        };
        if read_only && s.conn.is_some() {
            s.batch("IF @@TRANCOUNT > 0 ROLLBACK").await?;
        }
        let (sets, affected, cut) = out?;
        let (mut now, mut tran) = (db.to_string(), 0);
        if s.conn.is_some() {
            if let Some(r) = s.rows("SELECT CAST(DB_NAME() AS NVARCHAR(256)), CAST(@@TRANCOUNT AS BIGINT)", &[]).await?.first() {
                now = r.try_get::<&str, _>(0).ok().flatten().unwrap_or(db).to_string();
                tran = r.try_get::<i64, _>(1).ok().flatten().unwrap_or(0);
            }
            s.db = now.clone();
        }
        Ok(json!({ "sets": sets, "affected": affected, "ms": ms, "database": now, "open_transactions": tran, "cut": cut }))
    }
}

/// Append the result sets of one batch. Returns true when reading was stopped far beyond the row limit.
async fn collect(c: &mut Conn, sql: &str, max: usize, sets: &mut Vec<Value>, size: &mut usize) -> tiberius::Result<bool> {
    let mut st = c.simple_query(sql).await?;
    let mut extra = 0usize;
    while let Some(it) = st.try_next().await? {
        match it {
            QueryItem::Metadata(m) => {
                let cols: Vec<Value> = m.columns().iter().map(|c| json!({ "name": c.name(), "type": format!("{:?}", c.column_type()).to_lowercase() })).collect();
                sets.push(json!({ "columns": cols, "rows": [], "more": false }));
            }
            QueryItem::Row(r) => {
                let Some(set) = sets.last_mut() else { continue };
                let n = set["rows"].as_array().map(|a| a.len()).unwrap_or(0);
                if n >= max || *size > MAX_BYTES {
                    set["more"] = json!(true);
                    extra += 1;
                    if extra > 50_000 {
                        return Ok(true);
                    }
                    continue;
                }
                let v: Vec<Value> = r.cells().enumerate().map(|(i, (_, d))| cell(&r, i, d)).collect();
                *size += v.iter().map(|x| x.as_str().map(str::len).unwrap_or(8) + 4).sum::<usize>();
                set["rows"].as_array_mut().unwrap().push(Value::Array(v));
            }
        }
    }
    Ok(false)
}

/// `…:07.431989900` → `…:07.4319899`: SQL Server keeps seven digits at most.
fn short_frac(s: String) -> String {
    match s.split_once('.') {
        Some((a, f)) if f.bytes().all(|b| b.is_ascii_digit()) => match f.trim_end_matches('0') {
            "" => a.to_string(),
            f => format!("{a}.{}", &f[..f.len().min(7)]),
        },
        _ => s,
    }
}

fn type_name(t: &str, len: i64, prec: i64, scale: i64) -> String {
    match t {
        "nvarchar" | "nchar" => format!("{t}({})", if len < 0 { "max".into() } else { (len / 2).to_string() }),
        "varchar" | "char" | "varbinary" | "binary" => format!("{t}({})", if len < 0 { "max".into() } else { len.to_string() }),
        "decimal" | "numeric" => format!("{t}({prec},{scale})"),
        "datetime2" | "time" | "datetimeoffset" => format!("{t}({scale})"),
        _ => t.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_guard() {
        for ok in ["SELECT 1", "select * from [delete] where x = 'drop table y' -- update\n", "/* insert /* nested */ exec */ WITH a AS (SELECT 1 x) SELECT * FROM a", "SELECT updated_at, is_deleted FROM t"] {
            assert_eq!(changes(ok), None, "{ok}");
        }
        for bad in ["DELETE FROM t", "select * into #x from t", "sp_rename 'a','b'", "SELECT 1; exec xp_cmdshell 'x'", "-- hi\nupdate t set a=1", "select 'it''s'; drop table t"] {
            assert!(changes(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn go_and_numbers() {
        assert_eq!(batches("SELECT 1\nGO\n\ngo;\nSELECT 2\n").len(), 2);
        assert_eq!(numeric(12345, 2), "123.45");
        assert_eq!(numeric(-5, 3), "-0.005");
        assert_eq!(numeric(7, 0), "7");
        assert_eq!(quote("a]b"), "[a]]b]");
        assert_eq!(type_name("nvarchar", 100, 0, 0), "nvarchar(50)");
        assert_eq!(type_name("nvarchar", -1, 0, 0), "nvarchar(max)");
    }
}
