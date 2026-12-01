//! 芯片清单 + 打开函数（PLAN v3 §5.4 / §5.6）。
//!
//! 厂家最小契约是两个符号（providers() 的配置类型见 [`crate::config`]，实现属 W40）：
//! [`CHIPS`] 与 [`open`]。`open()` 的失败必须显式：Planned 芯片报 [`ChipUnsupported`]、
//! 未编入报 [`ChipNotCompiled`]、没有 wire 身份报 [`WireBackendMissing`]。
//! **禁止回退 K3**：三条错误路径都不会借用别的芯片的 profile / Metal。

use rvbench_worker_cli::anyhow::{self, Result};
use rvbench_worker_cli::metal::{BoardProfile, ChipDescriptor, ChipStatus, Metal};
use rvbench_worker_cli::runtime::RuntimeProvider;

use crate::chips::{self, CapturePlan};
use crate::config::{SpacemitBoardConfig, SpacemitConfig};
use crate::metal::SpacemitMetal;
#[cfg(feature = "provider-llvm")]
use crate::providers::llvm::Llvm;

/// 厂家 id（与 vendor.toml 的 name 一致）。
pub const VENDOR: &str = "spacemit";

/// K1（Legacy）：单 context、cpus 由配置钉；descriptor 只在 [`CHIPS`] 里用一次。
#[cfg(feature = "chip-k1")]
pub const K1: ChipDescriptor = ChipDescriptor {
    id: "spacemit-k1",
    vendor: VENDOR,
    display_name: "SpacemiT K1",
    status: chips::k1::STATUS,
    wire_backend: chips::k1::WIRE_BACKEND,
};

/// K3（Ga）：完整 profile（X100 0-7 / A100 8-15，ai_thread）。
#[cfg(feature = "chip-k3")]
pub const K3: ChipDescriptor = ChipDescriptor {
    id: "spacemit-k3",
    vendor: VENDOR,
    display_name: "SpacemiT K3",
    status: chips::k3::STATUS,
    wire_backend: chips::k3::WIRE_BACKEND,
};

/// K5（Planned）：只有 descriptor，没有 profile；`open()` 必须失败（§7.5）。
#[cfg(feature = "chip-k5")]
pub const K5: ChipDescriptor = ChipDescriptor {
    id: "spacemit-k5",
    vendor: VENDOR,
    display_name: "SpacemiT K5",
    status: chips::k5::STATUS,
    wire_backend: chips::k5::WIRE_BACKEND,
};

/// 本二进制编入的芯片，顺序 k1、k3、k5（feature 决定编入哪些，不是"选唯一芯片"）。
///
/// 注意：`tools/xtask` 用"id 键 + 冒号 + 字符串字面量"比对 vendor.toml 的 chips，
/// 所以 descriptor 必须写在这个文件里（不能挪进 `chips/*.rs`），且每颗芯片恰好一次。
pub const CHIPS: &[ChipDescriptor] = &[
    #[cfg(feature = "chip-k1")]
    K1,
    #[cfg(feature = "chip-k3")]
    K3,
    #[cfg(feature = "chip-k5")]
    K5,
];

/// 按 id 找已编入的芯片（装配校验与单测用）。
pub fn descriptor(chip: &str) -> Option<&'static ChipDescriptor> {
    CHIPS.iter().find(|descriptor| descriptor.id == chip)
}

/// 打开配置选中的芯片。
pub fn open(config: &SpacemitBoardConfig) -> Result<Box<dyn Metal>> {
    open_with(CHIPS, config)
}

/// 同 [`open`]，但芯片清单可注入。
///
/// 单测用它证明 `wire_backend = None` 也会显式失败：默认二进制里三颗芯片都有 wire 身份，
/// 没有这条路径就测不到 §5.6 的 `WireBackendMissing`。
pub fn open_with(
    chips: &'static [ChipDescriptor],
    config: &SpacemitBoardConfig,
) -> Result<Box<dyn Metal>> {
    let Some(chip) = config.chip_id() else {
        return Err(anyhow::anyhow!(
            "board config has no chip: set board.chip = \"spacemit-k3\" (or legacy board.backend = \"k3\")"
        ));
    };
    let Some(descriptor) = chips.iter().find(|descriptor| descriptor.id == chip) else {
        return Err(ChipNotCompiled {
            chip: chip.to_string(),
            compiled: chips
                .iter()
                .map(|descriptor| descriptor.id)
                .collect::<Vec<_>>(),
        }
        .into());
    };
    // 顺序：先编译集，再 Planned，再 wire（§5.6）。Planned 芯片即使 wire 缺失也要报
    // ChipUnsupported——"这颗芯片根本没有实现"比"wire 还没定义"更接近事实。
    if descriptor.status == ChipStatus::Planned {
        return Err(ChipUnsupported {
            chip: chip.to_string(),
            status: descriptor.status,
        }
        .into());
    }
    let Some(_wire_backend) = descriptor.wire_backend else {
        return Err(WireBackendMissing {
            chip: chip.to_string(),
        }
        .into());
    };
    let profile = build_profile(descriptor, config)?;
    let plan = capture_plan(descriptor);
    Ok(Box::new(SpacemitMetal::new(
        descriptor, profile, plan, config,
    )))
}

/// 按配置里 provider 块的 presence 构建 provider 列表（PLAN v3 §5.4 / §7.2）。
///
/// 本轮只实现 `llvm`（旧 `spacemit-ep`）：`triton` / `ruyi` 块一旦配置就显式报错，
/// 不静默忽略（PLAN §3.2：编了没配 / 配了没编都必须启动期失败，而不是静默降级）。
pub fn providers(config: &SpacemitConfig) -> Result<Vec<Box<dyn RuntimeProvider>>> {
    if config.triton.is_some() {
        anyhow::bail!(
            "triton provider 尚未实现（W40 外置）：先删除配置里的 triton 块，或等 W40 落地"
        );
    }
    if config.ruyi.is_some() {
        anyhow::bail!("ruyi provider 尚未实现（外置 crates 未接入）：先删除配置里的 ruyi 块");
    }
    llvm_providers(config)
}

/// `provider-llvm` 编入时构建 llvm provider；未编入时配置里写了 `llvm` 块必须启动失败。
#[cfg(feature = "provider-llvm")]
fn llvm_providers(config: &SpacemitConfig) -> Result<Vec<Box<dyn RuntimeProvider>>> {
    match &config.llvm {
        Some(llvm) => Ok(vec![Box::new(Llvm::new(llvm.clone())?)]),
        None => Ok(Vec::new()),
    }
}

/// `provider-llvm` 未编入：配置写了 `llvm` 块就显式报错，不静默忽略（PLAN §3.2）。
#[cfg(not(feature = "provider-llvm"))]
fn llvm_providers(config: &SpacemitConfig) -> Result<Vec<Box<dyn RuntimeProvider>>> {
    if let Some(llvm) = &config.llvm {
        let _ = llvm;
        anyhow::bail!(
            "llvm provider 未编入本二进制：重新构建并启用 provider-llvm feature（厂家依赖面仍只有 cli）"
        );
    }
    Ok(Vec::new())
}

/// 依芯片 id 构造 profile；未知 id 显式失败，不借用别的芯片的 profile。
fn build_profile(
    descriptor: &'static ChipDescriptor,
    config: &SpacemitBoardConfig,
) -> Result<BoardProfile> {
    // K1 需要 config 钉 cpus；只编 K3 时这个参数用不上（feature 裁剪，不是逻辑分支）。
    let _ = config;
    let profile = match descriptor.id {
        #[cfg(feature = "chip-k3")]
        "spacemit-k3" => chips::k3::profile(descriptor),
        #[cfg(feature = "chip-k1")]
        "spacemit-k1" => chips::k1::profile(descriptor, config),
        other => {
            return Err(anyhow::anyhow!(
                "chip {other} is {} but this binary has no profile constructor for it",
                descriptor.status
            ));
        }
    };
    // P1-P6 启动期一次校验；P1 同时确认 identity 就是配置选择的芯片。
    profile.validate(descriptor.id)?;
    Ok(profile)
}

/// 芯片的采集计划：事件表、恒不可测单元与派生公式。
fn capture_plan(descriptor: &'static ChipDescriptor) -> CapturePlan {
    match descriptor.id {
        #[cfg(feature = "chip-k3")]
        "spacemit-k3" => chips::k3::CAPTURE,
        #[cfg(feature = "chip-k1")]
        "spacemit-k1" => chips::k1::CAPTURE,
        _ => CapturePlan::NONE,
    }
}

/// 配置选了 Planned 芯片：只有 descriptor，没有 metal 实现（PLAN §5.6）。
#[derive(Debug)]
pub struct ChipUnsupported {
    pub chip: String,
    pub status: ChipStatus,
}

impl std::fmt::Display for ChipUnsupported {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "chip {} is {}: descriptor only, no metal implementation (planned chips cannot run; \
             refusing to fall back to another chip)",
            self.chip, self.status
        )
    }
}

impl std::error::Error for ChipUnsupported {}

/// 芯片有 Ga/Legacy 状态，但 wire 还没有它的 backend（PLAN §5.6）。
#[derive(Debug)]
pub struct WireBackendMissing {
    pub chip: String,
}

impl std::fmt::Display for WireBackendMissing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "chip {} has no wire backend: add a BackendId to the wire contract first \
             (wire_backend = None)",
            self.chip
        )
    }
}

impl std::error::Error for WireBackendMissing {}

/// 配置选了本二进制未编入的芯片（PLAN §5.6）。
#[derive(Debug)]
pub struct ChipNotCompiled {
    pub chip: String,
    pub compiled: Vec<&'static str>,
}

impl std::fmt::Display for ChipNotCompiled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "chip {} is not compiled into this binary; compiled chips: [{}] \
             (rebuild with the matching chip-* feature)",
            self.chip,
            self.compiled.join(", ")
        )
    }
}

impl std::error::Error for ChipNotCompiled {}

/// 厂家入口：worker_cli::main::<SpacemitVendor>() 注入的三项（PLAN v3 §5.4 / §7.7）。
///
/// 薄 main.rs 只写一行；装配逻辑（读配置、打开 Metal、构造 provider、起服务）全在
/// rvbench-worker-cli，三个厂家共用同一套 CLI 行为（红线 17）。
pub struct SpacemitVendor;

impl rvbench_worker_cli::Vendor for SpacemitVendor {
    type Config = crate::config::SpacemitConfig;

    fn name() -> &'static str {
        VENDOR
    }

    fn chips() -> &'static [ChipDescriptor] {
        CHIPS
    }

    fn engine(config: &Self::Config) -> &rvbench_worker_cli::engine::EngineConfig {
        &config.engine
    }

    fn board(config: &Self::Config) -> rvbench_worker_cli::BoardSelection<'_> {
        rvbench_worker_cli::BoardSelection {
            chip: config.board.chip_id().unwrap_or(""),
            cpus: config.board.cpus.as_deref(),
            ai_thread: config.board.ai_thread,
            environment: &config.board.environment,
        }
    }

    fn open(config: &Self::Config) -> Result<Box<dyn Metal>> {
        open(&config.board)
    }

    fn providers(
        config: &Self::Config,
    ) -> Result<Vec<Box<dyn rvbench_worker_cli::runtime::RuntimeProvider>>> {
        providers(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(chip: &str) -> SpacemitBoardConfig {
        SpacemitBoardConfig::new(chip)
    }

    fn open_err(config: &SpacemitBoardConfig) -> anyhow::Error {
        open(config).err().expect("open must fail")
    }

    #[cfg(all(feature = "chip-k1", feature = "chip-k3", feature = "chip-k5"))]
    #[test]
    fn chips_are_ordered_and_unique() {
        let ids: Vec<&str> = CHIPS.iter().map(|descriptor| descriptor.id).collect();
        assert_eq!(ids, vec!["spacemit-k1", "spacemit-k3", "spacemit-k5"]);
        for descriptor in CHIPS {
            assert_eq!(descriptor.vendor, VENDOR);
            assert!(
                !descriptor.display_name.is_empty(),
                "display_name must not be empty"
            );
        }
        assert_eq!(
            CHIPS.len(),
            CHIPS
                .iter()
                .map(|descriptor| descriptor.id)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        );
    }

    #[cfg(all(feature = "chip-k1", feature = "chip-k3"))]
    #[test]
    fn k3_and_k1_open_with_a_valid_profile() {
        let k3 = open(&config("spacemit-k3")).expect("K3 opens");
        assert_eq!(k3.descriptor().id, "spacemit-k3");
        assert_eq!(k3.descriptor().status, ChipStatus::Ga);
        assert_eq!(k3.descriptor().wire_backend, Some("k3"));
        k3.profile()
            .validate("spacemit-k3")
            .expect("K3 profile must pass P1-P6");
        assert_eq!(k3.profile().execution.contexts.len(), 2);
        assert_eq!(k3.profile().measurement.counters.len(), 14);

        let k1 = open(&config("spacemit-k1")).expect("K1 opens");
        assert_eq!(k1.descriptor().status, ChipStatus::Legacy);
        assert_eq!(k1.descriptor().wire_backend, Some("k1"));
        k1.profile()
            .validate("spacemit-k1")
            .expect("K1 profile must pass P1-P6");
        assert!(k1.profile().measurement.no_counter);
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn legacy_board_backend_key_opens_the_same_chip() {
        let config: SpacemitBoardConfig =
            rvbench_worker_cli::serde_json::from_str(r#"{"backend": "k3"}"#).expect("old format");
        let metal = open(&config).expect("legacy backend must still open K3");
        assert_eq!(metal.descriptor().id, "spacemit-k3");
    }

    #[cfg(feature = "chip-k5")]
    #[test]
    fn k5_reports_chip_unsupported_and_never_a_profile() {
        let error = open_err(&config("spacemit-k5"));
        let unsupported = error
            .downcast_ref::<ChipUnsupported>()
            .expect("K5 must be ChipUnsupported");
        assert_eq!(unsupported.chip, "spacemit-k5");
        assert_eq!(unsupported.status, ChipStatus::Planned);
        let message = error.to_string();
        assert!(message.contains("spacemit-k5"), "{message}");
        assert!(message.contains("planned"), "{message}");
        assert!(message.contains("no metal implementation"), "{message}");
        // Planned 优先于 wire：K5 的 wire 是 None，但错误必须是 ChipUnsupported。
        assert!(error.downcast_ref::<WireBackendMissing>().is_none());
    }

    #[cfg(all(feature = "chip-k1", feature = "chip-k3", feature = "chip-k5"))]
    #[test]
    fn unknown_chip_reports_chip_not_compiled_with_the_compiled_list() {
        let error = open_err(&config("spacemit-k9"));
        let not_compiled = error
            .downcast_ref::<ChipNotCompiled>()
            .expect("unknown chip must be ChipNotCompiled");
        assert_eq!(not_compiled.chip, "spacemit-k9");
        assert_eq!(
            not_compiled.compiled,
            vec!["spacemit-k1", "spacemit-k3", "spacemit-k5"]
        );
        let message = error.to_string();
        assert!(message.contains("spacemit-k9"), "{message}");
        assert!(
            message.contains("spacemit-k1, spacemit-k3, spacemit-k5"),
            "{message}"
        );
    }

    #[test]
    fn missing_chip_names_the_config_key() {
        let error = open_err(&SpacemitBoardConfig::default());
        assert!(error.to_string().contains("board.chip"), "{error}");
    }

    #[test]
    fn wire_backend_none_reports_wire_backend_missing() {
        // 用 ChipDescriptor::new 而不是结构体字面量：本文件被 tools/xtask 扫描，
        // 多一个 id 冒号字符串字面量会被当成重复的 chip id。
        const WIRELESS: [ChipDescriptor; 1] = [ChipDescriptor::new(
            "spacemit-k3",
            VENDOR,
            "K3 without a wire backend",
            ChipStatus::Ga,
            None,
        )];
        // 需要 'static 切片：用 const 提升，避免在测试里泄漏内存。
        const WIRELESS_CHIPS: &[ChipDescriptor] = &WIRELESS;
        let error = open_with(WIRELESS_CHIPS, &config("spacemit-k3"))
            .err()
            .expect("wire-less chip must fail");
        let missing = error
            .downcast_ref::<WireBackendMissing>()
            .expect("must be WireBackendMissing");
        assert_eq!(missing.chip, "spacemit-k3");
        let message = error.to_string();
        assert!(message.contains("spacemit-k3"), "{message}");
        assert!(message.contains("wire backend"), "{message}");
    }

    fn spacemit_config(json: &str) -> SpacemitConfig {
        rvbench_worker_cli::serde_json::from_str(json).expect("spacemit config json")
    }

    #[test]
    fn providers_without_a_stack_is_empty() {
        let providers =
            providers(&spacemit_config(r#"{"board": {"chip": "spacemit-k3"}}"#)).expect("no stack");
        assert!(providers.is_empty());
    }

    #[cfg(feature = "provider-llvm")]
    #[test]
    fn configured_llvm_builds_the_native_c_provider() {
        let config =
            spacemit_config(r#"{"board": {"chip": "spacemit-k3"}, "llvm": {"cc": "gcc"}}"#);
        let providers = providers(&config).expect("llvm provider");
        assert_eq!(providers.len(), 1);
        // Q9：wire id 仍是 contract 的 RUNTIME_EP（"spacemit-ep"），Track C 再换。
        assert_eq!(providers[0].id(), rvbench_worker_cli::contract::RUNTIME_EP);
        assert_eq!(
            providers[0].implementation(),
            Some(rvbench_worker_cli::contract::KernelImplementation::NativeC)
        );
        assert_eq!(providers[0].source_kinds().len(), 1);
    }

    #[test]
    fn configured_triton_is_an_explicit_error_not_a_silent_ignore() {
        let config = spacemit_config(
            r#"{"board": {"chip": "spacemit-k3"},
                "triton": {"python": "python3", "version": "0.3.1", "ops": ["add"]}}"#,
        );
        let error = providers(&config).err().expect("triton must fail");
        let message = error.to_string();
        assert!(message.contains("triton"), "{message}");
        assert!(message.contains("W40"), "{message}");
    }

    #[test]
    fn configured_ruyi_is_an_explicit_error() {
        let config =
            spacemit_config(r#"{"board": {"chip": "spacemit-k3"}, "ruyi": {"program": "ruyi"}}"#);
        let error = providers(&config).err().expect("ruyi must fail");
        assert!(error.to_string().contains("ruyi"), "{error}");
    }

    /// PLAN §3.2：配置写了 llvm 但二进制没编入 provider-llvm → 启动失败并提示重新构建，
    /// 不静默忽略。用 feature 关掉时这条路径才有意义。
    #[cfg(not(feature = "provider-llvm"))]
    #[test]
    fn configured_llvm_without_the_feature_is_an_explicit_error() {
        let config =
            spacemit_config(r#"{"board": {"chip": "spacemit-k3"}, "llvm": {"cc": "gcc"}}"#);
        let error = providers(&config)
            .err()
            .expect("llvm must fail when not compiled");
        let message = error.to_string();
        assert!(message.contains("llvm"), "{message}");
        assert!(message.contains("未编入"), "{message}");
    }

    #[cfg(feature = "provider-llvm")]
    #[test]
    fn widened_llvm_op_table_is_rejected_by_providers() {
        let config = spacemit_config(
            r#"{"board": {"chip": "spacemit-k3"},
                "llvm": {"cc": "gcc", "ops": ["softmax"]}}"#,
        );
        let error = providers(&config).err().expect("widened ops must fail");
        assert!(error.to_string().contains("not dispatched"), "{error}");
    }
}
