//! W30 全量装配 / WorkerBuilder 验收（PLAN v3 §5.7、§7.7、§18.3 的代码侧）。
//!
//! 1. WorkerBuilder 接受非厂家 Metal，装配期校验（芯片身份 / Planned / 必填项 / 独占锁）；
//! 2. /capabilities 返回合法 registration（fake backend / board_id / runtimes / slots）；
//! 3. 一个 fake 作业从 POST /jobs 跑到 state=done、correct=true（含 hardware 附加）；
//! 4. bind() 拿随机端口 → local_addr() → run_bound() 的启动 API。

mod support;

use std::time::Duration;

use anyhow::Result;
use rvbench_metal_interface::testing::FakeMetal;
use rvbench_metal_interface::{
    BoardProfile, Capture, CaptureBudget, ChipDescriptor, ChipStatus, CommandHost, HostFacts,
    Invocation, Metal, OutputLimits, ProcessOutput,
};
use rvbench_worker_contract::JobKind;
use rvbench_worker_engine::WorkerBuilder;
use serde_json::{Value, json};

use support::{
    BOARD_ID, FakeProvider, RUNTIME_ID, Scratch, build_worker, build_worker_with, sample_request,
    test_config,
};

#[tokio::test]
async fn full_worker_serves_capabilities_and_runs_a_job_end_to_end() {
    let data = Scratch::new("full");
    let worker = build_worker(&data);
    let worker = worker.bind().await.expect("worker binds a random port");
    let address = worker
        .local_addr()
        .expect("bound listener exposes its address");
    tokio::spawn(worker.run_bound());

    let client = reqwest::Client::new();
    let base = format!("http://{address}");
    let health: Value = client
        .get(format!("{base}/healthz"))
        .send()
        .await
        .expect("healthz reachable")
        .json()
        .await
        .expect("healthz json");
    assert_eq!(health["ok"], true);

    let capabilities: Value = client
        .get(format!("{base}/capabilities"))
        .send()
        .await
        .expect("capabilities reachable")
        .json()
        .await
        .expect("capabilities json");
    assert_eq!(capabilities["backend"], "k3");
    assert_eq!(capabilities["board_id"], BOARD_ID);
    assert_eq!(capabilities["worker_id"], support::WORKER_ID);
    assert_eq!(capabilities["runtimes"][0]["id"], RUNTIME_ID);
    assert_eq!(capabilities["runtimes"][0]["ready"], true);
    assert_eq!(capabilities["slots"].as_array().unwrap().len(), 2);

    let request = sample_request(JobKind::Performance);
    let accepted: Value = client
        .post(format!("{base}/jobs"))
        .json(&json!({"request": request}))
        .send()
        .await
        .expect("job accepted")
        .json()
        .await
        .expect("job json");
    let job_id = accepted["job_id"].as_str().expect("job id").to_string();

    let mut record = accepted;
    for _ in 0..200 {
        record = client
            .get(format!("{base}/jobs/{job_id}?wait=1"))
            .send()
            .await
            .expect("job poll")
            .json()
            .await
            .expect("job json");
        if record["state"] != "queued" && record["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(record["state"], "done", "{record}");
    assert_eq!(record["evaluation"]["details"]["correct"], true);
    assert_eq!(record["evaluation"]["hardware"]["platform"], "fake-chip");
    assert!(record["finished_at"].as_str().is_some());
}

#[test]
fn builder_requires_every_identity_field() {
    fn missing_error(field: &str) -> anyhow::Error {
        let data = Scratch::new("missing");
        let mut config = test_config(&data);
        match field {
            "listen" => config.listen = None,
            "url" => config.url = None,
            "worker_id" => config.worker_id = None,
            "board_id" => config.board_id = None,
            "data_dir" => config.data_dir = None,
            "kinds" => config.kinds = Some(Vec::new()),
            "delivery" => config.delivery = None,
            other => unreachable!("unknown field {other}"),
        }
        build_worker_with(config)
            .err()
            .expect("a missing required field must fail assembly")
    }

    for field in [
        "listen",
        "url",
        "worker_id",
        "board_id",
        "data_dir",
        "kinds",
        "delivery",
    ] {
        let error = missing_error(field);
        assert!(format!("{error:#}").contains(field), "{field}: {error:#}");
    }
}

#[test]
fn builder_refuses_a_second_worker_on_the_same_data_dir() {
    let data = Scratch::new("lock");
    let first = build_worker(&data);
    let Err(error) = build_worker_with(test_config(&data)) else {
        panic!("a second worker on the same data_dir must not build");
    };
    assert!(
        format!("{error:#}").contains("already running"),
        "{error:#}"
    );
    drop(first);
}

#[tokio::test]
async fn run_bound_requires_a_bound_listener() {
    let data = Scratch::new("unbound");
    let worker = build_worker(&data);
    let error = worker
        .run_bound()
        .await
        .expect_err("an unbound worker must refuse to serve");
    assert!(format!("{error:#}").contains("not bound"), "{error:#}");
}

const OTHER_CHIP: ChipDescriptor = ChipDescriptor::new(
    "fake-other",
    "fake",
    "Fake Other",
    ChipStatus::Ga,
    Some("k3"),
);
const PLANNED_CHIP: ChipDescriptor = ChipDescriptor::new(
    "fake-planned",
    "fake",
    "Fake Planned",
    ChipStatus::Planned,
    None,
);

/// 描述符与 profile 身份不一致的 metal（§7.7 必须拒绝）。
struct MismatchedMetal(FakeMetal);

impl CommandHost for MismatchedMetal {
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        self.0.run_captured(invocation, limits)
    }
}

impl Metal for MismatchedMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        &OTHER_CHIP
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

/// Planned 芯片：有 descriptor 但禁止注册（§5.6）。
struct PlannedMetal(FakeMetal);

impl CommandHost for PlannedMetal {
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        self.0.run_captured(invocation, limits)
    }
}

impl Metal for PlannedMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        &PLANNED_CHIP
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

#[test]
fn builder_rejects_a_metal_whose_profile_disagrees_with_its_descriptor() {
    let data = Scratch::new("mismatch");
    let error = WorkerBuilder::new(
        test_config(&data),
        Box::new(MismatchedMetal(FakeMetal::new())),
        vec![Box::new(FakeProvider::new())],
    )
    .build()
    .err()
    .expect("chip identity mismatch must fail assembly");
    assert!(format!("{error:#}").contains("chip mismatch"), "{error:#}");
}

#[test]
fn builder_rejects_a_planned_chip() {
    let data = Scratch::new("planned");
    let error = WorkerBuilder::new(
        test_config(&data),
        Box::new(PlannedMetal(FakeMetal::new())),
        vec![Box::new(FakeProvider::new())],
    )
    .build()
    .err()
    .expect("a Planned chip must fail assembly");
    assert!(format!("{error:#}").contains("Planned"), "{error:#}");
}
