//! 厂家配置：`SpacemitConfig` = engine 通用段（`#[serde(flatten)]`）+ `board` 段
//! （PLAN v3 §7.1 / §7.2）。
//!
//! - `board.chip` 是新格式；`board.backend` 只做低成本归一，旧文件顶层 `backend` 块
//!   （`backend.backend`）不逐字兼容（PLAN §18 R-1）。
//! - **provider 块已从 worker-core 移除**（R02，FINAL §1.1/§1.6）：`llvm` / `triton` /
//!   `ruyi` 配置属具体 runtime 实现，由 `runtime-spine-runtime` 的 runtime-host 在
//!   fork（R05）里声明；本仓只保留板级事实。配置里出现这些旧块会被显式拒绝（避免
//!   "配了但没生效"的静默失败）。

use std::collections::BTreeMap;

use rvbench_worker_cli::anyhow;
use rvbench_worker_cli::engine::EngineConfig;
use rvbench_worker_cli::serde::{Deserialize, Serialize};
use rvbench_worker_cli::serde_json;

/// 板级配置（新格式的 `board` 段）。
///
/// `deny_unknown_fields` 是有意的：配置写错（`chp` / `cpu`）比"默默忽略"更危险，
/// 启动期就失败，不给"配了但没生效"留空间。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde", deny_unknown_fields, default)]
pub struct SpacemitBoardConfig {
    /// 芯片 id：`spacemit-k1` / `spacemit-k3` / `spacemit-k5`（新格式，PLAN §7.2）。
    #[serde(default)]
    pub chip: Option<String>,
    /// 旧写法的低成本兼容：`board.backend = "k3"` 等价于 `board.chip = "spacemit-k3"`。
    ///
    /// 旧 worker 的顶层 `backend` 块（provider 配置嵌在它里面）不做逐字兼容（§18 R-1），
    /// 格式切换由 W30 随 `main.rs` 一起完成。
    #[serde(default)]
    pub backend: Option<String>,
    /// 绑核 CPU 串（如 `0-3`）。K1 Legacy 用；K3 的簇是 profile 常量。
    #[serde(default)]
    pub cpus: Option<String>,
    /// 板级 AI-thread 注册开关。
    ///
    /// - `None`（未写）= 跟随芯片 profile 的声明（K3 声明 ai_thread，K1 不声明）；
    /// - `Some(false)` = 强制关闭（host 单测/CI 没有 /proc/set_ai_thread，必须能关）；
    /// - `Some(true)` = 强制开启。
    #[serde(default)]
    pub ai_thread: Option<bool>,
    /// 板级环境变量（旧 `Hardware::environment`）：所有子进程都合并，runtime 自己的 env
    /// 覆盖同名键。
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
}

impl SpacemitBoardConfig {
    /// 新格式的便利构造器（单测与 `config.example.json` 用）。
    pub fn new(chip: impl Into<String>) -> Self {
        Self {
            chip: Some(chip.into()),
            ..Self::default()
        }
    }

    /// 解析芯片 id：`board.chip` 优先，其次旧 `board.backend`；`k1`/`k3` 简写归一为
    /// `spacemit-*`。未配置返回 `None`（由 `vendor::open` 报显式错误）。
    pub fn chip_id(&self) -> Option<&str> {
        let raw = self.chip.as_deref().or(self.backend.as_deref())?;
        Some(match raw {
            "k1" => "spacemit-k1",
            "k3" => "spacemit-k3",
            other => other,
        })
    }
}

/// 厂家完整配置：engine 通用段（flatten）+ board 段（PLAN §5.4 / §7.1）。
///
/// `EngineConfig` 不 `deny_unknown_fields` 是 flatten 的前提（它要能忽略厂家自己的键）；
/// 反过来，厂家自己的键（board）由这里消费，typo 不会被 engine 接住——顶层没有
/// `deny_unknown_fields` 是兼容旧配置的折中，board 段内部仍然严格。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde")]
pub struct SpacemitConfig {
    #[serde(flatten)]
    pub engine: EngineConfig,
    /// 板级选择与部署配置（新格式 `board.chip`）。
    pub board: SpacemitBoardConfig,
    /// **已删除**的旧 `ep` 块（PLAN v3 §9.2 Track C：`spacemit-ep` → `llvm`，D4 一次切换）。
    ///
    /// 显式接住它是为了"启动失败并提示"而不是被 flatten 静默忽略；见
    /// [`SpacemitConfig::reject_removed_blocks`]。
    #[serde(default)]
    pub ep: Option<serde_json::Value>,
    /// **已删除**的旧顶层 `backend` 块（旧 worker 的芯片 + provider 容器）。
    #[serde(default)]
    pub backend: Option<serde_json::Value>,
    /// **已删除**的 `llvm` provider 块（R02 起 worker-core 不携带 runtime 实现）。
    #[serde(default)]
    pub llvm: Option<serde_json::Value>,
    /// **已删除**的 `triton` provider 块（同上）。
    #[serde(default)]
    pub triton: Option<serde_json::Value>,
    /// **已删除**的 `ruyi` provider 块（同上）。
    #[serde(default)]
    pub ruyi: Option<serde_json::Value>,
}

impl SpacemitConfig {
    /// 旧配置块的显式拒绝：不静默忽略（PLAN §3.2 / §9.2）。
    ///
    /// 调用点：`SpacemitVendor::open` 与 `SpacemitVendor::providers`（装配早期）。
    pub fn reject_removed_blocks(&self) -> anyhow::Result<()> {
        if self.ep.is_some() {
            anyhow::bail!(
                "配置块 `ep` 已删除（PLAN v3 §9.2 Track C：`spacemit-ep` → `llvm`，D4 一次切换、不保留别名）；worker-core 也不再携带 provider 配置：删除 `ep` 块，runtime 由 runtime-host 注入"
            );
        }
        if self.backend.is_some() {
            anyhow::bail!(
                "配置块 `backend` 已删除（旧 worker 的芯片 + provider 容器）：改用顶层 `board.chip = \"spacemit-k3\"` 与 `hw` 块；runtime 由 runtime-host 注入"
            );
        }
        if self.llvm.is_some() || self.triton.is_some() || self.ruyi.is_some() {
            anyhow::bail!(
                "provider 配置块（llvm / triton / ruyi）已从 worker-core 移除（FINAL §1.1/§1.6）：worker-core 只含板级 Metal；真实 runtime 由 runtime-spine-runtime 的 runtime-host 注入，fork 在 R05 里声明"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_format_board_chip_is_resolved() {
        let config: SpacemitBoardConfig =
            serde_json::from_str(r#"{"chip": "spacemit-k3"}"#).expect("new format");
        assert_eq!(config.chip_id(), Some("spacemit-k3"));
    }

    #[test]
    fn legacy_backend_is_normalized() {
        for (raw, want) in [("k3", "spacemit-k3"), ("k1", "spacemit-k1")] {
            let config: SpacemitBoardConfig =
                serde_json::from_str(&format!(r#"{{"backend": "{raw}"}}"#)).expect("old format");
            assert_eq!(config.chip_id(), Some(want), "backend {raw}");
        }
        let config: SpacemitBoardConfig =
            serde_json::from_str(r#"{"backend": "spacemit-k5"}"#).expect("old format");
        assert_eq!(config.chip_id(), Some("spacemit-k5"));
    }

    #[test]
    fn new_chip_wins_over_legacy_backend() {
        let config: SpacemitBoardConfig =
            serde_json::from_str(r#"{"chip": "spacemit-k5", "backend": "k3"}"#).expect("both");
        assert_eq!(config.chip_id(), Some("spacemit-k5"));
    }

    #[test]
    fn missing_board_chip_has_no_id() {
        let config: SpacemitBoardConfig = serde_json::from_str("{}").expect("default");
        assert_eq!(config.chip_id(), None);
    }

    #[test]
    fn unknown_board_keys_are_rejected() {
        let error = serde_json::from_str::<SpacemitBoardConfig>(r#"{"chp": "spacemit-k3"}"#)
            .expect_err("typos must fail");
        assert!(error.to_string().contains("unknown field"), "{error}");
    }

    #[test]
    fn board_environment_and_pinning_deserialize() {
        let config: SpacemitBoardConfig = serde_json::from_str(
            r#"{"chip": "spacemit-k3", "cpus": "0-3", "ai_thread": true,
                "environment": {"PATH": "/usr/bin"}}"#,
        )
        .expect("board");
        assert_eq!(config.cpus.as_deref(), Some("0-3"));
        assert_eq!(config.ai_thread, Some(true));
        assert_eq!(
            config.environment.get("PATH").map(String::as_str),
            Some("/usr/bin")
        );
    }

    #[test]
    fn removed_ep_and_backend_blocks_fail_loudly() {
        // Track C 的一次切换：旧 `ep` 块必须启动失败并提示（不静默忽略）。
        let old_ep: SpacemitConfig = serde_json::from_str(
            r#"{"listen":"127.0.0.1:18802","board":{"chip":"spacemit-k3"},
                "ep":{"cc":"gcc"}}"#,
        )
        .expect("lenient parse so the error can name the key");
        let error = old_ep
            .reject_removed_blocks()
            .expect_err("ep block must be rejected");
        let message = error.to_string();
        assert!(message.contains("ep"), "{message}");
        assert!(message.contains("已删除"), "{message}");

        // 旧顶层 backend 块（旧 worker 的芯片 + provider 容器）同样必须失败。
        let old_backend: SpacemitConfig = serde_json::from_str(
            r#"{"listen":"127.0.0.1:18802","board":{"chip":"spacemit-k3"},
                "backend":{"backend":"k3","ep":{"cc":"gcc"}}}"#,
        )
        .expect("lenient parse so the error can name the key");
        let error = old_backend
            .reject_removed_blocks()
            .expect_err("legacy backend block must be rejected");
        let message = error.to_string();
        assert!(message.contains("board.chip"), "{message}");
        assert!(message.contains("已删除"), "{message}");

        // provider 块（llvm/triton/ruyi）也从 worker-core 移除了：配置即启动失败。
        let old_llvm: SpacemitConfig = serde_json::from_str(
            r#"{"listen":"127.0.0.1:18802","board":{"chip":"spacemit-k3"},"llvm":{"cc":"gcc"}}"#,
        )
        .expect("lenient parse so the error can name the key");
        let error = old_llvm
            .reject_removed_blocks()
            .expect_err("llvm block must be rejected");
        assert!(error.to_string().contains("provider 配置块"), "{error}");

        // 新格式（只有 board.chip）通过。
        let new_format: SpacemitConfig =
            serde_json::from_str(r#"{"listen":"127.0.0.1:18802","board":{"chip":"spacemit-k3"}}"#)
                .expect("new format parses");
        new_format
            .reject_removed_blocks()
            .expect("new format must pass");
    }

    #[test]
    fn spacemit_config_flattens_engine_and_keeps_vendor_blocks_apart() {
        let config: SpacemitConfig = serde_json::from_str(
            r#"{
                "listen": "0.0.0.0:18802",
                "worker_id": "local-k3",
                "data_dir": "/tmp/rvbench-k3",
                "kinds": ["performance"],
                "delivery": "pull",
                "manager": null,
                "hw": {"samples": 2},
                "board": {"chip": "spacemit-k3"}
            }"#,
        )
        .expect("spacemit config");
        assert_eq!(config.engine.listen.as_deref(), Some("0.0.0.0:18802"));
        assert_eq!(config.engine.worker_id.as_deref(), Some("local-k3"));
        assert_eq!(config.engine.hw.samples, 2);
        assert!(config.engine.manager.is_none());
        assert_eq!(config.board.chip_id(), Some("spacemit-k3"));
        assert!(config.ep.is_none());
        assert!(config.backend.is_none());
    }

    #[test]
    fn spacemit_config_fills_engine_defaults_when_only_the_board_is_present() {
        let config: SpacemitConfig =
            serde_json::from_str(r#"{"board": {"chip": "spacemit-k1"}}"#).expect("minimal");
        assert!(config.engine.listen.is_none());
        assert!(config.engine.hw.enabled, "HwConfig defaults after flatten");
        assert_eq!(config.engine.poll_interval_secs, 2);
        assert_eq!(config.engine.capacity, 1);
        assert!(config.board.cpus.is_none());
    }

    #[test]
    fn config_example_json_is_a_complete_spacemit_config() {
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/config.example.json"))
                .expect("config.example.json must exist");
        let config: SpacemitConfig = serde_json::from_str(&text).expect("example must parse");
        assert_eq!(config.board.chip_id(), Some("spacemit-k3"));
        assert_eq!(config.engine.listen.as_deref(), Some("0.0.0.0:18802"));
        assert!(config.engine.data_dir.is_some());
        assert!(config.engine.manager.is_none(), "manager:null = standalone");
        assert_eq!(config.engine.kinds.as_ref().map(Vec::len), Some(3));
        assert_eq!(config.engine.hw.samples, 3);
        assert!(config.llvm.is_none(), "provider config belongs to the fork");
        config
            .reject_removed_blocks()
            .expect("example uses the new format");
    }
}
