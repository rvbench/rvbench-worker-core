//! 全仓唯一的 CLI 入口。
//!
//! 目标形态（PLAN v3 §5.4 / §7.7）：厂家 `main.rs` 只有一行
//! `worker_cli::main::<SpacemitVendor>()`；`clap` 只在本 crate 出现（红线 17）。
//!
//! **Phase 0 状态**：骨架。`VendorEntry` 的具体形状要到 Phase 3 才定稿
//! （PLAN v3 §15 Q6），现在不预设 trait，只提供各厂家二进制共用的占位入口，
//! 避免 Phase 0 就把一个可能返工的抽象固定下来。

/// Phase 0 占位入口：明确失败，不假装能跑。
///
/// Phase 3 会替换为 `main::<V: VendorEntry>()`，由厂家注入 `CHIPS` / `open` / `providers`。
pub fn skeleton_main(vendor: &str) -> ! {
    eprintln!(
        "rvbench-worker-{vendor}: Phase 0 skeleton.\n\
         该二进制目前只验证 workspace 与依赖方向；配置装配、Metal 打开与 provider 注册在 Phase 3 落地。\n\
         计划见 PLAN-2026-11-30-worker组件拆分与跨厂家metal-v3.md §10。"
    );
    std::process::exit(2)
}
