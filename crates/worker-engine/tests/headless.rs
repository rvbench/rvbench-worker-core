//! Phase 2 headless 验收 + R04 流水线单测：用 FakeMetal + fake provider 装配并跑通
//! catalogue / build / smoke / measure / perf（PLAN v3 §5.7 / FINAL §7）。
//!
//! 本文件不出现任何厂家名（红线 3）：FakeMetal 是 metal-interface 提供的
//! "非厂家 Metal"，fake provider 也是测试内自造（support::FakeProvider）。

mod support;

use std::path::{Path, PathBuf};

use anyhow::Result;
use rvbench_metal_interface::testing::FakeMetal;
use rvbench_metal_interface::{
    BoardProfile, Capture, CaptureBudget, ChipDescriptor, ChipStatus, CommandHost, HostFacts,
    Invocation, Metal, OutputLimits, ProcessOutput, Requirement,
};
use rvbench_runtime_interface::RuntimeProvider;
use rvbench_worker_contract::{JobKind, PhaseStatus};
use rvbench_worker_engine::{EngineConfig, HwConfig, RunFailureKind, WorkerBuilder};
use serde_json::json;

use support::{
    FAKE_BACKEND, FakeProvider, RUNTIME_ID, Scratch, build_worker, sample_request, test_config,
};

fn build_headless(data: &Scratch) -> rvbench_worker_engine::HeadlessWorker {
    WorkerBuilder::new(
        test_config(data),
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::new())],
    )
    .build_headless()
    .expect("fake metal + fake provider must build headless")
}

fn build_headless_with(
    data: &Scratch,
    config: EngineConfig,
    providers: Vec<Box<dyn RuntimeProvider>>,
) -> rvbench_worker_engine::HeadlessWorker {
    let _ = data;
    WorkerBuilder::new(config, Box::new(FakeMetal::new()), providers)
        .build_headless()
        .expect("headless assembly")
}

#[test]
fn builder_accepts_non_vendor_metal_and_builds_catalogue() {
    let data = Scratch::new("catalogue");
    let worker = build_headless(&data);
    assert_eq!(worker.catalogue.runtimes.len(), 1);
    let runtime = &worker.catalogue.runtimes[0];
    assert_eq!(runtime.id, RUNTIME_ID);
    assert!(runtime.ready);
    // 契约 1.5.0：RuntimeDecl.default 已从 wire 删除，catalogue 不再标默认 runtime。
    assert!(
        serde_json::to_value(runtime)
            .unwrap()
            .get("default")
            .is_none(),
        "RuntimeDecl must not carry a default flag after 1.5.0"
    );
    // RuntimeDecl.toolchain 的部署字段：engine 只读+校验。
    let toolchain = runtime.toolchain.as_ref().expect("toolchain");
    assert_eq!(toolchain.additional_properties["backend"], FAKE_BACKEND);
    assert_eq!(toolchain.additional_properties["status"], "stable");

    let installed = worker
        .catalogue
        .installed
        .get(RUNTIME_ID)
        .expect("installed runtime");
    assert!(installed.ready);
    assert_eq!(installed.backend, FAKE_BACKEND);
    assert_eq!(installed.install.id, "fake-env#00000000");
    assert_eq!(worker.pipeline.threads(), 1);

    let environment = &worker.catalogue.environment;
    assert_eq!(environment["runtimes"].as_array().unwrap().len(), 1);
    assert!(environment.get("default_implementation").is_none());
    assert!(environment.get("implementations").is_none());
    assert_eq!(environment["components"]["compiler"], true);
    assert_eq!(environment["runtimes"][0]["ops"][0], "add");
    assert_eq!(environment["architecture"], std::env::consts::ARCH);
    assert_eq!(environment["worker"]["threads"], 1);
    assert_eq!(worker.pipeline.backend().as_str(), "k3");
    assert_eq!(worker.pipeline.runtime_backend(), "k3");

    let contexts = worker.pipeline.contexts();
    assert_eq!(contexts.len(), 2);
    assert_eq!(contexts[0].id, "fake-x");
    assert_eq!(contexts[1].id, "fake-a");
    assert_eq!(contexts[0].cpus.as_deref(), Some("0-1"));
}

#[test]
fn headless_pipeline_runs_build_smoke_measure_and_perf() {
    let data = Scratch::new("pipeline");
    let worker = build_headless(&data);
    let request = sample_request(JobKind::Performance);
    let job_dir = data.path().join("job");

    let built = worker
        .pipeline
        .build(&request, &job_dir)
        .expect("build passes");
    assert!(job_dir.join("request.json").is_file());
    assert!(job_dir.join("program.json").is_file());
    assert!(job_dir.join("compile-manifest.json").is_file());
    assert!(job_dir.join("replay.sh").is_file());
    assert_eq!(built.program.runtime.id, RUNTIME_ID);
    assert_eq!(built.program.backend, FAKE_BACKEND);
    assert_eq!(built.threads, 1);
    assert!(
        built
            .invocation_env
            .iter()
            .any(|(key, value)| key == "RVBENCH_THREADS" && value == "1")
    );
    assert!(
        built
            .invocation_env
            .iter()
            .any(|(key, value)| key == "RVBENCH_BACKEND" && value == FAKE_BACKEND)
    );
    let compilation = worker
        .pipeline
        .compilation_phase(&built)
        .expect("compilation phase");
    assert_eq!(compilation.status, PhaseStatus::Passed);
    assert!(!compilation.artifacts.is_empty());

    let smoke = worker.pipeline.smoke(&built).expect("smoke passes");
    assert_eq!(smoke.status, PhaseStatus::Passed);
    assert_eq!(smoke.details.additional_properties["smoke"], true);
    assert!(job_dir.join("smoke.json").is_file());

    let mut evaluation = worker.pipeline.measure(&built).expect("measure passes");
    assert_eq!(evaluation.status, PhaseStatus::Passed);
    assert_eq!(evaluation.details.additional_properties["correct"], true);
    let samples = evaluation.details.additional_properties["samples_ms"]
        .as_array()
        .expect("samples");
    assert_eq!(samples.len(), request.repetitions as usize);

    worker.pipeline.perf(&built, &mut evaluation);
    let hardware = evaluation.hardware.expect("fake capture attaches hardware");
    assert_eq!(hardware.platform, "fake-chip");
    assert_eq!(hardware.counters.len(), 2);
    assert_eq!(hardware.scope.samples, 1);
}

#[test]
fn build_rejects_a_program_json_violation_as_static_check() {
    let data = Scratch::new("bad-program");
    let mut config = test_config(&data);
    config.worker.backend = Some(FAKE_BACKEND.to_string());
    let provider = FakeProvider::new().with_program_transform(|program| {
        program["requested_threads"] = json!(9);
    });
    let worker = build_headless_with(&data, config, vec![Box::new(provider)]);
    let request = sample_request(JobKind::Correctness);
    let error = worker
        .pipeline
        .build(&request, &data.path().join("job"))
        .expect_err("requested_threads=9 must be rejected");
    assert_eq!(error.kind(), "static-check-failed");
    assert_eq!(error.failure["check"], "requested-threads");
}

#[test]
fn build_rejects_a_manifest_profile_violation_as_static_check() {
    let data = Scratch::new("bad-manifest");
    let provider = FakeProvider::new().with_manifest_transform(|manifest| {
        manifest["profile"]["clock"] = json!("CLOCK_REALTIME");
    });
    let worker = build_headless_with(&data, test_config(&data), vec![Box::new(provider)]);
    let request = sample_request(JobKind::Correctness);
    let error = worker
        .pipeline
        .build(&request, &data.path().join("job"))
        .expect_err("wall clock profile must be rejected");
    assert_eq!(error.kind(), "static-check-failed");
    assert_eq!(error.failure["check"], "profile-clock");
}

#[test]
fn build_failure_keeps_the_runtime_classification() {
    let data = Scratch::new("build-failure");
    let provider = FakeProvider::new().with_build_failure(
        rvbench_runtime_interface::RuntimeFailure::build_failed(
            "compile",
            json!({"argv": ["gcc"], "stderr_tail": "boom"}),
        ),
    );
    let worker = build_headless_with(&data, test_config(&data), vec![Box::new(provider)]);
    let request = sample_request(JobKind::Correctness);
    let error = worker
        .pipeline
        .build(&request, &data.path().join("job"))
        .expect_err("injected build failure");
    assert_eq!(error.kind(), "build-failed");
    assert_eq!(error.failure["check"], "compile");
    assert_eq!(error.failure["argv"][0], "gcc");
}

#[test]
fn smoke_failure_maps_to_measurement_invalid() {
    let data = Scratch::new("smoke-failure");
    // 候选程序输出 {"protocol":"fake"}（JSON 对象但没有 smoke=true）。
    let mut invalid = FakeProvider::new();
    invalid.invalid_result = true;
    let worker = build_headless_with(&data, test_config(&data), vec![Box::new(invalid)]);
    let request = sample_request(JobKind::Correctness);
    let built = worker
        .pipeline
        .build(&request, &data.path().join("job"))
        .expect("build passes");
    let error = worker
        .pipeline
        .smoke(&built)
        .expect_err("invalid smoke output is a run failure");
    assert_eq!(error.stage, rvbench_worker_engine::FailureStage::Run);
    assert_eq!(error.kind(), RunFailureKind::MeasurementInvalid.as_str());
    assert_eq!(error.failure["check"], "smoke-result");
}

#[test]
fn perf_skips_func_jobs() {
    let data = Scratch::new("perf-func");
    let worker = build_headless(&data);
    let mut request = sample_request(JobKind::Func);
    request.kind = JobKind::Func;
    let built = worker
        .pipeline
        .build(&request, &data.path().join("job"))
        .expect("build");
    let mut evaluation = worker.pipeline.smoke(&built).expect("smoke");
    worker.pipeline.perf(&built, &mut evaluation);
    assert!(evaluation.hardware.is_none());
    assert!(
        !evaluation
            .details
            .additional_properties
            .contains_key("hardware_reason")
    );
}

#[test]
fn perf_skips_disabled_capture() {
    let data = Scratch::new("perf-disabled");
    let mut config = test_config(&data);
    config.hw = HwConfig {
        enabled: false,
        ..HwConfig::default()
    };
    let worker = build_headless_with(&data, config, vec![Box::new(FakeProvider::new())]);
    let request = sample_request(JobKind::Performance);
    let built = worker
        .pipeline
        .build(&request, &data.path().join("job"))
        .expect("build");
    let _ = worker.pipeline.smoke(&built).expect("smoke");
    let mut evaluation = worker.pipeline.measure(&built).expect("measure");
    worker.pipeline.perf(&built, &mut evaluation);
    assert!(evaluation.hardware.is_none());
}

#[test]
fn perf_reports_a_reason_when_capture_fails_without_failing_the_job() {
    let data = Scratch::new("perf-fail");
    let worker = WorkerBuilder::new(
        test_config(&data),
        Box::new(FailingCaptureMetal(FakeMetal::new())),
        vec![Box::new(FakeProvider::new())],
    )
    .build_headless()
    .expect("builds with a failing capture");
    let request = sample_request(JobKind::Performance);
    let built = worker
        .pipeline
        .build(&request, &data.path().join("job"))
        .expect("build");
    let _ = worker.pipeline.smoke(&built).expect("smoke");
    let mut evaluation = worker.pipeline.measure(&built).expect("measure");
    worker.pipeline.perf(&built, &mut evaluation);
    assert_eq!(evaluation.status, PhaseStatus::Passed);
    assert!(evaluation.hardware.is_none());
    let reason = evaluation.details.additional_properties["hardware_reason"]
        .as_str()
        .expect("hardware_reason is a string");
    assert!(reason.contains("hardware not collected"), "{reason}");
}

#[test]
fn providers_with_unmet_requirements_are_declared_unavailable() {
    let data = Scratch::new("requirements");
    let mut unmet = FakeProvider::native_c("fake-unmet");
    unmet.requirements = vec![Requirement::Arch {
        any_of: vec!["arch-that-does-not-exist".to_string()],
    }];
    support::write_env(&data, "fake-unmet", "unmet-env");
    let worker = WorkerBuilder::new(
        test_config(&data),
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::new()), Box::new(unmet)],
    )
    .build_headless()
    .expect("one usable runtime is enough");

    assert_eq!(worker.catalogue.runtimes.len(), 2);
    let unavailable = worker
        .catalogue
        .runtimes
        .iter()
        .find(|runtime| runtime.id == "fake-unmet")
        .expect("unmet runtime is still declared");
    assert!(!unavailable.ready);
    assert!(unavailable.ops.is_empty());
    let declared = worker.catalogue.environment["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|runtime| runtime["id"] == "fake-unmet")
        .expect("unmet runtime is declared in environment.runtimes[]");
    assert_eq!(declared["ready"], false);
}

#[test]
fn a_runtime_without_env_json_is_declared_not_ready_without_crashing() {
    let data = Scratch::new("env-missing");
    let mut config = test_config(&data);
    config.envs_root = Some(data.path().join("empty-envs"));
    let provider = FakeProvider::native_c("no-env-runtime");
    let worker = build_headless_with(&data, config, vec![Box::new(provider)]);
    let runtime = &worker.catalogue.runtimes[0];
    assert_eq!(runtime.id, "no-env-runtime");
    assert!(
        !runtime.ready,
        "env-missing => not-ready (alpha must not crash)"
    );
    assert_eq!(worker.catalogue.environment["runtimes"][0]["ready"], false);
    // D-04 / G-02：env 缺失时仍应经由 probe(..., None, deadline) 保留 provider 自定义的
    // unavailable_decl()（toolchain 元数据不丢失）。
    let toolchain = runtime
        .toolchain
        .as_ref()
        .expect("unavailable_decl toolchain must be preserved");
    assert_eq!(
        toolchain
            .additional_properties
            .get("unavailable_decl")
            .map(String::as_str),
        Some("provider-custom")
    );
    assert_eq!(
        toolchain
            .additional_properties
            .get("max_threads")
            .map(String::as_str),
        Some("8")
    );
}

#[test]
fn hw_spec_propagates_from_metal_profile_to_pipeline_feedback_and_trace() {
    let data = Scratch::new("hw-spec-ssot");
    let worker = WorkerBuilder::new(
        test_config(&data),
        Box::new(RoiSpecMetal::new("hw/2")),
        vec![Box::new(FakeProvider::new())],
    )
    .build_headless()
    .expect("custom spec metal builds headless");

    let mut request = sample_request(JobKind::Performance);
    request.attributes = Some(rvbench_worker_contract::JobRequestAttributes {
        additional_properties: [("roi_trace".to_string(), json!(true))]
            .into_iter()
            .collect(),
    });
    let job_dir = data.path().join("job-hw-spec");
    let built = worker.pipeline.build(&request, &job_dir).expect("build");
    let _ = worker.pipeline.smoke(&built).expect("smoke");
    let mut evaluation = worker.pipeline.measure(&built).expect("measure");
    worker.pipeline.perf(&built, &mut evaluation);

    // 1. pipeline details 透传 metal.profile().measurement.spec
    assert_eq!(
        evaluation.details.additional_properties.get("hw_spec"),
        Some(&json!("hw/2"))
    );

    // 2. L4 trace-manifest.json 同样使用 metal.profile().measurement.spec，且 pcnt_running 保持 null
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(job_dir.join("trace/trace-manifest.json")).expect("trace-manifest"),
    )
    .expect("parse manifest");
    assert_eq!(manifest["hw_spec"], json!("hw/2"));
    assert_eq!(
        manifest["cluster_notes"],
        json!("A100=main_thread:ai_thread:single_cluster")
    );

    let pmu_raw: serde_json::Value = serde_json::from_slice(
        &std::fs::read(job_dir.join("trace/pmu-raw.json")).expect("pmu-raw"),
    )
    .expect("parse pmu-raw");
    assert_eq!(
        pmu_raw["counters"][0]["pcnt_running"],
        serde_json::Value::Null
    );

    let telemetry: serde_json::Value = serde_json::from_slice(
        &std::fs::read(job_dir.join("trace/board-telemetry.json")).expect("board-telemetry"),
    )
    .expect("parse board-telemetry");
    assert_eq!(telemetry["freq_dropped"], json!(true));

    // 3. L1 feedback result.json 也从 details["hw_spec"] 读取单一来源
    let record = rvbench_worker_contract::JobRecord {
        assignment_id: None,
        attempt_id: None,
        board_id: "FAKE-BOARD-1".to_string(),
        compilation: None,
        error: None,
        evaluation: Some(evaluation),
        finished_at: Some("2026-12-14T10:00:01Z".to_string()),
        instance_id: String::new(),
        job_id: "job-hw-spec".to_string(),
        lease_id: None,
        logs: String::new(),
        phase_timings_seconds: None,
        request: request.clone(),
        started_at: Some("2026-12-14T10:00:00Z".to_string()),
        state: rvbench_worker_contract::JobState::Done,
        submitted_at: "2026-12-14T10:00:00Z".to_string(),
        worker_id: "worker-fake".to_string(),
    };
    let result = rvbench_worker_engine::feedback::build_result(
        &record,
        &job_dir,
        &worker.catalogue.environment,
    );
    assert_eq!(result["environment_fingerprint"]["hw_spec"], json!("hw/2"));
}

#[test]
fn builder_requires_a_wire_backend() {
    let data = Scratch::new("wire");
    let Err(error) = WorkerBuilder::new(
        test_config(&data),
        Box::new(NoWireMetal(FakeMetal::new())),
        vec![Box::new(FakeProvider::new())],
    )
    .build_headless() else {
        panic!("a metal without a wire backend must not build");
    };
    let message = format!("{error:#}");
    assert!(message.contains("wire backend"), "{message}");
}

#[test]
fn builder_rejects_a_deployment_without_installed_runtimes() {
    let data = Scratch::new("empty");
    let Err(error) = WorkerBuilder::new(test_config(&data), Box::new(FakeMetal::new()), Vec::new())
        .build_headless()
    else {
        panic!("a deployment without providers must not build");
    };
    let message = format!("{error:#}");
    assert!(message.contains("no runtime installation"), "{message}");
}

#[test]
fn builder_requires_a_data_dir() {
    let Err(error) = WorkerBuilder::new(
        EngineConfig::default(),
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::new())],
    )
    .build_headless() else {
        panic!("headless assembly needs a data_dir");
    };
    let message = format!("{error:#}");
    assert!(message.contains("data_dir"), "{message}");
}

#[test]
fn builder_rejects_misconfigured_worker_threads() {
    let data = Scratch::new("threads");
    let mut config = test_config(&data);
    config.worker.threads = 9;
    let error = WorkerBuilder::new(
        config,
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::new())],
    )
    .build_headless()
    .err()
    .expect("threads=9 must fail assembly");
    assert!(format!("{error:#}").contains("worker.threads"), "{error:#}");
}

#[test]
fn pipeline_rejects_requests_for_another_backend() {
    let data = Scratch::new("backend");
    let worker = build_worker(&data);
    let mut request = sample_request(JobKind::Performance);
    request.backend = "k1".to_string();
    let error = worker
        .pipeline()
        .build(&request, &data.path().join("job"))
        .expect_err("backend mismatch is rejected before the provider runs");
    assert_eq!(error.kind(), "protocol-mismatch");
    assert_eq!(error.failure["check"], "backend");
}

#[test]
fn mm_shape_validation_matches_the_wire_rank2_and_rank3_contract() {
    // T12 / D-T20（契约 1.5.0）：wire 允许 mm rank2 [M,K] 与 rank3 [M,K,N]；engine 的 shape
    // 校验必须与 wire 一致（validate_request 是唯一入口）。
    let data = Scratch::new("mm-shape");
    let worker = build_headless(&data);
    let mut request = sample_request(JobKind::Correctness);
    request.op = "mm".to_string();
    request.shape = vec![128, 128];
    // rank2 通过 wire 校验，进入 provider.accepts（fake provider 只支持 add -> runtime rejected）。
    let error = worker
        .pipeline
        .supported(&request)
        .expect_err("fake provider only accepts add");
    let message = format!("{error:#}");
    assert!(message.contains("runtime rejected"), "{message}");
    assert!(
        !message.contains("rank 2"),
        "rank2 must pass the wire check: {message}"
    );

    // rank3 现在同样通过 wire 校验（mm 允许 [M,K,N]），仍然止于 provider.accepts。
    request.shape = vec![15, 160, 1024];
    let error = worker
        .pipeline
        .supported(&request)
        .expect_err("fake provider only accepts add");
    let message = format!("{error:#}");
    assert!(
        message.contains("runtime rejected"),
        "rank3 must pass the wire check: {message}"
    );

    // rank1 / rank4 必须在 wire 校验处被拒绝。
    for shape in [vec![128], vec![2, 3, 4, 5]] {
        request.shape = shape.clone();
        let error = worker
            .pipeline
            .supported(&request)
            .expect_err("mm rank must be 2 or 3");
        let message = format!("{error:#}");
        assert!(
            message.contains("mm requires rank 2 [M,K] or rank 3 [M,K,N]"),
            "{shape:?}: {message}"
        );
    }
}

/// A metal whose capture always fails (a board without perf is the common case).
struct FailingCaptureMetal(FakeMetal);

impl CommandHost for FailingCaptureMetal {
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        self.0.run_captured(invocation, limits)
    }
}

impl Metal for FailingCaptureMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        self.0.descriptor()
    }

    fn profile(&self) -> &BoardProfile {
        self.0.profile()
    }

    fn capture(&self, _invocation: &Invocation<'_>, _budget: CaptureBudget) -> Result<Capture> {
        anyhow::bail!("perf is not installed")
    }

    fn facts(&self) -> HostFacts {
        self.0.facts()
    }
}

/// A metal whose chip has no wire identity: assembly must fail instead of
/// registering under some other backend (PLAN v3 §5.6).
const NO_WIRE_CHIP: ChipDescriptor = ChipDescriptor::new(
    "fake-wireless",
    "fake",
    "Fake Wireless",
    ChipStatus::Ga,
    None,
);

struct NoWireMetal(FakeMetal);

impl CommandHost for NoWireMetal {
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        self.0.run_captured(invocation, limits)
    }
}

impl Metal for NoWireMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        &NO_WIRE_CHIP
    }

    fn profile(&self) -> &BoardProfile {
        self.0.profile()
    }

    fn capture(&self, invocation: &Invocation<'_>, budget: CaptureBudget) -> Result<Capture> {
        self.0.capture(invocation, budget)
    }

    fn facts(&self) -> HostFacts {
        self.0.facts()
    }
}

/// 返回 ROI 生效 + 实测键名 telemetry + 过渡 pass_clusters 的 Metal 包装，
/// 用于验证 hw_spec 单一来源、telemetry 键名与 pcnt_running=null。
struct RoiSpecMetal {
    inner: FakeMetal,
    profile: BoardProfile,
}

impl RoiSpecMetal {
    fn new(spec: &str) -> Self {
        let inner = FakeMetal::new();
        let mut profile = inner.profile().clone();
        profile.measurement.spec = spec.to_string();
        Self { inner, profile }
    }
}

impl CommandHost for RoiSpecMetal {
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        self.inner.run_captured(invocation, limits)
    }
}

impl Metal for RoiSpecMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        self.inner.descriptor()
    }

    fn profile(&self) -> &BoardProfile {
        &self.profile
    }

    fn capture(&self, invocation: &Invocation<'_>, budget: CaptureBudget) -> Result<Capture> {
        let mut capture = self.inner.capture(invocation, budget)?;
        capture.roi_requested = true;
        capture.roi_gated = true;
        capture.roi_window_ms = Some(12.5);
        capture.reason =
            Some("pass_clusters=A100=main_thread:ai_thread:single_cluster".to_string());
        capture.telemetry_before = Some(vec![
            (
                "cluster_temps_mc:cluster0_thermal".to_string(),
                "45000".to_string(),
            ),
            ("cpu_freq_khz:cpu0".to_string(), "1600000".to_string()),
            ("governor".to_string(), "performance".to_string()),
        ]);
        capture.telemetry_after = Some(vec![
            (
                "cluster_temps_mc:cluster0_thermal".to_string(),
                "47000".to_string(),
            ),
            ("cpu_freq_khz:cpu0".to_string(), "1400000".to_string()),
            ("governor".to_string(), "performance".to_string()),
        ]);
        Ok(capture)
    }

    fn facts(&self) -> HostFacts {
        self.inner.facts()
    }
}

/// 保留 Path/PathBuf 引用（部分测试用临时目录路径）。
const _: Option<PathBuf> = None;
const _: Option<&Path> = None;
