//! Provider：worker-core 不携带任何具体 runtime 实现（FINAL §1.1/§1.6）。
//!
//! `vendors/spacemit` 在 worker-core 里只证明"板级 Metal + 芯片 profile 可注入 engine"，
//! 不声明 runtime：真实 `llvm` / `triton` provider 由 `runtime-spine-runtime` 的
//! `runtime-host` 提供，由 **fork（R05）** 在 `vendors/spacemit/src/vendor.rs` 里
//! 组装进 `providers()`。
//!
//! `providers()` 因此恒返回空列表——和 `vendors/zhihe` / `vendors/sophgo` 的 Planned
//! 骨架同一口径：编了没配 / 配了没编都必须在启动期表现成"没有 runtime"，而不是静默
//! 降级。engine 在启动期看到空列表会显式失败（没有可注册的 runtime）。

use rvbench_worker_cli::anyhow::Result;
use rvbench_worker_cli::runtime::RuntimeProvider;

use crate::config::SpacemitConfig;

/// 本部署声明的 provider 列表：worker-core 版本为空（真实 runtime 在 fork 注入）。
pub fn providers(_config: &SpacemitConfig) -> Result<Vec<Box<dyn RuntimeProvider>>> {
    Ok(Vec::new())
}
