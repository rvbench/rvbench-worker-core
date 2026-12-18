//! 执行面：单写者状态机、准入、outbox 与启动恢复。
//!
//! 从旧 worker 的 `lib.rs`（`WorkerData` / `LocalJob` / `admit` / `execute_loop` /
//! `registration` / `slots` / `event` / 重启恢复）逐条迁入；状态迁移、拒绝理由、
//! 幂等键与「终态先落盘、同一事务写 record + outbox」（红线 10）保持原样。
//!
//! 本文件不认识任何厂家：流水线、机器与 provider 都由 [`crate::Pipeline`] 注入。
//! 红线 3：不出现厂家名。
//! 红线 11：只用安全 Rust（PLAN §11）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use rvbench_runtime_interface::{artifact, failure_phase};
use rvbench_worker_contract::console::{Console, timestamp};
use rvbench_worker_contract::{
    ApiError, Assignment, BackendId, ClaimRequest, DeliveryMode, ExecutionContext, JobEvent,
    JobKind, JobRecord, JobRecordPhaseTimingsSeconds, JobState, ObservabilityRegistration,
    ObservedWorker, PhaseResult, PhaseStatus, RuntimeDecl, SlotDecl, Store, WorkerRegistration,
    WorkerRegistrationEnvironment, WorkerRegistrationProtocolVersion, WorkerSubmission, digest, id,
    now, record, seconds, terminal, worker_supports_request,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::flags::{FlagKey, Flags, Source};
use crate::http::SharedFlags;
use crate::pipeline::{FailureStage, JobFailure, Pipeline};

/// 持久化的控制状态：作业表 + 待上报 outbox + 未消费的 claim 回执。
///
/// 三者必须在同一个事务里推进：终态先落盘，再从 outbox 上报（红线 10）。
#[derive(Default, Serialize, Deserialize)]
pub struct WorkerData {
    pub jobs: BTreeMap<String, LocalJob>,
    pub outbox: BTreeMap<String, JobEvent>,
    pub claim: Option<ClaimRequest>,
}

/// 一个作业的本地状态：record + 来自 manager 的 assignment（如果有）+ 是否已 ack。
#[derive(Clone, Serialize, Deserialize)]
pub struct LocalJob {
    pub record: JobRecord,
    pub assignment: Option<Assignment>,
    pub acknowledged: bool,
}

/// 执行面限额，全部来自 flag 注册表（PLAN v3 §8.3）。
#[derive(Clone, Copy, Debug)]
pub struct ExecutionLimits {
    /// 每个 (runtime, context) 槽位的并发声明值（`worker.capacity`）。
    pub capacity: i64,
    /// 直连队列上限（`executor.max_direct_queue`），旧实现硬编码 32。
    pub max_direct_queue: i64,
    /// stderr 尾部保留字符数（`log.stderr_tail_chars`），0 表示不保留。
    pub stderr_tail_chars: usize,
    /// 是否接受直连提交（`executor.accept_direct`）。
    pub accept_direct: bool,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            capacity: 1,
            max_direct_queue: 32,
            stderr_tail_chars: 8000,
            accept_direct: true,
        }
    }
}

impl ExecutionLimits {
    /// 从已解析的 flag 集合构造。
    ///
    /// `capacity` 是旧 `EngineConfig.capacity` 的兼容值：只有 `worker.capacity` 仍处于
    /// 编译期默认层（来源 `default`）时才使用它，显式配置的 flag 优先。
    pub fn from_flags(flags: &Flags, capacity: i64) -> Self {
        let capacity_flag = flags.get(FlagKey::Capacity);
        let capacity = match capacity_flag.source() {
            Source::Default => capacity,
            Source::Config | Source::Runtime => capacity_flag.as_i64().unwrap_or(capacity),
        };
        Self {
            capacity: capacity.max(1),
            max_direct_queue: flags
                .get(FlagKey::MaxDirectQueue)
                .as_i64()
                .unwrap_or(32)
                .max(1),
            stderr_tail_chars: flags
                .get(FlagKey::StderrTailChars)
                .as_i64()
                .unwrap_or(8000)
                .max(0) as usize,
            accept_direct: flags.get(FlagKey::AcceptDirect).as_bool().unwrap_or(true),
        }
    }
}

/// 装配期固定的 worker 身份；`/capabilities` 的其余部分每次现算。
#[derive(Clone, Debug)]
pub struct Identity {
    pub worker_id: String,
    pub board_id: String,
    pub instance_id: String,
    pub backend: BackendId,
    pub kinds: Vec<JobKind>,
    pub delivery: DeliveryMode,
    pub url: String,
    pub environment: WorkerRegistrationEnvironment,
    pub runtimes: Vec<RuntimeDecl>,
    pub contexts: Option<Vec<ExecutionContext>>,
    pub observability: Option<ObservabilityRegistration>,
}

/// 一个 slot = 一个 (runtime, context) 对；容量来自 `worker.capacity`。
pub fn slots(
    runtimes: &[RuntimeDecl],
    contexts: &[ExecutionContext],
    capacity: i64,
) -> Vec<SlotDecl> {
    runtimes
        .iter()
        .flat_map(|runtime| {
            contexts.iter().map(move |context| SlotDecl {
                runtime: runtime.id.clone(),
                context: context.id.clone(),
                capacity,
            })
        })
        .collect()
}

/// 身份的静态投影（`direct_active` 置 0）；需要现值的调用方用 `Executor::registration`。
pub fn registration(identity: &Identity, limits: &ExecutionLimits) -> WorkerRegistration {
    WorkerRegistration {
        backend: identity.backend.clone(),
        board_id: identity.board_id.clone(),
        capacity: limits.capacity,
        contexts: identity.contexts.clone(),
        delivery: identity.delivery.clone(),
        direct_active: 0,
        environment: identity.environment.clone(),
        instance_id: identity.instance_id.clone(),
        kinds: identity.kinds.clone(),
        observability: identity.observability.clone(),
        protocol_version: WorkerRegistrationProtocolVersion::VariantV010Alpha0,
        ready: true,
        runtimes: Some(identity.runtimes.clone()),
        slots: Some(slots(
            &identity.runtimes,
            identity.contexts.as_deref().unwrap_or_default(),
            limits.capacity,
        )),
        url: identity.url.clone(),
        worker_id: identity.worker_id.clone(),
    }
}

/// 一条 assignment 的终态事件；`event_id` 按 attempt 幂等，manager 收到重复也不会丢。
pub fn event(assignment: &Assignment, record: &JobRecord) -> JobEvent {
    JobEvent {
        assignment: assignment.clone(),
        event_id: format!("{}:terminal", assignment.attempt_id),
        event_seq: 1,
        record: record.clone(),
    }
}

/// 把 `Store` 的提交后投影推给 `Console`（旧 `lib.rs:144-149`）。
///
/// 观察者在每次成功提交后、按提交顺序调用一次；启动时也会用它发布初始快照。
pub fn with_console_observer(
    store: Store<WorkerData>,
    console: Arc<Console>,
    base: WorkerRegistration,
) -> Result<Store<WorkerData>, ApiError> {
    store
        .with_observer(move |state| {
            let mut info = base.clone();
            info.direct_active = state
                .jobs
                .values()
                .filter(|job| job.assignment.is_none() && !terminal(&job.record.state))
                .count() as i64;
            let worker = ObservedWorker {
                acknowledged: 0,
                drained: false,
                last_seen: seconds(),
                online: true,
                pending_ack: 0,
                uncertain: 0,
                worker: info,
            };
            let oldest = state
                .outbox
                .values()
                .filter_map(|event| event.record.finished_at.as_deref().and_then(timestamp))
                .reduce(f64::min)
                .unwrap_or(0.);
            console.update(
                state
                    .jobs
                    .values()
                    .map(|job| {
                        (
                            &job.record,
                            if job.assignment.is_some() {
                                "managed"
                            } else {
                                "direct"
                            },
                        )
                    })
                    .collect(),
                vec![worker],
                vec![],
                state.outbox.len(),
                oldest,
            );
        })
        .map_err(|error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

/// 厂家无关的执行器：唯一写者，持有 `Store`、控制台投影、流水线与身份。
pub struct Executor {
    data_dir: PathBuf,
    store: Store<WorkerData>,
    console: Arc<Console>,
    pipeline: Arc<Pipeline>,
    identity: Identity,
    limits: ExecutionLimits,
    flags: Option<SharedFlags>,
}

impl Executor {
    pub fn new(
        data_dir: PathBuf,
        store: Store<WorkerData>,
        console: Arc<Console>,
        pipeline: Arc<Pipeline>,
        identity: Identity,
        limits: ExecutionLimits,
    ) -> Self {
        Self {
            data_dir,
            store,
            console,
            pipeline,
            identity,
            limits,
            flags: None,
        }
    }

    /// 绑定与 `/flags` HTTP 路由共享的 `SharedFlags`，使 runtime 类 flag
    /// （`executor.accept_direct` / `log.stderr_tail_chars`）在运行期即时热生效。
    pub fn with_flags(mut self, flags: SharedFlags) -> Self {
        self.flags = Some(flags);
        self
    }

    pub fn data_dir(&self) -> &PathBuf {
        &self.data_dir
    }

    pub fn console(&self) -> Arc<Console> {
        self.console.clone()
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// 当前生效的执行限额：restart 类维持装配期快照，runtime 类实时读取 `SharedFlags`。
    pub fn limits(&self) -> ExecutionLimits {
        let mut current = self.limits;
        if let Some(shared) = &self.flags {
            let guard = shared
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            current.accept_direct = guard
                .get(FlagKey::AcceptDirect)
                .as_bool()
                .unwrap_or(current.accept_direct);
            current.stderr_tail_chars = guard
                .get(FlagKey::StderrTailChars)
                .as_i64()
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(current.stderr_tail_chars);
        }
        current
    }

    /// 实时读取 `executor.accept_direct`（runtime 热更新 flag）。
    pub fn accept_direct(&self) -> bool {
        self.limits().accept_direct
    }

    /// 实时读取 `log.stderr_tail_chars`（runtime 热更新 flag）。
    pub fn stderr_tail_chars(&self) -> usize {
        self.limits().stderr_tail_chars
    }

    /// 声明用的 slot 列表（每次现算，容量取 effective flag）。
    pub fn slots(&self) -> Vec<SlotDecl> {
        slots(
            &self.identity.runtimes,
            self.identity.contexts.as_deref().unwrap_or_default(),
            self.limits.capacity,
        )
    }

    /// 静态注册信息（`direct_active` 为 0）；`/capabilities` 用 `registration`。
    pub fn base_registration(&self) -> WorkerRegistration {
        registration(&self.identity, &self.limits)
    }

    /// `/capabilities` 用的注册信息：`direct_active` 每次从 store 现算。
    pub async fn registration(&self) -> Result<WorkerRegistration, ApiError> {
        let mut info = self.base_registration();
        info.direct_active = self
            .store
            .tx(|state| {
                Ok(state
                    .jobs
                    .values()
                    .filter(|job| job.assignment.is_none() && !terminal(&job.record.state))
                    .count() as i64)
            })
            .await?;
        Ok(info)
    }

    /// 启动恢复：非终态作业一律置 Failed 并补一条 outbox 事件（旧 `lib.rs:150-179`）。
    ///
    /// 不在重启后静默重跑一个 attempt：systemd KillMode 会清掉执行 cgroup，
    /// 保留失败证据比"看起来跑完了"重要。
    pub async fn restore_after_restart(&self) -> Result<(), ApiError> {
        self.store
            .tx(|state| {
                let ids: Vec<String> = state
                    .jobs
                    .iter()
                    .filter(|(_, job)| !terminal(&job.record.state))
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in ids {
                    let job = state.jobs.get_mut(&id).expect("id collected from jobs");
                    job.record.state = JobState::Failed;
                    job.record.error = Some(
                        "worker restarted; execution was interrupted, manual resubmission required"
                            .into(),
                    );
                    job.record.finished_at = Some(now());
                    if let Some(assignment) = &job.assignment {
                        let event = event(assignment, &job.record);
                        state.outbox.insert(event.event_id.clone(), event);
                    }
                }
                Ok(())
            })
            .await
    }

    /// 直连提交：无效请求直接 400，不消费任何 manager 授权。
    pub async fn admit(&self, submission: WorkerSubmission) -> Result<JobRecord, ApiError> {
        self.admit_inner(submission, false).await
    }

    /// 来自 claim / push 的提交：无效也要落终态 + outbox，不能从 pending claim 无限重放。
    pub async fn admit_claimed(&self, submission: WorkerSubmission) -> Result<JobRecord, ApiError> {
        self.admit_inner(submission, true).await
    }

    async fn admit_inner(
        &self,
        submission: WorkerSubmission,
        claimed: bool,
    ) -> Result<JobRecord, ApiError> {
        let WorkerSubmission {
            request,
            assignment,
        } = submission;
        // 无效直连提交是客户端错误；manager assignment 已经消耗了一个 grant，
        // 必须落一个持久终态而不是被 claim 重放。
        let rejection = if let Err(error) = self.pipeline.supported(&request) {
            Some(error.to_string())
        } else if !worker_supports_request(&self.base_registration(), &request) {
            Some("implementation/op/dtype unavailable on this worker".into())
        } else if !self.identity.kinds.contains(&request.kind) {
            Some("kind not enabled on this worker".into())
        } else {
            None
        };
        if assignment.is_none() {
            if let Some(error) = &rejection {
                return Err(ApiError::bad(error));
            }
            if !self.accept_direct() {
                return Err(ApiError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "direct submissions are disabled (executor.accept_direct=false)".into(),
                ));
            }
        }
        let mut job = record(request);
        job.worker_id = self.identity.worker_id.clone();
        job.board_id = self.identity.board_id.clone();
        job.instance_id = self.identity.instance_id.clone();
        if let Some(assignment) = &assignment {
            if assignment.worker_id != job.worker_id
                || assignment.instance_id != job.instance_id
                || assignment.request_sha256 != digest(&job.request)
                || digest(&assignment.request) != digest(&job.request)
            {
                return Err(ApiError::conflict("assignment identity/digest mismatch"));
            }
            job.job_id = assignment.job_id.clone();
            job.assignment_id = Some(assignment.assignment_id.clone());
            job.attempt_id = Some(assignment.attempt_id.clone());
            job.lease_id = Some(assignment.lease_id.clone());
        }
        let max_direct_queue = self.limits.max_direct_queue;
        let job = self
            .store
            .tx(move |state| {
                if let Some(assignment) = &assignment {
                    if let Some(existing) = state.jobs.values().find(|job| {
                        job.assignment
                            .as_ref()
                            .is_some_and(|known| known.attempt_id == assignment.attempt_id)
                    }) {
                        if digest(&existing.assignment) != digest(&assignment) {
                            return Err(ApiError::conflict(
                                "attempt already belongs to another assignment",
                            ));
                        }
                        if claimed {
                            state.claim = None;
                        }
                        return Ok(existing.record.clone());
                    }
                    if assignment.expires_at < seconds() {
                        return Err(ApiError::conflict("assignment expired before admission"));
                    }
                    if state
                        .jobs
                        .values()
                        .any(|job| job.assignment.is_some() && !terminal(&job.record.state))
                    {
                        return Err(ApiError(
                            StatusCode::TOO_MANY_REQUESTS,
                            "worker occupied".into(),
                        ));
                    }
                } else if let Some(key) = &job.request.client_request_id
                    && let Some(existing) = state.jobs.values().find(|existing| {
                        existing.assignment.is_none()
                            && existing.record.request.client_request_id.as_ref() == Some(key)
                    })
                {
                    if digest(&existing.record.request) != digest(&job.request) {
                        return Err(ApiError::conflict("client_request_id digest mismatch"));
                    }
                    return Ok(existing.record.clone());
                }
                if assignment.is_none()
                    && state
                        .jobs
                        .values()
                        .filter(|job| job.assignment.is_none() && !terminal(&job.record.state))
                        .count() as i64
                        >= max_direct_queue
                {
                    return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "queue full".into()));
                }
                if state.jobs.contains_key(&job.job_id) {
                    return Err(ApiError::conflict("job_id collision"));
                }
                if let Some(error) = rejection {
                    job.state = JobState::Failed;
                    job.finished_at = Some(now());
                    job.error = Some(format!("admission rejected: {error}"));
                    if let Some(assignment) = &assignment {
                        let event = event(assignment, &job);
                        state.outbox.insert(event.event_id.clone(), event);
                    }
                }
                if claimed {
                    // 回执在同一事务里消费：要么排队，要么已落终态；网络错误保留回执。
                    state.claim = None;
                }
                state.jobs.insert(
                    job.job_id.clone(),
                    LocalJob {
                        record: job.clone(),
                        acknowledged: assignment.is_none(),
                        assignment,
                    },
                );
                Ok(job)
            })
            .await?;
        Ok(job)
    }

    /// 单写者执行循环：取最老的 Queued+acked → Running，跑完在同一事务写回 record + outbox。
    pub async fn execute_loop(self: Arc<Self>) {
        loop {
            let next = self
                .store
                .tx(|state| {
                    let key = state
                        .jobs
                        .iter()
                        .filter(|(_, job)| job.record.state == JobState::Queued && job.acknowledged)
                        .min_by_key(|(_, job)| job.record.submitted_at.clone())
                        .map(|(key, _)| key.clone());
                    Ok(key.map(|key| {
                        let job = state.jobs.get_mut(&key).expect("key collected from jobs");
                        job.record.state = JobState::Running;
                        job.record.started_at = Some(now());
                        job.record.clone()
                    }))
                })
                .await;
            let Ok(Some(record)) = next else {
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            };
            let job_id_on_panic = record.job_id.clone();
            let pipeline = self.pipeline.clone();
            let dir = self.data_dir.join("jobs").join(&record.job_id);
            let environment =
                serde_json::to_value(&self.identity.environment).unwrap_or(Value::Null);
            let stderr_tail_chars = self.stderr_tail_chars();
            let finished = tokio::task::spawn_blocking(move || {
                execute_one(
                    pipeline.as_ref(),
                    record,
                    dir,
                    environment,
                    stderr_tail_chars,
                )
            })
            .await;
            let record = match finished {
                Ok(record) => record,
                Err(join_err) => {
                    eprintln!("execute_one panicked for job {job_id_on_panic}: {join_err}");
                    let err_msg = format!("worker execution panicked: {join_err}");
                    let _ = self
                        .store
                        .tx(move |state| {
                            if let Some(job) = state.jobs.get_mut(&job_id_on_panic) {
                                job.record.state = JobState::Failed;
                                job.record.error = Some(err_msg);
                                job.record.finished_at = Some(now());
                                if let Some(assignment) = &job.assignment {
                                    let ev = event(assignment, &job.record);
                                    state.outbox.insert(ev.event_id.clone(), ev);
                                }
                            }
                            Ok(())
                        })
                        .await;
                    continue;
                }
            };
            let result = self
                .store
                .tx(move |state| {
                    let job = state
                        .jobs
                        .get_mut(&record.job_id)
                        .ok_or_else(ApiError::missing)?;
                    job.record = record;
                    if let Some(assignment) = &job.assignment {
                        let event = event(assignment, &job.record);
                        state.outbox.insert(event.event_id.clone(), event);
                    }
                    Ok(())
                })
                .await;
            if let Err(error) = result {
                eprintln!("persist terminal: {}", error.1);
            }
        }
    }

    // --- Control / HTTP 使用的持久化访问器（Control 自己不碰 store） ---

    /// 旧 instance 留下、尚未消费的 claim 回执（重启后要原样重放一次）。
    pub async fn pending_claim(&self) -> Result<Option<ClaimRequest>, ApiError> {
        let instance = self.identity.instance_id.clone();
        self.store
            .tx(move |state| {
                Ok(state
                    .claim
                    .as_ref()
                    .filter(|claim| claim.instance_id != instance)
                    .cloned())
            })
            .await
    }

    /// 取或创建本 instance 的 claim 回执（同一 request_id 重试，不产生第二份回执）。
    pub async fn claim_receipt(&self) -> Result<ClaimRequest, ApiError> {
        let worker_id = self.identity.worker_id.clone();
        let instance_id = self.identity.instance_id.clone();
        self.store
            .tx(move |state| {
                Ok(state
                    .claim
                    .get_or_insert_with(|| ClaimRequest {
                        worker_id,
                        instance_id,
                        request_id: id(),
                        wait_s: 1,
                    })
                    .clone())
            })
            .await
    }

    pub async fn clear_claim(&self) -> Result<(), ApiError> {
        self.store
            .tx(|state| {
                state.claim = None;
                Ok(())
            })
            .await
    }

    /// `recover_claim` 的写回：旧回执对应的 assignment 落一条"中断"终态 + outbox，
    /// 或者（manager 已不认这个回执时）只清回执。
    pub async fn apply_recovered_claim(
        &self,
        assignment: Option<Assignment>,
    ) -> Result<(), ApiError> {
        let board_id = self.identity.board_id.clone();
        self.store
            .tx(move |state| {
                if let Some(assignment) = assignment {
                    if let Some(existing) = state.jobs.get(&assignment.job_id) {
                        if digest(&existing.assignment) != digest(&Some(assignment)) {
                            return Err(ApiError::conflict(
                                "recovered claim collides with local job",
                            ));
                        }
                    } else {
                        let mut record = record(assignment.request.clone());
                        record.job_id = assignment.job_id.clone();
                        record.worker_id = assignment.worker_id.clone();
                        record.instance_id = assignment.instance_id.clone();
                        record.board_id = board_id;
                        record.assignment_id = Some(assignment.assignment_id.clone());
                        record.attempt_id = Some(assignment.attempt_id.clone());
                        record.lease_id = Some(assignment.lease_id.clone());
                        record.state = JobState::Failed;
                        record.finished_at = Some(now());
                        record.error = Some(
                            "worker restarted after claim; interrupted handoff was not executed"
                                .into(),
                        );
                        let event = event(&assignment, &record);
                        state.outbox.insert(event.event_id.clone(), event);
                        state.jobs.insert(
                            record.job_id.clone(),
                            LocalJob {
                                record,
                                assignment: Some(assignment),
                                acknowledged: false,
                            },
                        );
                    }
                }
                state.claim = None;
                Ok(())
            })
            .await
    }

    /// 非终态作业（ack/renew 与 pull claim 的前置判断）。
    pub async fn active_jobs(&self) -> Result<Vec<LocalJob>, ApiError> {
        self.store
            .tx(|state| {
                Ok(state
                    .jobs
                    .values()
                    .filter(|job| !terminal(&job.record.state))
                    .cloned()
                    .collect())
            })
            .await
    }

    pub async fn acknowledge(&self, job_id: &str) -> Result<(), ApiError> {
        let job_id = job_id.to_string();
        self.store
            .tx(move |state| {
                let job = state.jobs.get_mut(&job_id).ok_or_else(ApiError::missing)?;
                job.acknowledged = true;
                Ok(())
            })
            .await
    }

    pub async fn outbox_events(&self) -> Result<Vec<JobEvent>, ApiError> {
        self.store
            .tx(|state| Ok(state.outbox.values().cloned().collect()))
            .await
    }

    pub async fn drop_event(&self, event_id: &str) -> Result<(), ApiError> {
        let event_id = event_id.to_string();
        self.store
            .tx(move |state| {
                state.outbox.remove(&event_id);
                Ok(())
            })
            .await
    }

    // --- HTTP 只读访问器 ---

    pub async fn records(&self) -> Result<Vec<JobRecord>, ApiError> {
        self.store
            .tx(|state| {
                let mut records: Vec<JobRecord> =
                    state.jobs.values().map(|job| job.record.clone()).collect();
                records.sort_by(|a, b| b.submitted_at.cmp(&a.submitted_at));
                records.truncate(100);
                Ok(records)
            })
            .await
    }

    pub async fn record(&self, job_id: &str) -> Result<JobRecord, ApiError> {
        let job_id = job_id.to_string();
        self.store
            .tx(move |state| {
                state
                    .jobs
                    .get(&job_id)
                    .map(|job| job.record.clone())
                    .ok_or_else(ApiError::missing)
            })
            .await
    }

    pub async fn attempt(&self, attempt_id: &str) -> Result<JobRecord, ApiError> {
        let attempt_id = attempt_id.to_string();
        self.store
            .tx(move |state| {
                state
                    .jobs
                    .values()
                    .find(|job| job.record.attempt_id.as_ref() == Some(&attempt_id))
                    .map(|job| job.record.clone())
                    .ok_or_else(ApiError::missing)
            })
            .await
    }

    /// 只有 queued 的直连作业能取消；manager 作业的租约由 manager 回收。
    pub async fn cancel(&self, job_id: &str) -> Result<JobRecord, ApiError> {
        let job_id = job_id.to_string();
        self.store
            .tx(move |state| {
                let job = state.jobs.get_mut(&job_id).ok_or_else(ApiError::missing)?;
                if job.record.state != JobState::Queued || job.assignment.is_some() {
                    return Err(ApiError::conflict(
                        "only queued direct jobs can be canceled",
                    ));
                }
                job.record.state = JobState::Canceled;
                job.record.finished_at = Some(now());
                Ok(job.record.clone())
            })
            .await
    }
}

/// 跑一个作业（在 `spawn_blocking` 里）：
/// build → validate → smoke → measure → perf；写阶段耗时与失败证据（FINAL §7.1）。
///
/// 失败映射（FINAL §7.2）：build 失败 -> compilation Failed；smoke/measure 失败 ->
/// compilation Passed、evaluation Failed；perf 失败只降级 hardware_reason。
fn execute_one(
    pipeline: &Pipeline,
    mut record: JobRecord,
    dir: PathBuf,
    environment: Value,
    stderr_tail_chars: usize,
) -> JobRecord {
    let queue_wait = record
        .started_at
        .as_deref()
        .and_then(timestamp)
        .zip(timestamp(&record.submitted_at))
        .map(|(started, submitted)| (started - submitted).max(0.));
    let mut timings = JobRecordPhaseTimingsSeconds {
        compiler: None,
        evaluator: None,
        queue_wait,
    };
    let mut phase_start = Instant::now();
    let mut func_job = false;
    let mut smoke_seconds = 0.0_f64;
    let outcome: Result<(), JobFailure> = (|| {
        let mut built = pipeline.build(&record.request, &dir)?;
        built.attempt_id = record.attempt_id.clone().unwrap_or_default();
        timings.compiler = Some(phase_start.elapsed().as_secs_f64());
        let compilation = pipeline.compilation_phase(&built).map_err(|error| {
            JobFailure::run(
                crate::pipeline::RunFailureKind::Internal,
                "compilation-phase",
                json!({"error": error.to_string()}),
            )
        })?;
        record.compilation = Some(compilation);

        phase_start = Instant::now();
        // 冒烟：吸收延迟编译 / 首次调用 / 首次分配（FINAL §7.4）。
        let smoke_start = Instant::now();
        let smoke = pipeline.smoke(&built)?;
        smoke_seconds = smoke_start.elapsed().as_secs_f64();
        if built.request.kind == JobKind::Func {
            func_job = true;
            record.evaluation = Some(smoke);
            timings.evaluator = Some(phase_start.elapsed().as_secs_f64());
            return Ok(());
        }
        let mut evaluation = pipeline.measure(&built)?;
        pipeline.perf(&built, &mut evaluation);
        record.evaluation = Some(evaluation);
        timings.evaluator = Some(phase_start.elapsed().as_secs_f64());
        Ok(())
    })();
    record.phase_timings_seconds = Some(timings);
    match outcome {
        Ok(()) => {
            record.state = if record
                .evaluation
                .as_ref()
                .is_some_and(|evaluation| evaluation.status == PhaseStatus::Failed)
            {
                JobState::Failed
            } else {
                JobState::Done
            };
        }
        Err(failure) => {
            let failed =
                failure_phase(failure.failure.clone(), evidence(&dir)).unwrap_or_else(|error| {
                    PhaseResult {
                        status: PhaseStatus::Failed,
                        details: serde_json::from_value(
                            json!({"failure": failure.failure, "error": error.to_string()}),
                        )
                        .expect("object details"),
                        artifacts: Vec::new(),
                        hardware: None,
                    }
                });
            if failure.stage == FailureStage::Build {
                record.compilation = Some(failed);
            } else {
                record.evaluation = Some(failed);
            }
            record.state = if failure.is_timeout() {
                JobState::Timeout
            } else {
                JobState::Failed
            };
            record.error = Some(format!(
                "{} failed: {}",
                match failure.stage {
                    FailureStage::Build => "build",
                    FailureStage::Run => "run",
                },
                failure
            ));
        }
    }
    // L3：build 阶段写在作业根目录的 build.log 归档进 logs/build.log（互不覆盖）。
    crate::pipeline::archive_build_log(&dir);
    // 冒烟墙钟：L1 的 `phase_timings_s.smoke` 用它，不再写死 0.0。
    if smoke_seconds > 0.0
        && let Some(evaluation) = record.evaluation.as_mut()
    {
        evaluation
            .details
            .additional_properties
            .insert("smoke_s".into(), json!(smoke_seconds));
    }
    // L1 / L2：把本次 attempt 投影成 result.json 与 report.json。
    // 这两份是"给机器读的存证"与"给人/Agent 读的报告"，因此先补齐 environment 再落盘。
    if let Some(compilation) = &mut record.compilation {
        compilation
            .details
            .additional_properties
            .entry("environment".into())
            .or_insert_with(|| environment.clone());
    }
    if let Some(evaluation) = &mut record.evaluation {
        evaluation
            .details
            .additional_properties
            .entry("environment".into())
            .or_insert_with(|| environment.clone());
    }
    // evaluation.json 由 **worker** 写（runtime 禁止写，FINAL §5.1/§5.7）。
    if let Some(evaluation) = &record.evaluation {
        let payload = if func_job {
            json!({"smoke": true})
        } else {
            serde_json::to_value(&evaluation.details).unwrap_or(Value::Null)
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
            let _ = std::fs::write(dir.join("evaluation.json"), bytes);
        }
    }
    // 评测阶段的证据必须声明成 phase artifacts。
    //
    // 契约只要求 `PhaseResult.artifacts` 是数组（可以为空），但 Manager 的终态门额外要求
    // non-func 作业的 evaluator 阶段带证据文件。worker 以前一律传 `Vec::new()`，于是终态
    // 事件被 400 拒收：Manager 永远停在 queued 并重派 attempt，worker 侧撞 `job_id
    // collision`，整条链路死锁。这里把已经落盘的证据如实声明出来，不新增任何文件。
    if let Some(evaluation) = record.evaluation.as_mut() {
        for name in [
            "evaluation.json",
            "smoke.json",
            "logs/measure.stdout.log",
            "logs/measure.stderr.log",
            "logs/observe.stdout.log",
            "logs/observe.stderr.log",
        ] {
            if evaluation.artifacts.iter().any(|known| known.path == name) {
                continue;
            }
            if let Ok(found) = artifact(&dir, name) {
                evaluation.artifacts.push(found);
            }
        }
    }
    let stderr = std::fs::read_to_string(dir.join("last-stderr.log")).unwrap_or_default();
    record.logs = tail_chars(&stderr, stderr_tail_chars);
    record.finished_at = Some(now());
    // L1 / L2 落盘放在 finished_at 与证据声明之后，确保 timestamps.finished_at 落盘非 null。
    crate::feedback::write_artifacts(&record, &dir, &environment);
    record
}

/// 失败时保留的 evidence（FINAL §9.3：request/源/harness/两份 JSON/last-*/build.log）。
fn evidence(dir: &std::path::Path) -> Vec<rvbench_worker_contract::Artifact> {
    [
        "request.json",
        "candidate.c",
        "candidate.py",
        "candidate.cpp",
        "harness.c",
        "harness.py",
        "harness.cpp",
        "program.json",
        "compile-manifest.json",
        "build.log",
        "replay.sh",
        "smoke.json",
        "evaluation.json",
        "last-stdout.log",
        "last-stderr.log",
    ]
    .into_iter()
    .filter_map(|name| artifact(dir, name).ok())
    .collect()
}

/// 保留字符串最后 `limit` 个字符（`limit` = 0 时不保留）。
fn tail_chars(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let total = text.chars().count();
    if total <= limit {
        return text.to_string();
    }
    text.chars().skip(total - limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn flags(entries: &[(&str, Value)]) -> Flags {
        let config = crate::flags::FlagsConfig {
            entries: entries
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        };
        Flags::parse(&config, None).expect("test flags must parse")
    }

    #[test]
    fn limits_default_to_the_documented_values() {
        let limits = ExecutionLimits::default();
        assert_eq!(limits.capacity, 1);
        assert_eq!(limits.max_direct_queue, 32);
        assert_eq!(limits.stderr_tail_chars, 8000);
        assert!(limits.accept_direct);
    }

    #[test]
    fn flags_override_the_limits_and_legacy_capacity_still_applies() {
        // No explicit worker.capacity: the legacy EngineConfig value wins over the default.
        let limits = ExecutionLimits::from_flags(&flags(&[]), 4);
        assert_eq!(limits.capacity, 4);
        assert_eq!(limits.max_direct_queue, 32);

        let explicit = flags(&[
            ("worker.capacity", json!(8)),
            ("executor.max_direct_queue", json!(64)),
            ("log.stderr_tail_chars", json!(12)),
            ("executor.accept_direct", json!(false)),
        ]);
        let limits = ExecutionLimits::from_flags(&explicit, 4);
        assert_eq!(limits.capacity, 8);
        assert_eq!(limits.max_direct_queue, 64);
        assert_eq!(limits.stderr_tail_chars, 12);
        assert!(!limits.accept_direct);
    }

    #[test]
    fn tail_chars_keeps_the_last_characters() {
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(tail_chars("abc", 3), "abc");
        assert_eq!(tail_chars("abcdef", 0), "");
        // Character, not byte, boundary: a multi-byte tail must stay valid UTF-8.
        assert_eq!(tail_chars("作业日志", 2), "日志");
        assert_eq!(tail_chars("作业日志", 10), "作业日志");
    }

    #[test]
    fn slots_cover_every_runtime_and_context_pair() {
        let runtimes: Vec<RuntimeDecl> = serde_json::from_value(json!([
            {
                "id": "fake-a", "version": "0.1.0", "source_kinds": ["c"],
                "entry": {"symbol": "candidate", "abi": "c"},
                "ops": ["add"], "dtypes": ["float32"], "ready": true
            },
            {
                "id": "fake-b", "version": "0.2.0", "source_kinds": ["python"],
                "entry": {"symbol": "candidate", "abi": "python"},
                "ops": ["add"], "dtypes": ["float32"], "ready": true
            }
        ]))
        .unwrap();
        let contexts = vec![
            ExecutionContext {
                ai_thread: None,
                cluster: None,
                cpus: Some("0-1".into()),
                id: "ctx-a".into(),
            },
            ExecutionContext {
                ai_thread: None,
                cluster: None,
                cpus: Some("2-3".into()),
                id: "ctx-b".into(),
            },
        ];
        let slots = slots(&runtimes, &contexts, 2);
        assert_eq!(slots.len(), 4);
        for runtime in &runtimes {
            for context in &contexts {
                assert_eq!(
                    slots
                        .iter()
                        .filter(|slot| slot.runtime == runtime.id && slot.context == context.id)
                        .count(),
                    1
                );
            }
        }
        assert!(slots.iter().all(|slot| slot.capacity == 2));
    }
}
