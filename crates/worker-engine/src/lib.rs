//! 厂家无关的 worker 引擎：`EngineConfig` / `Pipeline` / `Executor` / `Control` / `Http` /
//! `Flags` / `WorkerBuilder`。
//!
//! 硬规则（PLAN v3 §6.2）：
//! - 本 crate **不得**出现任何厂家名或板卡常量（红线 3）；
//! - 准入、状态机、租约、outbox、HTTP 只在这里实现一份，厂家不得复制（红线 12）；
//! - 装配入口是 `WorkerBuilder`，厂家通过 `Metal` + `Box<dyn RuntimeProvider>` 注入。
//!
//! Phase 2（W20）状态：`WorkerBuilder` 只到 headless —— 装配 `Pipeline` 并跑一次
//! catalogue；`Executor` / `Control` / `Http` 在 Phase 3（W30）补齐。

use anyhow::{Result, anyhow, bail};
use rvbench_metal_interface::Metal;
use rvbench_runtime_interface::RuntimeProvider;
use rvbench_worker_contract::BackendId;
use serde_json::Value;

pub mod config;
pub mod flags;
pub mod pipeline;

pub use config::{EngineConfig, HwConfig, RuntimeOverrides};
pub use flags::{FlagKey, FlagSpec, Flags};
pub use pipeline::{Catalogue, Pipeline};

/// headless 装配入口：`EngineConfig` + `Metal` + provider 列表 → `Pipeline` + `Catalogue`。
///
/// 只做 Phase 2 的装配：不建 `Store`、不连 manager、不开 HTTP。
pub struct WorkerBuilder {
    config: EngineConfig,
    metal: Box<dyn Metal>,
    providers: Vec<Box<dyn RuntimeProvider>>,
}

impl WorkerBuilder {
    pub fn new(
        config: EngineConfig,
        metal: Box<dyn Metal>,
        providers: Vec<Box<dyn RuntimeProvider>>,
    ) -> Self {
        Self {
            config,
            metal,
            providers,
        }
    }

    /// 追加一个已构建好的 provider（通常厂家 `providers()` 返回的列表）。
    pub fn with_provider(mut self, provider: Box<dyn RuntimeProvider>) -> Self {
        self.providers.push(provider);
        self
    }

    /// 装配并以 probe 一次启动：catalogue 失败（没有可用 runtime）即启动失败。
    pub fn build(self) -> Result<HeadlessWorker> {
        let backend = metal_backend(self.metal.as_ref())?;
        let data_dir = self.config.data_dir.clone().ok_or_else(|| {
            anyhow!("EngineConfig.data_dir is required: probe artefacts live under it")
        })?;
        std::fs::create_dir_all(&data_dir)?;
        let pipeline = Pipeline::new(backend, self.metal, self.providers, self.config.hw.clone());
        let catalogue = pipeline.catalogue(&data_dir.join("probe"))?;
        Ok(HeadlessWorker {
            config: self.config,
            pipeline,
            catalogue,
        })
    }
}

/// 装配完成的 headless worker：执行面还没有，但 catalogue 已经 probe 完。
pub struct HeadlessWorker {
    pub config: EngineConfig,
    pub pipeline: Pipeline,
    pub catalogue: Catalogue,
}

/// `ChipDescriptor.wire_backend` 是 metal 里唯一与 wire 有关的字符串；
/// 在这里解析成 wire 的 `BackendId`，失败就是 `WireBackendMissing` 语义（PLAN v3 §5.1 / §7.7）。
fn metal_backend(metal: &dyn Metal) -> Result<BackendId> {
    let descriptor = metal.descriptor();
    let Some(raw) = descriptor.wire_backend else {
        bail!(
            "chip {} declares no wire backend: this deployment cannot register until the wire              BackendId exists",
            descriptor.id
        );
    };
    serde_json::from_value::<BackendId>(Value::String(raw.to_string())).map_err(|error| {
        anyhow!(
            "chip {} wire backend {raw:?} is unknown to this wire version: {error}",
            descriptor.id
        )
    })
}
