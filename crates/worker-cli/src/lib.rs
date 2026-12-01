//! 全仓唯一的 CLI 入口，同时是厂家 crate 的唯一依赖面（红线 5 / 红线 17）。
//!
//! 厂家 `main.rs` 只有一行 `worker_cli::main::<SpacemitVendor>()`；厂家源码里的
//! `metal` / `runtime` / `contract` / `engine` / `anyhow` / `serde` 全部从本 crate 取，
//! 这样厂家的 `Cargo.toml` 只需要一条 `rvbench-worker-cli`。
//!
//! ## 子命令
//!
//! - `run`（默认）：读配置 → 打开 Metal → probe provider → 服务；
//! - `flags list|get|set|unset|audit|docs`：运行期 flag 的本地运维入口（PLAN §8.6 / §8.11）。
//!   **离线路径**：直接读配置 + `<data_dir>/flags.json` + `flags-audit.jsonl`，
//!   不假设 worker 正在运行；`docs --check` 供 CI 防止台账腐化。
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
    ffi::OsString,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use engine::flags::{FlagKey, Flags, Kind, ValueType};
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
    /// 运行期 flag 的本地运维入口（PLAN §8.6 / §8.11）。
    Flags(FlagsArgs),
}

/// `flags` 子命令的参数（解析只在 cli；逻辑与校验来自 `engine::flags` 注册表）。
#[derive(Args, Debug)]
pub struct FlagsArgs {
    #[command(subcommand)]
    pub command: FlagsCommand,
}

/// `flags` 的六个子命令。
#[derive(Subcommand, Debug, Clone)]
pub enum FlagsCommand {
    /// 列出闭集注册表的全部 flag：effective value / default / source / 设置方式。
    List {
        /// 输出 JSON（默认是人类可读表格）。
        #[arg(long)]
        json: bool,
    },
    /// 查看单条 flag。
    Get {
        /// flag key（闭集，如 `executor.accept_direct`）。
        key: String,
        /// 输出 JSON（默认是人类可读单行）。
        #[arg(long)]
        json: bool,
    },
    /// 设置一条 runtime flag：校验 → 原子写 `flags.json` → 追加审计。
    Set {
        /// flag key（闭集；restart 类会被拒绝）。
        key: String,
        /// 取值：bool / 整数 / 浮点数；list 类用 JSON（`null` 或 `["cluster0"]`）。
        value: String,
    },
    /// 删除一条 runtime 覆盖，回落到 config / 编译期默认值。
    Unset {
        /// flag key（闭集；restart 类会被拒绝）。
        key: String,
    },
    /// 查看最近的变更审计（`<data_dir>/flags-audit.jsonl`）。
    Audit {
        /// 最近 N 行（默认 50）。
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// 输出 JSON（默认是人类可读表格）。
        #[arg(long)]
        json: bool,
    },
    /// 渲染 `docs/flags.md`；`--check` 与仓库台账逐字节比对（不一致退出码 1）。
    Docs {
        /// 只比对不输出：CI 用（生成物与仓库文件不一致时失败）。
        #[arg(long)]
        check: bool,
        /// 覆盖比对路径（默认仓库的 `docs/flags.md`）。
        #[arg(long)]
        path: Option<PathBuf>,
    },
}

/// 厂家二进制入口。用法：`fn main() -> anyhow::Result<()> { worker_cli::main::<MyVendor>() }`
pub fn main<V: Vendor>() -> Result<()> {
    dispatch::<V>(Cli::parse())
}

/// 测试/嵌入入口：用显式 argv 解析（第一项是 argv[0]），行为与 `main` 一致。
///
/// 集成测试用它覆盖 clap 参数解析，而不需要起一个真正的厂家二进制。
pub fn main_with_args<V, I, T>(args: I) -> Result<()>
where
    V: Vendor,
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    dispatch::<V>(Cli::parse_from(args))
}

fn dispatch<V: Vendor>(cli: Cli) -> Result<()> {
    match cli.command.unwrap_or(Command::Run) {
        Command::Run => run::<V>(&cli.config),
        Command::Flags(args) => {
            let output = flags_command::<V>(&cli.config, &args.command)?;
            print!("{output}");
            Ok(())
        }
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

// ---------------------------------------------------------------------------
// flags 子命令（PLAN §8.6 / §8.9 / §8.11）
// ---------------------------------------------------------------------------

/// 执行一个 `flags` 子命令，返回要打印到 stdout 的文本。
///
/// 与 HTTP 的同一套逻辑：注册表 / 校验 / 原子落盘 / 审计全部来自 `engine::flags`，
/// 本函数只做参数解析（CLI 归属）与人类可读渲染。`docs` 不需要读配置文件。
pub fn flags_command<V: Vendor>(config_path: &Path, command: &FlagsCommand) -> Result<String> {
    if let FlagsCommand::Docs { check, path } = command {
        return docs(*check, path.as_deref());
    }
    let config = read_config::<V>(config_path)?;
    let engine_config = V::engine(&config);
    let data_dir = engine_config.data_dir.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "{}: EngineConfig.data_dir is required for flags commands (flags.json / flags-audit.jsonl live under it)",
            config_path.display()
        )
    })?;
    let flags = Flags::parse(&engine_config.flags, Some(&data_dir))
        .map_err(|error| anyhow::anyhow!("{}: invalid flags: {error}", config_path.display()))?;
    match command {
        FlagsCommand::List { json } => Ok(render_list(engine_config, &data_dir, &flags, *json)),
        FlagsCommand::Get { key, json } => render_get(&flags, key, *json),
        FlagsCommand::Set { key, value } => set_flag(&data_dir, flags, key, value),
        FlagsCommand::Unset { key } => unset_flag(&data_dir, flags, key),
        FlagsCommand::Audit { limit, json } => render_audit(&data_dir, *limit, *json),
        FlagsCommand::Docs { .. } => unreachable!("docs is handled before reading the config"),
    }
}

fn resolve_key(key: &str) -> Result<FlagKey> {
    FlagKey::from_key(key).ok_or_else(|| {
        anyhow::anyhow!(
            "未知 flag key `{key}`：不在 {count} 条闭集注册表内（`flags list` 可列全部 key）",
            count = engine::flags::FLAG_COUNT
        )
    })
}

/// 把命令行字符串按注册表的 kind 解析成 JSON 值。
///
/// 类型解释来自注册表（`FlagSpec.kind`），范围校验仍由 `Flags::set_runtime` 做，
/// 所以 CLI 不会成为第二套校验系统。
fn parse_flag_value(key: FlagKey, raw: &str) -> Result<serde_json::Value> {
    let spec = key.spec();
    match spec.kind {
        Kind::Toggle => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "on" | "1" => Ok(serde_json::Value::Bool(true)),
            "false" | "off" | "0" => Ok(serde_json::Value::Bool(false)),
            _ => bail!(
                "flag `{key}` 需要 bool（true / false），收到 {raw:?}",
                key = key.as_str()
            ),
        },
        Kind::Value(ValueType::Int) => raw
            .trim()
            .parse::<i64>()
            .map(serde_json::Value::from)
            .map_err(|_| {
                anyhow::anyhow!("flag `{key}` 需要整数，收到 {raw:?}", key = key.as_str())
            }),
        Kind::Value(ValueType::Float) => raw
            .trim()
            .parse::<f64>()
            .map(serde_json::Value::from)
            .map_err(|_| {
                anyhow::anyhow!("flag `{key}` 需要浮点数，收到 {raw:?}", key = key.as_str())
            }),
        Kind::Value(ValueType::List) => serde_json::from_str(raw).with_context(|| {
            format!(
                "flag `{key}` 需要 null 或字符串数组 JSON（如 '[\"cluster0\"]'），收到 {raw:?}",
                key = key.as_str()
            )
        }),
    }
}

fn set_flag(data_dir: &Path, mut flags: Flags, key: &str, raw_value: &str) -> Result<String> {
    let key = resolve_key(key)?;
    let value = parse_flag_value(key, raw_value)?;
    flags
        .set_runtime_audited(key, value, &contract::now(), None)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let flag = flags.get(key);
    Ok(format!(
        "set {key} = {value}（source={source}；已写入 {state_file}，applies=immediate）\n",
        key = key.as_str(),
        value = flag.value(),
        source = flag.source().as_str(),
        state_file = data_dir.join(engine::flags::FLAGS_FILE).display(),
    ))
}

fn unset_flag(data_dir: &Path, mut flags: Flags, key: &str) -> Result<String> {
    let key = resolve_key(key)?;
    flags
        .clear_runtime_audited(key, &contract::now(), None)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let flag = flags.get(key);
    Ok(format!(
        "unset {key}: 值回落到 {value}（source={source}；已更新 {state_file}）\n",
        key = key.as_str(),
        value = flag.value(),
        source = flag.source().as_str(),
        state_file = data_dir.join(engine::flags::FLAGS_FILE).display(),
    ))
}

fn render_list(engine_config: &EngineConfig, data_dir: &Path, flags: &Flags, json: bool) -> String {
    if json {
        let payload = serde_json::json!({
            "worker_id": engine_config.worker_id,
            "data_dir": data_dir.display().to_string(),
            "flags": flags.all().iter().map(|flag| flag.to_json()).collect::<Vec<_>>(),
        });
        return format!(
            "{}\n",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
        );
    }
    let mut output = String::new();
    output.push_str("KEY\tVALUE\tSOURCE\tSETTABLE\tCLASS\tDEFAULT\n");
    for flag in flags.all() {
        let spec = flag.spec();
        output.push_str(&format!(
            "{key}\t{value}\t{source}\t{settable}\t{class}\t{default}\n",
            key = spec.key.as_str(),
            value = flag.value(),
            source = flag.source().as_str(),
            settable = spec.settable.as_str(),
            class = spec.class.as_str(),
            default = spec.default.render(),
        ));
    }
    output
}

fn render_get(flags: &Flags, key: &str, json: bool) -> Result<String> {
    let flag = flags
        .get_by_key(key)
        .ok_or_else(|| anyhow::anyhow!("未知 flag key `{key}`：不在闭集注册表内"))?;
    if json {
        return Ok(format!(
            "{}\n",
            serde_json::to_string_pretty(&flag.to_json()).unwrap_or_else(|_| "{}".to_string())
        ));
    }
    let spec = flag.spec();
    Ok(format!(
        "{key} = {value}（{kind}, source={source}, default={default}, affects={affects}, settable={settable}, owner={owner}, expiry={expiry}, since={since}）\n",
        key = spec.key.as_str(),
        value = flag.value(),
        kind = spec.kind.as_str(),
        source = flag.source().as_str(),
        default = spec.default.render(),
        affects = spec.affects.as_str(),
        settable = spec.settable.as_str(),
        owner = spec.owner,
        expiry = spec.expiry.as_str(),
        since = spec.since,
    ))
}

fn render_audit(data_dir: &Path, limit: usize, json: bool) -> Result<String> {
    let limit = limit.clamp(1, 1000);
    let entries =
        engine::flags::read_audit(data_dir, limit).map_err(|error| anyhow::anyhow!("{error}"))?;
    if json {
        let payload = serde_json::json!({
            "limit": limit,
            "count": entries.len(),
            "entries": entries,
        });
        return Ok(format!(
            "{}\n",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
        ));
    }
    let mut output = String::new();
    for entry in &entries {
        output.push_str(&format!(
            "{at}\t{action}\t{key}\t{old} -> {new}\tsource={source}\tremote={remote}\n",
            at = entry.at,
            action = entry.action.as_str(),
            key = entry.key,
            old = entry.old,
            new = entry.new,
            source = entry.source,
            remote = entry.remote.as_deref().unwrap_or("-"),
        ));
    }
    if entries.is_empty() {
        output.push_str("（没有审计记录）\n");
    }
    Ok(output)
}

/// `flags docs` / `flags docs --check`：渲染 `docs/flags.md`（PLAN §8.9）。
///
/// `--check` 与仓库文件逐字节比对，不一致返回错误（main 返回 Err → 退出码 1）。
fn docs(check: bool, explicit_path: Option<&Path>) -> Result<String> {
    let rendered = Flags::render_markdown();
    if !check {
        return Ok(rendered);
    }
    let path = explicit_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_docs_path);
    let on_disk = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    ensure!(
        rendered == on_disk,
        "{} 与注册表渲染结果不一致：改注册表后运行 `rvbench-worker flags docs > {}` 重新生成台账",
        path.display(),
        path.display()
    );
    Ok(format!(
        "{}: OK（{count} 条 flag 的台账与注册表一致）\n",
        path.display(),
        count = engine::flags::FLAG_COUNT,
    ))
}

/// 仓库里的 `docs/flags.md`：优先用编译期 manifest 目录推导（cargo test / target 二进制都适用）。
fn default_docs_path() -> PathBuf {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/flags.md");
    if workspace.is_file() {
        return workspace;
    }
    PathBuf::from("docs/flags.md")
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

    #[test]
    fn flag_values_are_parsed_by_registered_kind() {
        assert_eq!(
            parse_flag_value(FlagKey::AcceptDirect, "false").unwrap(),
            serde_json::json!(false)
        );
        assert_eq!(
            parse_flag_value(FlagKey::StderrTailChars, "1234").unwrap(),
            serde_json::json!(1234)
        );
        assert_eq!(
            parse_flag_value(FlagKey::HwCaptureBudgetMs, "0.5").unwrap(),
            serde_json::json!(0.5)
        );
        assert_eq!(
            parse_flag_value(FlagKey::HwCaptureClusters, "null").unwrap(),
            serde_json::Value::Null
        );
        assert_eq!(
            parse_flag_value(FlagKey::HwCaptureClusters, "[\"c0\"]").unwrap(),
            serde_json::json!(["c0"])
        );
        assert!(parse_flag_value(FlagKey::AcceptDirect, "maybe").is_err());
        assert!(parse_flag_value(FlagKey::StderrTailChars, "many").is_err());
        assert!(parse_flag_value(FlagKey::HwCaptureClusters, "c0").is_err());
    }
}
