//! HTTP 薄路由：只做 `Executor` / `Console` / `/flags` 的转接，不直接开事务。
//!
//! 路由与旧 worker 一致（PLAN v3 §6.3）：`/healthz` `/capabilities` `/jobs`
//! `/jobs/{id}` `/attempts/{id}` `/metrics` `/observability/summary` `/results`
//! `/leaderboard` `/ui`；`/flags` 是本地运维端点（PLAN §8.6–§8.7，W51）。
//!
//! `/flags` 的设计（红线 9：不进 OpenAPI，schema 写在 `docs/flags.md`）：
//! - 写端点默认只允许 loopback：peer 地址取 `ConnectInfo<SocketAddr>`，取不到即拒绝；
//! - `flags.allow_remote` 只能是 restart 类，远程 POST 它只会得到 409；
//! - 写入走 `Flags::set_runtime_audited` / `clear_runtime_audited`（原子落盘 + F6 审计），
//!   路由侧**不**另写 `flags.json`。
//!
//! 红线 3：不出现厂家名。
//! 红线 11：只用安全 Rust（PLAN §11）。

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path as StdPath, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, Extension, FromRequestParts, Path, Query, State},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rvbench_worker_contract::console;
use rvbench_worker_contract::{
    ApiError, JobRecord, LeaderboardPage, LeaderboardQuery, ObservationSummary, RawJson,
    ResultQuery, ResultsPage, WorkerRegistration, WorkerSubmission, decode, now, terminal,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::executor::Executor;
use crate::flags::{FlagError, FlagKey, Flags, FlagsConfig};

/// Worker 冻结的 14 条业务/反馈/可观测 HTTP 操作清单（不含 `/flags/*` 与 `/ui`）。
/// 与 `crates/worker-contract/worker-openapi.yaml` 一一对应，由测试强制校验。
pub const CONTRACT_OPERATIONS: &[(&str, &str)] = &[
    ("GET", "/healthz"),
    ("GET", "/capabilities"),
    ("POST", "/jobs"),
    ("GET", "/jobs"),
    ("GET", "/jobs/{id}"),
    ("DELETE", "/jobs/{id}"),
    ("GET", "/jobs/{id}/result"),
    ("GET", "/jobs/{id}/report"),
    ("GET", "/jobs/{id}/logs"),
    ("GET", "/attempts/{id}"),
    ("GET", "/metrics"),
    ("GET", "/observability/summary"),
    ("GET", "/results"),
    ("GET", "/leaderboard"),
];

/// worker 的全部 HTTP 路由。
///
/// `/ui` 与 `/assets/rvbench-logo.svg` 来自 `rvbench-worker-webui`（静态资源，红线 16）。
pub fn router(worker: Arc<Executor>) -> Router {
    let metrics_console = worker.console();
    let flags = loaded_flag_state(worker.data_dir());
    Router::new()
        .route("/healthz", get(healthz))
        .route("/capabilities", get(capabilities))
        .route("/jobs", post(submit).get(list))
        .route("/jobs/{id}", get(job).delete(cancel))
        // 四级反馈的本地只读投影（L1/L2/L3）。L4 `trace/` 刻意没有路由。
        .route("/jobs/{id}/result", get(job_result))
        .route("/jobs/{id}/report", get(job_report))
        .route("/jobs/{id}/logs", get(job_logs))
        .route("/attempts/{id}", get(attempt))
        .route("/metrics", get(metrics))
        .route("/observability/summary", get(summary))
        .route("/results", get(results))
        .route("/leaderboard", get(leaderboard))
        // /flags：本地运维端点（PLAN §8.6–§8.7），不进 OpenAPI（红线 9）。
        .route("/flags", get(flags_list))
        .route("/flags/audit", get(flags_audit))
        .route(
            "/flags/{key}",
            get(flag_show).post(flag_set).delete(flag_unset),
        )
        .with_state(worker)
        .merge(rvbench_worker_webui::router())
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .layer(Extension(FlagState(flags)))
        .layer(axum::middleware::from_fn_with_state(
            metrics_console,
            console::http_metrics,
        ))
}

// ---------------------------------------------------------------------------
// /flags 的运行期状态（PLAN §8.6–§8.7）
// ---------------------------------------------------------------------------

/// `/flags` 写端点共享的 flag 状态；与装配期 `Flags::parse` 是同一份实例，
/// 因此 config 层、runtime 层与 `source` 字段在 HTTP 视图里保持真实。
pub type SharedFlags = Arc<Mutex<Flags>>;

type FlagRegistry = BTreeMap<PathBuf, SharedFlags>;

fn flag_registry() -> &'static Mutex<FlagRegistry> {
    static REGISTRY: OnceLock<Mutex<FlagRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn flag_registry_lock() -> MutexGuard<'static, FlagRegistry> {
    flag_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 装配期把 `Flags` 注册给 `/flags` 路由（`WorkerBuilder::build` 调用一次）。
///
/// `data_dir` 是 worker 的唯一状态目录，也是路由侧拿到 `Flags` 的键：
/// `http::router` 只拿得到 `Arc<Executor>`（其 `data_dir()`），不另开第二套解析链。
pub fn install_flags(data_dir: &StdPath, flags: Flags) {
    install_shared_flags(data_dir, Arc::new(Mutex::new(flags)));
}

/// 装配期把同一份 `SharedFlags` 句柄同时交由 `/flags` 路由与 `Executor` 共享，
/// 使 `settable=runtime` 的 flag（`executor.accept_direct` / `log.stderr_tail_chars`）真正即时热生效。
pub fn install_shared_flags(data_dir: &StdPath, flags: SharedFlags) {
    flag_registry_lock().insert(data_dir.to_path_buf(), flags);
}

/// 路由侧的 flag 状态：优先用装配期注册的实例（含 config 层）；
/// 退回"只有默认 + runtime 层"的独立实例（直接构造 router 的测试 / 嵌入场景）。
fn loaded_flag_state(data_dir: &StdPath) -> Option<SharedFlags> {
    if let Some(flags) = flag_registry_lock().get(data_dir) {
        return Some(flags.clone());
    }
    Flags::parse(&FlagsConfig::default(), Some(data_dir))
        .ok()
        .map(|flags| Arc::new(Mutex::new(flags)))
}

/// 通过 axum `Extension` 注入的 flag 状态（装配期没注册时是 `None`，写端点返回 500）。
#[derive(Clone)]
struct FlagState(Option<SharedFlags>);

impl FlagState {
    fn lock(&self) -> Result<MutexGuard<'_, Flags>, FlagApiError> {
        self.0
            .as_ref()
            .map(|flags| {
                flags
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .ok_or_else(FlagApiError::state_unavailable)
    }
}

/// 远端地址：真实监听从 `into_make_service_with_connect_info` 注入
/// `ConnectInfo<SocketAddr>`；直接构造 Router（测试 / 嵌入）时没有地址 → `None`。
struct PeerAddr(Option<SocketAddr>);

impl<S> FromRequestParts<S> for PeerAddr
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(PeerAddr(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0),
        ))
    }
}

/// `/flags` 的错误响应：HTTP 状态 + 机器可读 code + 说明（PLAN §8.6）。
struct FlagApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// `400 FLAG_INVALID` 时的允许值文本（来自注册表 `Bounds::render`）。
    allowed: Option<String>,
    /// `409 FLAG_INIT_ONLY` 时给人改配置的落点。
    config_path: Option<String>,
}

impl FlagApiError {
    fn unknown(key: &str) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "FLAG_UNKNOWN",
            message: format!(
                "未知 flag key `{key}`：不在 {count} 条闭集注册表内（GET /flags 可列全部 key）",
                count = crate::flags::FLAG_COUNT
            ),
            allowed: None,
            config_path: None,
        }
    }

    fn invalid(key: &str, reason: impl std::fmt::Display) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "FLAG_INVALID",
            message: format!("flag `{key}` 的值不合法：{reason}"),
            allowed: FlagKey::from_key(key).map(|flag| flag.spec().bounds.render()),
            config_path: None,
        }
    }

    fn invalid_body(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "FLAG_INVALID",
            message: message.into(),
            allowed: None,
            config_path: None,
        }
    }

    fn init_only(key: &str) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "FLAG_INIT_ONLY",
            message: format!("flag `{key}` 是 restart 类：写配置文件后重启生效，不能热改"),
            allowed: None,
            config_path: Some(format!("EngineConfig.flags.{key}")),
        }
    }

    fn local_only(peer: Option<SocketAddr>) -> Self {
        let origin = peer.map_or_else(
            || "无法确认对端地址".to_string(),
            |addr| format!("请求来自 {addr}"),
        );
        Self {
            status: StatusCode::FORBIDDEN,
            code: "FLAG_LOCAL_ONLY",
            message: format!(
                "{origin}：/flags 写端点默认只允许 loopback；要远程写，请在配置里设置 flags.allow_remote=true 并重启"
            ),
            allowed: None,
            config_path: Some("EngineConfig.flags.flags.allow_remote".to_string()),
        }
    }

    fn state_unavailable() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "FLAG_STATE_UNAVAILABLE",
            message: "flag 状态未装配：/flags 需要 WorkerBuilder::build 注册的 Flags 实例"
                .to_string(),
            allowed: None,
            config_path: None,
        }
    }

    fn state_io(action: &str, path: &StdPath, error: &std::io::Error) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "FLAG_STATE_IO",
            message: format!(
                "{action} flag 状态文件失败 {path}：{error}",
                path = path.display()
            ),
            allowed: None,
            config_path: None,
        }
    }

    fn state_corrupt(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "FLAG_STATE_CORRUPT",
            message: message.into(),
            allowed: None,
            config_path: None,
        }
    }
}

impl From<FlagError> for FlagApiError {
    fn from(error: FlagError) -> Self {
        match error {
            FlagError::UnknownKey { key } => Self::unknown(&key),
            FlagError::InvalidValue { key, reason } => Self::invalid(key, reason),
            FlagError::NotRuntime { key } => Self::init_only(key),
            FlagError::NoDataDir { key } => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "FLAG_STATE_UNAVAILABLE",
                message: format!("无法设置 runtime flag `{key}`：worker 未配置 data_dir"),
                allowed: None,
                config_path: None,
            },
            FlagError::ReadFile { path, source } => Self::state_io("读取", &path, &source),
            FlagError::WriteFile { path, source } => Self::state_io("写入", &path, &source),
            FlagError::ParseFile { path, message } => Self::state_corrupt(format!(
                "flag 状态文件格式错误 {path}：{message}",
                path = path.display()
            )),
            FlagError::RuntimeFileRestartFlag { key } => Self::state_corrupt(format!(
                "flags.json 里出现非 runtime 类 flag `{key}`：文件被手改或损坏"
            )),
            FlagError::Registry { violations } => Self::state_corrupt(format!(
                "flag 注册表不满足不变量：{violations}",
                violations = violations.join("；")
            )),
        }
    }
}

impl IntoResponse for FlagApiError {
    fn into_response(self) -> Response {
        let mut body = serde_json::Map::new();
        body.insert("error".to_string(), Value::from(self.code));
        body.insert("message".to_string(), Value::from(self.message));
        if let Some(allowed) = self.allowed {
            body.insert("allowed".to_string(), Value::from(allowed));
        }
        if let Some(config_path) = self.config_path {
            body.insert("config_path".to_string(), Value::from(config_path));
        }
        (self.status, Json(Value::Object(body))).into_response()
    }
}

fn resolve_key(key: &str) -> Result<FlagKey, FlagApiError> {
    FlagKey::from_key(key).ok_or_else(|| FlagApiError::unknown(key))
}

/// 安全边界（PLAN §8.7）：`flags.allow_remote=false` 时写端点只接受 loopback。
///
/// 取不到 peer 地址（没有 connect info）按失败关闭处理，而不是默认放行。
fn authorize_write(peer: Option<SocketAddr>, flags: &Flags) -> Result<(), FlagApiError> {
    if flags.get(FlagKey::AllowRemote).as_bool().unwrap_or(false) {
        return Ok(());
    }
    match peer {
        Some(addr) if addr.ip().is_loopback() => Ok(()),
        other => Err(FlagApiError::local_only(other)),
    }
}

fn set_body_value(key: &str, body: &[u8]) -> Result<Value, FlagApiError> {
    if body.is_empty() {
        return Err(FlagApiError::invalid_body(format!(
            "flag `{key}` 的请求体为空：需要形如 {{\"value\": ...}} 的 JSON"
        )));
    }
    let parsed: Value = serde_json::from_slice(body).map_err(|error| {
        FlagApiError::invalid_body(format!(
            "flag `{key}` 的请求体必须是 JSON（形如 {{\"value\": ...}}）：{error}"
        ))
    })?;
    parsed.get("value").cloned().ok_or_else(|| {
        FlagApiError::invalid_body(format!(
            "flag `{key}` 的请求体缺少 value 字段（形如 {{\"value\": ...}}）"
        ))
    })
}

// ---- 只读端点 ----

async fn flags_list(
    State(worker): State<Arc<Executor>>,
    Extension(state): Extension<FlagState>,
) -> Result<Json<Value>, FlagApiError> {
    let identity = worker.identity();
    let flags = state.lock()?;
    Ok(Json(json!({
        "worker_id": identity.worker_id,
        "instance_id": identity.instance_id,
        "flags": flags.all().iter().map(|flag| flag.to_json()).collect::<Vec<_>>(),
    })))
}

async fn flag_show(
    Extension(state): Extension<FlagState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, FlagApiError> {
    let flags = state.lock()?;
    let flag = flags
        .get_by_key(&key)
        .ok_or_else(|| FlagApiError::unknown(&key))?;
    Ok(Json(flag.to_json()))
}

#[derive(Deserialize, Default)]
struct AuditQuery {
    limit: Option<usize>,
}

async fn flags_audit(
    State(worker): State<Arc<Executor>>,
    Query(query): Query<AuditQuery>,
) -> Result<Json<Value>, FlagApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 1000);
    let entries = crate::flags::read_audit(worker.data_dir(), limit)?;
    Ok(Json(json!({
        "limit": limit,
        "count": entries.len(),
        "entries": entries,
    })))
}

// ---- 写端点 ----

async fn flag_set(
    Extension(state): Extension<FlagState>,
    Path(key): Path<String>,
    PeerAddr(peer): PeerAddr,
    body: Bytes,
) -> Result<Json<Value>, FlagApiError> {
    let flag_key = resolve_key(&key)?;
    let value = set_body_value(&key, &body)?;
    let mut flags = state.lock()?;
    authorize_write(peer, &flags)?;
    let remote = peer.map(|addr| addr.to_string());
    let new_value = flags.set_runtime_audited(flag_key, value, &now(), remote.as_deref())?;
    let source = flags.get(flag_key).source().as_str();
    Ok(Json(json!({
        "key": key,
        "value": new_value,
        "source": source,
        "applies": "immediate",
    })))
}

async fn flag_unset(
    Extension(state): Extension<FlagState>,
    Path(key): Path<String>,
    PeerAddr(peer): PeerAddr,
) -> Result<Json<Value>, FlagApiError> {
    let flag_key = resolve_key(&key)?;
    let mut flags = state.lock()?;
    authorize_write(peer, &flags)?;
    let removed = flags.has_runtime_override(flag_key);
    let remote = peer.map(|addr| addr.to_string());
    let new_value = flags.clear_runtime_audited(flag_key, &now(), remote.as_deref())?;
    let source = flags.get(flag_key).source().as_str();
    Ok(Json(json!({
        "key": key,
        "value": new_value,
        "source": source,
        "applies": "immediate",
        "removed": removed,
    })))
}

// ---------------------------------------------------------------------------
// 既有路由
// ---------------------------------------------------------------------------

async fn healthz(State(worker): State<Arc<Executor>>) -> Json<serde_json::Value> {
    Json(json!({
        "ok": true,
        "service": "rvbench-worker",
        "protocol_version": rvbench_worker_contract::protocol_version(),
        "worker_id": worker.identity().worker_id,
    }))
}

async fn capabilities(
    State(worker): State<Arc<Executor>>,
) -> Result<Json<WorkerRegistration>, ApiError> {
    Ok(Json(worker.registration().await?))
}

async fn submit(
    State(worker): State<Arc<Executor>>,
    RawJson(value): RawJson,
) -> Result<impl IntoResponse, ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(
            worker
                .admit(decode::<WorkerSubmission>("WorkerSubmission", value)?)
                .await?,
        ),
    ))
}

async fn list(State(worker): State<Arc<Executor>>) -> Result<Json<Vec<JobRecord>>, ApiError> {
    Ok(Json(worker.records().await?))
}

#[derive(Deserialize, Default)]
struct Wait {
    wait: Option<u64>,
}

async fn job(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
    Query(query): Query<Wait>,
) -> Result<Json<JobRecord>, ApiError> {
    let until = Instant::now() + Duration::from_secs(query.wait.unwrap_or(0).min(25));
    loop {
        let record = worker.record(&id).await?;
        if terminal(&record.state) || Instant::now() >= until {
            return Ok(Json(record));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn cancel(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
) -> Result<Json<JobRecord>, ApiError> {
    Ok(Json(worker.cancel(&id).await?))
}

async fn attempt(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
) -> Result<Json<JobRecord>, ApiError> {
    Ok(Json(worker.attempt(&id).await?))
}

// ---------------------------------------------------------------------------
// L1 result / L2 report / L3 stage logs（worker 直连只读投影）
// ---------------------------------------------------------------------------
//
// 这三个端点只在 worker 本地读 `jobs/<job_id>/` 下的产物：
// - `result.json` / `report.json` 由 engine 在终态时写（feedback 模块）；
// - `logs/<stage>.<stream>.log` 分阶段落盘，永不互相覆盖。
//
// 红线：没有 `/trace` 路由。L4 剖析包只留在磁盘上。

/// `<data_dir>/jobs/<job_id>/`。job_id 来自路径，因此先做严格校验，避免 `..` 逃逸。
fn job_dir(worker: &Executor, job_id: &str) -> Result<PathBuf, ApiError> {
    let safe = !job_id.is_empty()
        && job_id.len() <= 64
        && job_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !safe {
        return Err(ApiError::bad("job_id must be [A-Za-z0-9-]{1,64}"));
    }
    Ok(worker.data_dir().join("jobs").join(job_id))
}

fn read_artifact(dir: &StdPath, name: &str) -> Result<Value, ApiError> {
    let path = dir.join(name);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError(
                StatusCode::NOT_FOUND,
                format!("{} is not present for this job", path.display()),
            ));
        }
        Err(error) => {
            return Err(ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("{}: {error}", path.display()),
            ));
        }
    };
    serde_json::from_slice(&bytes).map_err(|error| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("{} is not JSON: {error}", path.display()),
        )
    })
}

async fn job_result(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    // 先确认作业存在（未知 id 与"还没到终态"要能区分）。
    let record = worker.record(&id).await?;
    if !terminal(&record.state) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            format!(
                "job {id} is {}; result.json appears at a terminal state",
                state_text(&record.state)
            ),
        ));
    }
    Ok(Json(read_artifact(&job_dir(&worker, &id)?, "result.json")?))
}

async fn job_report(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let record = worker.record(&id).await?;
    if !terminal(&record.state) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            format!(
                "job {id} is {}; report.json appears at a terminal state",
                state_text(&record.state)
            ),
        ));
    }
    Ok(Json(read_artifact(&job_dir(&worker, &id)?, "report.json")?))
}

#[derive(Deserialize, Default)]
struct LogsQuery {
    stage: Option<String>,
    stream: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

async fn job_logs(
    State(worker): State<Arc<Executor>>,
    Path(id): Path<String>,
    Query(query): Query<LogsQuery>,
) -> Result<Json<Value>, ApiError> {
    // 隐藏用例的原始日志可能打印出 shape / seed：不提供任何读取入口。
    // 走与 L1/L2 同一套判据（`attributes.hidden_case`），不另立规则。
    let record = worker.record(&id).await?;
    if crate::feedback::is_hidden_request(&record.request) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            format!(
                "job {id} is a hidden case; stage logs are withheld \
                 (L2 report still reports pass/fail and mismatch_ratio)"
            ),
        ));
    }
    let dir = job_dir(&worker, &id)?.join("logs");
    let stage = query.stage.unwrap_or_else(|| "build".to_string());
    let stream = query.stream.unwrap_or_else(|| "combined".to_string());
    let name = if stage == "build" {
        "build.log".to_string()
    } else {
        format!("{stage}.{stream}.log")
    };
    let legal_stage = matches!(stage.as_str(), "build" | "smoke" | "measure" | "observe");
    let legal_stream = matches!(stream.as_str(), "stdout" | "stderr" | "combined");
    if !legal_stage || !legal_stream {
        return Err(ApiError::bad(
            "stage ∈ {build,smoke,measure,observe}; stream ∈ {stdout,stderr,combined}",
        ));
    }
    let path = dir.join(&name);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError(
                StatusCode::NOT_FOUND,
                format!("{} is not present for this job", path.display()),
            ));
        }
        Err(error) => {
            return Err(ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("{}: {error}", path.display()),
            ));
        }
    };
    // 日志里常有中文与编译诊断；按字节硬切会切在 UTF-8 序列中间。offset/limit 仍按
    // 字节对外（与 manager 端 `/logs` 口径一致），两端吸附到字符边界，且 limit 至少
    // 4 字节保证任何输入下 next_offset 都能前进。
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let offset = floor_char_boundary(&text, query.offset.unwrap_or(0).min(text.len()));
    let limit = query.limit.unwrap_or(16 * 1024).clamp(4, 256 * 1024);
    let end = floor_char_boundary(&text, offset.saturating_add(limit).min(text.len()));
    let content = &text[offset..end];
    Ok(Json(json!({
        "job_id": id,
        "stage": stage,
        "stream": stream,
        "offset": offset,
        "limit": limit,
        "size_bytes": text.len(),
        "truncated": end < text.len(),
        "next_offset": if end < text.len() { Some(end) } else { None },
        "content": content,
    })))
}

fn state_text(state: &rvbench_worker_contract::JobState) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_string())
}

/// 不超过 `index` 的最大 UTF-8 字符边界。
fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut at = index.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

async fn metrics(State(worker): State<Arc<Executor>>) -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        worker.console().metrics(),
    )
}

async fn summary(State(worker): State<Arc<Executor>>) -> Json<ObservationSummary> {
    let health = serde_json::from_value(json!({
        "status": "unavailable",
        "errors": ["Historical metrics are available through the manager; standalone execution is independent"],
    }))
    .expect("collection health literal must match the contract");
    Json(worker.console().summary(health))
}

async fn results(
    State(worker): State<Arc<Executor>>,
    Query(query): Query<ResultQuery>,
) -> Result<Json<ResultsPage>, ApiError> {
    Ok(Json(worker.console().results(query)?))
}

async fn leaderboard(
    State(worker): State<Arc<Executor>>,
    Query(query): Query<LeaderboardQuery>,
) -> Result<Json<LeaderboardPage>, ApiError> {
    Ok(Json(worker.console().leaderboard(query)?))
}
