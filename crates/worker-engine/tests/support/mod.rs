//! 集成测试共享支持：非厂家的 FakeMetal + fake runtime provider + 全量 Worker 装配。
//!
//! 红线 3：本文件不出现任何厂家名；芯片身份全部来自 metal-interface 的 FakeMetal。
//!
//! R04 起 FakeProvider 走新契约（probe + build）：它真的写 program.json /
//! compile-manifest.json / 一段 shell "候选程序"，让 engine 的 build→validate→smoke→
//! measure→perf 全链路在 host 上跑通（FakeMetal 真实执行命令）。
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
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
use rvbench_metal_interface::{CommandHost, Deadline, Requirement};
use rvbench_runtime_interface::{
    Build, Install, Probe, RuntimeFailure, RuntimeProvider, sha256_hex,
};
use rvbench_worker_contract::{
    Assignment, DeliveryMode, EXAMPLE_JOB, JobKind, JobRecord, JobRequest, RuntimeDeclDtypesItem,
    SourceKind, WorkerSubmission, digest, id, seconds, terminal,
};
use rvbench_worker_engine::{EngineConfig, Executor, Worker, WorkerBuilder};
use serde_json::{Value, json};

pub const RUNTIME_ID: &str = "fake-runtime";
pub const RUNTIME_VERSION: &str = "0.1.0";
pub const FAKE_BACKEND: &str = "k3";
pub const WORKER_ID: &str = "test-worker";
pub const BOARD_ID: &str = "test-board";

/// 会自我清理的临时 data_dir。
pub struct Scratch(tempfile::TempDir);

impl Scratch {
    pub fn new(label: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("rvbench-engine-r04-{label}-"))
            .tempdir()
            .expect("create scratch dir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// 为某个 runtime 写一份 env.json（快检结构；worker 启动期 discover_installs 用）。
pub fn write_env(data: &Scratch, runtime: &str, name: &str) {
    let env_root = data.path().join("envs").join(name);
    std::fs::create_dir_all(&env_root).expect("create env dir");
    let env = json!({
        "schema": "rvbench-env/0.1",
        "name": name,
        "runtime": runtime,
        "kind": "toolchain",
        "default": true,
        "root": data.path().join("envroot").display().to_string(),
        "program_path": "bin/cc",
        "version_output": "fake cc 1.0",
        "target_triple": "host",
        "builtin_march": null,
        "sdk_abi": null,
        "backend": null,
        "digest_algorithm": "sha256-path-nul",
        "digest_files": ["bin/cc"],
        "digest": format!("sha256:{}", "0".repeat(64)),
        "dependencies": {},
        "source": {"type": "distro", "package": "fake-cc-1.0"},
        "registered_at": "2026-12-03T00:00:00Z"
    });
    std::fs::write(
        env_root.join("env.json"),
        serde_json::to_vec_pretty(&env).unwrap(),
    )
    .expect("write env.json");
}

/// 完整 worker 配置：manager 为 None（独立运行，红线 10），listen 用随机端口。
pub fn test_config(data: &Scratch) -> EngineConfig {
    write_env(data, RUNTIME_ID, "fake-env");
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
        envs_root: Some(data.path().join("envs")),
        ..EngineConfig::default()
    }
}

/// 篡改 program.json / compile-manifest.json 的测试钩子（统一成 type alias 减小类型噪声）。
pub type ProgramTransform = Box<dyn Fn(&mut Value) + Send + Sync>;
pub type ManifestTransform = Box<dyn Fn(&mut Value) + Send + Sync>;

/// 一个只声明 op=add 的假 runtime：真正写 program.json + manifest + shell 候选程序。
pub struct FakeProvider {
    pub id: &'static str,
    pub version: &'static str,
    pub entry_abi: &'static str,
    pub source_kinds: Vec<SourceKind>,
    pub requirements: Vec<Requirement>,
    /// provider 声明的 runtime backend（program.json.backend）。
    pub backend: String,
    /// provider 声明的 effective requested_threads（= engine 部署配置）。
    pub requested_threads: u8,
    /// provider 声明的 max_threads。
    pub max_threads: u8,
    /// provider 的有效状态（stable / dev）。
    pub status: &'static str,
    /// 声明可以使用的 kind 集合。
    pub kinds: Vec<JobKind>,
    /// 构建失败（注入 RuntimeFailure 测试失败映射）。
    pub build_failure: Option<RuntimeFailure>,
    /// 篡改 program.json（断言 worker 校验失败映射）。
    pub program_transform: Option<ProgramTransform>,
    /// 篡改 compile-manifest.json。
    pub manifest_transform: Option<ManifestTransform>,
    /// 让候选程序在 measure 时非零退出。
    pub fail_measure: bool,
    /// 让候选程序输出非法 result JSON。
    pub invalid_result: bool,
    /// 让候选程序在 measure 时回显错的 kind（result echo 校验失败 -> measurement-invalid）。
    pub wrong_echo: bool,
    /// 让候选程序在 measure 时回显错的 protocol（校验器 protocol-mismatch -> 运行阶段
    /// 仍按 FINAL §5.7 落 measurement-invalid，validator_kind 保留细分）。
    pub wrong_protocol_result: bool,
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeProvider {
    pub fn new() -> Self {
        Self {
            id: RUNTIME_ID,
            version: RUNTIME_VERSION,
            entry_abi: "python",
            source_kinds: vec![SourceKind::Python, SourceKind::Triton],
            requirements: Vec::new(),
            backend: FAKE_BACKEND.to_string(),
            requested_threads: 1,
            max_threads: 8,
            status: "stable",
            kinds: vec![JobKind::Func, JobKind::Correctness, JobKind::Performance],
            build_failure: None,
            program_transform: None,
            manifest_transform: None,
            fail_measure: false,
            invalid_result: false,
            wrong_echo: false,
            wrong_protocol_result: false,
        }
    }

    pub fn native_c(id: &'static str) -> Self {
        Self {
            id,
            entry_abi: "c",
            source_kinds: vec![SourceKind::C],
            ..Self::new()
        }
    }

    pub fn with_build_failure(mut self, failure: RuntimeFailure) -> Self {
        self.build_failure = Some(failure);
        self
    }

    pub fn with_program_transform(
        mut self,
        transform: impl Fn(&mut Value) + Send + Sync + 'static,
    ) -> Self {
        self.program_transform = Some(Box::new(transform));
        self
    }

    pub fn with_manifest_transform(
        mut self,
        transform: impl Fn(&mut Value) + Send + Sync + 'static,
    ) -> Self {
        self.manifest_transform = Some(Box::new(transform));
        self
    }

    fn candidate_script(&self, repetitions: i64) -> String {
        let runtime = self.id;
        let version = self.version;
        let status = self.status;
        let backend = &self.backend;
        let threads = self.requested_threads;
        let samples: String = (0..repetitions.max(1))
            .map(|_| "1.0")
            .collect::<Vec<_>>()
            .join(",");
        let fail_measure = self.fail_measure;
        let invalid_result = self.invalid_result;
        let mut script = String::new();
        script.push_str("#!/bin/sh\n");
        script.push_str(
            "# fake-runtime candidate: echo the result contract (host integration test)\n",
        );
        script.push_str("op=$1; kind=$2; warmup=$3; reps=$4; seed=$5; shape=$6; dtype=$7\n");
        if invalid_result {
            script.push_str("printf '{\"protocol\":\"fake\"}\\n'\n");
            script.push_str("exit 0\n");
            return script;
        }
        script.push_str("if [ \"$kind\" = \"func\" ]; then\n");
        script.push_str("  printf '{\"smoke\":true}\\n'\n");
        script.push_str("  exit 0\n");
        script.push_str("fi\n");
        if fail_measure {
            script.push_str("if [ \"$kind\" = \"performance\" ]; then\n");
            script.push_str("  echo 'candidate exploded' >&2\n");
            script.push_str("  exit 7\n");
            script.push_str("fi\n");
        }
        let samples = samples.replace('"', "");
        let protocol = if self.wrong_protocol_result {
            "rvbench-runtime/9.9.9"
        } else {
            "rvbench-runtime/0.1.0-alpha"
        };
        script.push_str("printf '");
        script.push_str(&format!("{{\"protocol\":\"{protocol}\","));
        script.push_str(&format!("\"runtime\":\"{runtime}\","));
        script.push_str(&format!("\"runtime_version\":\"{version}\","));
        script.push_str(&format!("\"status\":\"{status}\","));
        script.push_str(&format!("\"backend\":\"{backend}\","));
        script.push_str("\"kind\":\"%s\",\"op\":\"%s\",\"shape\":[%s],\"dtype\":\"%s\",");
        script.push_str("\"seed\":%s,");
        script.push_str(&format!(
            "\"threads\":{threads},\"requested_threads\":{threads},"
        ));
        script.push_str(
            "\"correct\":true,\"reference\":\"fake-scalar\",\"atol\":1e-06,\"rtol\":1e-05,",
        );
        script.push_str(&format!(
            "\"scope\":\"submitted-case\",\"samples_ms\":[{samples}],\"reference_samples_ms\":[{samples}],"
        ));
        script.push_str("\"warmup\":%s,\"repetitions\":%s,\"compilation_excluded\":true,\"clock\":\"CLOCK_MONOTONIC\"}\\n' ");
        let echoed_kind = if self.wrong_echo {
            "\"correctness\""
        } else {
            "\"$kind\""
        };
        script.push_str(&format!(
            "{echoed_kind} \"$op\" \"$shape\" \"$dtype\" \"$seed\" \"$warmup\" \"$reps\"\n"
        ));
        script
    }
}

impl RuntimeProvider for FakeProvider {
    fn id(&self) -> &str {
        self.id
    }

    fn version(&self) -> &str {
        self.version
    }

    fn source_kinds(&self) -> &[SourceKind] {
        &self.source_kinds
    }

    fn entry_abi(&self) -> &'static str {
        self.entry_abi
    }

    fn requirements(&self) -> &[Requirement] {
        &self.requirements
    }

    fn accepts(&self, request: &JobRequest) -> Result<(), RuntimeFailure> {
        if request.op != "add" {
            return Err(RuntimeFailure::reject(
                "op",
                json!(request.op),
                json!(["add"]),
            ));
        }
        Ok(())
    }

    fn probe(
        &self,
        _host: &dyn CommandHost,
        _dir: &Path,
        install: Option<&Install>,
        _deadline: Deadline,
    ) -> Result<Probe, RuntimeFailure> {
        let mut runtime = self.unavailable();
        let toolchain = runtime.toolchain.get_or_insert_with(Default::default);
        toolchain
            .additional_properties
            .insert("backend".to_string(), self.backend.clone());
        toolchain
            .additional_properties
            .insert("max_threads".to_string(), self.max_threads.to_string());
        toolchain
            .additional_properties
            .insert("deferred_compilation".to_string(), "false".to_string());
        if install.is_none() {
            toolchain
                .additional_properties
                .insert("status".to_string(), "not-ready".to_string());
            toolchain.additional_properties.insert(
                "unavailable_decl".to_string(),
                "provider-custom".to_string(),
            );
            return Ok(Probe {
                runtime,
                details: json!({
                    "ready": false,
                    "reason": "env-missing",
                    "backend": self.backend,
                    "status": "not-ready"
                }),
            });
        }
        runtime.ready = true;
        runtime.ops = vec!["add".to_string()];
        runtime.dtypes = vec![RuntimeDeclDtypesItem::Float32];
        runtime.kinds = Some(self.kinds.clone());
        toolchain
            .additional_properties
            .insert("status".to_string(), self.status.to_string());
        Ok(Probe {
            runtime,
            details: json!({
                "ready": true,
                "ops": ["add"],
                "dtypes": ["float32"],
                "backend": self.backend,
                "status": self.status
            }),
        })
    }

    fn build(
        &self,
        request: &JobRequest,
        _host: &dyn CommandHost,
        dir: &Path,
        install: &Install,
        _deadline: Deadline,
    ) -> Result<Build, RuntimeFailure> {
        if let Some(failure) = &self.build_failure {
            return Err(failure.clone());
        }
        let program_path = dir.join("candidate");
        std::fs::write(&program_path, self.candidate_script(request.repetitions)).map_err(
            |error| RuntimeFailure::build_failed("fake-write", json!({"error": error.to_string()})),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let permissions = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&program_path, permissions).map_err(|error| {
                RuntimeFailure::build_failed("fake-chmod", json!({"error": error.to_string()}))
            })?;
        }
        std::fs::write(dir.join("candidate.c"), b"/* fake candidate */\n").map_err(|error| {
            RuntimeFailure::build_failed("fake-write", json!({"error": error.to_string()}))
        })?;
        std::fs::write(
            dir.join("build.log"),
            format!("fake build ok: runtime={} op={}\n", self.id, request.op),
        )
        .map_err(|error| {
            RuntimeFailure::build_failed("fake-write", json!({"error": error.to_string()}))
        })?;
        let request_bytes = std::fs::read(dir.join("request.json")).map_err(|error| {
            RuntimeFailure::build_failed("fake-read-request", json!({"error": error.to_string()}))
        })?;
        let request_sha256 = sha256_hex(&request_bytes);
        let mut program = json!({
            "protocol": "rvbench-runtime/0.1.0-alpha",
            "runtime": {"id": self.id, "version": self.version},
            "install": {
                "id": install.id,
                "kind": install.kind,
                "root": install.root.display().to_string(),
                "program_path": install.program_path,
                "digest": install.digest,
                "env_json_sha256": install.env_json_sha256,
                "sdk_abi": install.sdk_abi,
            },
            "workspace": dir.display().to_string(),
            "program": program_path.display().to_string(),
            "argv_prefix": [],
            "cwd": dir.display().to_string(),
            "env": {},
            "entry": request.entry.clone().unwrap_or_else(|| "candidate".to_string()),
            "backend": self.backend,
            "threads": 1,
            "requested_threads": self.requested_threads,
            "deferred_compilation": false,
            "kinds": ["func", "correctness", "performance"],
            "result": {"last_line_json": true, "schema": "rvbench-run-result/0.1.0-alpha"},
            "exit": {"success": 0},
            "limits": {"stdout_bytes": 262144, "stderr_bytes": 262144}
        });
        if let Some(transform) = &self.program_transform {
            transform(&mut program);
        }
        let program_bytes = serde_json::to_vec_pretty(&program).map_err(|error| {
            RuntimeFailure::build_failed("fake-program", json!({"error": error.to_string()}))
        })?;
        std::fs::write(dir.join("program.json"), &program_bytes).map_err(|error| {
            RuntimeFailure::build_failed("fake-write", json!({"error": error.to_string()}))
        })?;
        let program_json_sha256 = sha256_hex(&program_bytes);
        let artifact_entry = |name: &str, sha: String| -> Value {
            let size = std::fs::metadata(dir.join(name))
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            json!({"path": name, "sha256": sha, "size_bytes": size})
        };
        let candidate_sha = sha256_hex(&std::fs::read(dir.join("candidate")).unwrap_or_default());
        let candidate_c_sha =
            sha256_hex(&std::fs::read(dir.join("candidate.c")).unwrap_or_default());
        let harness = json!({
            "name": "native.c",
            "version": "1",
            "sha256": candidate_c_sha,
        });
        let mut manifest = json!({
            "protocol": "rvbench-runtime/0.1.0-alpha",
            "runtime": {"id": self.id, "version": self.version},
            "install": program["install"].clone(),
            "request_sha256": request_sha256.clone(),
            "sources": [
                {"path": "candidate.c", "sha256": candidate_c_sha},
            ],
            "harness": harness,
            "toolchain": {"program": "fake-cc", "version": "1.0", "flags": ["-O3"]},
            "program_json_sha256": program_json_sha256,
            "backend": self.backend,
            "sdk_abi": install.sdk_abi,
            "deferred_compilation": false,
            "profile": {
                "clock": "CLOCK_MONOTONIC",
                "total_ms": 3.0,
                "phases": [
                    {"name": "compile", "ms": 2.0},
                    {"name": "static-check", "ms": 0.5}
                ]
            },
            "artifacts": [
                artifact_entry("request.json", request_sha256.clone()),
                artifact_entry("candidate", candidate_sha),
                artifact_entry(
                    "build.log",
                    sha256_hex(&std::fs::read(dir.join("build.log")).unwrap_or_default())
                )
            ]
        });
        if let Some(transform) = &self.manifest_transform {
            transform(&mut manifest);
        }
        std::fs::write(
            dir.join("compile-manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .map_err(|error| {
            RuntimeFailure::build_failed("fake-write", json!({"error": error.to_string()}))
        })?;
        let mut artifacts = Vec::new();
        for name in [
            "request.json",
            "candidate",
            "candidate.c",
            "build.log",
            "program.json",
            "compile-manifest.json",
        ] {
            if let Ok(file) = rvbench_runtime_interface::artifact(dir, name) {
                artifacts.push(file);
            }
        }
        Ok(Build {
            program_json: dir.join("program.json"),
            manifest: dir.join("compile-manifest.json"),
            artifacts,
            deferred_compilation: false,
        })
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

/// 用指定 provider 装配全量 worker（失败映射测试需要注入坏 provider）。
pub fn build_worker_provider(data: &Scratch, provider: Box<dyn RuntimeProvider>) -> Worker {
    WorkerBuilder::new(
        test_config(data),
        Box::new(FakeMetal::new()),
        vec![provider],
    )
    .build()
    .expect("fake metal + custom provider must assemble a worker")
}

/// 直接提交一个作业并跑完；返回终态 record（R04 端到端失败映射测试用）。
pub async fn run_direct_job(executor: &Arc<Executor>, request: JobRequest) -> JobRecord {
    let accepted = executor
        .admit(WorkerSubmission {
            request,
            assignment: None,
        })
        .await
        .expect("direct submission is admitted");
    let execution = start_execution(executor);
    let record = wait_terminal(executor, &accepted.job_id).await;
    execution.abort();
    record
}

/// 作业目录（data_dir/jobs/job_id）。
pub fn job_dir(data: &Scratch, job_id: &str) -> PathBuf {
    data.path().join("jobs").join(job_id)
}

/// 合法的 wire 请求：runtime 指向 fake provider，op=add。
pub fn sample_request(kind: JobKind) -> JobRequest {
    let mut request: JobRequest = serde_json::from_str(EXAMPLE_JOB).expect("example job parses");
    request.runtime = Some(RUNTIME_ID.to_string());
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
/// 一个最小 manager：记录调用顺序、按队列返回 claim assignment（control 测试用）。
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
