//! 每芯片一份 board profile 数据（PLAN v3 §5.2 / §7.3–§7.5）。
//!
//! 板级差异全部是数据：芯片模块只提供 `BoardProfile` 与采集计划，
//! [`crate::metal`] 只实现通用机制（跑命令 / 跑 perf / 取中位）。加一块板不改 metal 代码。

use rvbench_worker_cli::metal::{CounterValue, DerivedValue};

#[cfg(feature = "chip-k1")]
pub mod k1;
#[cfg(feature = "chip-k3")]
pub mod k3;
#[cfg(feature = "chip-k5")]
pub mod k5;

/// 派生公式签名：输入中位计数与墙钟毫秒，输出 derived 列表。
pub type DeriveFn = fn(&[CounterValue], Option<f64>) -> Vec<DerivedValue>;

/// 一块芯片的采集计划：通用 perf 采集机制从它取板级事实。
///
/// 与 `MeasurementSet` 的分工：profile 声明"有哪些计数器/派生值"（P5 要求 counter 有
/// event 或 selector），本计划补上单位、上报顺序、恒不可测单元与派生公式——这些没有
/// 对应的 metal-interface 类型（`CounterDecl` 不带 unit）。
#[derive(Clone, Copy)]
pub struct CapturePlan {
    /// (扁平名, perf 事件名, 单位)，顺序即上报顺序。旧 `hw/perf.rs::EVENTS`。
    pub events: &'static [(&'static str, &'static str, &'static str)],
    /// 只上报、不参与派生的事件。旧 `hw/perf.rs::EXTRA`。
    pub extra: &'static [(&'static str, &'static str, &'static str)],
    /// 恒不可测单元：(扁平名, 原因)。旧 `hw/perf.rs::ABSENT`。
    ///
    /// 不放进 `MeasurementSet.counters`：`CounterDecl` 要求 event/selector 至少一个（P5），
    /// 而它们在本机根本没有计数器。
    pub absent: &'static [(&'static str, &'static str)],
    /// perf 能同时开的事件上限（含软件事件）。0 = 本芯片不采计数器。
    pub max_events: usize,
    /// 派生公式。
    pub derive: DeriveFn,
}

/// 不采计数器的芯片（Legacy K1）的派生函数：返回空，不伪造派生值。
fn no_derive(_counters: &[CounterValue], _wall_ms: Option<f64>) -> Vec<DerivedValue> {
    Vec::new()
}

impl CapturePlan {
    /// 空计划：不跑 perf，派生值为空（K1 Legacy，P6 的 `no_counter`）。
    pub const NONE: Self = Self {
        events: &[],
        extra: &[],
        absent: &[],
        max_events: 0,
        derive: no_derive,
    };

    /// 本芯片全部"会上报"的事件（含只上报的 extra），顺序稳定。
    pub fn all_events(
        &self,
    ) -> impl Iterator<Item = &'static (&'static str, &'static str, &'static str)> + '_ {
        self.events.iter().chain(self.extra)
    }
}
