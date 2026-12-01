//! 厂家配置：`SpacemitConfig` = engine 通用段（`#[serde(flatten)]`）+ `board` 段 +
//! provider 块（PLAN v3 §7.1 / §7.2 / §7.6）。
//!
//! - `board.chip` 是新格式；`board.backend` 只做低成本归一，旧文件顶层 `backend` 块
//!   （`backend.backend`）不逐字兼容（PLAN §18 R-1）。
//! - provider：`llvm` 已实现（`providers/llvm.rs`）；`triton` / `ruyi` 只有类型骨架，
//!   配置了一律由 `vendor::providers()` 显式报错，等 W40。

use std::collections::BTreeMap;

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

/// LLVM native-C provider 配置（旧 `EpConfig`，模块名已改为 `llvm`）。
///
/// 校验与 op 收窄在 `providers/llvm.rs`（`LlvmConfig::validate` / `LlvmConfig::ops`）：
/// wire id 仍取 `RUNTIME_EP` 常量是 Q9 的 Phase 1 口径，Track C 再换。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde", deny_unknown_fields)]
pub struct LlvmConfig {
    /// C 编译器（`gcc` / `clang`）。
    pub cc: String,
    /// 可选：收窄 harness 能派发的 op 集（只能比 `adapters/native.c` 少，不能多）。
    #[serde(default)]
    pub ops: Option<Vec<String>>,
    /// wire runtime id。PLAN v3 §7.6 / W40：共享 provider 的 id 由 vendor 配置注入，
    /// 不再从 contract 常量硬取（为 Track C 的 `llvm` 一次切换铺路）。
    ///
    /// 缺省 = contract 的历史值 `RUNTIME_EP`（`spacemit-ep`），保证 Q9 的 Phase 1 口径不变；
    /// Track C 之后缺省值改为 `llvm`。
    #[serde(default)]
    pub id: Option<String>,
}

impl LlvmConfig {
    /// 惯用构造器（单测/骨架用）：只给 cc，其余取默认。
    pub fn new(cc: impl Into<String>) -> Self {
        Self {
            cc: cc.into(),
            ops: None,
            id: None,
        }
    }

    /// effective wire runtime id。
    pub fn runtime_id(&self) -> &str {
        self.id
            .as_deref()
            .unwrap_or(crate::providers::llvm::DEFAULT_RUNTIME_ID)
    }
}

/// Triton provider 配置骨架（旧 `TritonConfig`）。**本轮不实现 provider**。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde", deny_unknown_fields)]
pub struct TritonConfig {
    /// triton venv 的解释器。
    pub python: String,
    /// 该安装的栈版本（major.minor.patch）。
    pub version: String,
    /// 该安装可以声明的 op 集。
    pub ops: Vec<String>,
}

/// Ruyi provider 配置骨架。provider 已外置（`rvbench-ruyi-runtime`），
/// 字段待 Track C 对齐；这里只保证任意 JSON 形状都能被接住，不做校验。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde", transparent)]
pub struct RuyiConfig {
    pub raw: serde_json::Value,
}

/// 厂家完整配置：engine 通用段（flatten）+ board + provider 块（PLAN §5.4 / §7.1）。
///
/// `EngineConfig` 不 `deny_unknown_fields` 是 flatten 的前提（它要能忽略厂家自己的键）；
/// 反过来，厂家自己的键（board/llvm/triton/ruyi）由这里消费，typo 不会被 engine 接住——
/// 顶层没有 `deny_unknown_fields` 是兼容旧配置的折中，board 段内部仍然严格。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde")]
pub struct SpacemitConfig {
    #[serde(flatten)]
    pub engine: EngineConfig,
    /// 板级选择与部署配置（新格式 `board.chip`）。
    pub board: SpacemitBoardConfig,
    /// LLVM native-C 安装（旧 `ep` 块）。
    #[serde(default)]
    pub llvm: Option<LlvmConfig>,
    /// Triton 安装（本轮未实现，配置即启动失败）。
    #[serde(default)]
    pub triton: Option<TritonConfig>,
    /// Ruyi 安装（本轮未实现，配置即启动失败）。
    #[serde(default)]
    pub ruyi: Option<RuyiConfig>,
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
    fn provider_config_skeletons_deserialize() {
        let llvm: LlvmConfig = serde_json::from_str(r#"{"cc": "gcc"}"#).expect("llvm");
        assert_eq!(llvm.cc, "gcc");
        assert_eq!(llvm.ops, None);
        let triton: TritonConfig =
            serde_json::from_str(r#"{"python": "python3", "version": "0.3.1", "ops": ["add"]}"#)
                .expect("triton");
        assert_eq!(triton.version, "0.3.1");
        let ruyi: RuyiConfig =
            serde_json::from_str(r#"{"program": "ruyi", "ops": ["add"]}"#).expect("ruyi");
        assert_eq!(ruyi.raw["program"], "ruyi");
        // provider 块允许缺省（本轮实现属 W40）。
        assert!(
            serde_json::from_str::<Option<LlvmConfig>>("null")
                .expect("null")
                .is_none()
        );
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
                "board": {"chip": "spacemit-k3"},
                "llvm": {"cc": "gcc", "ops": ["add"]}
            }"#,
        )
        .expect("spacemit config");
        assert_eq!(config.engine.listen.as_deref(), Some("0.0.0.0:18802"));
        assert_eq!(config.engine.worker_id.as_deref(), Some("local-k3"));
        assert_eq!(config.engine.hw.samples, 2);
        assert!(config.engine.manager.is_none());
        assert_eq!(config.board.chip_id(), Some("spacemit-k3"));
        let llvm = config.llvm.expect("llvm block");
        assert_eq!(llvm.cc, "gcc");
        assert_eq!(llvm.ops, Some(vec!["add".to_string()]));
        assert!(config.triton.is_none());
        assert!(config.ruyi.is_none());
    }

    #[test]
    fn spacemit_config_fills_engine_defaults_when_only_the_board_is_present() {
        let config: SpacemitConfig =
            serde_json::from_str(r#"{"board": {"chip": "spacemit-k1"}}"#).expect("minimal");
        assert!(config.engine.listen.is_none());
        assert!(config.engine.hw.enabled, "HwConfig defaults after flatten");
        assert_eq!(config.engine.poll_interval_secs, 2);
        assert_eq!(config.engine.capacity, 1);
        assert!(config.llvm.is_none());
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
        assert_eq!(config.llvm.expect("llvm block").cc, "gcc");
        assert!(config.triton.is_none());
        assert!(config.ruyi.is_none());
    }
}
