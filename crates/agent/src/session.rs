//! Transport-independent agent core: receives `HubMsg`s, produces `AgentMsg`s.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use monitorlab_common::{AgentHello, AgentMsg, Capabilities, HubMsg, Request, StreamData, StreamRequest};

use crate::config::{AgentConfig, MssqlConfig};
use crate::docker::DockerCtl;
use crate::iis::Iis;
use crate::mssql::Mssql;
use crate::system::Collector;
use crate::util::unb64;

#[derive(Debug, Clone)]
pub struct AgentOptions {
    pub interval_secs: u32,
    pub docker_enabled: bool,
    pub docker_socket: Option<String>,
    pub mssql: MssqlConfig,
    pub postgres: crate::config::PostgresConfig,
    pub shell: crate::config::ShellConfig,
    pub iis_enabled: Option<bool>,
    pub host_root: Option<String>,
    pub k8s: crate::config::K8sConfig,
    /// Where updates come from (None for the hub's built-in agent).
    pub update: Option<crate::update::UpdateSource>,
    /// Keep per-container stats for the hub's history.
    pub container_history: bool,
}

impl AgentOptions {
    pub fn from_config(c: &AgentConfig) -> Self {
        Self {
            interval_secs: c.interval_secs.clamp(2, 300),
            docker_enabled: c.docker.enabled,
            docker_socket: c.docker.socket.clone(),
            mssql: c.mssql.clone(),
            postgres: c.postgres.clone(),
            shell: c.shell.clone(),
            iis_enabled: c.iis.enabled,
            host_root: c.host_root.clone(),
            k8s: c.kubernetes.clone(),
            update: Some(crate::update::UpdateSource { hub_url: c.hub_url.clone(), fingerprint: c.fingerprint.clone() }),
            container_history: c.docker.history,
        }
    }
}

#[derive(Debug)]
pub enum StreamCtl {
    Input(Vec<u8>),
    Resize(u16, u16),
}

pub struct Agent {
    opts: AgentOptions,
    /// Filled in when Docker shows up, also long after the agent started.
    docker: RwLock<Option<Arc<DockerCtl>>>,
    collector: Arc<Mutex<Collector>>,
    mssql: Arc<Mssql>,
    #[cfg(feature = "mssql-query")]
    sql: crate::sql::SqlSessions,
    postgres: Arc<crate::postgres::Postgres>,
    iis: Arc<Iis>,
    kube: RwLock<Option<Arc<crate::k8s::Kube>>>,
    /// Set by `hello` when the Kubernetes API answered.
    kube_ok: std::sync::atomic::AtomicBool,
    services: crate::services::Services,
    tick_no: std::sync::atomic::AtomicU64,
}

struct StreamHandle {
    ctl: mpsc::Sender<StreamCtl>,
    task: JoinHandle<()>,
}

/// Keep what was there, add what is new.
fn merge_capabilities(old: &Capabilities, mut new: Capabilities) -> Capabilities {
    new.docker |= old.docker;
    new.docker_version = new.docker_version.or_else(|| old.docker_version.clone());
    new.kubernetes |= old.kubernetes;
    new.kubernetes_version = new.kubernetes_version.or_else(|| old.kubernetes_version.clone());
    new.mssql |= old.mssql;
    new.iis |= old.iis;
    new.services |= old.services;
    new.system_logs |= old.system_logs;
    new.schedule |= old.schedule;
    new.docker_blocked &= !new.docker;
    new.kubernetes_blocked &= !new.kubernetes;
    new
}

impl Agent {
    pub fn new(opts: AgentOptions) -> Arc<Self> {
        let collector = Collector::new(opts.host_root.clone(), true);
        crate::update::cleanup();
        Arc::new(Self {
            services: crate::services::Services::new(opts.host_root.clone()),
            tick_no: Default::default(),
            kube: Default::default(),
            kube_ok: Default::default(),
            #[cfg(feature = "mssql-query")]
            sql: Default::default(),
            mssql: Arc::new(Mssql::new(opts.mssql.clone(), opts.host_root.clone())),
            postgres: Arc::new(crate::postgres::Postgres::new(opts.postgres.clone())),
            iis: Arc::new(Iis::new(opts.iis_enabled)),
            collector: Arc::new(Mutex::new(collector)),
            docker: Default::default(),
            opts,
        })
    }

    /// Look for Docker and Kubernetes again if they were not there before.
    fn find_runtimes(&self, first: bool) {
        if self.opts.docker_enabled && self.docker.read().unwrap().is_none() {
            // Fails as long as the socket does not exist.
            match DockerCtl::new(self.opts.docker_socket.clone()) {
                Ok(d) => *self.docker.write().unwrap() = Some(Arc::new(d)),
                Err(e) if first => tracing::info!("docker not found yet: {e}"),
                Err(_) => {}
            }
        }
        if self.kube.read().unwrap().is_none() {
            if let Some(k) = crate::k8s::Kube::detect(&self.opts.k8s, self.opts.host_root.as_deref(), !first) {
                tracing::info!("kubernetes credentials found ({})", k.source);
                *self.kube.write().unwrap() = Some(Arc::new(k));
            }
        }
    }

    /// What this server has. `first` = a new connection; later calls only log what changed.
    pub async fn hello(&self, first: bool) -> AgentHello {
        self.find_runtimes(first);
        let docker = self.docker.read().unwrap().clone();
        let kube = self.kube.read().unwrap().clone();
        let docker_version = match &docker {
            Some(d) => d.version().await,
            None => None,
        };
        let kube_version = match &kube {
            Some(k) => match tokio::time::timeout(Duration::from_secs(6), k.version()).await {
                Ok(Ok(v)) => Some(v),
                Ok(Err(e)) => {
                    if first {
                        tracing::warn!("kubernetes API not usable: {e:#}");
                    }
                    None
                }
                Err(_) => {
                    if first {
                        tracing::warn!("kubernetes API did not answer within 6s");
                    }
                    None
                }
            },
            None => None,
        };
        if first || kube_version.is_some() {
            self.kube_ok.store(kube_version.is_some(), std::sync::atomic::Ordering::Relaxed);
        }
        let docker_blocked = match &docker {
            Some(d) if docker_version.is_none() => d.blocked().await,
            _ => false,
        };
        let kubernetes_blocked = kube.is_none() && self.opts.k8s.enabled != Some(false) && crate::k8s::k3s_locked(self.opts.host_root.as_deref());
        let services_ok = self.services.available().await;
        let logs_ok = self.services.logs_available().await;
        let can_update = self.opts.update.is_some();
        let pg_ok = self.postgres.configured();
        let schedule_ok = services_ok || cfg!(windows) || std::path::Path::new(&crate::util::host_path(self.opts.host_root.as_deref(), "/etc/crontab")).exists() || std::path::Path::new(&crate::util::host_path(self.opts.host_root.as_deref(), "/etc/cron.d")).is_dir();
        let shell_ok = self.opts.shell.enabled;
        let mssql = self.mssql.clone();
        let iis = self.iis.clone();
        let col = self.collector.clone();
        let interval = self.opts.interval_secs;
        tokio::task::spawn_blocking(move || {
            let caps = Capabilities {
                docker: docker_version.is_some(),
                docker_version,
                mssql: mssql.detected(),
                iis: iis.detected(),
                kubernetes: kube_version.is_some(),
                kubernetes_version: kube_version,
                services: services_ok,
                system_logs: logs_ok,
                self_update: can_update,
                postgres: pg_ok,
                schedule: schedule_ok,
                host_shell: shell_ok,
                restart: can_update,
                k8s_level: 2,
                sql_client: cfg!(feature = "mssql-query"),
                docker_blocked,
                kubernetes_blocked,
            };
            let c = col.lock().unwrap_or_else(|e| e.into_inner());
            c.hello(caps, interval)
        })
        .await
        .expect("hello task panicked")
    }

    /// Serve one hub connection until `inbound` closes.
    pub async fn serve(self: Arc<Self>, mut inbound: mpsc::Receiver<HubMsg>, out: mpsc::Sender<AgentMsg>) {
        let hello = self.hello(true).await;
        let caps = hello.capabilities.clone();
        if out.send(AgentMsg::Hello(hello)).await.is_err() {
            return;
        }
        let watch_task = {
            let me = self.clone();
            let out = out.clone();
            tokio::spawn(async move { me.watch_capabilities(caps, out).await })
        };

        let metrics_task = {
            let me = self.clone();
            let out = out.clone();
            tokio::spawn(async move { me.metrics_loop(out).await })
        };

        let mut streams: HashMap<u64, StreamHandle> = HashMap::new();

        while let Some(msg) = inbound.recv().await {
            match msg {
                HubMsg::Ping => {
                    let _ = out.try_send(AgentMsg::Pong);
                }
                HubMsg::Request { id, req } => {
                    let me = self.clone();
                    let out = out.clone();
                    tokio::spawn(async move {
                        let reply = match me.handle(req).await {
                            Ok(data) => AgentMsg::Reply { id, ok: true, data, error: None },
                            Err(e) => AgentMsg::Reply { id, ok: false, data: Value::Null, error: Some(format!("{e:#}")) },
                        };
                        let _ = out.send(reply).await;
                    });
                }
                HubMsg::Open { sid, req } => {
                    streams.retain(|_, h| !h.task.is_finished());
                    if let Some(old) = streams.remove(&sid) {
                        old.task.abort();
                    }
                    let (ctl_tx, ctl_rx) = mpsc::channel(64);
                    let me = self.clone();
                    let out2 = out.clone();
                    let task = tokio::spawn(async move {
                        let res = me.run_stream(sid, req, ctl_rx, &out2).await;
                        let error = res.err().map(|e| format!("{e:#}"));
                        let _ = out2.send(AgentMsg::StreamEnd { sid, error }).await;
                    });
                    streams.insert(sid, StreamHandle { ctl: ctl_tx, task });
                }
                HubMsg::Input { sid, b64 } => {
                    if let (Some(h), Some(bytes)) = (streams.get(&sid), unb64(&b64)) {
                        let _ = h.ctl.send(StreamCtl::Input(bytes)).await;
                    }
                }
                HubMsg::Resize { sid, cols, rows } => {
                    if let Some(h) = streams.get(&sid) {
                        let _ = h.ctl.send(StreamCtl::Resize(cols, rows)).await;
                    }
                }
                HubMsg::Close { sid } => {
                    if let Some(h) = streams.remove(&sid) {
                        // Dropping the control sender lets exec sessions close stdin gracefully.
                        drop(h.ctl);
                        let task = h.task;
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            task.abort();
                        });
                    }
                }
            }
        }

        metrics_task.abort();
        watch_task.abort();
        for (_, h) in streams {
            h.task.abort();
        }
    }

    /// Software installed or started after the agent (Docker, k3s, SQL Server…) shows up without a restart.
    /// Nothing is taken away while connected: a service that is briefly down should not make its page vanish.
    async fn watch_capabilities(self: Arc<Self>, mut known: Capabilities, out: mpsc::Sender<AgentMsg>) {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let mut hello = self.hello(false).await;
            let next = merge_capabilities(&known, hello.capabilities);
            if next == known {
                continue;
            }
            // The systemd unit gives access to Docker and k3s when the agent starts, so start again, once:
            // if access is still missing after that, it was already missing at the start.
            let locked = (next.docker_blocked && !known.docker_blocked) || (next.kubernetes_blocked && !known.kubernetes_blocked);
            if locked && self.opts.update.is_some() && std::env::var_os("MONITORLAB_SELF_GRANT").is_some() {
                tracing::info!("Docker or k3s was installed; restarting to get access to it");
                tokio::time::sleep(Duration::from_secs(5)).await;
                std::process::exit(0);
            }
            tracing::info!("capabilities changed (docker {}, kubernetes {}, sql server {})", next.docker, next.kubernetes, next.mssql);
            known = next.clone();
            hello.capabilities = next;
            if out.send(AgentMsg::Hello(hello)).await.is_err() {
                return;
            }
        }
    }

    async fn metrics_loop(self: Arc<Self>, out: mpsc::Sender<AgentMsg>) {
        let mut tick = tokio::time::interval(Duration::from_secs(self.opts.interval_secs as u64));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await; // first tick is immediate; give CPU counters a baseline period
        loop {
            tick.tick().await;
            let col = self.collector.clone();
            let mssql = self.mssql.clone();
            let iis = self.iis.clone();
            let sample = tokio::task::spawn_blocking(move || {
                let mut c = col.lock().unwrap_or_else(|e| e.into_inner());
                let mut s = c.sample();
                s.mssql = mssql.summary(&c);
                s.iis = iis.summary(&c);
                s
            })
            .await;
            let Ok(mut sample) = sample else { continue };
            let n = self.tick_no.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let every = |secs: u64| n % (secs / self.opts.interval_secs.max(1) as u64).max(1) == 0;
            let docker = self.docker.read().unwrap().clone();
            if let Some(d) = &docker {
                sample.docker = d.summary().await;
                if self.opts.container_history {
                    d.ensure_live();
                    if every(30) {
                        sample.containers = d.usage();
                    }
                }
            }
            let kube = self.kube.read().unwrap().clone();
            if let (Some(k), true) = (&kube, self.kube_ok.load(std::sync::atomic::Ordering::Relaxed)) {
                sample.k8s = k.summary().await;
                sample.k8s_changes = k.take_changes();
                if every(60) {
                    sample.pods = k.pod_usage().await.unwrap_or_default();
                }
            }
            if every(30) {
                sample.failed_services = tokio::time::timeout(Duration::from_secs(10), self.services.failed()).await.ok().flatten();
            }
            if every(30) {
                sample.postgres = self.postgres.summary().await;
            }
            if out.send(AgentMsg::Metrics(sample)).await.is_err() {
                return;
            }
        }
    }

    fn kube(&self) -> Result<Arc<crate::k8s::Kube>> {
        self.kube.read().unwrap().clone().ok_or_else(|| anyhow!("Kubernetes was not found on this server"))
    }

    fn kube_arc(&self) -> Result<Arc<crate::k8s::Kube>> {
        self.kube()
    }

    fn docker(&self) -> Result<Arc<DockerCtl>> {
        self.docker.read().unwrap().clone().ok_or_else(|| anyhow!("Docker is not available on this server"))
    }

    /// Run a closure that needs the shared collector on the blocking pool.
    async fn with_collector<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Collector) -> Result<T> + Send + 'static,
    {
        let col = self.collector.clone();
        tokio::task::spawn_blocking(move || {
            let c = col.lock().unwrap_or_else(|e| e.into_inner());
            f(&c)
        })
        .await?
    }

    async fn blocking<T, F>(f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        tokio::task::spawn_blocking(f).await?
    }

    pub async fn handle(&self, req: Request) -> Result<Value> {
        match req {
            Request::SystemDetail => {
                let root = self.opts.host_root.clone();
                Self::blocking(move || Ok(Collector::detail(root))).await
            }
            Request::DockerContainers => self.docker()?.containers().await,
            Request::DockerInspect { id } => self.docker()?.inspect(&id).await,
            Request::DockerContainerAction { id, action } => self.docker()?.action(&id, action).await,
            Request::DockerContainerRemove { id, force, volumes } => self.docker()?.remove(&id, force, volumes).await,
            Request::K8sOverview => self.kube()?.overview().await,
            Request::K8sNamespaces => self.kube()?.namespaces().await,
            Request::K8sPods { namespace } => self.kube()?.pods(namespace.as_deref()).await,
            Request::K8sWorkloads { namespace } => self.kube()?.workloads(namespace.as_deref()).await,
            Request::K8sServices { namespace } => self.kube()?.services(namespace.as_deref()).await,
            Request::K8sEvents { namespace } => self.kube()?.events(namespace.as_deref()).await,
            Request::K8sGet { kind, namespace, name } => self.kube()?.get_object(kind, namespace.as_deref(), &name).await,
            Request::K8sPodDelete { namespace, name, force } => self.kube()?.delete_pod(&namespace, &name, force).await,
            Request::K8sRolloutRestart { kind, namespace, name } => self.kube()?.rollout_restart(kind, &namespace, &name).await,
            Request::K8sScale { kind, namespace, name, replicas } => self.kube()?.scale(kind, &namespace, &name, replicas).await,
            Request::K8sNodeCordon { name, unschedulable } => self.kube()?.cordon(&name, unschedulable).await,
            Request::K8sResources { resource, namespace } => self.kube()?.resources(&resource, namespace.as_deref()).await,
            Request::K8sNodeDetail { name } => self.kube()?.node_detail(&name).await,
            Request::K8sNamespaceUsage => self.kube()?.namespace_usage().await,
            Request::K8sCronJobTrigger { namespace, name } => self.kube()?.trigger_cronjob(&namespace, &name).await,
            Request::K8sCronJobSuspend { namespace, name, suspend } => self.kube()?.cronjob_suspend(&namespace, &name, suspend).await,
            Request::K8sApiResources => self.kube()?.api_resources().await,
            Request::K8sList { group, version, resource, namespace, selector } => self.kube()?.table(&group, &version, &resource, namespace.as_deref(), selector.as_deref()).await,
            Request::K8sObject { group, version, resource, namespace, name, reveal } => self.kube()?.object(&group, &version, &resource, namespace.as_deref(), &name, reveal).await,
            Request::K8sApply { yaml, namespace, dry_run, replace, force } => self.kube()?.apply(&yaml, namespace.as_deref(), dry_run, replace, force).await,
            Request::K8sDelete { group, version, resource, namespace, name, force } => self.kube()?.delete_object(&group, &version, &resource, namespace.as_deref(), &name, force).await,
            Request::K8sRolloutHistory { kind, namespace, name } => self.kube()?.rollout_history(kind, &namespace, &name).await,
            Request::K8sRollback { kind, namespace, name, revision } => self.kube()?.rollback(kind, &namespace, &name, revision).await,
            Request::K8sRolloutPause { namespace, name, paused } => self.kube()?.rollout_pause(&namespace, &name, paused).await,
            Request::K8sSetImage { kind, namespace, name, container, image } => self.kube()?.set_image(kind, &namespace, &name, &container, &image).await,
            Request::K8sDrain { name, force } => self.kube()?.drain(&name, force).await,
            Request::K8sHealth { namespace } => self.kube()?.health(namespace.as_deref()).await,
            Request::K8sTopology { namespace } => self.kube()?.topology(&namespace).await,
            Request::K8sVolumes => self.kube()?.volumes().await,
            Request::K8sDebug { namespace, name, image, target } => self.kube()?.debug(&namespace, &name, &image, target.as_deref()).await,
            #[cfg(feature = "mssql-query")]
            Request::SqlLogin { host, port, instance, user, password } => self.sql.login(&host, port, instance, user, password, self.opts.host_root.as_deref()).await,
            #[cfg(feature = "mssql-query")]
            Request::SqlLogout { session } => self.sql.logout(&session).await,
            #[cfg(feature = "mssql-query")]
            Request::SqlDatabases { session } => self.sql.databases(&session).await,
            #[cfg(feature = "mssql-query")]
            Request::SqlObjects { session, database } => self.sql.objects(&session, &database).await,
            #[cfg(feature = "mssql-query")]
            Request::SqlObject { session, database, schema, name } => self.sql.object(&session, &database, &schema, &name).await,
            #[cfg(feature = "mssql-query")]
            Request::SqlQuery { session, database, sql, read_only, max_rows, timeout_secs } => self.sql.query(&session, &database, &sql, read_only, max_rows, timeout_secs).await,
            #[cfg(feature = "mssql-query")]
            Request::SqlActivity { session } => self.sql.activity(&session).await,
            #[cfg(not(feature = "mssql-query"))]
            Request::SqlLogin { .. } | Request::SqlLogout { .. } | Request::SqlDatabases { .. } | Request::SqlObjects { .. } | Request::SqlObject { .. } | Request::SqlQuery { .. } | Request::SqlActivity { .. } => {
                bail!("this agent was built without SQL Server support")
            }
            Request::HelmReleases => self.kube()?.helm_releases().await,
            Request::HelmRelease { namespace, name, revision, reveal } => self.kube()?.helm_release(&namespace, &name, revision, reveal).await,
            Request::HelmRollback { namespace, name, revision } => self.kube()?.helm_rollback(&namespace, &name, revision).await,
            Request::HelmUninstall { namespace, name } => self.kube()?.helm_uninstall(&namespace, &name).await,
            Request::HelmInstall { namespace, name, chart, repo, version, values } => self.kube()?.helm_install(&namespace, &name, &chart, &repo, &version, &values).await,
            Request::ServicesList => self.services.list().await,
            Request::ScheduleList => crate::schedule::list(&self.services, self.opts.host_root.as_deref()).await,
            Request::ScheduleAction { name, action } => self.services.task_action(&name, action).await,
            Request::PgOverview => self.postgres.overview().await,
            Request::PgActivity => self.postgres.activity().await,
            Request::PgBackend { pid, kind } => self.postgres.backend(pid, kind).await,
            Request::ServiceAction { name, action } => self.services.action(&name, action).await,
            Request::DockerStacks => self.docker()?.stacks().await,
            Request::DockerStackFile { project } => self.docker()?.stack_file(&project, self.opts.host_root.as_deref()).await,
            Request::DockerStackAction { project, action } => self.docker()?.stack_action(&project, action, self.opts.host_root.as_deref()).await,
            Request::SelfUpdate { file, sha256, version } => match &self.opts.update {
                Some(src) => crate::update::self_update(src, &file, &sha256, &version).await,
                None => Err(anyhow!("the hub's built-in agent is updated with the hub image")),
            },
            Request::RestartAgent => {
                if self.opts.update.is_none() {
                    bail!("this is the hub's own agent: restart the MonitorLab container instead (docker compose restart)");
                }
                tracing::info!("restart requested from the hub");
                tokio::spawn(async {
                    // Let the reply reach the hub first; the service manager starts the agent again.
                    tokio::time::sleep(Duration::from_millis(1000)).await;
                    std::process::exit(if cfg!(windows) { 1 } else { 0 });
                });
                Ok(serde_json::json!({ "ok": true }))
            }
            Request::DockerContainerRename { id, name } => self.docker()?.rename(&id, &name).await,
            Request::DockerContainerRecreate { id, pull } => self.docker()?.recreate(&id, pull, self.opts.host_root.as_deref()).await,
            Request::DockerImages => self.docker()?.images().await,
            Request::DockerImagePull { image } => {
                self.docker()?.pull(image.trim(), self.opts.host_root.as_deref()).await?;
                Ok(serde_json::json!({ "ok": true }))
            }
            Request::DockerContainerCreate { image, name, ports, env, volumes, restart, network, cmd, privileged, start, pull } => {
                self.docker()?.create(crate::docker::NewContainer { image, name, ports, env, volumes, restart, network, cmd, privileged, start, pull }, self.opts.host_root.as_deref()).await
            }
            Request::DockerVolumeCreate { name } => self.docker()?.create_volume(&name).await,
            Request::DockerNetworkCreate { name, subnet } => self.docker()?.create_network(&name, subnet).await,
            Request::DockerImageRemove { id, force } => self.docker()?.remove_image(&id, force).await,
            Request::DockerVolumes => self.docker()?.volumes().await,
            Request::DockerVolumeRemove { name } => self.docker()?.remove_volume(&name).await,
            Request::DockerNetworks => self.docker()?.networks().await,
            Request::DockerNetworkRemove { id } => self.docker()?.remove_network(&id).await,
            Request::DockerDiskUsage => self.docker()?.disk_usage().await,
            Request::DockerPrune { target } => self.docker()?.prune(target).await,

            Request::MssqlStatus => {
                let m = self.mssql.clone();
                let mut status = self.with_collector(move |c| Ok(m.status(c))).await?;
                if let Some(q) = self.mssql.query().await {
                    status["query"] = q;
                }
                Ok(status)
            }
            Request::MssqlErrorLog { instance, lines } => {
                let m = self.mssql.clone();
                Self::blocking(move || m.error_log(instance.as_deref(), lines)).await
            }

            Request::IisSites => {
                let iis = self.iis.clone();
                Self::blocking(move || iis.sites()).await
            }
            Request::IisAppPools => {
                let iis = self.iis.clone();
                self.with_collector(move |c| iis.app_pools(c)).await
            }
            Request::IisSiteAction { name, action } => {
                let iis = self.iis.clone();
                Self::blocking(move || iis.site_action(&name, action)).await
            }
            Request::IisAppPoolAction { name, action } => {
                let iis = self.iis.clone();
                Self::blocking(move || iis.pool_action(&name, action)).await
            }
            Request::IisLogFiles { site_id } => {
                let iis = self.iis.clone();
                Self::blocking(move || iis.log_files(site_id)).await
            }
            Request::IisLogTail { site_id, file, lines } => {
                let iis = self.iis.clone();
                Self::blocking(move || iis.log_tail(site_id, file.as_deref(), lines)).await
            }
        }
    }

    async fn run_stream(
        &self,
        sid: u64,
        req: StreamRequest,
        ctl: mpsc::Receiver<StreamCtl>,
        out: &mpsc::Sender<AgentMsg>,
    ) -> Result<()> {
        match req {
            StreamRequest::ContainerLogs { id, tail, since, follow } => {
                self.docker()?.stream_logs(&id, tail, since, follow, sid, out).await
            }
            StreamRequest::ContainerExec { id, cmd, user, cols, rows } => {
                self.docker()?.exec(&id, cmd, user, cols, rows, sid, out, ctl).await
            }
            StreamRequest::ContainerStats { id } => self.docker()?.stream_stats(&id, sid, out).await,
            StreamRequest::ContainerStatsAll {} => self.docker()?.stream_stats_all(sid, out).await,
            StreamRequest::K8sPodLogs { namespace, name, container, tail, since, follow, previous } => {
                self.kube()?.stream_logs(&namespace, &name, container, tail, since, follow, previous, sid, out).await
            }
            StreamRequest::K8sWorkloadLogs { workload, namespace, name, tail, since } => self.kube_arc()?.workload_logs(workload, &namespace, &name, tail, since, sid, out).await,
            StreamRequest::StackLogs { project, tail, since } => self.docker()?.stream_stack_logs(&project, tail, since, sid, out).await,
            #[cfg(target_os = "linux")]
            StreamRequest::SystemLogs { unit, log: _, priority, tail, since, follow, grep } => self.services.stream_logs(unit, priority, tail, since, follow, grep, sid, out).await,
            #[cfg(windows)]
            StreamRequest::SystemLogs { unit, log, priority, tail, since, follow, grep } => self.services.stream_logs(log, unit, priority, tail, since, follow, grep, sid, out).await,
            #[cfg(not(any(target_os = "linux", windows)))]
            StreamRequest::SystemLogs { .. } => Err(anyhow!("system logs are not supported on this platform")),
            StreamRequest::HostShell { shell, cols, rows } => {
                if !self.opts.shell.enabled {
                    bail!("the server shell is disabled on this agent ([shell] enabled = false)");
                }
                let host = sysinfo::System::host_name().unwrap_or_else(|| "server".into());
                crate::hostshell::run(shell, cols, rows, host, sid, out, ctl).await
            }
            StreamRequest::K8sPodExec { namespace, name, container, cmd, cols, rows } => {
                self.kube()?.exec(&namespace, &name, container, cmd, cols, rows, sid, out, ctl).await
            }
            StreamRequest::SystemLive { interval_ms } => {
                let interval = Duration::from_millis(interval_ms.clamp(1000, 60_000) as u64);
                let root = self.opts.host_root.clone();
                let col = Arc::new(Mutex::new(tokio::task::spawn_blocking(move || Collector::new(root, false)).await?));
                loop {
                    tokio::time::sleep(interval).await;
                    let c = col.clone();
                    let sample = tokio::task::spawn_blocking(move || c.lock().unwrap_or_else(|e| e.into_inner()).sample()).await?;
                    out.send(AgentMsg::Stream { sid, data: StreamData::Live(sample) }).await.map_err(|_| anyhow!("closed"))?;
                }
            }
            StreamRequest::IisLogFollow { site_id, tail } => {
                let dir = {
                    let iis = self.iis.clone();
                    Self::blocking(move || iis.log_dir_for(site_id)).await?
                };
                crate::textlog::follow(move || crate::iis::newest_log(&dir), tail, sid, out).await
            }
            StreamRequest::MssqlLogFollow { instance, tail } => {
                let m = self.mssql.clone();
                let path = Self::blocking(move || m.errorlog_path(instance.as_deref())).await?;
                if !path.exists() {
                    bail!("error log not found");
                }
                crate::textlog::follow(move || Some(path.clone()), tail, sid, out).await
            }
        }
    }
}
