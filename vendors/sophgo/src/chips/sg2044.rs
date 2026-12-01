//! Sophgo SG2044（Planned）：只有 descriptor 事实，没有 `BoardProfile`（Q5）。
//!
//! 实现一颗可运行芯片时：把 `STATUS` 改成 `Ga`、补上 wire backend、在本文件加
//! `pub fn profile(...) -> BoardProfile`（见 docs/vendor-template.md 的模板）。

use rvbench_worker_cli::metal::ChipStatus;

/// 生命周期：Planned = 只有 descriptor，`open()` 必须失败（PLAN §5.6）。
pub const STATUS: ChipStatus = ChipStatus::Planned;

/// wire 身份：Planned 芯片连 wire `BackendId` 都还没有，所以是 `None`（§5.1）。
pub const WIRE_BACKEND: Option<&'static str> = None;
