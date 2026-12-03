//! Phase 2 headless 验收：engine 用 FakeMetal + fake provider 装配并跑通
//! catalogue / prepare / evaluate / attach（PLAN v3 §5.7 / §10 Phase 2）。
//!
//! 本文件不出现任何厂家名（红线 3）：FakeMetal 是 metal-interface 提供的
//! "非厂家 Metal"，fake provider 也是测试内自造。

use std::path::{Path, PathBuf};

use anyhow::Result;
use rvbench_metal_interface::testing::FakeMetal;
use rvbench_metal_interface::{
    BoardProfile, Capture, CaptureBudget, ChipDescriptor, ChipStatus, CommandHost, Deadline,
    HostFacts, Invocation, Metal, OutputLimits, ProcessOutput, Requirement,
};
use rvbench_runtime_interface::{Bench, Prepared, Probe, RuntimeProvider, phase};
use rvbench_worker_contract::{
    EXAMPLE_JOB, JobKind, JobRequest, PhaseStatus, RuntimeDeclDtypesItem, SourceKind, digest,
};
use rvbench_worker_engine::{EngineConfig, HwConfig, WorkerBuilder};
use serde_json::json;

/// Scratch directory that cleans itself up.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rvbench-engine-{}-{}-{label}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn test_config(data: &Scratch) -> EngineConfig {
    EngineConfig {
        data_dir: Some(data.path().to_path_buf()),
        listen: Some("127.0.0.1:0".to_string()),
        url: Some("http://127.0.0.1:0".to_string()),
        worker_id: Some("test-worker".to_string()),
        board_id: Some("test-board".to_string()),
        kinds: Some(vec![
            JobKind::Func,
            JobKind::Correctness,
            JobKind::Performance,
        ]),
        ..EngineConfig::default()
    }
}

/// A provider that reports one op and passes every phase; enough to exercise the
/// pipeline without a compiler.
struct FakeProvider {
    id: &'static str,
    version: &'static str,
    entry_abi: &'static str,
    source_kinds: Vec<SourceKind>,
    requirements: Vec<Requirement>,
}

impl FakeProvider {
    fn triton() -> Self {
        Self {
            id: "fake-runtime",
            version: "0.1.0",
            entry_abi: "python",
            source_kinds: vec![SourceKind::Python, SourceKind::Triton],
            requirements: Vec::new(),
        }
    }

    fn native_c(id: &'static str) -> Self {
        Self {
            id,
            version: "0.1.0",
            entry_abi: "c",
            source_kinds: vec![SourceKind::C],
            requirements: Vec::new(),
        }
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
            runtime: self.id().to_string(),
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

fn sample_request(runtime: &str) -> JobRequest {
    let mut request: JobRequest = serde_json::from_str(EXAMPLE_JOB).expect("example job parses");
    request.runtime = Some(runtime.to_string());
    request
}

fn build_worker(data: &Scratch) -> rvbench_worker_engine::HeadlessWorker {
    WorkerBuilder::new(
        test_config(data),
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::triton())],
    )
    .build_headless()
    .expect("fake metal + fake provider must build headless")
}

#[test]
fn builder_accepts_non_vendor_metal_and_builds_catalogue() {
    let data = Scratch::new("catalogue");
    let worker = build_worker(&data);
    assert_eq!(worker.catalogue.runtimes.len(), 1);
    let runtime = &worker.catalogue.runtimes[0];
    assert_eq!(runtime.id, "fake-runtime");
    assert!(runtime.ready);
    assert_eq!(runtime.default, Some(true));

    let environment = &worker.catalogue.environment;
    assert_eq!(environment["runtimes"].as_array().unwrap().len(), 1);
    // C4：environment 不再有 implementation 轴，能力只在 runtimes[] 里。
    assert!(environment.get("default_implementation").is_none());
    assert!(environment.get("implementations").is_none());
    assert_eq!(environment["components"]["compiler"], true);
    assert_eq!(environment["runtimes"][0]["ops"][0], "add");
    assert_eq!(environment["architecture"], std::env::consts::ARCH);
    assert_eq!(worker.pipeline.backend().as_str(), "k3");

    let contexts = worker.pipeline.contexts();
    assert_eq!(contexts.len(), 2);
    assert_eq!(contexts[0].id, "fake-x");
    assert_eq!(contexts[1].id, "fake-a");
    assert_eq!(contexts[1].ai_thread, None);
    assert_eq!(contexts[0].cpus.as_deref(), Some("0-1"));
}

#[test]
fn headless_pipeline_runs_prepare_and_evaluate() {
    let data = Scratch::new("phase");
    let worker = build_worker(&data);
    let request = sample_request("fake-runtime");
    let job_dir = data.path().join("job");

    let prepared = worker
        .pipeline
        .prepare(&request, &job_dir)
        .expect("prepare passes");
    assert_eq!(prepared.compilation.status, PhaseStatus::Passed);
    assert_eq!(prepared.entry, "candidate");
    assert_eq!(prepared.runtime, "fake-runtime");
    assert!(job_dir.join("request.json").is_file());

    let result = worker
        .pipeline
        .evaluate(&request, &prepared)
        .expect("evaluate passes");
    assert_eq!(result.status, PhaseStatus::Passed);
    assert_eq!(result.details.additional_properties["correct"], true);
    assert!(result.hardware.is_none(), "evaluate attaches no hardware");
}

#[test]
fn attach_projects_the_metal_capture_into_hardware_metrics() {
    let data = Scratch::new("attach");
    let worker = build_worker(&data);
    let request = sample_request("fake-runtime");
    let prepared = worker
        .pipeline
        .prepare(&request, &data.path().join("job"))
        .expect("prepare passes");
    let mut result = worker
        .pipeline
        .evaluate(&request, &prepared)
        .expect("evaluate passes");

    worker
        .pipeline
        .attach_hardware(&request, &prepared, &mut result);

    let hardware = result.hardware.expect("fake capture attaches hardware");
    assert_eq!(hardware.platform, "fake-chip");
    assert_eq!(hardware.counters.len(), 2);
    assert!(hardware.counters.iter().all(|counter| counter.supported));
    assert_eq!(hardware.scope.samples, 1);
    assert_eq!(hardware.topology.clusters.len(), 1);
    assert!(hardware.topology.clusters[0].sampled);
    assert!(!hardware.unstable);
    assert_eq!(
        result.details.additional_properties["hardware"]["platform"],
        "fake-chip"
    );
}

#[test]
fn attach_skips_func_jobs() {
    let data = Scratch::new("attach-func");
    let worker = build_worker(&data);
    let mut request = sample_request("fake-runtime");
    request.kind = JobKind::Func;
    let prepared = worker
        .pipeline
        .prepare(&request, &data.path().join("job"))
        .expect("prepare passes");
    let mut result = worker
        .pipeline
        .evaluate(&request, &prepared)
        .expect("evaluate passes");
    worker
        .pipeline
        .attach_hardware(&request, &prepared, &mut result);
    assert!(result.hardware.is_none());
    assert!(
        !result
            .details
            .additional_properties
            .contains_key("hardware_reason")
    );
}

#[test]
fn attach_skips_disabled_capture() {
    let data = Scratch::new("attach-disabled");
    let config = EngineConfig {
        hw: HwConfig {
            enabled: false,
            ..HwConfig::default()
        },
        ..test_config(&data)
    };
    let worker = WorkerBuilder::new(
        config,
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::triton())],
    )
    .build_headless()
    .expect("builds with capture disabled");
    let request = sample_request("fake-runtime");
    let prepared = worker
        .pipeline
        .prepare(&request, &data.path().join("job"))
        .expect("prepare passes");
    let mut result = worker
        .pipeline
        .evaluate(&request, &prepared)
        .expect("evaluate passes");
    worker
        .pipeline
        .attach_hardware(&request, &prepared, &mut result);
    assert!(result.hardware.is_none());
    assert!(
        !result
            .details
            .additional_properties
            .contains_key("hardware_reason")
    );
}

#[test]
fn attach_reports_a_reason_when_capture_fails_without_failing_the_job() {
    let data = Scratch::new("attach-fail");
    let worker = WorkerBuilder::new(
        test_config(&data),
        Box::new(FailingCaptureMetal(FakeMetal::new())),
        vec![Box::new(FakeProvider::triton())],
    )
    .build_headless()
    .expect("builds with a failing capture");
    let request = sample_request("fake-runtime");
    let prepared = worker
        .pipeline
        .prepare(&request, &data.path().join("job"))
        .expect("prepare passes");
    let mut result = worker
        .pipeline
        .evaluate(&request, &prepared)
        .expect("evaluate passes");
    worker
        .pipeline
        .attach_hardware(&request, &prepared, &mut result);
    assert_eq!(result.status, PhaseStatus::Passed);
    assert!(result.hardware.is_none());
    let reason = result.details.additional_properties["hardware_reason"]
        .as_str()
        .expect("hardware_reason is a string");
    assert!(reason.contains("hardware not collected"), "{reason}");
}

#[test]
fn providers_with_unmet_requirements_are_declared_unavailable() {
    let data = Scratch::new("requirements");
    let unmet = FakeProvider {
        requirements: vec![Requirement::Arch {
            any_of: vec!["arch-that-does-not-exist".to_string()],
        }],
        ..FakeProvider::native_c("fake-unmet")
    };
    let worker = WorkerBuilder::new(
        test_config(&data),
        Box::new(FakeMetal::new()),
        vec![Box::new(FakeProvider::triton()), Box::new(unmet)],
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
    // C4：能力与环境摘要只在 runtimes[] 里，没有 implementation 轴。
    let declared = worker.catalogue.environment["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|runtime| runtime["id"] == "fake-unmet")
        .expect("unmet runtime is declared in environment.runtimes[]");
    assert_eq!(declared["ready"], false);
}

#[test]
fn builder_requires_a_wire_backend() {
    let data = Scratch::new("wire");
    let Err(error) = WorkerBuilder::new(
        test_config(&data),
        Box::new(NoWireMetal(FakeMetal::new())),
        vec![Box::new(FakeProvider::triton())],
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
        vec![Box::new(FakeProvider::triton())],
    )
    .build_headless() else {
        panic!("headless assembly needs a data_dir");
    };
    let message = format!("{error:#}");
    assert!(message.contains("data_dir"), "{message}");
}

#[test]
fn pipeline_rejects_requests_for_another_backend() {
    let data = Scratch::new("backend");
    let worker = build_worker(&data);
    let mut request = sample_request("fake-runtime");
    request.backend = "k1".to_string();
    let error = worker
        .pipeline
        .prepare(&request, &data.path().join("job"))
        .expect_err("backend mismatch is rejected before the provider runs");
    assert!(format!("{error:#}").contains("backend mismatch"));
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
