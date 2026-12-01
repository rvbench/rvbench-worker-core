//! 集成测试共享支持：非厂家的 FakeMetal + fake provider + 全量 Worker 装配。
//!
//! 红线 3：本文件不出现任何厂家名；芯片身份全部来自 `metal-interface` 的 FakeMetal。
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use rvbench_metal_interface::testing::FakeMetal;
use rvbench_metal_interface::{CommandHost, Deadline, Invocation};
use rvbench_runtime_interface::{Bench, Prepared, Probe, RuntimeProvider, phase};
use rvbench_worker_contract::{
    Assignment, DeliveryMode, EXAMPLE_JOB, JobKind, JobRecord, JobRequest, KernelImplementation,
    RuntimeDeclDtypesItem, SourceKind, digest, id, seconds, terminal,
};
use rvbench_worker_engine::{EngineConfig, Executor, Worker, WorkerBuilder};
use serde_json::json;

pub const RUNTIME_ID: &str = "fake-runtime";
pub const WORKER_ID: &str = "test-worker";
pub const BOARD_ID: &str = "test-board";

/// 会自我清理的临时 data_dir。
pub struct Scratch(tempfile::TempDir);

impl Scratch {
    pub fn new(label: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("rvbench-engine-w30-{label}-"))
            .tempdir()
            .expect("create scratch dir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// 完整 worker 配置：manager 为 None（独立运行，红线 10），listen 用随机端口。
pub fn test_config(data: &Scratch) -> EngineConfig {
    EngineConfig {
        data_dir: Some(data.path().to_path_buf()),
        listen: Some("127.0.0.1:0".to_string()),
        url: Some("http://127.0.0.1:0".to_string()),
        worker_id: Some(WORKER_ID.to_string()),
        board_id: Some(BOARD_ID.to_string()),
        kinds: Some(vec![
            JobKind::Func,
            JobKind::Correctness,
            JobKind::Performance,
        ]),
        delivery: Some(DeliveryMode::Pull),
        manager: None,
        ..EngineConfig::default()
    }
}

/// 一个只声明 op=add 的假 provider：probe 成功、prepare/evaluate 恒通过。
pub struct FakeProvider {
    id: &'static str,
}

impl FakeProvider {
    pub fn new() -> Self {
        Self { id: RUNTIME_ID }
    }
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeProvider for FakeProvider {
    fn id(&self) -> &str {
        self.id
    }

    fn version(&self) -> &str {
        "0.1.0"
    }

    fn implementation(&self) -> Option<KernelImplementation> {
        Some(KernelImplementation::Triton)
    }

    fn source_kinds(&self) -> &[SourceKind] {
        &[SourceKind::Python, SourceKind::Triton]
    }

    fn accepts(&self, _request: &JobRequest) -> Result<()> {
        Ok(())
    }

    fn probe(&self, _host: &dyn CommandHost, _dir: &Path) -> Result<Probe> {
        let mut runtime = self.unavailable();
        runtime.ready = true;
        runtime.ops = vec!["add".to_string()];
        runtime.dtypes = vec![RuntimeDeclDtypesItem::Float32];
        Ok(Probe {
            runtime,
            details: json!({"ops": ["add"], "dtypes": ["float32"]}),
        })
    }

    fn prepare(
        &self,
        request: &JobRequest,
        _host: &dyn CommandHost,
        dir: &Path,
        _deadline: Deadline,
    ) -> Result<Prepared> {
        let compilation = phase(
            json!({"implementation": "fake", "request_sha256": digest(request)}),
            Vec::new(),
        )?;
        Ok(Prepared {
            dir: dir.to_path_buf(),
            compilation,
            entry: "candidate".to_string(),
            runtime: self.id.to_string(),
            bench: Some(Bench {
                dir: dir.to_path_buf(),
                program: "true".to_string(),
                args: Vec::new(),
                env: Vec::new(),
            }),
        })
    }

    fn evaluate(
        &self,
        _request: &JobRequest,
        _host: &dyn CommandHost,
        _prepared: &Prepared,
    ) -> Result<rvbench_worker_contract::PhaseResult> {
        phase(
            json!({"correct": true, "samples_ms": [1.0, 2.0]}),
            Vec::new(),
        )
    }
}

/// 用 FakeMetal + FakeProvider 全量装配一个 worker（不 bind、不启动循环）。
pub fn build_worker(data: &Scratch) -> Worker {
    build_worker_with(test_config(data)).expect("fake metal + fake provider must assemble a worker")
}

/// 按配置全量装配（用于 flag / 缺失字段 / 锁等装配期测试）。
pub fn build_worker_with(config: EngineConfig) -> anyhow::Result<Worker> {
    WorkerBuilder::new(
        config,
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::new())],
    )
    .build()
}

/// 合法的 wire 请求：runtime 指向 fake provider，op=add。
pub fn sample_request(kind: JobKind) -> JobRequest {
    let mut request: JobRequest = serde_json::from_str(EXAMPLE_JOB).expect("example job parses");
    request.runtime = Some(RUNTIME_ID.to_string());
    request.implementation = None;
    request.kind = kind;
    request.op = "add".to_string();
    request.shape = vec![128];
    request
}

/// 为当前 executor 的 instance 造一个 manager assignment。
pub fn assignment_for(executor: &Executor, request: &JobRequest) -> Assignment {
    let identity = executor.identity();
    Assignment {
        assignment_id: id(),
        attempt_id: id(),
        expires_at: seconds() + 30.0,
        instance_id: identity.instance_id.clone(),
        job_id: id(),
        lease_id: id(),
        manager_epoch: id(),
        request: request.clone(),
        request_sha256: digest(request),
        worker_id: identity.worker_id.clone(),
    }
}

/// 起后台 execute_loop（测试结束随 runtime 退出）。
pub fn start_execution(executor: &Arc<Executor>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(executor.clone().execute_loop())
}

/// 轮询到终态；超时直接 panic（测试里没有别的合理等待方式）。
pub async fn wait_terminal(executor: &Executor, job_id: &str) -> JobRecord {
    for _ in 0..400 {
        let record = executor.record(job_id).await.expect("job exists");
        if terminal(&record.state) {
            return record;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("job {job_id} did not reach a terminal state");
}

/// 一个最小 manager：记录调用顺序、按队列返回 claim assignment。
#[derive(Default)]
pub struct FakeManager {
    pub calls: Mutex<Vec<String>>,
    pub assignments: Mutex<VecDeque<Assignment>>,
    pub terminal_events: AtomicU64,
}

impl FakeManager {
    pub fn new(assignments: Vec<Assignment>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            assignments: Mutex::new(assignments.into()),
            terminal_events: AtomicU64::new(0),
        })
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }

    pub fn terminal_events(&self) -> u64 {
        self.terminal_events.load(Ordering::SeqCst)
    }

    fn record_call(&self, name: &str) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(name.to_string());
        }
    }

    /// 起一个真实 HTTP server，返回 base url。
    pub async fn serve(self: &Arc<Self>) -> String {
        let app = axum::Router::new()
            .route("/cluster/workers/register", post(register))
            .route("/cluster/assignments/claim", post(claim))
            .route("/cluster/assignments/{id}/ack", post(ack))
            .route("/cluster/leases/{id}/renew", post(ack))
            .route("/cluster/assignments/{id}/events", post(events))
            .with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(axum::serve(listener, app).into_future());
        base
    }
}

async fn register(State(manager): State<Arc<FakeManager>>) -> StatusCode {
    manager.record_call("/cluster/workers/register");
    StatusCode::OK
}

async fn claim(State(manager): State<Arc<FakeManager>>) -> impl IntoResponse {
    manager.record_call("/cluster/assignments/claim");
    let assignment = manager
        .assignments
        .lock()
        .ok()
        .and_then(|mut assignments| assignments.pop_front());
    match assignment {
        Some(assignment) => Json(assignment).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

async fn ack(State(manager): State<Arc<FakeManager>>) -> StatusCode {
    manager.record_call("/cluster/assignments/ack");
    StatusCode::OK
}

async fn events(State(manager): State<Arc<FakeManager>>) -> StatusCode {
    manager.terminal_events.fetch_add(1, Ordering::SeqCst);
    manager.record_call("/cluster/assignments/events");
    StatusCode::OK
}

/// 直接调用一次 metal 命令（证明 `CommandHost` 通路可用）。
pub fn run_fake(metal: &FakeMetal) -> String {
    metal
        .run(&Invocation {
            program: "echo",
            args: &["w30"],
            dir: Path::new("."),
            timeout: Duration::from_secs(1),
            env: &[],
        })
        .expect("fake metal runs any command")
}
