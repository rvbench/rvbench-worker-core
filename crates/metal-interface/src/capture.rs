//! 采集预算与 wire-free 的采集结果（PLAN v3 §5.2 MeasurementSet 的"消费者"侧）。
//!
//! 本 crate 不依赖 wire：厂家的 capture 返回 [Capture]，engine 再把它投影成
//! HardwareMetrics（HwScope / HwTopology / HwCounter / HwDerived / HwClusterMetrics）。
//! 这样"采集机制"与"wire schema"各自演进，metal-interface 保持 wire-free（红线 4）。

use crate::profile::ClusterKind;

/// 单簇采集采样轮数的统一上限（`CaptureBudget::rounds_for`、厂家采集实现与 engine flag 共用）。
pub const MAX_CAPTURE_SAMPLES: i64 = 32;

/// 一次采集的预算。由 engine 从配置（旧的 HwConfig，含 per_runtime 覆盖）构造后传入，
/// 所以这里不出现 runtime id / 配置键——预算已经算好了。
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureBudget {
    /// 关掉后不附加 hardware，也不消耗任何采样时间。
    pub enabled: bool,
    /// 每个簇重复采样轮数，取中位数。
    pub samples: i64,
    /// 中位延迟超过该值（毫秒）只采一轮：大 kernel 上重复采样只会拖长 job。
    pub repeat_above_ms: f64,
    /// 全部采集轮次的总预算（毫秒）；用尽即停，并在 reason 里如实记少的轮数。
    pub budget_ms: f64,
    /// 单轮超时（秒）。
    pub timeout_secs: u64,
    /// 只采这些簇；None 为拓扑里的全部簇。
    pub clusters: Option<Vec<String>>,
    /// 覆盖事件表（扁平名，见厂家的 CounterDecl.name）。
    pub events: Option<Vec<String>>,
    /// 显式开启 ROI 门控：只在 harness 的 enable/disable 窗口内计数。
    ///
    /// `false`（默认）时按全进程采集 —— 那会把 import / JIT / reference / 初始化
    /// 都算进去。**开启后若门控没触发，不得静默回退**到全进程计数：
    /// metal 必须如实报 `roi_gated: false` + `roi_degradation`，
    /// 由上层放弃这份被污染的计数（纳入 `v0.1.0-alpha` 契约）。
    pub roi_gated: bool,
}

impl Default for CaptureBudget {
    fn default() -> Self {
        Self {
            enabled: true,
            samples: 3,
            repeat_above_ms: 5000.0,
            budget_ms: 120_000.0,
            timeout_secs: 300,
            clusters: None,
            events: None,
            roi_gated: false,
        }
    }
}

impl CaptureBudget {
    /// 按已测出的中位延迟决定这次实际重复几轮（大 kernel 只采一轮）。
    pub fn rounds_for(&self, median_ms: Option<f64>) -> i64 {
        match median_ms {
            Some(ms) if ms > self.repeat_above_ms => 1,
            _ => self.samples.clamp(1, MAX_CAPTURE_SAMPLES),
        }
    }
}

/// 一次采集的完整结果（wire-free）。
#[derive(Clone, Debug, Default)]
pub struct Capture {
    /// 主采样簇（拓扑里第一个真正采到数的簇）；顶层 derived 与 scope 都描述它。
    pub scope: CaptureScope,
    /// 逐簇读数：热力图与 topology 的 sampled 标记。
    pub clusters: Vec<ClusterCapture>,
    /// 合并后的计数器（逐簇中位再取中位），顶层 summary 用。
    pub counters: Vec<CounterValue>,
    /// 主簇的派生值。
    pub derived: Vec<DerivedValue>,
    /// 任一轮失败但继续采到的原因（例如 `budget_exhausted:N`）。
    ///
    /// `v0.1.0-alpha` 过渡约定：部分厂家（如 K3）会在本字段附带分号分隔的
    /// `pass_clusters=<cluster>=<thread>:<mechanism>:<scope>,...` 逐簇绑定与混合簇标注，
    /// 由 `trace.rs` 提取进 `cluster_notes`；因此非空 `reason` 不代表硬件采集失败。
    /// 该文本侧信道仅为过渡约定，计划于 `v0.2.0-alpha` 上收为 [`ClusterCapture`] 结构化字段。
    pub reason: Option<String>,
    /// 逐簇变异系数超过阈值（默认 5%）→ 结果不稳定。
    pub unstable: bool,
    /// 采集总耗时（毫秒）。
    pub elapsed_ms: f64,
    /// 计数是否真的只覆盖了 ROI 窗口（harness 的 enable/disable 之间）。
    ///
    /// `false` 有两种情况，必须用 `roi_degradation` 区分：
    /// - 请求就没开门控（`roi_requested == false`）→ 正常，全进程计数；
    /// - 请求开了门控但没触发 → **数据被污染**，上层应放弃这份计数。
    pub roi_gated: bool,
    /// 请求是否开启了 ROI 门控。
    pub roi_requested: bool,
    /// 门控未触发时的原因（如 `roi_gate_not_triggered`）；`None` 表示未请求或已触发。
    pub roi_degradation: Option<String>,
    /// ROI 窗口的实际时长（毫秒）；门控未生效时为 `None`。
    pub roi_window_ms: Option<f64>,
    /// 采样前后的板卡温频快照（wire-free 的键值对；读不到的项直接缺席，纳入 `v0.1.0-alpha` 契约）。
    ///
    /// 约定键（对齐 `spacemit` 与 `worker-engine/src/trace.rs` 实测口径；厂家可扩展，但不要改已有键名）：
    /// - `cluster_temps_mc:<name>` => `"<毫摄氏度>"`，例如 `("cluster_temps_mc:cluster0_thermal", "51000")`；
    /// - `cpu_freq_khz:cpu<N>` => `"<kHz>"`，例如 `("cpu_freq_khz:cpu0", "1600000")`；
    /// - `governor` => `"<调频策略>"`，例如 `("governor", "performance")`。
    ///
    /// `freq_dropped` 由 `trace.rs::board_telemetry` 对比前后 `cpu_freq_khz:cpu<N>` 自动派生，
    /// 金属层单次快照无需填写；所有项仅作归因证据，不参与任何判定。
    pub telemetry_before: Option<Vec<(String, String)>>,
    pub telemetry_after: Option<Vec<(String, String)>>,
}

/// scope 投影：描述这次采样到底覆盖了什么。
#[derive(Clone, Debug, Default)]
pub struct CaptureScope {
    pub cluster: Option<String>,
    pub duration_ms: Option<f64>,
    pub samples: i64,
    pub cv_max: Option<f64>,
}

/// 一个簇的采样结果。
///
/// `v0.1.0-alpha` 契约边界（metal D3）：
/// - 逐簇绑核与单簇/混合簇标注目前通过 [`Capture::reason`] 中的 `pass_clusters=...`
///   过渡约定透传，本结构体暂不新增绑定/混合簇字段，待 `v0.2.0-alpha` 结构化补齐；
/// - 多路复用占比 `pcnt_running` 暂未进入 `ClusterCapture` / [`CounterValue`]，
///   L4 `pmu-raw.json` 保持 `pcnt_running: null`，待 `v0.2.0-alpha` 补齐。
#[derive(Clone, Debug, Default)]
pub struct ClusterCapture {
    pub id: String,
    pub kind: ClusterKind,
    /// 这一簇是否真的采到了数（拓扑里要如实标 sampled）。
    pub sampled: bool,
    /// 各轮计数的中位数：手算派生值要对得上，就必须和 derived 用同一份计数。
    pub counters: Vec<CounterValue>,
    pub derived: Vec<DerivedValue>,
    pub cv: Option<f64>,
    pub wall_ms: Option<f64>,
    pub rounds: i64,
}

/// 一条计数器读数。测不到就是 supported=false + value=null + 原因，不用 0 冒充。
///
/// `v0.1.0-alpha` 暂不携带 `pcnt_running`（多路复用占比）；`trace.rs` 保持输出 `null`，
/// 待 `v0.2.0-alpha` 补齐。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CounterValue {
    pub name: String,
    pub unit: Option<&'static str>,
    pub supported: bool,
    pub value: Option<f64>,
    /// supported=false 时的原因（例如事件在 PMU 上不存在）。
    pub reason: Option<String>,
}

/// 一条派生值读数（ipc 等口径只由厂家的 profile/采集实现定义一次）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DerivedValue {
    pub name: String,
    pub unit: Option<&'static str>,
    /// 派生成功才有值；`None` 表示这个派生值这次不可用（**不是** 0）。
    pub value: Option<f64>,
    /// `value == None` 且**原因是读数不足**时给出，例如
    /// `denominator_zero` / `denominator_counter_unavailable` / `always_zero_on_a100`。
    ///
    /// 与 `CounterValue.supported` 的区别：那是"硬件没有这个计数器"（unsupported），
    /// 这是"计数器有、也读到了，但不足以支撑这个派生值"（insufficient）。
    /// 两者在 L1 里是并列的 `status`，都不允许用 0 冒充。
    /// `None` 且本字段也是 `None` 时，engine 按 `unavailable` 处理。
    pub insufficient: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_for_clamps_samples_to_shared_max_capture_samples() {
        let low = CaptureBudget {
            samples: 0,
            ..CaptureBudget::default()
        };
        assert_eq!(low.rounds_for(Some(1.0)), 1);

        let high = CaptureBudget {
            samples: MAX_CAPTURE_SAMPLES + 50,
            ..CaptureBudget::default()
        };
        assert_eq!(high.rounds_for(Some(1.0)), MAX_CAPTURE_SAMPLES);
        assert_eq!(high.rounds_for(None), MAX_CAPTURE_SAMPLES);
        assert_eq!(high.rounds_for(Some(9_999.0)), 1);
    }
}
