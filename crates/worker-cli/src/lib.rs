//! 全仓唯一的 CLI 入口，同时是厂家 crate 的唯一依赖面（红线 5 / 红线 17）。
//!
//! 厂家 `main.rs` 只有一行 `worker_cli::main::<SpacemitVendor>()`；厂家源码里的
//! `metal` / `runtime` / `contract` / `engine` / `anyhow` / `serde` 全部从本 crate 取，
//! 这样厂家的 `Cargo.toml` 只需要一条 `rvbench-worker-cli`。
//!
//! ## 为什么 `main` 是同步的
//!
//! PLAN v3 §7.7 的示例是 `#[tokio::main] async fn main()`，但那会要求厂家 crate 直接依赖
//! `tokio`，违反红线 5（厂家只依赖 cli）。本 crate 内部建 tokio runtime，厂家 `main` 保持
//! 同步一行；对厂家暴露的 API 形状与 §7.7 等价。

// 红线 5：厂家只写一条依赖，其余全部由本 crate re-export。
pub use anyhow;
pub use rvbench_metal_interface as metal;
pub use rvbench_runtime_interface as runtime;
pub use rvbench_worker_contract as contract;
pub use rvbench_worker_engine as engine;
pub use serde;
pub use serde_json;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use engine::{EngineConfig, WorkerBuilder};
use metal::Metal;
use runtime::RuntimeProvider;
use serde::de::DeserializeOwned;

/// 厂家的板级配置在 CLI 层的通用视图。
///
/// 厂家自己的 `board` 段可以是任意结构（`SpacemitBoardConfig` 等），只要提供一个到
/// `BoardSelection` 的投影。engine 只关心芯片 id 与执行绑定，不关心厂家的配置字段名。
#[derive(Clone, Debug)]
pub struct BoardSelection<'a> {
    /// 厂家内稳定芯片 id（`spacemit-k3` / `zhihe-a210` …）。
    pub chip: &'a str,
    /// 绑核 CPU 串（`0-7`）；`None` 用 profile 默认。
    pub cpus: Option<&'a str>,
    /// 板级 AI-thread 注册开关；`None` = 跟随芯片 profile 声明。
    pub ai_thread: Option<bool>,
    /// 板级环境变量（所有子进程合并，runtime 自己的 env 覆盖同名键）。
    pub environment: &'a BTreeMap<String, String>,
}

/// 一个厂家的三个符号（PLAN v3 §5.4 / §7.7）：芯片清单、打开 Metal、构造 provider。
///
/// 这是**约定**不是运行期插件：厂家在编译期链接，二进制由各厂家产出。
pub trait Vendor {
    /// 厂家配置文件（`EngineConfig` flatten + 板级段 + provider 段）。
    type Config: DeserializeOwned;

    /// 厂家 id（与 `vendor.toml` 的 `name` 一致）。
    fn name() -> &'static str;

    /// 本二进制编入的芯片（feature 展开后的 `CHIPS` 常量）。
    fn chips() -> &'static [metal::ChipDescriptor];

    /// 厂家配置里的通用引擎段。
    fn engine(config: &Self::Config) -> &EngineConfig;

    /// 厂家配置里的板级段投影。
    fn board(config: &Self::Config) -> BoardSelection<'_>;

    /// 打开配置选中的芯片；失败必须显式（ChipUnsupported / ChipNotCompiled / WireBackendMissing）。
    fn open(config: &Self::Config) -> Result<Box<dyn Metal>>;

    /// 构造本部署声明的 provider 列表。
    fn providers(config: &Self::Config) -> Result<Vec<Box<dyn RuntimeProvider>>>;
}

#[derive(Parser, Debug)]
#[command(
    name = "rvbench-worker",
    version,
    about = "rvbench worker (vendor-neutral engine + vendor metal)"
)]
struct Cli {
    /// 配置文件路径。
    #[arg(
        short,
        long,
        env = "RVBENCH_WORKER_CONFIG",
        global = true,
        default_value = "/etc/rvbench/worker.json"
    )]
    config: PathBuf,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// 读取配置、打开 Metal、probe provider 并开始服务（默认子命令）。
    Run,
}

/// 厂家二进制入口。用法：`fn main() -> anyhow::Result<()> { worker_cli::main::<MyVendor>() }`
pub fn main<V: Vendor>() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Run) {
        Command::Run => run::<V>(&cli.config),
    }
}

/// 读取厂家配置并装配 worker。
pub fn read_config<V: Vendor>(path: &Path) -> Result<V::Config> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read config {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| {
        format!(
            "{}: config is not valid JSON for vendor {}",
            path.display(),
            V::name()
        )
    })
}

fn run<V: Vendor>(path: &Path) -> Result<()> {
    let config = read_config::<V>(path)?;
    let board = V::board(&config);
    anyhow::ensure!(
        !board.chip.trim().is_empty(),
        "vendor {}: board.chip must name a chip from {:?}",
        V::name(),
        V::chips().iter().map(|chip| chip.id).collect::<Vec<_>>()
    );
    let metal = V::open(&config)?;
    let providers = V::providers(&config)?;
    eprintln!(
        "rvbench-worker-{}: chip={} wire_backend={:?} providers={}",
        V::name(),
        metal.descriptor().id,
        metal.descriptor().wire_backend,
        providers.len()
    );
    let builder = WorkerBuilder::new(V::engine(&config).clone(), metal, providers);
    let worker = builder.build()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the tokio runtime")?;
    runtime.block_on(worker.run())
}

/// Phase 0 占位入口：`vendors/_template` 还用它，W60 定稿后删除。
pub fn skeleton_main(vendor: &str) -> ! {
    eprintln!(
        "rvbench-worker-{vendor}: skeleton entry.\n\
         请改用 worker_cli::main::<Vendor>() 并配置 board.chip。"
    );
    std::process::exit(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_selection_is_a_plain_projection() {
        let environment = BTreeMap::new();
        let selection = BoardSelection {
            chip: "spacemit-k3",
            cpus: Some("0-7"),
            ai_thread: Some(true),
            environment: &environment,
        };
        assert_eq!(selection.chip, "spacemit-k3");
        assert_eq!(selection.ai_thread, Some(true));
    }
}
