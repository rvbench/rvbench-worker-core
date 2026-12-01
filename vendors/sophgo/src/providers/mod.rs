//! Provider：Q5 的 Planned 骨架是**空 provider**——没有任何 runtime 实现。
//!
//! `providers()` 因此恒返回空列表；`open()` 会先在启动路径上以 `ChipUnsupported`
//! 失败，所以真实部署不会走到"注册了但没有 runtime"的 worker。
//!
//! 实现第一个软件栈时：在 `config.rs` 加 provider 块、在这里构造并返回它，
//! 并同步 `vendor.toml` 的 `providers` 与 `Cargo.toml` 的 `provider-*` feature。

use rvbench_worker_cli::anyhow::Result;
use rvbench_worker_cli::runtime::RuntimeProvider;

use crate::config::SophgoConfig;

/// 本部署声明的 provider 列表（Q5：空）。
pub fn providers(_config: &SophgoConfig) -> Result<Vec<Box<dyn RuntimeProvider>>> {
    Ok(Vec::new())
}
