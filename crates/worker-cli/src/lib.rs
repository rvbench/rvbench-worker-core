//! 全仓唯一的 CLI 入口，同时是厂家 crate 的唯一依赖面（红线 5 / 红线 17）。
//!
//! 厂家 `main.rs` 只有一行 `worker_cli::main::<SpacemitVendor>()`；厂家源码里的
//! `metal` / `runtime` / `contract` / `engine` / `anyhow` / `serde` 全部从本 crate 取，
//! 这样厂家的 `Cargo.toml` 只需要一条 `rvbench-worker-cli`。

// 红线 5：厂家只写一条依赖，其余全部由本 crate re-export。
pub use anyhow;
pub use rvbench_metal_interface as metal;
pub use rvbench_runtime_interface as runtime;
pub use rvbench_worker_contract as contract;
pub use rvbench_worker_engine as engine;
pub use serde;
pub use serde_json;

/// Phase 0 占位入口：明确失败，不假装能跑。
///
/// W30 会替换为 `main::<V: VendorEntry>()`，由厂家注入 `CHIPS` / `open` / `providers`。
pub fn skeleton_main(vendor: &str) -> ! {
    eprintln!(
        "rvbench-worker-{vendor}: skeleton entry.\n\
         请改用 worker_cli::main::<Vendor>() 并配置 board.chip。"
    );
    std::process::exit(2)
}
