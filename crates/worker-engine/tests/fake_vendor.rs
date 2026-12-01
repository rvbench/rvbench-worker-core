//! W60 FakeVendor：一个**非厂家**的"厂家入口"跑通全量装配（PLAN v3 §5.7 / Phase 6）。
//!
//! 红线 3 要求 engine 不认识任何厂家；worker-cli 的 `Vendor` trait 又依赖 engine，
//! 所以 engine 的集成测试不能链接 `rvbench-worker-cli`（否则就是反向依赖）。
//! 这里用**同形状的本地 `FakeVendor`** 证明最小契约在 engine 侧成立：
//!
//! - 3 个符号：`chips()` / `open()` / `providers()`；
//! - 1 个 BoardProfile（`metal-interface` 的 `FakeMetal` 自带）；
//! - `WorkerBuilder::build()` → `bind()` 随机端口 → `GET /capabilities` 含 fake
//!   backend / board_id → `POST /jobs` 一次 fake 作业跑到 `state=done`。
//!
//! 芯片、后端、板卡全部是 `fake-*`，不出现任何真实厂家名。
//!
//! 与 W30 的 `full_worker.rs` 的分工：那边测 engine 的装配 API 本身（缺字段 / Planned /
//! 独占锁 / bind 前置条件）；这里测"加一个厂家只要 3 个符号 + 1 份 profile"这条
//! 跨厂家 enablement 路径，并断言 registration 的 `environment` 不夹带芯片/厂家身份。

mod support;

use std::time::Duration;

use anyhow::{Result, bail};
use rvbench_metal_interface::testing::{FAKE_BACKEND, FAKE_BOARD_ID, FAKE_CHIP, FakeMetal};
use rvbench_metal_interface::{ChipDescriptor, Metal};
use rvbench_runtime_interface::RuntimeProvider;
use rvbench_worker_contract::JobKind;
use rvbench_worker_engine::WorkerBuilder;
use serde_json::{Value, json};

use support::{FakeProvider, RUNTIME_ID, Scratch, WORKER_ID, sample_request, test_config};

/// 一个非厂家的"厂家入口"：形状与 `crates/worker-cli::Vendor` 的三个符号一致。
///
/// 真实厂家在 `vendors/<v>/src/vendor.rs` 里写同样的三件事（CHIPS / open / providers），
/// 由 `main.rs` 注入 `worker_cli::main::<XxxVendor>()`；engine 只见 `Metal` 与
/// `Box<dyn RuntimeProvider>`。
struct FakeVendor;

impl FakeVendor {
    /// 厂家 id（真实厂家与 `vendor.toml` 的 `name` 一致）。
    const NAME: &'static str = "fake";

    /// 本二进制编入的芯片（真实厂家是 feature 展开后的 `CHIPS` 常量）。
    const CHIPS: &'static [ChipDescriptor] = &[FAKE_CHIP];

    /// `CHIPS`：本二进制编入的芯片。
    fn chips() -> &'static [ChipDescriptor] {
        Self::CHIPS
    }

    /// `open()`：按 `board.chip` 打开芯片。失败必须显式（这里演示未编入芯片），
    /// 禁止回退到别的芯片（PLAN §5.6）。
    fn open(chip: &str) -> Result<Box<dyn Metal>> {
        if chip != FAKE_CHIP.id {
            let compiled: Vec<&str> = Self::CHIPS.iter().map(|chip| chip.id).collect();
            bail!(
                "chip {chip} is not compiled into the fake vendor binary; \
                 compiled chips: [{}] (no fallback)",
                compiled.join(", ")
            );
        }
        Ok(Box::new(FakeMetal::new()))
    }

    /// `providers()`：本部署声明的 provider 列表（真实厂家会按配置/feature 构造）。
    fn providers() -> Result<Vec<Box<dyn RuntimeProvider>>> {
        Ok(vec![Box::new(FakeProvider::new())])
    }
}

/// "加一个厂家 = 3 个符号 + 1 份 BoardProfile"：逐项断言契约形状。
#[test]
fn fake_vendor_entry_is_three_symbols_and_one_profile() {
    assert_eq!(FakeVendor::NAME, FAKE_CHIP.vendor);

    // 1. CHIPS：非厂家测试也必须给出合法 descriptor（Ga + wire 身份）。
    let chips = FakeVendor::chips();
    assert_eq!(chips.len(), 1);
    assert_eq!(chips[0].id, FAKE_CHIP.id);
    assert_eq!(chips[0].status, rvbench_metal_interface::ChipStatus::Ga);
    assert_eq!(chips[0].wire_backend, Some(FAKE_BACKEND));

    // 2. open()：descriptor 与 profile 身份一致，且 P1–P6 全过（engine 装配期会再校验）。
    let metal = FakeVendor::open(FAKE_CHIP.id).expect("fake chip must open");
    assert_eq!(metal.descriptor().id, FAKE_CHIP.id);
    assert_eq!(metal.profile().chip(), FAKE_CHIP.id);
    metal
        .profile()
        .validate(FAKE_CHIP.id)
        .expect("the single fake BoardProfile must pass P1-P6");

    // 3. providers()：声明的 runtime 与 FakeMetal 的 profile 对得上。
    let providers = FakeVendor::providers().expect("fake vendor builds providers");
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].id(), RUNTIME_ID);

    // 未编入的芯片：显式失败，不返回任何"保底 Metal"（禁止回退 K3 的同一条红线）。
    let error = FakeVendor::open("fake-unknown")
        .err()
        .expect("unknown chip must fail instead of falling back");
    let message = format!("{error:#}");
    assert!(message.contains("fake-unknown"), "{message}");
    assert!(message.contains("not compiled"), "{message}");
    assert!(
        message.contains(FAKE_CHIP.id),
        "must list compiled chips: {message}"
    );
}

/// 全量装配：/capabilities 带 fake backend / board_id，一次 fake 作业跑到 done。
#[tokio::test]
async fn fake_vendor_entry_serves_capabilities_and_finishes_a_job() {
    let data = Scratch::new("fake-vendor");
    let mut config = test_config(&data);
    // board_id 用 FakeMetal/厂家声明的事实，而不是 engine 的默认值：
    // 证明 registration 的身份来自"厂家注入的 Metal"，engine 只是投影。
    config.board_id = Some(FAKE_BOARD_ID.to_string());

    let worker = WorkerBuilder::new(
        config,
        FakeVendor::open(FAKE_CHIP.id).expect("fake chip opens"),
        FakeVendor::providers().expect("fake provider"),
    )
    .build()
    .expect("a fake vendor (3 symbols + 1 profile) must assemble a full worker");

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

    // registration 的 backend / board_id 来自 FakeVendor 注入的 Metal 与配置。
    assert_eq!(capabilities["backend"], FAKE_BACKEND);
    assert_eq!(capabilities["board_id"], FAKE_BOARD_ID);
    assert_eq!(capabilities["worker_id"], WORKER_ID);

    let runtimes = capabilities["runtimes"]
        .as_array()
        .expect("runtimes must be an array");
    let runtime = runtimes
        .iter()
        .find(|runtime| runtime["id"] == RUNTIME_ID)
        .expect("the fake provider must be advertised");
    assert_eq!(runtime["ready"], true);
    assert!(
        runtime["ops"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op == "add")),
        "probe ops must be advertised: {runtime}"
    );

    // 2 个 execution context = 2 个 slots（FakeMetal 的 profile 是唯一的板级数据来源）。
    assert_eq!(
        capabilities["slots"].as_array().expect("slots").len(),
        2,
        "one slot per execution context"
    );

    // PLAN §5.7：registration 不把 vendor / chip 身份塞进 environment（K3 摘要不被污染）。
    let environment = capabilities["environment"].to_string();
    assert!(
        !environment.contains(FAKE_CHIP.id),
        "environment must stay vendor/chip free: {environment}"
    );

    // 一次 fake 作业：POST /jobs → 轮询到 done。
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
    // hardware 的 platform 来自 FakeMetal 的 profile.identity（不是厂家配置）。
    assert_eq!(
        record["evaluation"]["hardware"]["platform"], FAKE_CHIP.id,
        "hardware identity must come from the vendor metal: {record}"
    );
    assert!(record["finished_at"].as_str().is_some());
}
