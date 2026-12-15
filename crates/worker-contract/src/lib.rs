//! Shared wire contract: generated types, schema validation, canonical JSON, transactional
//! persistence (`Store`) and the committed read projection used by consoles.
//!
//! 本 crate **不** 提供 UI 资源；`CONSOLE_HTML` 已移到 `rvbench-worker-webui`
//! （PLAN v3 §6.1 红线 16：webui 不碰数据，contract 不依赖 webui）。
#[path = "../generated/types.rs"]
mod wire;
use anyhow::{Result, ensure};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};
pub use wire::*;
pub mod console;
pub mod json;
pub use json::{load_json, parse_json, spec_digest};

pub const SPEC: &str = include_str!("../openapi.json");
/// Worker HTTP 14 条业务/可观测路由 OpenAPI 3.1.0 契约正本（不含 `/flags/*` 与 `/ui`）。
pub const WORKER_HTTP_SPEC: &str = include_str!("../worker-openapi.yaml");
/// Wire protocol version declared in `openapi.json` (`info.version`), parsed once from `SPEC`.
pub fn protocol_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            let spec: Value = serde_json::from_str(SPEC).expect("checked contract");
            spec["info"]["version"]
                .as_str()
                .expect("contract info.version must be a string")
                .to_owned()
        })
        .as_str()
}
/// Minimal valid JobRequest used by manager / worker tests and tooling.
pub const EXAMPLE_JOB: &str = include_str!("../examples/job.json");
pub fn validate(name: &str, value: &Value) -> Result<()> {
    static VALIDATORS: OnceLock<std::collections::HashMap<String, jsonschema::Validator>> =
        OnceLock::new();
    let validators = VALIDATORS.get_or_init(|| {
        let spec: Value = serde_json::from_str(SPEC).unwrap();
        spec["components"]["schemas"].as_object().unwrap().keys().map(|name| {
            let schema = json!({"$ref":format!("#/components/schemas/{name}"), "components":spec["components"]});
            (name.clone(), jsonschema::options().should_validate_formats(true).build(&schema).expect("checked contract"))
        }).collect()
    });
    let validator = validators
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("unknown schema"))?;
    validator
        .validate(value)
        .map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    Ok(())
}
pub fn decode<T: DeserializeOwned>(name: &str, value: Value) -> Result<T, ApiError> {
    validate(name, &value).map_err(ApiError::bad)?;
    serde_json::from_value(value).map_err(ApiError::bad)
}
pub fn digest(value: &impl Serialize) -> String {
    crate::json::spec_digest(&serde_json::to_value(value).unwrap())
}
/// Parse the original body before schema validation; serde_json::Value alone would
/// silently keep the last value of a duplicate object key.
pub struct RawJson(pub Value);
impl<S: Send + Sync> axum::extract::FromRequest<S> for RawJson {
    type Rejection = ApiError;
    async fn from_request(
        request: axum::extract::Request,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::Bytes::from_request(request, state)
            .await
            .map_err(|e| ApiError(e.status(), e.to_string()))?;
        let text = std::str::from_utf8(&bytes).map_err(ApiError::bad)?;
        Ok(Self(crate::json::parse_json(text).map_err(ApiError::bad)?))
    }
}
pub fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}
pub fn seconds() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.0
}
pub fn terminal(s: &JobState) -> bool {
    !matches!(s, JobState::Queued | JobState::Running)
}
pub fn record(request: JobRequest) -> JobRecord {
    JobRecord {
        phase_timings_seconds: None,
        job_id: id(),
        request,
        state: JobState::Queued,
        worker_id: String::new(),
        board_id: String::new(),
        instance_id: String::new(),
        submitted_at: now(),
        started_at: None,
        finished_at: None,
        compilation: None,
        evaluation: None,
        error: None,
        logs: String::new(),
        assignment_id: None,
        attempt_id: None,
        lease_id: None,
    }
}
#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);
impl ApiError {
    pub fn bad(e: impl std::fmt::Display) -> Self {
        Self(StatusCode::BAD_REQUEST, e.to_string())
    }
    pub fn conflict(e: impl std::fmt::Display) -> Self {
        Self(StatusCode::CONFLICT, e.to_string())
    }
    pub fn missing() -> Self {
        Self(StatusCode::NOT_FOUND, "not found".into())
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}

/// One atomic control-state snapshot per service. SQLite WAL + FULL sync; no process/network IO
/// inside transactions. Blocking database work always runs off the Tokio executor.
type StoreObserver<T> = Arc<dyn Fn(&T) + Send + Sync>;
pub struct Store<T> {
    connection: Arc<Mutex<rusqlite::Connection>>,
    marker: std::marker::PhantomData<T>,
    observer: Option<StoreObserver<T>>,
}
impl<T> Clone for Store<T> {
    fn clone(&self) -> Self {
        Self {
            connection: self.connection.clone(),
            marker: std::marker::PhantomData,
            observer: self.observer.clone(),
        }
    }
}
impl<T: Default + Serialize + DeserializeOwned + Send + 'static> Store<T> {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let c = rusqlite::Connection::open(path)?;
        c.busy_timeout(std::time::Duration::from_secs(5))?;
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE IF NOT EXISTS control_state (id INTEGER PRIMARY KEY CHECK(id=1), body TEXT NOT NULL);")?;
        c.execute(
            "INSERT OR IGNORE INTO control_state VALUES(1,?1)",
            [serde_json::to_string(&T::default())?],
        )?;
        Ok(Self {
            connection: Arc::new(Mutex::new(c)),
            marker: std::marker::PhantomData,
            observer: None,
        })
    }
    /// Publish an initial projection and then only committed mutations, in commit order.
    pub fn with_observer(mut self, observer: impl Fn(&T) + Send + Sync + 'static) -> Result<Self> {
        let body: String = self.connection.lock().unwrap().query_row(
            "SELECT body FROM control_state WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        observer(&serde_json::from_str(&body)?);
        self.observer = Some(Arc::new(observer));
        Ok(self)
    }
    pub async fn tx<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut T) -> Result<R, ApiError> + Send + 'static,
    ) -> Result<R, ApiError> {
        let connection = self.connection.clone();
        let observer = self.observer.clone();
        tokio::task::spawn_blocking(move || {
            let mut c = connection
                .lock()
                .map_err(|_| anyhow::anyhow!("database poisoned"))?;
            let tx = c.transaction().map_err(anyhow::Error::from)?;
            let body: String = tx
                .query_row("SELECT body FROM control_state WHERE id=1", [], |r| {
                    r.get(0)
                })
                .map_err(anyhow::Error::from)?;
            let mut state: T = serde_json::from_str(&body).map_err(anyhow::Error::from)?;
            let result = f(&mut state)?;
            let next = serde_json::to_string(&state).map_err(anyhow::Error::from)?;
            let changed = next != body;
            if changed {
                tx.execute("UPDATE control_state SET body=?1 WHERE id=1", [next])
                    .map_err(anyhow::Error::from)?;
            }
            tx.commit().map_err(anyhow::Error::from)?;
            if changed && let Some(observer) = observer {
                observer(&state);
            }
            Ok(result)
        })
        .await
        .map_err(anyhow::Error::from)?
    }
}
pub fn validate_request(request: &JobRequest) -> Result<()> {
    validate("JobRequest", &serde_json::to_value(request)?)?;
    ensure!(
        serde_json::to_vec(request)?.len() <= 2 * 1024 * 1024,
        "request exceeds 2 MiB UTF-8"
    );
    ensure!(
        request
            .source
            .as_ref()
            .is_none_or(|s| s.len() <= 1024 * 1024),
        "source exceeds 1 MiB UTF-8"
    );
    let size = request
        .shape
        .iter()
        .try_fold(1i64, |n, x| n.checked_mul(*x));
    ensure!(
        size.is_some_and(|n| n <= 16_777_216),
        "total tensor elements exceed 16777216"
    );
    // Rank constraints come from the op contract, so they belong to every
    // runtime rather than to any one of them. Checking them here means a new
    // provider cannot forget to call something like this.
    //
    // T12 / D-T20（契约 1.5.0）：mm 允许 rank 2 [M,K]（A=[M,K]、B=[K,K]、C=[M,K]）
    // 与 rank 3 [M,K,N]（A=[M,K]、B=[K,N]、C=[M,N]）；wire 的 shape 本就允许 1–6 维，
    // 这里只改 op 契约。mv 仍只允许 rank 2。
    match request.op.as_str() {
        "mm" => ensure!(
            matches!(request.shape.len(), 2 | 3),
            "mm requires rank 2 [M,K] or rank 3 [M,K,N]"
        ),
        "mv" => ensure!(request.shape.len() == 2, "mv requires rank 2"),
        "conv2d" => ensure!(request.shape.len() == 4, "conv2d requires NCHW"),
        _ => {}
    }
    Ok(())
}

/// 历史 backend 值。PLAN v3 §9.1 方案 B：k1/k3 保留为历史值，序列化逐字节不变；
/// 新芯片用 <vendor>-<chip>（如 zhihe-a210 / sophgo-sg2044），加芯片零 wire 改动。
pub const HISTORICAL_K1: &str = "k1";
pub const HISTORICAL_K3: &str = "k3";

/// Runtime ids。D4：一次切换（`spacemit-ep`→`llvm`、`spacemit-triton`→`triton`），
/// 不保留别名、不双读、不迁移历史（PLAN v3 §9.2 Track C）。
pub const RUNTIME_LLVM: &str = "llvm";
pub const RUNTIME_TRITON: &str = "triton";

/// Split `id@major.minor[.patch]` into its halves. The version half is a pin,
/// not part of the runtime identity.
pub fn split_runtime_ref(value: &str) -> (&str, Option<&str>) {
    match value.split_once('@') {
        Some((id, version)) => (id, Some(version)),
        None => (value, None),
    }
}
pub fn version_matches(declared: &str, wanted: Option<&str>) -> bool {
    match wanted {
        None => true,
        Some(want) if want.matches('.').count() == 2 => declared == want,
        Some(want) => declared == want || declared.starts_with(&format!("{want}.")),
    }
}
/// The runtime a request asks for, before any worker is consulted.
///
/// 契约 1.5.0（T12 / D-T15）：`JobRequest.runtime` 必填，**没有 backend 默认 runtime 的
/// 兜底**。缺 runtime 的请求在 schema 校验处就被拒绝（`validate` / `validate_request` /
/// `decode` → 400），所以这里返回 `None` 只是防御：准入与路由都不再推断 runtime。
pub fn runtime_ref(request: &JobRequest) -> Option<&str> {
    request.runtime.as_deref()
}
/// A source kind is optional on the wire; it falls back to the runtime's first
/// declared kind. C4 removed the implementation fallback (the axis is gone).
pub fn source_kind_of(request: &JobRequest, runtime: Option<&RuntimeDecl>) -> Option<SourceKind> {
    request
        .source_kind
        .clone()
        .or_else(|| runtime.and_then(|r| r.source_kinds.first().cloned()))
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub runtime: String,
    pub version: String,
    pub context: Option<String>,
}
/// Admission over declarations only: no probing, no inference at all. Returns the
/// slot the request lands in.
///
/// 契约 1.5.0：请求必须显式声明 runtime（没有 backend 默认 runtime，也不跨 runtime 推断）；
/// 没有任何 `runtimes[]` 声明的旧 worker 一律 `RuntimeNotInstalled`（必须升级）。
pub fn admit(worker: &WorkerRegistration, request: &JobRequest) -> Result<Placement, RejectReason> {
    if worker.backend != request.backend {
        return Err(RejectReason::BackendMismatch);
    }
    if !worker.kinds.contains(&request.kind) {
        return Err(RejectReason::KindUnsupported);
    }
    let runtimes = worker
        .runtimes
        .as_ref()
        .filter(|runtimes| !runtimes.is_empty())
        .ok_or(RejectReason::RuntimeNotInstalled)?;
    // 缺 runtime 的请求在 schema 校验处已被拒绝；真到这里也只按"没有可放置的 runtime"拒绝。
    let selected = runtime_ref(request).ok_or(RejectReason::RuntimeNotInstalled)?;
    let (id, wanted) = split_runtime_ref(selected);
    if !runtimes.iter().any(|r| r.id == id) {
        return Err(RejectReason::RuntimeNotInstalled);
    }
    let Some(declared) = runtimes
        .iter()
        .find(|r| r.id == id && version_matches(&r.version, wanted))
    else {
        return Err(RejectReason::VersionPinnedMissing);
    };
    if !declared.ready {
        return Err(RejectReason::RuntimeNotReady);
    }
    if let Some(kind) = source_kind_of(request, Some(declared))
        && !declared.source_kinds.contains(&kind)
    {
        return Err(RejectReason::SourceKindUnsupported);
    }
    if !declared.ops.contains(&request.op) {
        return Err(RejectReason::OpUnsupported);
    }
    if !declared
        .dtypes
        .iter()
        .any(|dtype| dtype.as_str() == request.dtype.as_str())
    {
        return Err(RejectReason::DtypeUnsupported);
    }
    let context = worker.slots.as_ref().and_then(|slots| {
        slots
            .iter()
            .find(|slot| slot.runtime == declared.id)
            .map(|slot| slot.context.clone())
    });
    Ok(Placement {
        runtime: declared.id.clone(),
        version: declared.version.clone(),
        context,
    })
}
/// Shared by direct admission and the manager's push/pull scheduler.
///
/// 契约 1.5.0（D-T15）：只有声明了 `runtimes[]` 的 worker 才可能被调度。旧 worker 的
/// "隐式默认 runtime"路径已删除——它必须升级为声明 `runtimes[]`，否则
/// `worker_supports_request` 一律 false（[`admit`] 返回 `RuntimeNotInstalled`）。
pub fn worker_supports_request(worker: &WorkerRegistration, request: &JobRequest) -> bool {
    admit(worker, request).is_ok()
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Rank comes from the op contract, so every runtime inherits it here rather
    /// than repeating a check of its own. A provider that forgets to validate is
    /// the failure mode this prevents: `mm` with a rank-1 shape would reach the
    /// kernel and fail there instead of being rejected at admission.
    #[test]
    fn validate_request_enforces_the_op_rank() {
        let mut request: JobRequest =
            serde_json::from_str(include_str!("../examples/job.json")).unwrap();
        request.shape = vec![2, 3];
        request.op = "add".into();
        validate_request(&request).unwrap();

        // T12 / D-T20：mm 允许 rank 2 [M,K] 与 rank 3 [M,K,N]（rank 1/4 仍拒绝）。
        request.op = "mm".into();
        request.shape = vec![4];
        let error = validate_request(&request).unwrap_err().to_string();
        assert!(
            error.contains("rank 2") && error.contains("rank 3"),
            "{error}"
        );
        request.shape = vec![2, 3];
        validate_request(&request).unwrap();
        request.shape = vec![15, 160, 1024];
        validate_request(&request).unwrap();
        request.shape = vec![2, 3, 4, 5];
        assert!(validate_request(&request).is_err());

        // mv 仍只允许 rank 2。
        request.op = "mv".into();
        request.shape = vec![4];
        let error = validate_request(&request).unwrap_err().to_string();
        assert!(error.contains("rank 2"), "{error}");
        request.shape = vec![2, 3];
        validate_request(&request).unwrap();
        request.shape = vec![2, 3, 4];
        let error = validate_request(&request).unwrap_err().to_string();
        assert!(error.contains("rank 2"), "{error}");

        request.op = "conv2d".into();
        request.shape = vec![2, 3];
        let error = validate_request(&request).unwrap_err().to_string();
        assert!(error.contains("NCHW"), "{error}");
        request.shape = vec![1, 3, 8, 8];
        validate_request(&request).unwrap();
    }

    /// 契约 1.5.0（D-T15）：`JobRequest.runtime` 必填，没有 backend 默认 runtime 兜底。
    #[test]
    fn requests_must_declare_their_runtime() {
        let mut value: Value = serde_json::from_str(include_str!("../examples/job.json")).unwrap();
        value.as_object_mut().unwrap().remove("runtime");
        let error = validate("JobRequest", &value).unwrap_err().to_string();
        assert!(error.contains("runtime"), "{error}");
        // Rust 侧仍能反序列化（Store 里 1.4.0 的旧记录），但校验必然失败 → 400。
        let request: JobRequest = serde_json::from_value(value).unwrap();
        assert!(validate_request(&request).is_err());
        assert_eq!(runtime_ref(&request), None);
        // 显式声明后恢复正常。
        let mut request = request;
        request.runtime = Some(RUNTIME_TRITON.to_string());
        validate_request(&request).unwrap();
        assert_eq!(runtime_ref(&request), Some(RUNTIME_TRITON));
    }

    #[test]
    fn contract_examples_and_unknown_fields() {
        let good: Value = serde_json::from_str(include_str!("../examples/job.json")).unwrap();
        validate("JobRequest", &good).unwrap();
        assert!(
            validate(
                "JobRequest",
                &serde_json::from_str(include_str!("../examples/invalid-job.json")).unwrap()
            )
            .is_err()
        );
        let mut unknown = good.clone();
        unknown["token"] = json!("removed");
        assert!(validate("JobRequest", &unknown).is_err());
        let dto: JobRequest = serde_json::from_value(good.clone()).unwrap();
        assert_eq!(serde_json::to_value(dto).unwrap(), good);
    }
    #[test]
    fn hardware_metrics_keep_explicit_nulls_and_stay_optional_on_phases() {
        let value: Value = serde_json::from_str(include_str!("../examples/hardware.json")).unwrap();
        validate("HardwareMetrics", &value).unwrap();
        let hardware: HardwareMetrics = serde_json::from_value(value.clone()).unwrap();
        // Required-but-nullable fields round-trip as explicit nulls, so "no counter"
        // never collapses into a missing key on the wire.
        assert_eq!(serde_json::to_value(&hardware).unwrap(), value);
        assert!(
            hardware
                .counters
                .iter()
                .all(|c| c.supported || c.value.is_none()),
            "unsupported units must not carry a value"
        );
        // A counter without `supported` is not representable: silent defaults would
        // reopen the "missing counter looks like zero" hole this schema exists for.
        let mut broken = value.clone();
        broken["counters"][0]
            .as_object_mut()
            .unwrap()
            .remove("supported");
        assert!(validate("HardwareMetrics", &broken).is_err());
        // Old workers omit hardware entirely; new ones attach it. Both are valid.
        let bare = json!({"status":"passed","details":{"correct":true},"artifacts":[]});
        validate("PhaseResult", &bare).unwrap();
        let mut stamped = bare.clone();
        stamped["hardware"] = value;
        validate("PhaseResult", &stamped).unwrap();
        let phase: PhaseResult = serde_json::from_value(stamped).unwrap();
        assert!(phase.hardware.is_some_and(|h| h.derived.ipc == Some(0.7)));
        assert!(
            !serde_json::to_value(serde_json::from_value::<PhaseResult>(bare).unwrap())
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("hardware"),
            "an uncollected phase must not invent a null hardware key"
        );
    }
    #[test]
    fn leaderboard_metric_selects_a_sort_key_and_defaults_to_latency() {
        let bare: LeaderboardQuery = serde_json::from_value(json!({})).unwrap();
        assert!(bare.metric.is_none());
        let ipc: LeaderboardQuery = serde_json::from_value(json!({"metric":"ipc"})).unwrap();
        assert_eq!(ipc.metric, Some(LeaderboardQueryMetric::Ipc));
        assert!(validate("LeaderboardQuery", &json!({"metric":"cycles"})).is_err());
    }
    #[test]
    fn canonical_digest_is_order_independent() {
        assert_eq!(
            digest(&json!({"a":1,"b":{"x":2,"y":3}})),
            digest(&json!({"b":{"y":3,"x":2},"a":1}))
        );
        assert_eq!(
            digest(&json!({"small":1e-7})),
            crate::json::spec_digest(&json!({"small":1e-7}))
        );
    }
    #[test]
    fn implementation_is_independent_of_hardware_and_optional() {
        for example in [
            include_str!("../examples/k3-native-c.json"),
            include_str!("../examples/k1-triton.json"),
        ] {
            let value: Value = serde_json::from_str(example).unwrap();
            validate("JobRequest", &value).unwrap();
            let request: JobRequest = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(request).unwrap(), value);
        }
        let mut value: Value = serde_json::from_str(include_str!("../examples/job.json")).unwrap();
        validate("JobRequest", &value).unwrap();
        // 契约 1.5.0：runtime 必填，省缺直接被 schema 拒绝（不再有 backend 默认 runtime）。
        let mut without_runtime = value.clone();
        without_runtime.as_object_mut().unwrap().remove("runtime");
        assert!(
            validate("JobRequest", &without_runtime).is_err(),
            "runtime must be required after 1.5.0"
        );
        // C4 删除的 implementation 字段现在是未知属性，必须被 schema 拒绝。
        value["implementation"] = json!("native-c");
        assert!(
            validate("JobRequest", &value).is_err(),
            "implementation must be rejected after C4"
        );
        value.as_object_mut().unwrap().remove("implementation");
        for invalid in [json!("LLVM"), json!(" llvm"), json!(""), json!(null)] {
            value["runtime"] = invalid;
            assert!(validate("JobRequest", &value).is_err());
        }
    }
    #[test]
    fn capabilities_match_runtime_op_and_dtype_without_inference() {
        // C4：能力只来自 runtimes[] 声明（不再有 implementation 轴），
        // 且不跨 runtime 推断——请求没声明的 runtime 一律拒绝。
        for (hardware, runtime_id) in [
            (HISTORICAL_K1.to_string(), RUNTIME_LLVM),
            (HISTORICAL_K3.to_string(), RUNTIME_TRITON),
        ] {
            let mut request: JobRequest =
                serde_json::from_str(include_str!("../examples/job.json")).unwrap();
            request.backend = hardware.clone();
            let mut worker: WorkerRegistration =
                serde_json::from_str(include_str!("../examples/worker.json")).unwrap();
            worker.backend = hardware.clone();
            worker.kinds = vec![request.kind.clone()];
            request.runtime = Some(format!("{runtime_id}@0.2"));
            worker.runtimes = Some(vec![
                serde_json::from_value(json!({
                    "id": runtime_id,
                    "version": "0.2.0",
                    "source_kinds": ["c"],
                    "entry": {"symbol": "candidate", "abi": "c"},
                    "ops": ["add"],
                    "dtypes": ["float32"],
                    "ready": true
                }))
                .unwrap(),
            ]);
            worker.slots = None;
            assert!(worker_supports_request(&worker, &request));
            // dtype 不在声明里 → 拒绝
            request.dtype = JobRequestDtype::Float16;
            assert!(!worker_supports_request(&worker, &request));
            // op 不在声明里 → 拒绝
            request.dtype = JobRequestDtype::Float32;
            request.op = "abs".into();
            assert!(!worker_supports_request(&worker, &request));
            // 未 ready → 拒绝
            request.op = "add".into();
            worker.runtimes.as_mut().unwrap()[0].ready = false;
            assert!(!worker_supports_request(&worker, &request));
            // 未声明的 runtime id → 拒绝（不跨 runtime 推断）
            worker.runtimes.as_mut().unwrap()[0].ready = true;
            request.runtime = Some("other-runtime".into());
            assert!(!worker_supports_request(&worker, &request));
        }
    }
    #[test]
    fn identifiers_and_role_references_are_checked() {
        let mut ack = serde_json::json!({"worker_id":"worker","instance_id":id(),"lease_id":id(),"worker_job_id":id()});
        validate("Ack", &ack).unwrap();
        ack["instance_id"] = json!("not-a-uuid");
        assert!(validate("Ack", &ack).is_err());
        let spec: Value = serde_json::from_str(SPEC).unwrap();
        let schemas = &spec["components"]["schemas"];
        fn refs(value: &Value, schemas: &Value, seen: &mut usize) {
            match value {
                Value::Object(map) => {
                    if let Some(Value::String(r)) = map.get("$ref") {
                        let name = r
                            .strip_prefix("#/components/schemas/")
                            .unwrap_or_else(|| panic!("non-schema ref {r}"));
                        assert!(schemas.get(name).is_some(), "unresolved {r}");
                        *seen += 1;
                    }
                    for v in map.values() {
                        refs(v, schemas, seen);
                    }
                }
                Value::Array(items) => {
                    for v in items {
                        refs(v, schemas, seen);
                    }
                }
                _ => {}
            }
        }
        let mut seen = 0;
        refs(&spec, schemas, &mut seen);
        assert!(seen > 0, "spec declares no references");
    }
}

#[cfg(test)]
mod runtime_admission {
    use super::*;
    use serde_json::{Value, json};

    fn worker(runtimes: Value, slots: Value) -> WorkerRegistration {
        serde_json::from_value(json!({
            "worker_id": "k3-1",
            "board_id": "K3-1-32G",
            "instance_id": "00000000-0000-0000-0000-000000000001",
            "backend": "k3",
            "kinds": ["func", "correctness", "performance"],
            "delivery": "pull",
            "url": "http://127.0.0.1:18801",
            "capacity": 1,
            "direct_active": 0,
            "ready": true,
            "environment": {},
            "protocol_version": "v0.1.0-alpha.0",
            "contexts": [{"id": "x100", "cpus": "0-7"}, {"id": "a100", "cpus": "8-15", "ai_thread": true}],
            "runtimes": runtimes,
            "slots": slots
        }))
        .unwrap()
    }
    fn decl(id: &str, version: &str, kinds: Value) -> Value {
        json!({
            "id": id,
            "version": version,
            "source_kinds": kinds,
            "entry": {"symbol": "candidate", "abi": "void f(const float*,const float*,float*,int)"},
            "ops": ["add"],
            "dtypes": ["float32"],
            "ready": true
        })
    }
    fn request(runtime: Option<&str>, source_kind: Option<&str>) -> JobRequest {
        let mut request: JobRequest = serde_json::from_str(EXAMPLE_JOB).unwrap();
        request.runtime = runtime.map(str::to_string);
        request.source_kind = source_kind.map(|kind| match kind {
            "c" => SourceKind::C,
            "python" => SourceKind::Python,
            "triton" => SourceKind::Triton,
            _ => SourceKind::Mlir,
        });
        request
    }

    #[test]
    fn runtime_ref_requires_an_explicit_runtime() {
        // 契约 1.5.0（D-T15）删除了 backend 默认 runtime：runtime_ref 只回显请求声明的值，
        // 省缺时返回 None（schema 校验会更早拒绝这种请求）。版本钉仍然只影响版本匹配。
        assert_eq!(
            runtime_ref(&request(Some("llvm"), None)),
            Some(RUNTIME_LLVM)
        );
        assert_eq!(
            runtime_ref(&request(Some("triton@0.3"), None)),
            Some("triton@0.3")
        );
        assert_eq!(runtime_ref(&request(None, None)), None);
        assert_eq!(split_runtime_ref("triton@0.3"), ("triton", Some("0.3")));
        assert!(version_matches("0.3.1", Some("0.3")));
        assert!(version_matches("0.3.1", Some("0.3.1")));
        assert!(!version_matches("0.3.1", Some("0.4")));
    }

    #[test]
    fn admission_resolves_runtime_and_slot() {
        let worker = worker(
            json!([
                decl("llvm", "0.2.0", json!(["c"])),
                decl("triton", "0.3.1", json!(["python", "triton"]))
            ]),
            json!([{"context": "x100", "runtime": "llvm", "capacity": 1}, {"context": "a100", "runtime": "triton", "capacity": 1}]),
        );
        let placement = admit(&worker, &request(Some("triton@0.3"), None)).unwrap();
        assert_eq!(placement.runtime, "triton");
        assert_eq!(placement.version, "0.3.1");
        assert_eq!(placement.context.as_deref(), Some("a100"));
    }

    #[test]
    fn admission_rejections_are_specific() {
        let worker = worker(json!([decl("llvm", "0.2.0", json!(["c"]))]), json!([]));
        // 没有声明 runtime 的请求不会被推断到任何 runtime（1.5.0）。
        assert_eq!(
            admit(&worker, &request(None, None)).unwrap_err(),
            RejectReason::RuntimeNotInstalled
        );
        assert_eq!(
            admit(&worker, &request(Some("triton"), None)).unwrap_err(),
            RejectReason::RuntimeNotInstalled
        );
        assert_eq!(
            admit(&worker, &request(Some("llvm@9.9"), None)).unwrap_err(),
            RejectReason::VersionPinnedMissing
        );
        assert_eq!(
            admit(&worker, &request(Some("llvm"), Some("python"))).unwrap_err(),
            RejectReason::SourceKindUnsupported
        );
        let mut unsupported = request(Some("llvm"), None);
        unsupported.dtype = JobRequestDtype::Float16;
        assert_eq!(
            admit(&worker, &unsupported).unwrap_err(),
            RejectReason::DtypeUnsupported
        );
        let mut wrong_board = request(Some("llvm"), None);
        wrong_board.backend = HISTORICAL_K1.to_string();
        assert_eq!(
            admit(&worker, &wrong_board).unwrap_err(),
            RejectReason::BackendMismatch
        );
    }

    #[test]
    fn workers_without_runtimes_are_no_longer_supported() {
        // 契约 1.5.0（D-T15）：隐式默认 runtime 路径已删除。没有 runtimes[] 声明的旧 worker
        // 必须升级为声明 runtimes[]，否则一律不被调度（即使它 environment 顶层报了 ops/dtypes，
        // 也即使请求显式点名了历史上 k3 的默认 runtime）。
        let legacy = worker(Value::Null, Value::Null);
        let mut legacy = serde_json::to_value(&legacy).unwrap();
        legacy.as_object_mut().unwrap().remove("runtimes");
        legacy.as_object_mut().unwrap().remove("slots");
        legacy["environment"] = json!({"ops": ["add"], "dtypes": ["float32"]});
        let legacy: WorkerRegistration = serde_json::from_value(legacy).unwrap();
        assert!(!worker_supports_request(&legacy, &request(None, None)));
        assert!(!worker_supports_request(
            &legacy,
            &request(Some(RUNTIME_TRITON), None)
        ));
        assert!(!worker_supports_request(
            &legacy,
            &request(Some(RUNTIME_LLVM), None)
        ));
        // 升级为声明 runtimes[] 之后同一个请求立刻可调度。
        let upgraded = worker(
            json!([decl(RUNTIME_TRITON, "0.3.1", json!(["c"]))]),
            json!([]),
        );
        assert!(worker_supports_request(
            &upgraded,
            &request(Some(RUNTIME_TRITON), None)
        ));
    }
}
