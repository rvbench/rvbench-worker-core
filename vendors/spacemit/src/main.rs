//! SpacemiT worker 入口：PLAN v3 §7.7 的薄 main（一行注入）。
//!
//! 装配（读配置 → 打开 Metal → 构造 provider → 起服务）全部在 `rvbench-worker-cli`；
//! 这里只有厂家注入的三项：`CHIPS` / `open` / `providers`（见 `vendor::SpacemitVendor`）。
fn main() -> rvbench_worker_cli::anyhow::Result<()> {
    rvbench_worker_cli::main::<rvbench_worker_spacemit::vendor::SpacemitVendor>()
}
