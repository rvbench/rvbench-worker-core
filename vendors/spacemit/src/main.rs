//! SpacemiT worker 入口。
//!
//! **Phase 0 状态**：壳。只验证 workspace、`vendor.toml` 命名与依赖方向
//! （`vendors/spacemit` → `worker-cli` 一条边）。
//!
//! Phase 1–3 依次补上：
//! - `src/vendor.rs`：`CHIPS` / `open()` / `providers()`（Phase 1）；
//! - `src/chips/{k1,k3,k5}.rs`：每芯片一份 `BoardProfile`（Phase 1）；
//! - `src/metal.rs`：`Metal` 实现 + `Affinity`（Phase 1）；
//! - `src/config.rs`：`SpacemitConfig`（`EngineConfig` + `board` + provider 段）（Phase 2）；
//! - 本文件收薄为 `worker_cli::main::<SpacemitVendor>()`（Phase 3）。
fn main() {
    rvbench_worker_cli::skeleton_main("spacemit")
}
