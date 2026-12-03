//! 厂家无关的引擎配置（EngineConfig）。
//!
//! 厂家配置用 `#[serde(flatten)] engine: EngineConfig` 组合：通用字段（listen / url /
//! worker_id / board_id / data_dir / kinds / delivery / manager / hw / flags）在这里，
//! 板级字段（board.chip / cpus / ai_thread）与 provider 块在厂家 crate。
//!
//! 旧 worker 的 `Config` 字段保留为 `Option` 形式（旧配置兼容；装配期由 Phase 3 的
//! `WorkerBuilder` 校验必填项），这样厂家配置可以先只写自己关心的键。
//!
//! 红线 3：本文件不出现任何厂家名或板卡常量。

use std::collections::BTreeMap;
use std::path::PathBuf;

use rvbench_worker_contract::{DeliveryMode, JobKind, split_runtime_ref};
use serde::{Deserialize, Serialize};

use crate::flags::FlagsConfig;

fn default_poll_interval_secs() -> u64 {
    2
}

fn default_capacity() -> i64 {
    1
}

fn default_allow_claim() -> bool {
    true
}

/// 部署级的 worker 执行配置（R04；INTERFACES §4.3 / lead 冻结补充 2）。
///
/// - `threads`：effective requested_threads（1–8），经 `RVBENCH_THREADS` 注入，
///   并用于校验 `program.json.requested_threads` / `result.requested_threads`；
/// - `backend`：runtime 命名空间（部署决定；FINAL §5.3 的 runtime backend 字符串）。
///   wire 的 `JobRequest.backend` 是 wire BackendId，但 `program.json.backend` /
///   `RVBENCH_BACKEND` / `result.backend` 用这个命名空间；未配置时回退到 metal 的
///   wire backend 字符串。
///
/// 部署配置里显式写 `worker.threads` / `worker.backend`，并与 runtime-host 构造
/// provider 时使用的 `BuildCx.config`（backend/threads）保持一致（engine 会交叉校验）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WorkerConfig {
    /// effective requested_threads（1–8）。
    pub threads: u8,
    /// runtime backend 命名空间（None = 回退 wire backend 字符串）。
    pub backend: Option<String>,
}

fn default_threads() -> u8 {
    1
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            threads: default_threads(),
            backend: None,
        }
    }
}

/// 采集开关与预算。全部有默认值，老配置不写也能跑。
///
/// 从旧 worker 的 `hw::HwConfig` 原样迁入：采集机制在 metal-interface，
/// 预算的配置面在 engine（PLAN v3 §5.2 / §6.3）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HwConfig {
    /// 关掉后不再附加 hardware，也不消耗任何采样时间。
    pub enabled: bool,
    /// 每个簇重复采样轮数，取中位数。
    pub samples: i64,
    /// 中位延迟超过该值（毫秒）只采一轮：大 kernel 上重复采样只会拖长 job。
    pub repeat_above_ms: f64,
    /// 全部采集轮次的总预算（毫秒）；用尽即停，并在 reason 里如实记少的轮数。
    pub budget_ms: f64,
    /// 单轮超时（秒）。
    pub timeout_secs: u64,
    /// 只采这些簇；缺省为拓扑里的全部簇。
    pub clusters: Option<Vec<String>>,
    /// 覆盖事件表（扁平名，见厂家 Metal 的 `CounterDecl.name`）。
    pub events: Option<Vec<String>>,
    /// 按 runtime 覆盖上面的预算项，键为 runtime id（不含版本）。
    ///
    /// 一次 perf pass 就是一次进程启动，对 native-c 是毫秒级，对 JIT 栈是十几秒。
    /// 用同一个轮数对待两者，等于让便宜的那个为贵的那个买单。
    pub per_runtime: BTreeMap<String, RuntimeOverrides>,
}

/// 某个 runtime 的预算覆盖；未写的项沿用 `HwConfig` 的全局值。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RuntimeOverrides {
    pub samples: Option<i64>,
    pub repeat_above_ms: Option<f64>,
    pub budget_ms: Option<f64>,
    pub timeout_secs: Option<u64>,
    pub clusters: Option<Vec<String>>,
    pub events: Option<Vec<String>>,
}

impl HwConfig {
    /// 把 runtime 的覆盖叠到全局值上。版本 pin 不参与匹配：预算按栈定，不按补丁版本。
    pub fn for_runtime(&self, runtime: &str) -> HwConfig {
        let (id, _) = split_runtime_ref(runtime);
        let Some(overrides) = self.per_runtime.get(id) else {
            return self.clone();
        };
        HwConfig {
            enabled: self.enabled,
            samples: overrides.samples.unwrap_or(self.samples),
            repeat_above_ms: overrides.repeat_above_ms.unwrap_or(self.repeat_above_ms),
            budget_ms: overrides.budget_ms.unwrap_or(self.budget_ms),
            timeout_secs: overrides.timeout_secs.unwrap_or(self.timeout_secs),
            clusters: overrides.clusters.clone().or_else(|| self.clusters.clone()),
            events: overrides.events.clone().or_else(|| self.events.clone()),
            per_runtime: self.per_runtime.clone(),
        }
    }
}

impl Default for HwConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            samples: 3,
            repeat_above_ms: 5000.0,
            budget_ms: 120_000.0,
            timeout_secs: 300,
            clusters: None,
            events: None,
            per_runtime: BTreeMap::new(),
        }
    }
}

/// 厂家无关的引擎配置。
///
/// 这里**只**放"任何厂家/板卡都成立"的字段；板级事实（chip / clusters / AI thread）
/// 在 `BoardProfile`（metal-interface）与厂家配置里，不在这里出现。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EngineConfig {
    /// 宿主指标转发地址（manager 的 host metrics）；不是本 worker 的 metrics 端点。
    #[serde(default)]
    pub host_metrics_url: Option<String>,
    #[serde(default)]
    pub listen: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub board_id: Option<String>,
    /// 状态库 / 探针产物目录；headless 装配要求显式配置。
    #[serde(default)]
    pub data_dir: Option<PathBuf>,
    #[serde(default)]
    pub kinds: Option<Vec<JobKind>>,
    #[serde(default)]
    pub delivery: Option<DeliveryMode>,
    /// `None` = 独立运行（不连 manager）。
    #[serde(default)]
    pub manager: Option<String>,
    /// Static manager token（rvbw_…）。最低优先级：env 与 token 文件优先。
    #[serde(default)]
    pub manager_token: Option<String>,
    /// manager 轮询间隔（秒）。必须明显小于 manager 的 30s lease TTL。
    #[serde(default = "default_poll_interval_secs")]
    pub poll_interval_secs: u64,
    /// 每个 (runtime, context) 槽位的并发作业数。
    #[serde(default = "default_capacity")]
    pub capacity: i64,
    /// 没有任何 token 时走 first-claim 流程，而不是启动失败。
    #[serde(default = "default_allow_claim")]
    pub allow_claim: bool,
    /// 硬件采集预算。新键名是 `hw`；`hw_metrics` 是旧配置的别名。
    #[serde(default, alias = "hw_metrics")]
    pub hw: HwConfig,
    /// env.json 的安装根目录（`envs_root/<env_dir>/env.json`）。
    ///
    /// 启动期 discover_installs；缺失 env 的 runtime 标 not-ready（alpha 不崩溃）。
    /// 厂家部署配置会显式给出。
    #[serde(default)]
    pub envs_root: Option<PathBuf>,
    /// 部署级 worker 执行配置（threads / runtime backend 命名空间）。
    #[serde(default)]
    pub worker: WorkerConfig,
    /// 部署声明的运行期 flag（Phase 5 注册表校验，未知 key 是启动错误）。
    #[serde(default)]
    pub flags: FlagsConfig,
}

impl EngineConfig {
    /// 部署配置的静态校验（装配期 fail closed）。
    pub fn validate_worker(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=8).contains(&self.worker.threads),
            "worker.threads must be in 1..=8 (got {})",
            self.worker.threads
        );
        if let Some(backend) = &self.worker.backend {
            anyhow::ensure!(
                !backend.trim().is_empty(),
                "worker.backend must not be blank when set"
            );
        }
        Ok(())
    }
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            host_metrics_url: None,
            listen: None,
            url: None,
            worker_id: None,
            board_id: None,
            data_dir: None,
            kinds: None,
            delivery: None,
            manager: None,
            manager_token: None,
            poll_interval_secs: default_poll_interval_secs(),
            capacity: default_capacity(),
            allow_claim: default_allow_claim(),
            hw: HwConfig::default(),
            envs_root: None,
            worker: WorkerConfig::default(),
            flags: FlagsConfig::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hw_config_defaults_match_the_old_worker() {
        let hw = HwConfig::default();
        assert!(hw.enabled);
        assert_eq!(hw.samples, 3);
        assert_eq!(hw.repeat_above_ms, 5000.0);
        assert_eq!(hw.budget_ms, 120_000.0);
        assert_eq!(hw.timeout_secs, 300);
        assert!(hw.clusters.is_none());
        assert!(hw.events.is_none());
        assert!(hw.per_runtime.is_empty());

        let parsed: HwConfig = serde_json::from_value(json!({})).unwrap();
        assert_eq!(parsed.samples, 3);
        assert!(
            serde_json::from_value::<HwConfig>(json!({"unknown_budget": 1})).is_err(),
            "hw config must reject unknown keys"
        );
    }

    #[test]
    fn hw_per_runtime_overrides_ignore_version_pins() {
        let mut per_runtime = BTreeMap::new();
        per_runtime.insert(
            "fake-runtime".to_string(),
            RuntimeOverrides {
                samples: Some(1),
                timeout_secs: Some(5),
                ..RuntimeOverrides::default()
            },
        );
        let hw = HwConfig {
            per_runtime,
            ..HwConfig::default()
        };
        let overridden = hw.for_runtime("fake-runtime@0.2");
        assert_eq!(overridden.samples, 1);
        assert_eq!(overridden.timeout_secs, 5);
        assert_eq!(overridden.budget_ms, hw.budget_ms);
        assert!(overridden.enabled);
        let untouched = hw.for_runtime("other-runtime");
        assert_eq!(untouched.samples, hw.samples);
        assert_eq!(untouched.timeout_secs, hw.timeout_secs);
    }

    #[test]
    fn engine_config_fills_missing_generic_fields_with_defaults() {
        let config: EngineConfig =
            serde_json::from_value(json!({"listen": "127.0.0.1:18802"})).unwrap();
        assert_eq!(config.listen.as_deref(), Some("127.0.0.1:18802"));
        assert!(config.url.is_none());
        assert!(config.data_dir.is_none());
        assert!(config.kinds.is_none());
        assert!(config.delivery.is_none());
        assert!(config.manager.is_none());
        assert_eq!(config.poll_interval_secs, 2);
        assert_eq!(config.capacity, 1);
        assert!(config.allow_claim);
        assert!(config.hw.enabled);
        assert!(config.flags.entries.is_empty());
    }

    #[test]
    fn engine_config_composes_with_a_vendor_block_via_flatten() {
        #[derive(Debug, Deserialize)]
        struct VendorConfig {
            #[serde(flatten)]
            engine: EngineConfig,
            board: serde_json::Value,
        }

        let config: VendorConfig = serde_json::from_value(json!({
            "listen": "127.0.0.1:18802",
            "worker_id": "w-1",
            "board": {"chip": "fake-chip"},
            "hw": {"samples": 1, "per_runtime": {"fake-runtime": {"samples": 1}}},
            "flags": {"executor.accept_direct": true}
        }))
        .unwrap();
        assert_eq!(config.board["chip"], "fake-chip");
        assert_eq!(config.engine.worker_id.as_deref(), Some("w-1"));
        assert_eq!(config.engine.hw.samples, 1);
        assert_eq!(config.engine.hw.for_runtime("fake-runtime").samples, 1);
        assert_eq!(
            config.engine.flags.entries["executor.accept_direct"],
            json!(true)
        );
    }

    #[test]
    fn worker_section_defaults_to_single_thread_and_wire_backend() {
        let config: EngineConfig = serde_json::from_value(json!({"listen": "x"})).unwrap();
        assert_eq!(config.worker.threads, 1);
        assert!(config.worker.backend.is_none());
        assert!(config.envs_root.is_none());

        let parsed: EngineConfig = serde_json::from_value(json!({
            "envs_root": "/opt/rvbench/envs",
            "worker": {"threads": 8, "backend": "test-backend"}
        }))
        .unwrap();
        assert_eq!(
            parsed.envs_root.as_deref(),
            Some(std::path::Path::new("/opt/rvbench/envs"))
        );
        assert_eq!(parsed.worker.threads, 8);
        assert_eq!(parsed.worker.backend.as_deref(), Some("test-backend"));

        // 未知 worker 键是配置错误（部署期 fail closed）。
        assert!(
            serde_json::from_value::<EngineConfig>(json!({"worker": {"threds": 8}})).is_err(),
            "worker section must reject typos"
        );
        // threads 超出 1..=8 在装配期拒绝（validate_worker）。
        let mut config = EngineConfig::default();
        config.worker.threads = 0;
        assert!(config.validate_worker().is_err());
        config.worker.threads = 9;
        assert!(config.validate_worker().is_err());
        config.worker.threads = 8;
        config.worker.backend = Some("  ".to_string());
        assert!(config.validate_worker().is_err());
    }

    #[test]
    fn engine_config_accepts_the_legacy_hw_metrics_key() {
        let config: EngineConfig =
            serde_json::from_value(json!({"hw_metrics": {"enabled": false, "samples": 1}}))
                .unwrap();
        assert!(!config.hw.enabled);
        assert_eq!(config.hw.samples, 1);
    }
}
