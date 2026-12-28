//! Shared wire protocol between the MonitorLab hub and its agents.
//!
//! Transport: a single WebSocket per agent, opened *by the agent* (outbound only),
//! carrying JSON text frames. The hub sends [`HubMsg`], the agent sends [`AgentMsg`].
//!
//! Two interaction styles are multiplexed on the socket:
//! * unary RPC  — `HubMsg::Request{id}` answered by exactly one `AgentMsg::Reply{id}`
//! * streams    — `HubMsg::Open{sid}` followed by any number of `AgentMsg::Stream{sid}`
//!   and terminated by `AgentMsg::StreamEnd{sid}` (agent) or `HubMsg::Close{sid}` (hub).
//!
//! Security note: requests never carry arbitrary file paths or shell strings that the
//! agent would interpret on the host. Log files are addressed by logical ids (IIS site id,
//! SQL Server instance), which the agent resolves itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------------------
// Envelope
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum AgentMsg {
    Hello(AgentHello),
    Metrics(MetricsSample),
    Reply {
        id: u64,
        ok: bool,
        #[serde(default)]
        data: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Stream {
        sid: u64,
        data: StreamData,
    },
    StreamEnd {
        sid: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Pong,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum HubMsg {
    Request { id: u64, req: Request },
    Open { sid: u64, req: StreamRequest },
    /// Terminal input, base64 encoded raw bytes.
    Input { sid: u64, b64: String },
    Resize { sid: u64, cols: u16, rows: u16 },
    Close { sid: u64 },
    Ping,
}

// ---------------------------------------------------------------------------------------
// Agent identity
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsFamily {
    Linux,
    Windows,
    #[serde(rename = "macos")]
    MacOs,
    Other,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Capabilities {
    pub docker: bool,
    #[serde(default)]
    pub docker_version: Option<String>,
    pub mssql: bool,
    pub iis: bool,
    /// Kubernetes API reachable (k3s/k8s on this server).
    #[serde(default)]
    pub kubernetes: bool,
    #[serde(default)]
    pub kubernetes_version: Option<String>,
    /// systemd (Linux) or the Service Control Manager (Windows) can be queried.
    #[serde(default)]
    pub services: bool,
    /// journald (Linux) or Windows Event Log readable.
    #[serde(default)]
    pub system_logs: bool,
    /// The agent can replace its own binary when the hub asks.
    #[serde(default)]
    pub self_update: bool,
    /// A PostgreSQL connection is configured in agent.toml.
    #[serde(default)]
    pub postgres: bool,
    /// Cron jobs, systemd timers or Windows scheduled tasks can be listed.
    #[serde(default)]
    pub schedule: bool,
    /// An interactive shell on the server itself can be opened (opt-out in agent.toml: `[shell] enabled = false`).
    #[serde(default)]
    pub host_shell: bool,
    /// The agent can be restarted from the hub.
    #[serde(default)]
    pub restart: bool,
    /// Kubernetes feature level: 0 = lists and basic actions (agents before 1.4), 2 = explorer, YAML, Helm, checks…
    #[serde(default)]
    pub k8s_level: u32,
    /// SQL Server databases can be browsed and queried with a SQL login.
    #[serde(default)]
    pub sql_client: bool,
    /// Docker runs here, but the agent's user may not open its socket.
    #[serde(default)]
    pub docker_blocked: bool,
    /// k3s runs here, but the agent has no copy of its credentials.
    #[serde(default)]
    pub kubernetes_blocked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentHello {
    pub agent_version: String,
    pub protocol: u32,
    pub hostname: String,
    pub os: OsFamily,
    pub os_name: String,
    pub os_version: String,
    pub kernel: String,
    pub arch: String,
    pub cpu_model: String,
    pub cpu_cores: u32,
    #[serde(default)]
    pub physical_cores: Option<u32>,
    pub total_memory: u64,
    pub boot_time: u64,
    #[serde(default)]
    pub ips: Vec<String>,
    pub capabilities: Capabilities,
    /// Interval (seconds) at which the agent pushes `Metrics`.
    pub interval_secs: u32,
}

// ---------------------------------------------------------------------------------------
// Periodic metrics
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetricsSample {
    /// Unix epoch milliseconds.
    pub ts: i64,
    /// Overall CPU usage, 0..100.
    pub cpu: f32,
    #[serde(default)]
    pub cpu_cores: Vec<f32>,
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    #[serde(default)]
    pub load: Option<[f64; 3]>,
    pub uptime: u64,
    /// Bytes per second, summed over physical interfaces.
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    #[serde(default)]
    pub disks: Vec<DiskInfo>,
    pub process_count: u32,
    #[serde(default)]
    pub docker: Option<DockerSummary>,
    #[serde(default)]
    pub mssql: Option<MssqlSummary>,
    #[serde(default)]
    pub iis: Option<IisSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k8s: Option<K8sSummary>,
    /// Per-container usage (sent about every 30 s; empty otherwise).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub containers: Vec<ContainerUsage>,
    /// Per-pod usage from metrics-server (sent about every 60 s; empty otherwise).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pods: Vec<PodUsage>,
    /// Changes noticed in the cluster since the last sample that carried any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub k8s_changes: Vec<K8sChange>,
    /// systemd units in the failed state / automatic Windows services that are stopped.
    /// `None` = not checked in this sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_services: Option<Vec<String>>,
    /// PostgreSQL health (only when a connection is configured; refreshed about every 30 s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgres: Option<PgSummary>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PgSummary {
    pub up: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub connections: i64,
    #[serde(default)]
    pub max_connections: i64,
    /// Sessions waiting on a lock held by another session.
    #[serde(default)]
    pub blocked: i64,
    #[serde(default)]
    pub db_bytes: i64,
    #[serde(default)]
    pub replica: bool,
    /// Seconds a replica is behind (0 on a primary).
    #[serde(default)]
    pub replay_lag_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PgBackendKind {
    /// Cancel the running query, keep the connection.
    Cancel,
    /// Close the connection.
    Terminate,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContainerUsage {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub project: Option<String>,
    /// 100 = one core (docker stats convention).
    pub cpu: f64,
    pub mem: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PodUsage {
    pub ns: String,
    pub name: String,
    /// Owning workload (Deployment / StatefulSet / DaemonSet / Job name), when known.
    #[serde(default)]
    pub owner: String,
    /// Millicores.
    pub cpu: f64,
    pub mem: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskInfo {
    pub mount: String,
    pub device: String,
    pub fs: String,
    pub total: u64,
    pub used: u64,
    #[serde(default)]
    pub removable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DockerSummary {
    pub running: u32,
    pub paused: u32,
    pub stopped: u32,
    pub total: u32,
    pub images: u32,
    /// Containers that are restarting or unhealthy.
    #[serde(default)]
    pub unhealthy: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MssqlSummary {
    pub instances: Vec<MssqlInstanceSummary>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MssqlInstanceSummary {
    pub name: String,
    /// running | stopped | unknown ...
    pub state: String,
    pub cpu: f32,
    pub mem: u64,
}

/// Cluster health in each metrics sample (refreshed about every 30 s).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct K8sSummary {
    pub nodes: u32,
    pub nodes_ready: u32,
    pub pods: u32,
    pub pods_running: u32,
    /// CrashLoopBackOff, ImagePullBackOff, Failed, or Pending for more than 5 minutes.
    pub pods_failing: u32,
    pub workloads: u32,
    /// Deployments / StatefulSets / DaemonSets with fewer ready replicas than desired.
    pub workloads_degraded: u32,
    #[serde(default)]
    pub not_ready_nodes: Vec<String>,
    /// `namespace/name: reason`, at most 10.
    #[serde(default)]
    pub failing: Vec<String>,
    /// Pods with a container killed for exceeding its memory limit in the last 15 minutes (`namespace/name`).
    #[serde(default)]
    pub oom_killed: Vec<String>,
    /// Persistent volumes that are 85 % full or more.
    #[serde(default)]
    pub volumes: Vec<VolumeFill>,
    /// TLS secrets whose certificate expires within 21 days: (`namespace/name`, unix ms).
    #[serde(default)]
    pub certs: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VolumeFill {
    /// `namespace/claim`
    pub name: String,
    pub used: u64,
    pub capacity: u64,
}

/// One entry of the cluster's change timeline.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct K8sChange {
    pub ts: i64,
    /// change | problem | recovered | created | deleted
    pub kind: String,
    #[serde(default)]
    pub namespace: String,
    /// Deployment, StatefulSet, DaemonSet, Pod, Node …
    pub object: String,
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IisSummary {
    pub sites_total: u32,
    pub sites_started: u32,
    pub pools_total: u32,
    pub pools_started: u32,
    pub worker_cpu: f32,
    pub worker_mem: u64,
}

// ---------------------------------------------------------------------------------------
// Unary requests
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Pause,
    Unpause,
    Kill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceActionKind {
    Start,
    Stop,
    Restart,
    Reload,
    Enable,
    Disable,
    /// systemd `reset-failed`: forget a unit's failed state (it stays as it is otherwise).
    ResetFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackAction {
    Start,
    Stop,
    Restart,
    /// Pull every service's image and recreate the containers (compose pull + up -d).
    PullRedeploy,
    /// Recreate without pulling.
    Redeploy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum K8sKind {
    Pod,
    Deployment,
    StatefulSet,
    DaemonSet,
    Service,
    Node,
    Namespace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PruneTarget {
    /// Stopped containers.
    Containers,
    /// Dangling (untagged) images.
    ImagesDangling,
    /// All images not used by any container.
    ImagesUnused,
    /// Volumes not used by any container (anonymous and named).
    Volumes,
    BuildCache,
    Networks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IisSiteAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IisPoolAction {
    Start,
    Stop,
    Recycle,
}

fn default_lines() -> u32 {
    500
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// OS details, top processes, disks, network interfaces.
    SystemDetail,

    DockerContainers,
    DockerInspect { id: String },
    DockerContainerAction { id: String, action: ContainerAction },
    DockerContainerRemove {
        id: String,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        volumes: bool,
    },
    DockerContainerRename { id: String, name: String },
    /// Re-create a container with the same settings (optionally pulling its image first),
    /// like Portainer's "Recreate" / compose's "up" after a pull.
    DockerContainerRecreate {
        id: String,
        #[serde(default)]
        pull: bool,
    },
    K8sOverview,
    K8sNamespaces,
    K8sPods {
        #[serde(default)]
        namespace: Option<String>,
    },
    K8sWorkloads {
        #[serde(default)]
        namespace: Option<String>,
    },
    K8sServices {
        #[serde(default)]
        namespace: Option<String>,
    },
    K8sEvents {
        #[serde(default)]
        namespace: Option<String>,
    },
    /// One object as JSON (managedFields removed), for the details view.
    K8sGet { kind: K8sKind, namespace: Option<String>, name: String },
    K8sPodDelete {
        namespace: String,
        name: String,
        #[serde(default)]
        force: bool,
    },
    K8sRolloutRestart { kind: K8sKind, namespace: String, name: String },
    K8sScale { kind: K8sKind, namespace: String, name: String, replicas: u32 },
    K8sNodeCordon { name: String, unschedulable: bool },
    /// Other resource lists: jobs, cronjobs, ingresses, pvcs, configmaps, secrets (names only).
    K8sResources {
        resource: String,
        #[serde(default)]
        namespace: Option<String>,
    },
    /// Node with its pods and allocated requests / limits.
    K8sNodeDetail { name: String },
    /// Requests, limits and usage per namespace.
    K8sNamespaceUsage,
    K8sCronJobTrigger { namespace: String, name: String },
    K8sCronJobSuspend { namespace: String, name: String, suspend: bool },
    /// Every resource type the API server knows, custom resources included.
    K8sApiResources,
    /// Any resource as the table `kubectl get` prints.
    K8sList {
        #[serde(default)]
        group: String,
        version: String,
        resource: String,
        #[serde(default)]
        namespace: Option<String>,
        /// Label selector, e.g. `app=web`.
        #[serde(default)]
        selector: Option<String>,
    },
    /// One object as YAML. Secret and ConfigMap values are hidden unless `reveal`.
    K8sObject {
        #[serde(default)]
        group: String,
        version: String,
        resource: String,
        #[serde(default)]
        namespace: Option<String>,
        name: String,
        #[serde(default)]
        reveal: bool,
    },
    /// Apply one or more YAML documents (server-side apply), or replace existing objects (the editor's Save).
    K8sApply {
        yaml: String,
        /// Namespace for documents that do not name one.
        #[serde(default)]
        namespace: Option<String>,
        #[serde(default)]
        dry_run: bool,
        /// Update with exactly this content (keeps the resourceVersion check) instead of merging.
        #[serde(default)]
        replace: bool,
        /// Take over fields managed by another tool.
        #[serde(default)]
        force: bool,
    },
    K8sDelete {
        #[serde(default)]
        group: String,
        version: String,
        resource: String,
        #[serde(default)]
        namespace: Option<String>,
        name: String,
        /// Skip the graceful shutdown period.
        #[serde(default)]
        force: bool,
    },
    K8sRolloutHistory { kind: K8sKind, namespace: String, name: String },
    K8sRollback { kind: K8sKind, namespace: String, name: String, revision: i64 },
    K8sRolloutPause { namespace: String, name: String, paused: bool },
    K8sSetImage { kind: K8sKind, namespace: String, name: String, container: String, image: String },
    /// Cordon a node and evict its pods, respecting disruption budgets.
    K8sDrain {
        name: String,
        /// Also evict pods that no controller will recreate.
        #[serde(default)]
        force: bool,
    },
    /// Problems and good-practice findings across the cluster.
    K8sHealth {
        #[serde(default)]
        namespace: Option<String>,
    },
    /// How ingresses, services, workloads, pods and volumes of a namespace connect.
    K8sTopology { namespace: String },
    /// Real usage of persistent volumes, from the kubelets.
    K8sVolumes,
    /// Add a temporary debug container to a running pod; returns its name.
    K8sDebug {
        namespace: String,
        name: String,
        image: String,
        #[serde(default)]
        target: Option<String>,
    },
    /// Sign in to SQL Server with a SQL login. The agent keeps the connection (and password) in memory
    /// only, for 30 minutes after its last use, and returns a session id for the calls below.
    SqlLogin {
        /// Empty = this server.
        #[serde(default)]
        host: String,
        #[serde(default)]
        port: Option<u16>,
        /// Named instance; its port is asked from SQL Server Browser.
        #[serde(default)]
        instance: Option<String>,
        user: String,
        password: String,
    },
    SqlLogout { session: String },
    /// Databases with size, state and last backup.
    SqlDatabases { session: String },
    /// Tables, views, procedures and functions of a database.
    SqlObjects { session: String, database: String },
    /// Columns, keys, indexes and definition of one object.
    SqlObject { session: String, database: String, schema: String, name: String },
    SqlQuery {
        session: String,
        database: String,
        sql: String,
        /// Refuse statements that change anything and roll back whatever the batch did.
        #[serde(default = "default_true")]
        read_only: bool,
        #[serde(default)]
        max_rows: Option<u32>,
        #[serde(default)]
        timeout_secs: Option<u32>,
    },
    /// Running requests, blocking and the most expensive queries.
    SqlActivity { session: String },
    HelmReleases,
    /// Revisions, notes and chart details. Values and manifest only with `reveal`: they can hold passwords.
    HelmRelease {
        namespace: String,
        name: String,
        #[serde(default)]
        revision: Option<i64>,
        #[serde(default)]
        reveal: bool,
    },
    HelmRollback { namespace: String, name: String, revision: i64 },
    HelmUninstall { namespace: String, name: String },
    /// `helm upgrade --install`.
    HelmInstall {
        namespace: String,
        name: String,
        /// Chart name (with `repo`), `oci://…` or a chart archive URL.
        chart: String,
        #[serde(default)]
        repo: String,
        #[serde(default)]
        version: String,
        #[serde(default)]
        values: String,
    },
    /// Services: systemd units (Linux) or Windows services.
    ServicesList,
    ServiceAction { name: String, action: ServiceActionKind },
    ScheduleList,
    ScheduleAction { name: String, action: ServiceActionKind },
    PgOverview,
    PgActivity,
    PgBackend { pid: i32, kind: PgBackendKind },
    /// Docker compose stacks (from container labels).
    DockerStacks,
    DockerStackFile { project: String },
    DockerStackAction { project: String, action: StackAction },
    /// Download the agent binary `file` from the hub, verify it and restart into it.
    SelfUpdate { file: String, sha256: String, version: String },
    /// Restart the agent process (its service manager starts it again).
    RestartAgent,
    DockerImages,
    /// Download an image (uses the server's `docker login` credentials for private registries).
    DockerImagePull { image: String },
    /// Run a new container from an image (Portainer's "Add container").
    DockerContainerCreate {
        image: String,
        #[serde(default)]
        name: Option<String>,
        /// `host:container[/proto]` or `ip:host:container`.
        #[serde(default)]
        ports: Vec<String>,
        /// `KEY=value`.
        #[serde(default)]
        env: Vec<String>,
        /// `volume-or-host-path:/path[:ro]`.
        #[serde(default)]
        volumes: Vec<String>,
        /// no | always | unless-stopped | on-failure
        #[serde(default)]
        restart: Option<String>,
        #[serde(default)]
        network: Option<String>,
        #[serde(default)]
        cmd: Option<Vec<String>>,
        #[serde(default)]
        privileged: bool,
        #[serde(default = "default_true")]
        start: bool,
        #[serde(default = "default_true")]
        pull: bool,
    },
    DockerVolumeCreate { name: String },
    DockerNetworkCreate {
        name: String,
        #[serde(default)]
        subnet: Option<String>,
    },
    DockerImageRemove {
        id: String,
        #[serde(default)]
        force: bool,
    },
    DockerVolumes,
    DockerVolumeRemove { name: String },
    DockerNetworks,
    DockerNetworkRemove { id: String },
    DockerDiskUsage,
    DockerPrune { target: PruneTarget },

    MssqlStatus,
    MssqlErrorLog {
        #[serde(default)]
        instance: Option<String>,
        #[serde(default = "default_lines")]
        lines: u32,
    },

    IisSites,
    IisAppPools,
    IisSiteAction { name: String, action: IisSiteAction },
    IisAppPoolAction { name: String, action: IisPoolAction },
    IisLogFiles { site_id: u64 },
    IisLogTail {
        site_id: u64,
        #[serde(default)]
        file: Option<String>,
        #[serde(default = "default_lines")]
        lines: u32,
    },
}

impl Request {
    /// Stable short name, used for audit logs.
    pub fn name(&self) -> &'static str {
        match self {
            Request::SystemDetail => "system_detail",
            Request::DockerContainers => "docker_containers",
            Request::DockerInspect { .. } => "docker_inspect",
            Request::DockerContainerAction { .. } => "docker_container_action",
            Request::DockerContainerRemove { .. } => "docker_container_remove",
            Request::DockerContainerRename { .. } => "docker_container_rename",
            Request::DockerContainerRecreate { .. } => "docker_container_recreate",
            Request::K8sOverview => "k8s_overview",
            Request::K8sNamespaces => "k8s_namespaces",
            Request::K8sPods { .. } => "k8s_pods",
            Request::K8sWorkloads { .. } => "k8s_workloads",
            Request::K8sServices { .. } => "k8s_services",
            Request::K8sEvents { .. } => "k8s_events",
            Request::K8sGet { .. } => "k8s_get",
            Request::K8sPodDelete { .. } => "k8s_pod_delete",
            Request::K8sRolloutRestart { .. } => "k8s_rollout_restart",
            Request::K8sScale { .. } => "k8s_scale",
            Request::K8sNodeCordon { .. } => "k8s_node_cordon",
            Request::K8sResources { .. } => "k8s_resources",
            Request::K8sNodeDetail { .. } => "k8s_node_detail",
            Request::K8sNamespaceUsage => "k8s_namespace_usage",
            Request::K8sCronJobTrigger { .. } => "k8s_cronjob_trigger",
            Request::K8sCronJobSuspend { .. } => "k8s_cronjob_suspend",
            Request::K8sApiResources => "k8s_api_resources",
            Request::K8sList { .. } => "k8s_list",
            Request::K8sObject { .. } => "k8s_object",
            Request::K8sApply { .. } => "k8s_apply",
            Request::K8sDelete { .. } => "k8s_delete",
            Request::K8sRolloutHistory { .. } => "k8s_rollout_history",
            Request::K8sRollback { .. } => "k8s_rollback",
            Request::K8sRolloutPause { .. } => "k8s_rollout_pause",
            Request::K8sSetImage { .. } => "k8s_set_image",
            Request::K8sDrain { .. } => "k8s_drain",
            Request::K8sHealth { .. } => "k8s_health",
            Request::K8sTopology { .. } => "k8s_topology",
            Request::K8sVolumes => "k8s_volumes",
            Request::K8sDebug { .. } => "k8s_debug",
            Request::SqlLogin { .. } => "sql_login",
            Request::SqlLogout { .. } => "sql_logout",
            Request::SqlDatabases { .. } => "sql_databases",
            Request::SqlObjects { .. } => "sql_objects",
            Request::SqlObject { .. } => "sql_object",
            Request::SqlQuery { .. } => "sql_query",
            Request::SqlActivity { .. } => "sql_activity",
            Request::HelmReleases => "helm_releases",
            Request::HelmRelease { .. } => "helm_release",
            Request::HelmRollback { .. } => "helm_rollback",
            Request::HelmUninstall { .. } => "helm_uninstall",
            Request::HelmInstall { .. } => "helm_install",
            Request::ServicesList => "services_list",
            Request::ServiceAction { .. } => "service_action",
            Request::ScheduleList => "schedule_list",
            Request::ScheduleAction { .. } => "schedule_action",
            Request::PgOverview => "pg_overview",
            Request::PgActivity => "pg_activity",
            Request::PgBackend { .. } => "pg_backend",
            Request::DockerStacks => "docker_stacks",
            Request::DockerStackFile { .. } => "docker_stack_file",
            Request::DockerStackAction { .. } => "docker_stack_action",
            Request::SelfUpdate { .. } => "self_update",
            Request::RestartAgent => "restart_agent",
            Request::DockerImages => "docker_images",
            Request::DockerImageRemove { .. } => "docker_image_remove",
            Request::DockerImagePull { .. } => "docker_image_pull",
            Request::DockerContainerCreate { .. } => "docker_container_create",
            Request::DockerVolumeCreate { .. } => "docker_volume_create",
            Request::DockerNetworkCreate { .. } => "docker_network_create",
            Request::DockerVolumes => "docker_volumes",
            Request::DockerVolumeRemove { .. } => "docker_volume_remove",
            Request::DockerNetworks => "docker_networks",
            Request::DockerNetworkRemove { .. } => "docker_network_remove",
            Request::DockerDiskUsage => "docker_disk_usage",
            Request::DockerPrune { .. } => "docker_prune",
            Request::MssqlStatus => "mssql_status",
            Request::MssqlErrorLog { .. } => "mssql_error_log",
            Request::IisSites => "iis_sites",
            Request::IisAppPools => "iis_app_pools",
            Request::IisSiteAction { .. } => "iis_site_action",
            Request::IisAppPoolAction { .. } => "iis_app_pool_action",
            Request::IisLogFiles { .. } => "iis_log_files",
            Request::IisLogTail { .. } => "iis_log_tail",
        }
    }
}

// ---------------------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------------------

fn default_tail() -> u32 {
    300
}
fn default_true() -> bool {
    true
}
fn default_cols() -> u16 {
    120
}
fn default_rows() -> u16 {
    32
}
fn default_live_ms() -> u32 {
    2000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamRequest {
    ContainerLogs {
        id: String,
        #[serde(default = "default_tail")]
        tail: u32,
        /// Unix seconds; when set, `tail` is ignored by Docker semantics (all since).
        #[serde(default)]
        since: Option<i64>,
        #[serde(default = "default_true")]
        follow: bool,
    },
    ContainerExec {
        id: String,
        /// Defaults to an auto-detected shell (bash, falling back to sh).
        #[serde(default)]
        cmd: Option<Vec<String>>,
        #[serde(default)]
        user: Option<String>,
        #[serde(default = "default_cols")]
        cols: u16,
        #[serde(default = "default_rows")]
        rows: u16,
    },
    ContainerStats { id: String },
    /// Live CPU / memory of every running container, one batch every ~2 s.
    ContainerStatsAll {},
    K8sPodLogs {
        namespace: String,
        name: String,
        #[serde(default)]
        container: Option<String>,
        #[serde(default = "default_tail")]
        tail: u32,
        /// Unix seconds; when set, replaces `tail` (used to resume after a reconnect).
        #[serde(default)]
        since: Option<i64>,
        #[serde(default = "default_true")]
        follow: bool,
        /// Logs of the previous (crashed) container instance.
        #[serde(default)]
        previous: bool,
    },
    /// Logs of every pod of a workload merged into one (lines carry `src` = pod).
    K8sWorkloadLogs {
        workload: K8sKind,
        namespace: String,
        name: String,
        #[serde(default = "default_tail")]
        tail: u32,
        #[serde(default)]
        since: Option<i64>,
    },
    /// All containers of a compose stack merged into one log (lines carry `src`).
    StackLogs {
        project: String,
        #[serde(default = "default_tail")]
        tail: u32,
        #[serde(default)]
        since: Option<i64>,
    },
    /// journald (Linux; `unit` optional) or a Windows Event Log (`log`, default System).
    SystemLogs {
        #[serde(default)]
        unit: Option<String>,
        #[serde(default)]
        log: Option<String>,
        /// Show entries at this priority or more severe (0–7); None = all.
        #[serde(default)]
        priority: Option<u8>,
        #[serde(default = "default_tail")]
        tail: u32,
        #[serde(default)]
        since: Option<i64>,
        #[serde(default = "default_true")]
        follow: bool,
        /// Only lines containing this text (used to follow one cron job or one scheduled task).
        #[serde(default)]
        grep: Option<String>,
    },
    /// An interactive shell on the server itself: bash/sh on Linux and macOS, PowerShell/cmd on Windows.
    HostShell {
        /// "auto", "bash", "sh", "zsh", "powershell", "pwsh" or "cmd"; anything else is refused.
        #[serde(default)]
        shell: Option<String>,
        #[serde(default = "default_cols")]
        cols: u16,
        #[serde(default = "default_rows")]
        rows: u16,
    },
    K8sPodExec {
        namespace: String,
        name: String,
        #[serde(default)]
        container: Option<String>,
        #[serde(default)]
        cmd: Option<Vec<String>>,
        #[serde(default = "default_cols")]
        cols: u16,
        #[serde(default = "default_rows")]
        rows: u16,
    },
    SystemLive {
        #[serde(default = "default_live_ms")]
        interval_ms: u32,
    },
    IisLogFollow {
        site_id: u64,
        #[serde(default = "default_tail")]
        tail: u32,
    },
    MssqlLogFollow {
        #[serde(default)]
        instance: Option<String>,
        #[serde(default = "default_tail")]
        tail: u32,
    },
}

impl StreamRequest {
    pub fn name(&self) -> &'static str {
        match self {
            StreamRequest::ContainerLogs { .. } => "container_logs",
            StreamRequest::ContainerExec { .. } => "container_exec",
            StreamRequest::ContainerStats { .. } => "container_stats",
            StreamRequest::ContainerStatsAll { .. } => "container_stats_all",
            StreamRequest::K8sPodLogs { .. } => "k8s_pod_logs",
            StreamRequest::K8sPodExec { .. } => "k8s_pod_exec",
            StreamRequest::K8sWorkloadLogs { .. } => "k8s_workload_logs",
            StreamRequest::HostShell { .. } => "host_shell",
            StreamRequest::StackLogs { .. } => "stack_logs",
            StreamRequest::SystemLogs { .. } => "system_logs",
            StreamRequest::SystemLive { .. } => "system_live",
            StreamRequest::IisLogFollow { .. } => "iis_log_follow",
            StreamRequest::MssqlLogFollow { .. } => "mssql_log_follow",
        }
    }
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct LogLine {
    /// RFC3339 timestamp as produced by the source, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<String>,
    /// 1 = stdout, 2 = stderr, 0 = unknown/file.
    pub s: u8,
    pub text: String,
    /// Source of the line in merged views (container name in a stack, unit in the journal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    /// Severity given by the source (journald priority / Event Log level): 0 emerg … 7 debug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lvl: Option<u8>,
}

/// Compact per-container sample for the containers list.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContainerLiveStat {
    pub id: String,
    /// Docker convention: 100 = one full CPU core.
    pub cpu: f64,
    pub mem_used: u64,
    pub mem_limit: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContainerStatsSample {
    pub ts: i64,
    pub cpu: f64,
    pub mem_used: u64,
    pub mem_limit: u64,
    pub net_rx: u64,
    pub net_tx: u64,
    pub blk_read: u64,
    pub blk_write: u64,
    pub pids: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum StreamData {
    Lines { lines: Vec<LogLine> },
    /// Raw terminal output, base64.
    Bytes { b64: String },
    Stats(ContainerStatsSample),
    StatsAll { ts: i64, items: Vec<ContainerLiveStat> },
    Live(MetricsSample),
    Info { msg: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_request() {
        let r = Request::DockerContainerAction { id: "abc".into(), action: ContainerAction::Restart };
        let s = serde_json::to_string(&HubMsg::Request { id: 7, req: r }).unwrap();
        assert!(s.contains("\"op\":\"docker_container_action\""));
        let back: HubMsg = serde_json::from_str(&s).unwrap();
        matches!(back, HubMsg::Request { id: 7, .. });
    }

    #[test]
    fn parse_from_browser_json() {
        let r: Request = serde_json::from_str(r#"{"op":"docker_prune","target":"build_cache"}"#).unwrap();
        assert!(matches!(r, Request::DockerPrune { target: PruneTarget::BuildCache }));
        let s: StreamRequest = serde_json::from_str(r#"{"kind":"container_logs","id":"x"}"#).unwrap();
        assert!(matches!(s, StreamRequest::ContainerLogs { tail: 300, follow: true, .. }));
    }

    #[test]
    fn agent_msgs() {
        let m = AgentMsg::Stream { sid: 1, data: StreamData::Lines { lines: vec![LogLine { ts: None, s: 1, text: "hi".into(), ..Default::default() }] } };
        let s = serde_json::to_string(&m).unwrap();
        let _: AgentMsg = serde_json::from_str(&s).unwrap();
        let m = AgentMsg::Metrics(MetricsSample::default());
        let s = serde_json::to_string(&m).unwrap();
        let _: AgentMsg = serde_json::from_str(&s).unwrap();
    }
}
