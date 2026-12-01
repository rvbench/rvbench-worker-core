//! Runtime provider 合同：`RuntimeProvider` / `Prepared` / `Probe` / `Bench` / `Registry`。
//!
//! 依赖方向（PLAN v3 §2.4）：`runtime-interface` → `metal-interface` + `worker-contract`。
//! provider 只拿 `CommandHost`，看不到 `BoardProfile`，因此可以跨厂家复用。
//!
//! **Phase 0 状态**：空壳。代码在 Phase 2 从 `rvbench-spacemit-worker/src/runtime/`
//! 迁入（`mod.rs` / `registry.rs`）。
