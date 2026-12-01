//! SpacemiT K5（Planned）：只有 descriptor，没有 profile，也没有空 `Metal` 实现（PLAN v3 §7.5）。
//!
//! 空实现会让人以为它能跑；[`crate::vendor::open`] 看到 `status = Planned` 直接返回
//! `ChipUnsupported`。K5 真正实现的前置是 wire 能表达 K5（Track B）。
//!
//! 本模块刻意不导出 `profile()` / `CAPTURE`：K5 的能力声明只有 descriptor 里的状态，
//! 任何"空 profile 也能跑"的路都会把失败点从启动期推到运行期。

use rvbench_worker_cli::metal::ChipStatus;

/// K5 的 descriptor 状态：Planned（descriptor 本身在 [`crate::vendor::CHIPS`] 里）。
pub const STATUS: ChipStatus = ChipStatus::Planned;
/// wire 还没有 K5 backend：`open()` 必须先报 `ChipUnsupported`，而不是 `WireBackendMissing`。
pub const WIRE_BACKEND: Option<&'static str> = None;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k5_descriptor_is_planned_and_has_no_wire_backend() {
        let descriptor = crate::vendor::CHIPS
            .iter()
            .find(|descriptor| descriptor.id == "spacemit-k5")
            .expect("chip-k5 feature must put spacemit-k5 into CHIPS");
        assert_eq!(descriptor.status, STATUS);
        assert_eq!(descriptor.wire_backend, WIRE_BACKEND);
        assert!(descriptor.is_planned());
    }
}
