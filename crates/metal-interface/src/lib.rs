//! 机器事实接口：`Metal` / `ChipDescriptor` / `BoardProfile` / `CommandHost` / `Affinity`。
//!
//! 设计边界（PLAN v3 §5）：
//! - 只回答"这台机器怎么跑命令、有哪些簇与计数器"，不认识 `JobRequest` / `RuntimeDecl`；
//! - 不依赖 wire（本 crate 不依赖 `rvbench-worker-contract`、axum、rusqlite）；
//! - `ChipDescriptor.wire_backend` 是唯一与 wire 有关的字段，且只是字符串，
//!   由 engine 解析成 `BackendId`，解析失败即 `WireBackendMissing`。
//!
//! **Phase 0 状态**：空壳。类型面在 Phase 1 落地（`chip.rs` / `profile.rs` / `machine.rs` /
//! `process.rs` / `capture.rs`）。此处不提前定义签名，避免与 Phase 1 的类型面返工。
