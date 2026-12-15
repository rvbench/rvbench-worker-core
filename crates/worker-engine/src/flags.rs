//! 运行期 ops flag 注册表（PLAN §8）。
//!
//! 唯一注册表在 engine；厂家不得定义第二套（`grep -rn FlagSpec vendors/` 为空，§8.10）。
//! `flags.rs` 不 import wire 类型（F3）：本文件只做"注册表 + 解析 + 本地状态"，
//! 不碰能力面，也不产生拒绝原因。
//!
//! - 闭集：14 条 [`FlagKey`]（PLAN §8.3）；
//! - 每条一条 [`FlagSpec`]：kind / class / 默认值 / 影响面 / 设置方式 / owner / 到期 / since / status；
//! - 解析顺序（PLAN §8.5）：编译期默认 → [`FlagsConfig`]（`EngineConfig.flags`）→
//!   `<data_dir>/flags.json`（仅 runtime 类）→ effective value，来源记 [`Source`]；
//! - 不变量（PLAN §8.8）：F1 / F2 由 [`check_registry`] 强制，F3 由单测源码自检，F5 由
//!   [`FlagError::UnknownKey`] 强制（错误信息含 key 名）；
//! - `/flags` 的 HTTP 路由与安全边界在 `http.rs`（W51）；审计（F6）在本文件的
//!   [`AuditEntry`] / [`read_audit`] / `set_runtime_audited`；CLI 参数解析在
//!   `worker-cli`（W52），本文件保持纯逻辑、不依赖 `clap`（§8.11）。

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use rvbench_metal_interface::MAX_CAPTURE_SAMPLES;
use serde_json::Value;

/// 注册表规模：14 条（PLAN §8.3）。
pub const FLAG_COUNT: usize = 14;

/// runtime 覆盖（由 worker 自己写入、人不要手改）的状态文件名，位于 `<data_dir>/` 下。
pub const FLAGS_FILE: &str = "flags.json";

/// 审计文件名：`<data_dir>/flags-audit.jsonl`（F6，append-only，每行一条 JSON）。
///
/// 每次 `POST` / `DELETE /flags/{key}` 成功（以及 CLI `flags set/unset`）追加一行；
/// 由 [`Flags::set_runtime_audited`] / [`Flags::clear_runtime_audited`] 写入。
pub const AUDIT_FILE: &str = "flags-audit.jsonl";

/// owner 占位字符串：TICKETS §5-H 要求 Phase 5 开工前填真人 owner，这是 gate。
pub const OWNER_PLACEHOLDER: &str = "待指派";

/// `since`：本次注册表随 0.2.0 引入，14 条一起登记。
const SINCE: &str = "0.2.0";

/// flag 闭集（PLAN §8.3 的 14 条）。
///
/// 未知 key 不是警告而是启动错误（F5）：闭集保证 `/flags`、`docs/flags.md`、
/// `EngineConfig.flags` 与 `<data_dir>/flags.json` 看到的是同一套名字。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FlagKey {
    Capacity,
    PollIntervalSecs,
    AllowClaim,
    MaxDirectQueue,
    AcceptDirect,
    StderrTailChars,
    HwCaptureEnabled,
    HwCaptureSamples,
    HwCaptureRepeatAboveMs,
    HwCaptureBudgetMs,
    HwCaptureTimeoutSecs,
    HwCaptureClusters,
    HwCaptureEvents,
    AllowRemote,
}

impl FlagKey {
    /// 全部 14 条，顺序与 [`SPECS`]、`docs/flags.md` 一致。
    pub const ALL: [FlagKey; FLAG_COUNT] = [
        FlagKey::Capacity,
        FlagKey::PollIntervalSecs,
        FlagKey::AllowClaim,
        FlagKey::MaxDirectQueue,
        FlagKey::AcceptDirect,
        FlagKey::StderrTailChars,
        FlagKey::HwCaptureEnabled,
        FlagKey::HwCaptureSamples,
        FlagKey::HwCaptureRepeatAboveMs,
        FlagKey::HwCaptureBudgetMs,
        FlagKey::HwCaptureTimeoutSecs,
        FlagKey::HwCaptureClusters,
        FlagKey::HwCaptureEvents,
        FlagKey::AllowRemote,
    ];

    /// 配置 / HTTP / 文档里出现的 key 字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            FlagKey::Capacity => "worker.capacity",
            FlagKey::PollIntervalSecs => "worker.poll_interval_secs",
            FlagKey::AllowClaim => "worker.allow_claim",
            FlagKey::MaxDirectQueue => "executor.max_direct_queue",
            FlagKey::AcceptDirect => "executor.accept_direct",
            FlagKey::StderrTailChars => "log.stderr_tail_chars",
            FlagKey::HwCaptureEnabled => "hw.capture.enabled",
            FlagKey::HwCaptureSamples => "hw.capture.samples",
            FlagKey::HwCaptureRepeatAboveMs => "hw.capture.repeat_above_ms",
            FlagKey::HwCaptureBudgetMs => "hw.capture.budget_ms",
            FlagKey::HwCaptureTimeoutSecs => "hw.capture.timeout_secs",
            FlagKey::HwCaptureClusters => "hw.capture.clusters",
            FlagKey::HwCaptureEvents => "hw.capture.events",
            FlagKey::AllowRemote => "flags.allow_remote",
        }
    }

    /// 字符串 → 闭集成员；未知返回 `None`（调用方负责转成启动错误，F5）。
    pub fn from_key(key: &str) -> Option<FlagKey> {
        Self::ALL.into_iter().find(|flag| flag.as_str() == key)
    }

    /// 在注册表里的下标；与 [`FlagKey::ALL`] 顺序一致（单测强制）。
    pub const fn index(self) -> usize {
        self as usize
    }

    /// 这条 flag 的注册表条目。
    pub fn spec(self) -> &'static FlagSpec {
        &SPECS[self.index()]
    }
}

impl fmt::Display for FlagKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// flag 的 kind：`toggle`（开/关）或 `value`（取值）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Toggle,
    Value(ValueType),
}

impl Kind {
    /// JSON / 文档里的 kind（`toggle` / `value`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Kind::Toggle => "toggle",
            Kind::Value(_) => "value",
        }
    }

    /// 人类可读标签，台账里区分 `value(int)` / `value(float)` / `value(list)`。
    pub const fn label(self) -> &'static str {
        match self {
            Kind::Toggle => "toggle",
            Kind::Value(ValueType::Int) => "value(int)",
            Kind::Value(ValueType::Float) => "value(float)",
            Kind::Value(ValueType::List) => "value(list)",
        }
    }
}

/// `value` 类 flag 的取值类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    Int,
    Float,
    List,
}

impl ValueType {
    /// 台账标签（`int` / `float` / `list`）。
    pub const fn label(self) -> &'static str {
        match self {
            ValueType::Int => "int",
            ValueType::Float => "float",
            ValueType::List => "list",
        }
    }
}

/// flag 分类（PLAN §8.2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// kill switch / 运维参数，永久，`expiry=never` 合法。
    Ops,
    /// 隐藏未完成代码，必须有到期里程碑（F2）。
    Release,
    /// A/B 或高成本验证，必须有到期里程碑（F2）。
    Experiment,
}

impl Class {
    /// 配置 / HTTP / 文档里的行名（`ops` / `release` / `experiment`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Class::Ops => "ops",
            Class::Release => "release",
            Class::Experiment => "experiment",
        }
    }
}

/// 影响面：改它会不会改榜单分组 / 测量口径（PLAN §8.3）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Affects {
    /// 进入 `environment_sha256`，改动会让历史榜分组变化。
    Identity,
    /// 不进摘要，但改变采样轮数/预算/事件，从而改变结果口径；必须 `restart`。
    Measurement,
    /// 只影响调度、日志或本地接收行为。
    None,
}

impl Affects {
    /// 配置 / HTTP / 文档里的行名（`identity` / `measurement` / `none`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Affects::Identity => "identity",
            Affects::Measurement => "measurement",
            Affects::None => "none",
        }
    }
}

/// 设置方式（PLAN §8.2）：`restart` 只读配置文件；`runtime` 可热改并落盘。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settable {
    Restart,
    Runtime,
}

impl Settable {
    /// 配置 / HTTP / 文档里的行名（`restart` / `runtime`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Settable::Restart => "restart",
            Settable::Runtime => "runtime",
        }
    }
}

/// flag 生命周期状态（PLAN §8.8 / §8.9）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Alpha,
    Beta,
    Deprecated,
}

impl Status {
    /// 配置 / HTTP / 文档里的行名（`alpha` / `beta` / `deprecated`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Status::Alpha => "alpha",
            Status::Beta => "beta",
            Status::Deprecated => "deprecated",
        }
    }
}

/// 到期治理：`never` 只对 `ops` 合法；`release` / `experiment` 必须给里程碑（F2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expiry {
    Never,
    Milestone(&'static str),
}

impl Expiry {
    /// 配置 / HTTP / 文档里的行名（`never` 或里程碑名）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Expiry::Never => "never",
            Expiry::Milestone(milestone) => milestone,
        }
    }

    /// 是否永不到期。
    pub const fn is_never(self) -> bool {
        matches!(self, Expiry::Never)
    }
}

/// 编译期默认值。
///
/// 注册表是 `static`，所以默认值必须能 const 构造；需要 JSON 时用
/// [`DefaultValue::to_json`]，需要台账文本时用 [`DefaultValue::render`]。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DefaultValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    /// `None` = `null`（list 类"不覆盖宿主的默认行为"）。
    List(Option<&'static [&'static str]>),
}

impl DefaultValue {
    /// 转成配置 / HTTP / 文档共用的 JSON 值。
    pub fn to_json(self) -> Value {
        match self {
            DefaultValue::Bool(value) => Value::Bool(value),
            DefaultValue::Int(value) => Value::from(value),
            DefaultValue::Float(value) => Value::from(value),
            DefaultValue::List(None) => Value::Null,
            DefaultValue::List(Some(items)) => {
                Value::Array(items.iter().map(|item| Value::from(*item)).collect())
            }
        }
    }

    /// 台账里的单元格文本。
    pub fn render(self) -> String {
        match self {
            DefaultValue::Bool(value) => value.to_string(),
            DefaultValue::Int(value) => value.to_string(),
            DefaultValue::Float(value) => value.to_string(),
            DefaultValue::List(None) => "null".to_string(),
            DefaultValue::List(Some(items)) => {
                format!("[{joined}]", joined = items.join(", "))
            }
        }
    }
}

/// 取值校验范围（台账"允许值"列与 [`FlagError::InvalidValue`] 共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bounds {
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    Float {
        min: f64,
        max: f64,
    },
    /// `null` 或字符串数组（元素非空）。
    List,
}

impl Bounds {
    /// 台账里的"允许值"文本。
    pub fn render(self) -> String {
        match self {
            Bounds::Bool => "`bool`（`true` / `false`）".to_string(),
            Bounds::Int { min, max } => format!("整数，闭区间 `[{min}, {max}]`"),
            Bounds::Float { min, max } => format!("有限浮点数，闭区间 `[{min}, {max}]`"),
            Bounds::List => "`null`（不覆盖）或字符串数组（元素非空）".to_string(),
        }
    }
}

/// 一条 flag 的注册表条目：唯一真相在 engine（§8.10）。
///
/// `owner` 目前全部是 [`OWNER_PLACEHOLDER`]：TICKETS §5-H 要求在 Phase 5 开工前
/// 填真人 owner，填的时候只改这张表，不改行为代码。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlagSpec {
    pub key: FlagKey,
    pub kind: Kind,
    pub class: Class,
    pub default: DefaultValue,
    pub affects: Affects,
    pub settable: Settable,
    pub owner: &'static str,
    pub expiry: Expiry,
    pub since: &'static str,
    pub status: Status,
    pub bounds: Bounds,
}

/// 14 条注册表，顺序 = [`FlagKey::ALL`]（单测强制）。
///
/// 取值范围说明（PLAN 只给默认值，没逐条给上限；这里取"够用 + 挡住误配"的保守闭区间）：
/// - `worker.capacity` 1..=64：每 slot 的声明并发，与 wire `WorkerRegistration.capacity` / `SlotDecl.capacity` 上限 64 一致；
/// - `worker.poll_interval_secs` 1..=30：必须明显低于 manager 的 30s 租约 TTL；
/// - `executor.max_direct_queue` 1..=4096：直连队列上限（旧实现硬编码 32）；
/// - `log.stderr_tail_chars` 0..=1000000：0 表示不保留 stderr 尾部；
/// - `hw.capture.samples` 1..=32（共享常量 `MAX_CAPTURE_SAMPLES`）：每簇重复采样轮数；
/// - `hw.capture.repeat_above_ms` / `hw.capture.budget_ms`：毫秒，必须有限且非负；
/// - `hw.capture.timeout_secs` 1..=86400：单轮采集超时；
/// - list 类（`clusters` / `events`）：`null`（不覆盖）或非空字符串数组。
///
/// `status` 统一为 `beta`：行为（或旧实现里的硬编码值）已在基线上运行过，只是第一次
/// 参数化成 flag；`alpha` / `deprecated` 是给后续新增 / 废弃条目预留的生命周期状态。
pub static SPECS: [FlagSpec; FLAG_COUNT] = [
    FlagSpec {
        key: FlagKey::Capacity,
        kind: Kind::Value(ValueType::Int),
        class: Class::Ops,
        default: DefaultValue::Int(1),
        affects: Affects::None,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Int { min: 1, max: 64 },
    },
    FlagSpec {
        key: FlagKey::PollIntervalSecs,
        kind: Kind::Value(ValueType::Int),
        class: Class::Ops,
        default: DefaultValue::Int(2),
        affects: Affects::None,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Int { min: 1, max: 30 },
    },
    FlagSpec {
        key: FlagKey::AllowClaim,
        kind: Kind::Toggle,
        class: Class::Ops,
        default: DefaultValue::Bool(true),
        affects: Affects::None,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Bool,
    },
    FlagSpec {
        key: FlagKey::MaxDirectQueue,
        kind: Kind::Value(ValueType::Int),
        class: Class::Ops,
        default: DefaultValue::Int(32),
        affects: Affects::None,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Int { min: 1, max: 4096 },
    },
    FlagSpec {
        key: FlagKey::AcceptDirect,
        kind: Kind::Toggle,
        class: Class::Ops,
        default: DefaultValue::Bool(true),
        affects: Affects::None,
        settable: Settable::Runtime,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Bool,
    },
    FlagSpec {
        key: FlagKey::StderrTailChars,
        kind: Kind::Value(ValueType::Int),
        class: Class::Ops,
        default: DefaultValue::Int(8000),
        affects: Affects::None,
        settable: Settable::Runtime,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Int {
            min: 0,
            max: 1_000_000,
        },
    },
    FlagSpec {
        key: FlagKey::HwCaptureEnabled,
        kind: Kind::Toggle,
        class: Class::Ops,
        default: DefaultValue::Bool(true),
        affects: Affects::Identity,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Bool,
    },
    FlagSpec {
        key: FlagKey::HwCaptureSamples,
        kind: Kind::Value(ValueType::Int),
        class: Class::Ops,
        default: DefaultValue::Int(3),
        affects: Affects::Measurement,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Int {
            min: 1,
            max: MAX_CAPTURE_SAMPLES,
        },
    },
    FlagSpec {
        key: FlagKey::HwCaptureRepeatAboveMs,
        kind: Kind::Value(ValueType::Float),
        class: Class::Ops,
        default: DefaultValue::Float(5000.0),
        affects: Affects::Measurement,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Float {
            min: 0.0,
            max: 3_600_000.0,
        },
    },
    FlagSpec {
        key: FlagKey::HwCaptureBudgetMs,
        kind: Kind::Value(ValueType::Float),
        class: Class::Ops,
        default: DefaultValue::Float(120_000.0),
        affects: Affects::Measurement,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Float {
            min: 0.0,
            max: 86_400_000.0,
        },
    },
    FlagSpec {
        key: FlagKey::HwCaptureTimeoutSecs,
        kind: Kind::Value(ValueType::Int),
        class: Class::Ops,
        default: DefaultValue::Int(300),
        affects: Affects::Measurement,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Int {
            min: 1,
            max: 86_400,
        },
    },
    FlagSpec {
        key: FlagKey::HwCaptureClusters,
        kind: Kind::Value(ValueType::List),
        class: Class::Ops,
        default: DefaultValue::List(None),
        affects: Affects::Measurement,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::List,
    },
    FlagSpec {
        key: FlagKey::HwCaptureEvents,
        kind: Kind::Value(ValueType::List),
        class: Class::Ops,
        default: DefaultValue::List(None),
        affects: Affects::Measurement,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::List,
    },
    FlagSpec {
        key: FlagKey::AllowRemote,
        kind: Kind::Toggle,
        class: Class::Ops,
        default: DefaultValue::Bool(false),
        affects: Affects::None,
        settable: Settable::Restart,
        owner: OWNER_PLACEHOLDER,
        expiry: Expiry::Never,
        since: SINCE,
        status: Status::Beta,
        bounds: Bounds::Bool,
    },
];

/// 注册表的只读视图（顺序 = [`FlagKey::ALL`]）。
pub fn all_specs() -> &'static [FlagSpec] {
    &SPECS
}

/// 注册表自检：F1 / F2 / measurement 必须 restart / kind 与 bounds 一致 /
/// 默认值合法 / owner 与 since 非空。
///
/// [`Flags::parse`] 启动时调用（fail closed）；单测也用它证明违规条目会被拦住。
pub fn check_registry(specs: &[FlagSpec]) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    if specs.len() != FLAG_COUNT {
        violations.push(format!(
            "注册表应有 {FLAG_COUNT} 条，实际 {actual} 条",
            actual = specs.len()
        ));
    }
    for (index, spec) in specs.iter().enumerate() {
        let key = spec.key.as_str();
        if spec.key.index() != index {
            violations.push(format!(
                "注册表顺序与 FlagKey::ALL 不一致：第 {index} 条是 `{key}`"
            ));
        }
        if !kind_and_bounds_agree(spec.kind, spec.bounds) {
            violations.push(format!("`{key}` 的 kind 与 bounds 不一致"));
        }
        if let Err(reason) = validate_value(spec, &spec.default.to_json()) {
            violations.push(format!("`{key}` 的默认值不合法：{reason}"));
        }
        if spec.settable == Settable::Runtime && spec.affects != Affects::None {
            violations.push(format!(
                "F1 违反：`{key}` settable=runtime 但 affects={affects}",
                affects = spec.affects.as_str()
            ));
        }
        if matches!(spec.class, Class::Release | Class::Experiment) && spec.expiry.is_never() {
            violations.push(format!(
                "F2 违反：`{key}` class={class} 但 expiry=never",
                class = spec.class.as_str()
            ));
        }
        if spec.affects == Affects::Measurement && spec.settable != Settable::Restart {
            violations.push(format!(
                "measurement 类必须 restart：`{key}` 是 {settable}",
                settable = spec.settable.as_str()
            ));
        }
        if spec.owner.trim().is_empty() {
            violations.push(format!("`{key}` 没有 owner（新增 flag 必须填）"));
        }
        if spec.since.trim().is_empty() {
            violations.push(format!("`{key}` 没有 since"));
        }
        if let Expiry::Milestone(milestone) = spec.expiry
            && milestone.trim().is_empty()
        {
            violations.push(format!("`{key}` 的到期里程碑为空"));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn kind_and_bounds_agree(kind: Kind, bounds: Bounds) -> bool {
    matches!(
        (kind, bounds),
        (Kind::Toggle, Bounds::Bool)
            | (Kind::Value(ValueType::Int), Bounds::Int { .. })
            | (Kind::Value(ValueType::Float), Bounds::Float { .. })
            | (Kind::Value(ValueType::List), Bounds::List)
    )
}

/// 校验一个 flag 取值是否满足 kind + bounds；`Err` 里是给人看的允许值说明。
pub fn validate_value(spec: &FlagSpec, value: &Value) -> Result<(), String> {
    match (spec.kind, spec.bounds) {
        (Kind::Toggle, Bounds::Bool) => {
            if value.is_boolean() {
                Ok(())
            } else {
                Err(format!(
                    "需要 bool（true / false），收到 {kind}",
                    kind = value_kind(value)
                ))
            }
        }
        (Kind::Value(ValueType::Int), Bounds::Int { min, max }) => match value.as_i64() {
            None => Err(format!("需要整数，收到 {kind}", kind = value_kind(value))),
            Some(number) if number < min || number > max => {
                Err(format!("整数 {number} 超出闭区间 [{min}, {max}]"))
            }
            Some(_) => Ok(()),
        },
        (Kind::Value(ValueType::Float), Bounds::Float { min, max }) => match value.as_f64() {
            None => Err(format!("需要浮点数，收到 {kind}", kind = value_kind(value))),
            Some(number) if !number.is_finite() => Err(format!("需要有限浮点数，收到 {number}")),
            Some(number) if number < min || number > max => {
                Err(format!("浮点数 {number} 超出闭区间 [{min}, {max}]"))
            }
            Some(_) => Ok(()),
        },
        (Kind::Value(ValueType::List), Bounds::List) => match value {
            Value::Null => Ok(()),
            Value::Array(items) => {
                for item in items {
                    if item.as_str().is_none_or(|item| item.trim().is_empty()) {
                        return Err(format!(
                            "列表元素必须是非空字符串，收到 {kind}",
                            kind = value_kind(item)
                        ));
                    }
                }
                Ok(())
            }
            other => Err(format!(
                "需要 null 或字符串数组，收到 {kind}",
                kind = value_kind(other)
            )),
        },
        _ => Err("注册表 kind 与 bounds 不一致（应由 check_registry 拦截）".to_string()),
    }
}

fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// effective value 的来源（PLAN §8.5 / §8.6 的 `source` 字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// 编译期默认值。
    Default,
    /// `EngineConfig.flags`。
    Config,
    /// `<data_dir>/flags.json`（HTTP / CLI 写入的 runtime 覆盖）。
    Runtime,
}

impl Source {
    /// JSON / 文档里的行名（`default` / `config` / `runtime`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::Config => "config",
            Source::Runtime => "runtime",
        }
    }
}

/// 一条 flag 的 effective value：注册表条目 + 当前值 + 来源。
#[derive(Clone, Debug)]
pub struct EffectiveFlag {
    spec: &'static FlagSpec,
    value: Value,
    source: Source,
}

impl EffectiveFlag {
    /// 注册表条目。
    pub fn spec(&self) -> &'static FlagSpec {
        self.spec
    }

    /// 闭集 key。
    pub fn key(&self) -> FlagKey {
        self.spec.key
    }

    /// 当前生效值。
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// 当前值的来源。
    pub fn source(&self) -> Source {
        self.source
    }

    /// bool 类取值（kind=toggle）。
    pub fn as_bool(&self) -> Option<bool> {
        self.value.as_bool()
    }

    /// int 类取值。
    pub fn as_i64(&self) -> Option<i64> {
        self.value.as_i64()
    }

    /// float 类取值。
    pub fn as_f64(&self) -> Option<f64> {
        self.value.as_f64()
    }

    /// list 类取值；`None` 表示 `null`（不覆盖）。
    pub fn as_list(&self) -> Option<&Vec<Value>> {
        self.value.as_array()
    }

    /// PLAN §8.6 的单条 JSON 形状（W51 的 `GET /flags` 可直接复用）。
    pub fn to_json(&self) -> Value {
        let spec = self.spec;
        let mut map = serde_json::Map::new();
        map.insert("key".to_string(), Value::from(spec.key.as_str()));
        map.insert("kind".to_string(), Value::from(spec.kind.as_str()));
        map.insert("class".to_string(), Value::from(spec.class.as_str()));
        map.insert("status".to_string(), Value::from(spec.status.as_str()));
        map.insert("value".to_string(), self.value.clone());
        map.insert("default".to_string(), spec.default.to_json());
        map.insert("source".to_string(), Value::from(self.source.as_str()));
        map.insert("affects".to_string(), Value::from(spec.affects.as_str()));
        map.insert("settable".to_string(), Value::from(spec.settable.as_str()));
        map.insert("owner".to_string(), Value::from(spec.owner));
        map.insert("expiry".to_string(), Value::from(spec.expiry.as_str()));
        map.insert("since".to_string(), Value::from(spec.since));
        Value::Object(map)
    }
}

/// 一次 runtime flag 变更的动作（F6 审计行）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditAction {
    /// `set`：写入一条 runtime 覆盖。
    Set,
    /// `unset`：删除 runtime 覆盖，回落到 config / 默认值。
    Unset,
}

impl AuditAction {
    /// JSON 行里的动作名。
    pub const fn as_str(self) -> &'static str {
        match self {
            AuditAction::Set => "set",
            AuditAction::Unset => "unset",
        }
    }
}

/// F6 审计行（`<data_dir>/flags-audit.jsonl` 里的一行）。
///
/// 字段固定为：时间 / key / 动作 / 旧值 / 新值 / 来源 / 远端地址。
/// - `at`：RFC 3339 时间；engine 不引入时间库，由 HTTP / CLI 用 `contract::now()` 填；
/// - `source`：变更来源，HTTP 与 CLI 都是 `runtime`（PLAN §8.6）；
/// - `remote`：HTTP 请求的 peer 地址（`ConnectInfo<SocketAddr>`）；CLI 或缺失时为 `null`。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuditEntry {
    pub at: String,
    pub key: String,
    pub action: AuditAction,
    pub old: Value,
    pub new: Value,
    pub source: String,
    pub remote: Option<String>,
}

impl AuditEntry {
    /// 构造一行审计（HTTP / CLI 共用）。
    pub fn new(
        at: impl Into<String>,
        key: impl Into<String>,
        action: AuditAction,
        old: Value,
        new: Value,
        source: impl Into<String>,
        remote: Option<String>,
    ) -> Self {
        Self {
            at: at.into(),
            key: key.into(),
            action,
            old,
            new,
            source: source.into(),
            remote,
        }
    }
}

/// 审计文件路径：`<data_dir>/flags-audit.jsonl`。
pub fn audit_path(data_dir: &Path) -> PathBuf {
    data_dir.join(AUDIT_FILE)
}

/// 读最近 `limit` 行审计（最新的在最后）。
///
/// 审计是日志而不是状态：文件不存在返回空；坏行跳过（worker 自己 append，正常不会坏）。
/// 状态类文件（`flags.json`）仍然 fail closed。
pub fn read_audit(data_dir: &Path, limit: usize) -> Result<Vec<AuditEntry>, FlagError> {
    let path = audit_path(data_dir);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(FlagError::ReadFile { path, source }),
    };
    let mut entries: Vec<AuditEntry> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<AuditEntry>(line).ok())
        .collect();
    if entries.len() > limit {
        entries.drain(..entries.len() - limit);
    }
    Ok(entries)
}

/// flag 注册表 / 解析 / 本地设置的错误。
///
/// F5：未知 key 用 [`FlagError::UnknownKey`]，`Display` 一定包含 key 名。
#[derive(Debug)]
pub enum FlagError {
    /// 未知 key（config 或 `flags.json`）：启动失败，不是警告（F5）。
    UnknownKey { key: String },
    /// 值类型 / 范围不合法。
    InvalidValue { key: &'static str, reason: String },
    /// `set_runtime` / `clear_runtime` 作用在 `settable=restart` 的 flag 上
    /// （W51 映射为 `409 FLAG_INIT_ONLY`）。
    NotRuntime { key: &'static str },
    /// `flags.json` 里出现非 runtime 类 flag：文件被手改或损坏，启动失败。
    RuntimeFileRestartFlag { key: &'static str },
    /// 没有 `data_dir`，runtime 覆盖无处落盘。
    NoDataDir { key: &'static str },
    /// 读状态文件失败。
    ReadFile {
        path: PathBuf,
        source: std::io::Error,
    },
    /// 状态文件格式错误（fail closed）。
    ParseFile { path: PathBuf, message: String },
    /// 写状态文件失败（内存保持旧值）。
    WriteFile {
        path: PathBuf,
        source: std::io::Error,
    },
    /// 注册表本身违反不变量（程序 bug，fail closed）。
    Registry { violations: Vec<String> },
}

impl fmt::Display for FlagError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlagError::UnknownKey { key } => {
                write!(
                    formatter,
                    "未知 flag key `{key}`：不在 {count} 条闭集注册表内（启动失败，F5）",
                    count = FLAG_COUNT
                )
            }
            FlagError::InvalidValue { key, reason } => {
                write!(formatter, "flag `{key}` 的值不合法：{reason}")
            }
            FlagError::NotRuntime { key } => write!(
                formatter,
                "flag `{key}` 不是 runtime 类：只能改配置文件并重启生效"
            ),
            FlagError::RuntimeFileRestartFlag { key } => write!(
                formatter,
                "flags.json 里出现非 runtime 类 flag `{key}`：该文件只允许 runtime 类覆盖"
            ),
            FlagError::NoDataDir { key } => {
                write!(formatter, "无法设置 runtime flag `{key}`：未配置 data_dir")
            }
            FlagError::ReadFile { path, source } => write!(
                formatter,
                "读取 flag 状态文件失败 {state_file}：{source}",
                state_file = path.display()
            ),
            FlagError::ParseFile { path, message } => write!(
                formatter,
                "flag 状态文件格式错误 {state_file}：{message}",
                state_file = path.display()
            ),
            FlagError::WriteFile { path, source } => write!(
                formatter,
                "写入 flag 状态文件失败 {state_file}：{source}",
                state_file = path.display()
            ),
            FlagError::Registry { violations } => {
                write!(
                    formatter,
                    "flag 注册表不满足不变量：{violations}",
                    violations = violations.join("；")
                )
            }
        }
    }
}

impl std::error::Error for FlagError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FlagError::ReadFile { source, .. } | FlagError::WriteFile { source, .. } => {
                Some(source)
            }
            _ => None,
        }
    }
}

/// effective flag 集合：14 条永远齐全，顺序 = [`FlagKey::ALL`]。
#[derive(Clone, Debug)]
pub struct Flags {
    data_dir: Option<PathBuf>,
    /// `EngineConfig.flags` 层（人工编辑的部署声明）。
    config_values: [Option<Value>; FLAG_COUNT],
    /// `<data_dir>/flags.json` 层（仅 runtime 类）。
    runtime_values: [Option<Value>; FLAG_COUNT],
    effective: [EffectiveFlag; FLAG_COUNT],
}

impl Default for Flags {
    fn default() -> Self {
        Self::parse(&FlagsConfig::default(), None).expect("内置 flag 注册表必须合法")
    }
}

impl Flags {
    /// 解析链：编译期默认 → `config`（`EngineConfig.flags`）→
    /// `<data_dir>/flags.json`（仅 runtime 类）。
    ///
    /// - 未知 key、值类型/范围不合法、`flags.json` 格式错误或含非 runtime 类 flag
    ///   都是启动错误（fail closed，F5）；
    /// - `flags.json` 不存在是正常情况；存在但坏掉绝不静默回退默认值；
    /// - `data_dir` 为 `None` 时只解析前两层（runtime flag 仍可由 config 设置）。
    pub fn parse(config: &FlagsConfig, data_dir: Option<&Path>) -> Result<Self, FlagError> {
        check_registry(&SPECS).map_err(|violations| FlagError::Registry { violations })?;
        let mut flags = Self::with_defaults(data_dir);
        for (key, value) in &config.entries {
            let flag = resolve_key(key)?;
            validate_value(flag.spec(), value).map_err(|reason| FlagError::InvalidValue {
                key: flag.as_str(),
                reason,
            })?;
            flags.config_values[flag.index()] = Some(value.clone());
        }
        if let Some(data_dir) = data_dir {
            flags.load_runtime_file(&data_dir.join(FLAGS_FILE))?;
        }
        flags.recompute_all();
        Ok(flags)
    }

    /// 按闭集 key 取一条 effective flag。
    pub fn get(&self, key: FlagKey) -> &EffectiveFlag {
        &self.effective[key.index()]
    }

    /// 按字符串 key 取一条 effective flag；未知 key 返回 `None`（W51 的 404 用）。
    pub fn get_by_key(&self, key: &str) -> Option<&EffectiveFlag> {
        FlagKey::from_key(key).map(|flag| self.get(flag))
    }

    /// 全部 14 条，顺序 = [`FlagKey::ALL`]。
    pub fn all(&self) -> &[EffectiveFlag] {
        &self.effective
    }

    /// 设置一条 runtime flag：校验 → 写临时文件 → `fsync` → `rename` → 更新内存。
    ///
    /// 只接受 `settable=runtime` 的 flag；写盘成功后才更新内存，失败时内存保持旧值。
    /// W51 的 `POST /flags/{key}` 直接复用本方法。
    pub fn set_runtime(&mut self, key: FlagKey, value: Value) -> Result<(), FlagError> {
        let spec = key.spec();
        if spec.settable != Settable::Runtime {
            return Err(FlagError::NotRuntime { key: key.as_str() });
        }
        validate_value(spec, &value).map_err(|reason| FlagError::InvalidValue {
            key: key.as_str(),
            reason,
        })?;
        let data_dir = self
            .data_dir
            .clone()
            .ok_or(FlagError::NoDataDir { key: key.as_str() })?;
        let mut next = self.runtime_values.clone();
        next[key.index()] = Some(value);
        write_flags_file(&data_dir.join(FLAGS_FILE), &next)?;
        self.runtime_values = next;
        self.recompute(key.index());
        Ok(())
    }

    /// 删除一条 runtime 覆盖，回落到 config / 默认值，并重写 `flags.json`。
    ///
    /// 只接受 `settable=runtime` 的 flag；没有覆盖时是 no-op（幂等，方便 W51 的 DELETE）。
    pub fn clear_runtime(&mut self, key: FlagKey) -> Result<(), FlagError> {
        let spec = key.spec();
        if spec.settable != Settable::Runtime {
            return Err(FlagError::NotRuntime { key: key.as_str() });
        }
        if self.runtime_values[key.index()].is_none() {
            return Ok(());
        }
        let data_dir = self
            .data_dir
            .clone()
            .ok_or(FlagError::NoDataDir { key: key.as_str() })?;
        let mut next = self.runtime_values.clone();
        next[key.index()] = None;
        write_flags_file(&data_dir.join(FLAGS_FILE), &next)?;
        self.runtime_values = next;
        self.recompute(key.index());
        Ok(())
    }

    /// 设置一条 runtime flag 并追加 F6 审计行（W51 的 HTTP / W52 的 CLI 共用）。
    ///
    /// 顺序遵循 PLAN §8.6：校验 → 临时文件 → `fsync` → `rename` → 内存 → 审计。
    /// 返回写入后的 effective value。审计写失败时状态已经更新（审计是日志，
    /// 不回滚一次已经生效的 flag），错误如实上报。
    pub fn set_runtime_audited(
        &mut self,
        key: FlagKey,
        value: Value,
        at: &str,
        remote: Option<&str>,
    ) -> Result<Value, FlagError> {
        let data_dir = self
            .data_dir
            .clone()
            .ok_or(FlagError::NoDataDir { key: key.as_str() })?;
        let old = self.get(key).value().clone();
        self.set_runtime(key, value)?;
        let new = self.get(key).value().clone();
        append_audit_line(
            &data_dir,
            &AuditEntry::new(
                at,
                key.as_str(),
                AuditAction::Set,
                old,
                new.clone(),
                "runtime",
                remote.map(str::to_string),
            ),
        )?;
        Ok(new)
    }

    /// 删除一条 runtime 覆盖并追加 F6 审计行（幂等：没有覆盖也记一行 `unset`）。
    ///
    /// 返回回落后的 effective value。
    pub fn clear_runtime_audited(
        &mut self,
        key: FlagKey,
        at: &str,
        remote: Option<&str>,
    ) -> Result<Value, FlagError> {
        let data_dir = self
            .data_dir
            .clone()
            .ok_or(FlagError::NoDataDir { key: key.as_str() })?;
        let old = self.get(key).value().clone();
        self.clear_runtime(key)?;
        let new = self.get(key).value().clone();
        append_audit_line(
            &data_dir,
            &AuditEntry::new(
                at,
                key.as_str(),
                AuditAction::Unset,
                old,
                new.clone(),
                "runtime",
                remote.map(str::to_string),
            ),
        )?;
        Ok(new)
    }

    /// 当前是否持有某条 runtime 覆盖（`DELETE` 的 `removed` 字段用）。
    pub fn has_runtime_override(&self, key: FlagKey) -> bool {
        self.runtime_values[key.index()].is_some()
    }

    /// 从注册表渲染 `docs/flags.md`。
    ///
    /// 纯函数：只读 [`SPECS`]，与进程内的 effective value 无关，因此 W52 的
    /// `flags docs` 不需要真的解析配置。CI 用 `--check` 与仓库文件逐字节比对。
    pub fn render_markdown() -> String {
        let mut out = String::new();
        out.push_str("# Worker flag 台账\n\n");
        out.push_str("> **该文件由注册表渲染生成，勿手改。** 注册表在 `crates/worker-engine/src/flags.rs`，\n");
        out.push_str("> 渲染入口是 `Flags::render_markdown()`；`rvbench-worker flags docs --check` 在 CI 逐字节比对生成物。\n\n");
        out.push_str("解析顺序（PLAN §8.5）：编译期默认值 → `EngineConfig.flags` → `<data_dir>/flags.json`（仅 runtime 类）→ effective value。\n\n");
        out.push_str("未知 key 是启动错误（F5）；`flags.json` 是 worker 自己拥有的状态文件，人不要手改。\n\n");
        out.push_str(&format!(
            "- flag 数量：{count}（闭集）\n",
            count = FLAG_COUNT
        ));
        out.push_str("- 不变量：F1 `settable=runtime ⇒ affects=none`；F2 `class ∈ {release, experiment} ⇒ expiry≠never`；");
        out.push_str("F3 不碰能力面与拒绝原因；F5 未知 key 启动失败。注册表自检在 `check_registry()`，F4 / F6 见 W51。\n\n");
        out.push_str("## 台账\n\n");
        out.push_str(
            "| key | kind | class | 默认 | 影响面 | 设置 | owner | 到期 | since | status |\n",
        );
        out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for spec in &SPECS {
            out.push_str(&format!(
                "| `{key}` | {kind} | {class} | {default} | {affects} | {settable} | {owner} | {expiry} | {since} | {status} |\n",
                key = spec.key.as_str(),
                kind = spec.kind.label(),
                class = spec.class.as_str(),
                default = spec.default.render(),
                affects = spec.affects.as_str(),
                settable = spec.settable.as_str(),
                owner = spec.owner,
                expiry = spec.expiry.as_str(),
                since = spec.since,
                status = spec.status.as_str(),
            ));
        }
        out.push_str("\n## 允许值\n\n");
        out.push_str("| key | 允许值 |\n| --- | --- |\n");
        for spec in &SPECS {
            out.push_str(&format!(
                "| `{key}` | {bounds} |\n",
                key = spec.key.as_str(),
                bounds = spec.bounds.render(),
            ));
        }
        out.push_str("\n## 说明\n\n");
        out.push_str("- `kind`：`toggle` 是开/关；`value(int|float|list)` 是取值。\n");
        out.push_str("- `class`：`ops` 是运维参数（永久，`expiry=never` 合法）；`release` / `experiment` 是临时开关，必须有到期里程碑。\n");
        out.push_str("- `默认`：编译期默认值；`null` 表示不覆盖宿主的默认行为（list 类）。\n");
        out.push_str("- `影响面`：`identity` 进入环境摘要，改动会让历史榜分组变化；`measurement` 不进摘要但改变采样轮数/预算/事件，因此必须 `restart`；`none` 只影响调度、日志或本地接收行为。\n");
        out.push_str("- `设置`：`restart` 只读配置文件、重启生效；`runtime` 可通过本地 HTTP 热改并落盘（W51）。\n");
        out.push_str(
            "- `owner`：责任人；`待指派` 是占位，Phase 5 开工前必须填人名（TICKETS §5-H）。\n",
        );
        out.push_str("- `到期`：`never` 只对 `ops` 合法；`release` / `experiment` 必须写到里程碑，过期由 CI 拦截。\n");
        out.push_str("- `since`：该 flag 进入注册表的版本（本次注册表随 0.2.0 引入）。\n");
        out.push_str("- `status`：`alpha` / `beta` / `deprecated`，生命周期见 PLAN §8.9。\n\n");

        // ---- HTTP（W51 / PLAN §8.6–§8.7）----
        out.push_str("## HTTP 端点（`/flags`，PLAN §8.6–§8.7）\n\n");
        out.push_str("本地运维端点，**不进 OpenAPI**（红线 9）：schema 只在本文件，不触发 4 仓 wire rev 联动。\n\n");
        out.push_str("| 方法 | 路径 | 说明 |\n| --- | --- | --- |\n");
        out.push_str("| GET | `/flags` | 列表：`worker_id` / `instance_id` / `flags[]`；每条字段为本文件台账 + `value` / `source` / `settable` |\n");
        out.push_str("| GET | `/flags/{key}` | 单条；未知 key → `404 FLAG_UNKNOWN` |\n");
        out.push_str("| GET | `/flags/audit?limit=50` | 最近 N 行审计（默认 50，上限 1000），读 `<data_dir>/flags-audit.jsonl` |\n");
        out.push_str("| POST | `/flags/{key}` | body `{\"value\": ...}`：写入 runtime 覆盖；成功 `200` + `{\"key\",\"value\",\"source\":\"runtime\",\"applies\":\"immediate\"}` |\n");
        out.push_str("| DELETE | `/flags/{key}` | 删除 runtime 覆盖，回落到 config / 默认值；成功 `200` + `applies`，同样审计 |\n\n");
        out.push_str("错误语义：\n\n");
        out.push_str("| 情况 | 响应 |\n| --- | --- |\n");
        out.push_str("| key 不存在 | `404 FLAG_UNKNOWN` |\n");
        out.push_str("| 值类型 / 范围不合法 | `400 FLAG_INVALID` + `allowed`（允许值见上表） |\n");
        out.push_str(
            "| `settable=restart` | `409 FLAG_INIT_ONLY` + `config_path`（改配置并重启） |\n",
        );
        out.push_str("| 非 loopback 且 `flags.allow_remote=false` | `403 FLAG_LOCAL_ONLY` |\n");
        out.push_str("| 本地 flag 状态不可用 / 读写失败 | `500 FLAG_STATE_UNAVAILABLE` / `500 FLAG_STATE_IO` / `500 FLAG_STATE_CORRUPT` |\n\n");
        out.push_str("安全边界（PLAN §8.7）：\n\n");
        out.push_str("- 写端点默认只允许 loopback；peer 地址取 `ConnectInfo<SocketAddr>`，取不到地址时按非 loopback 拒绝（fail closed）。\n");
        out.push_str("- `flags.allow_remote` 是 `restart` 类：远程 `POST` 它只会得到 `409`，不能通过远程请求把自己打开。\n");
        out.push_str("- 只读端点与 `/capabilities` 同类，不额外限制；写入一律落盘走 `Flags::set_runtime` / `clear_runtime`。\n\n");

        // ---- 审计（F6）----
        out.push_str("## 审计（F6）\n\n");
        out.push_str("每次 runtime 覆盖的 set / unset 追加一行 `<data_dir>/flags-audit.jsonl`（append-only JSONL），\n");
        out.push_str("顺序：校验 → 临时文件 → `fsync` → `rename` → 内存 → 审计（PLAN §8.6）。\n\n");
        out.push_str("```json\n");
        out.push_str("{\"at\":\"2026-12-01T12:00:00+08:00\",\"key\":\"executor.accept_direct\",\"action\":\"set\",\"old\":true,\"new\":false,\"source\":\"runtime\",\"remote\":\"127.0.0.1:54321\"}\n");
        out.push_str("```\n\n");
        out.push_str("- `at`：RFC 3339；engine 不引入时间库，由 HTTP / CLI 填。\n");
        out.push_str(
            "- `source`：固定 `runtime`；`remote` 是 HTTP peer 地址，CLI 写入时为 `null`。\n\n",
        );

        // ---- CLI（§8.11）----
        out.push_str("## CLI（PLAN §8.11）\n\n");
        out.push_str("`rvbench-worker flags list|get|set|unset|audit|docs`（参数解析在 `crates/worker-cli`，\n");
        out.push_str("纯逻辑在本文件；三个厂家共用同一套行为，本文件不依赖 `clap`）。\n\n");
        out.push_str("- 离线路径：读配置文件 → `Flags::parse` → 直接改 `<data_dir>/flags.json`；CLI 不假设 worker 正在运行。\n");
        out.push_str("- `flags set/unset` 复用 `Flags::set_runtime_audited` / `clear_runtime_audited`，因此同样落盘并写审计。\n");
        out.push_str("- `flags list/get/audit` 支持 `--json`；`flags docs` 打印本文件，`flags docs --check` 逐字节比对，不一致退出码 1。\n");
        out
    }

    fn with_defaults(data_dir: Option<&Path>) -> Self {
        let effective = std::array::from_fn(|index| EffectiveFlag {
            spec: &SPECS[index],
            value: SPECS[index].default.to_json(),
            source: Source::Default,
        });
        Self {
            data_dir: data_dir.map(Path::to_path_buf),
            config_values: std::array::from_fn(|_| None),
            runtime_values: std::array::from_fn(|_| None),
            effective,
        }
    }

    fn load_runtime_file(&mut self, path: &Path) -> Result<(), FlagError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(source) => {
                return Err(FlagError::ReadFile {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let config: FlagsConfig =
            serde_json::from_str(&text).map_err(|error| FlagError::ParseFile {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        for (key, value) in &config.entries {
            let flag = resolve_key(key)?;
            if flag.spec().settable != Settable::Runtime {
                return Err(FlagError::RuntimeFileRestartFlag { key: flag.as_str() });
            }
            validate_value(flag.spec(), value).map_err(|reason| FlagError::InvalidValue {
                key: flag.as_str(),
                reason,
            })?;
            self.runtime_values[flag.index()] = Some(value.clone());
        }
        Ok(())
    }

    fn recompute_all(&mut self) {
        for index in 0..FLAG_COUNT {
            self.recompute(index);
        }
    }

    fn recompute(&mut self, index: usize) {
        let value_and_source = if let Some(value) = &self.runtime_values[index] {
            (value.clone(), Source::Runtime)
        } else if let Some(value) = &self.config_values[index] {
            (value.clone(), Source::Config)
        } else {
            (SPECS[index].default.to_json(), Source::Default)
        };
        self.effective[index] = EffectiveFlag {
            spec: &SPECS[index],
            value: value_and_source.0,
            source: value_and_source.1,
        };
    }
}

fn resolve_key(key: &str) -> Result<FlagKey, FlagError> {
    FlagKey::from_key(key).ok_or_else(|| FlagError::UnknownKey {
        key: key.to_string(),
    })
}

/// 原子写 `flags.json`：临时文件 → `fsync` → `rename`，崩溃后要么旧值要么新值。
fn write_flags_file(
    path: &Path,
    runtime_values: &[Option<Value>; FLAG_COUNT],
) -> Result<(), FlagError> {
    let mut entries: BTreeMap<String, Value> = BTreeMap::new();
    for (index, value) in runtime_values.iter().enumerate() {
        if let Some(value) = value {
            entries.insert(SPECS[index].key.as_str().to_string(), value.clone());
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&entries).map_err(|error| FlagError::WriteFile {
        path: path.to_path_buf(),
        source: std::io::Error::other(error),
    })?;
    bytes.push(b'\n');
    let temp_path = path.with_extension("json.tmp");
    let result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create(&temp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if let Err(source) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(FlagError::WriteFile {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

/// 追加一行审计：打开（或创建）`flags-audit.jsonl`，写一行 JSON + 换行并 `fsync`。
///
/// 失败映射为 [`FlagError::WriteFile`]（与状态文件写失败同一类错误）。
fn append_audit_line(data_dir: &Path, entry: &AuditEntry) -> Result<(), FlagError> {
    let path = audit_path(data_dir);
    let mut bytes = serde_json::to_vec(entry).map_err(|error| FlagError::WriteFile {
        path: path.clone(),
        source: std::io::Error::other(error),
    })?;
    bytes.push(b'\n');
    let result = (|| -> std::io::Result<()> {
        fs::create_dir_all(data_dir)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    result.map_err(|source| FlagError::WriteFile { path, source })
}

/// 部署声明里的 flags 段（`EngineConfig.flags`）。
///
/// 载体是"key -> JSON 值"的原样映射：具体校验在注册表里做（未知 key 是启动错误，F5），
/// 这样配置解析层不需要知道每条 flag 的类型。`<data_dir>/flags.json` 用同一形状，
/// 只是它只允许 runtime 类 key（由 [`Flags::set_runtime`] 写入，人不要手改）。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct FlagsConfig {
    pub entries: std::collections::BTreeMap<String, serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 测试用 data_dir：唯一目录 + Drop 自动清理。
    struct TempDataDir(PathBuf);

    impl TempDataDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rvbench-flags-{tag}-{}-{nanos}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDataDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn config(entries: &[(&str, Value)]) -> FlagsConfig {
        FlagsConfig {
            entries: entries
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        }
    }

    fn synthetic_spec(
        key: FlagKey,
        class: Class,
        affects: Affects,
        settable: Settable,
        expiry: Expiry,
    ) -> FlagSpec {
        FlagSpec {
            key,
            kind: Kind::Toggle,
            class,
            default: DefaultValue::Bool(true),
            affects,
            settable,
            owner: "测试",
            expiry,
            since: SINCE,
            status: Status::Beta,
            bounds: Bounds::Bool,
        }
    }

    // ---- 注册表形状 ----

    #[test]
    fn default_table_matches_plan_8_3() {
        let expected: &[(FlagKey, Kind, Class, Value, Affects, Settable)] = &[
            (
                FlagKey::Capacity,
                Kind::Value(ValueType::Int),
                Class::Ops,
                json!(1),
                Affects::None,
                Settable::Restart,
            ),
            (
                FlagKey::PollIntervalSecs,
                Kind::Value(ValueType::Int),
                Class::Ops,
                json!(2),
                Affects::None,
                Settable::Restart,
            ),
            (
                FlagKey::AllowClaim,
                Kind::Toggle,
                Class::Ops,
                json!(true),
                Affects::None,
                Settable::Restart,
            ),
            (
                FlagKey::MaxDirectQueue,
                Kind::Value(ValueType::Int),
                Class::Ops,
                json!(32),
                Affects::None,
                Settable::Restart,
            ),
            (
                FlagKey::AcceptDirect,
                Kind::Toggle,
                Class::Ops,
                json!(true),
                Affects::None,
                Settable::Runtime,
            ),
            (
                FlagKey::StderrTailChars,
                Kind::Value(ValueType::Int),
                Class::Ops,
                json!(8000),
                Affects::None,
                Settable::Runtime,
            ),
            (
                FlagKey::HwCaptureEnabled,
                Kind::Toggle,
                Class::Ops,
                json!(true),
                Affects::Identity,
                Settable::Restart,
            ),
            (
                FlagKey::HwCaptureSamples,
                Kind::Value(ValueType::Int),
                Class::Ops,
                json!(3),
                Affects::Measurement,
                Settable::Restart,
            ),
            (
                FlagKey::HwCaptureRepeatAboveMs,
                Kind::Value(ValueType::Float),
                Class::Ops,
                json!(5000.0),
                Affects::Measurement,
                Settable::Restart,
            ),
            (
                FlagKey::HwCaptureBudgetMs,
                Kind::Value(ValueType::Float),
                Class::Ops,
                json!(120_000.0),
                Affects::Measurement,
                Settable::Restart,
            ),
            (
                FlagKey::HwCaptureTimeoutSecs,
                Kind::Value(ValueType::Int),
                Class::Ops,
                json!(300),
                Affects::Measurement,
                Settable::Restart,
            ),
            (
                FlagKey::HwCaptureClusters,
                Kind::Value(ValueType::List),
                Class::Ops,
                Value::Null,
                Affects::Measurement,
                Settable::Restart,
            ),
            (
                FlagKey::HwCaptureEvents,
                Kind::Value(ValueType::List),
                Class::Ops,
                Value::Null,
                Affects::Measurement,
                Settable::Restart,
            ),
            (
                FlagKey::AllowRemote,
                Kind::Toggle,
                Class::Ops,
                json!(false),
                Affects::None,
                Settable::Restart,
            ),
        ];
        assert_eq!(SPECS.len(), FLAG_COUNT);
        assert_eq!(expected.len(), FLAG_COUNT);
        for (index, (spec, (key, kind, class, default, affects, settable))) in
            SPECS.iter().zip(expected).enumerate()
        {
            let name = key.as_str();
            assert_eq!(spec.key, *key, "第 {index} 条 key 与 PLAN §8.3 不一致");
            assert_eq!(spec.kind, *kind, "{name} 的 kind");
            assert_eq!(spec.class, *class, "{name} 的 class");
            assert_eq!(&spec.default.to_json(), default, "{name} 的默认值");
            assert_eq!(spec.affects, *affects, "{name} 的影响面");
            assert_eq!(spec.settable, *settable, "{name} 的设置方式");
            assert_eq!(spec.expiry, Expiry::Never, "{name} 的到期");
            assert_ne!(spec.status, Status::Deprecated, "{name} 不应是 deprecated");
        }
    }

    #[test]
    fn flag_key_roundtrips_and_all_is_ordered() {
        assert_eq!(FlagKey::ALL.len(), FLAG_COUNT);
        let mut seen = std::collections::BTreeSet::new();
        for (index, key) in FlagKey::ALL.iter().enumerate() {
            assert_eq!(key.index(), index);
            assert_eq!(key.spec().key, *key);
            assert_eq!(FlagKey::from_key(key.as_str()), Some(*key));
            assert_eq!(key.to_string(), key.as_str());
            assert!(seen.insert(key.as_str()), "重复 key：{key}");
        }
        assert_eq!(FlagKey::from_key("worker.capacity "), None);
        assert_eq!(FlagKey::from_key("worker.unknown"), None);
        assert_eq!(FlagKey::from_key(""), None);
    }

    #[test]
    fn registry_satisfies_invariants() {
        check_registry(&SPECS).expect("内置注册表必须通过自检");
        for spec in &SPECS {
            let name = spec.key.as_str();
            assert!(!spec.owner.trim().is_empty(), "{name} 缺 owner");
            assert!(!spec.since.trim().is_empty(), "{name} 缺 since");
            if spec.affects == Affects::Measurement {
                assert_eq!(
                    spec.settable,
                    Settable::Restart,
                    "{name} 影响测量但不是 restart"
                );
            }
        }
    }

    // ---- 不变量 F1 / F2 / F3 ----

    #[test]
    fn f1_runtime_flags_never_change_affects() {
        // 遍历真实注册表：settable=runtime ⇒ affects=none。
        for spec in &SPECS {
            if spec.settable == Settable::Runtime {
                assert_eq!(
                    spec.affects,
                    Affects::None,
                    "F1 违反：{} settable=runtime 但 affects={}",
                    spec.key.as_str(),
                    spec.affects.as_str()
                );
            }
        }
        // 合成一条违规条目，证明 check_registry 会拦住它。
        let violating = [synthetic_spec(
            FlagKey::Capacity,
            Class::Ops,
            Affects::Identity,
            Settable::Runtime,
            Expiry::Never,
        )];
        let violations = check_registry(&violating).expect_err("F1 违规必须被自检拦住");
        assert!(
            violations.iter().any(|violation| violation.contains("F1")),
            "{violations:?}"
        );
    }

    #[test]
    fn f2_release_and_experiment_need_expiry() {
        // 遍历真实注册表：release/experiment ⇒ expiry≠never。
        for spec in &SPECS {
            if matches!(spec.class, Class::Release | Class::Experiment) {
                assert!(
                    !spec.expiry.is_never(),
                    "F2 违反：{} class={} 但 expiry=never",
                    spec.key.as_str(),
                    spec.class.as_str()
                );
            }
        }
        // 合成违规条目（release + never）必须被拦住。
        let violating = [synthetic_spec(
            FlagKey::Capacity,
            Class::Release,
            Affects::None,
            Settable::Restart,
            Expiry::Never,
        )];
        let violations = check_registry(&violating).expect_err("F2 违规必须被自检拦住");
        assert!(
            violations.iter().any(|violation| violation.contains("F2")),
            "{violations:?}"
        );
        // 给了里程碑的 experiment 条目不应报 F2（其他违反项来自长度/顺序，可忽略）。
        let milestone = [synthetic_spec(
            FlagKey::Capacity,
            Class::Experiment,
            Affects::None,
            Settable::Restart,
            Expiry::Milestone("v0.3.0"),
        )];
        let violations = check_registry(&milestone).expect_err("合成注册表长度不足 14 条");
        assert!(
            !violations.iter().any(|violation| violation.contains("F2")),
            "{violations:?}"
        );
    }

    #[test]
    fn f3_flags_rs_does_not_reference_wire_types() {
        // 本测试自身也在 flags.rs 里，所以被禁的 token 用拼接构造，源码中不出现连续字面量。
        let needles = [
            ["Runtime", "Decl"].concat(),
            ["Reject", "Reason"].concat(),
            ["rvbench", "_worker", "_contract"].concat(),
        ];
        let source = include_str!("flags.rs");
        for needle in needles {
            assert!(
                !source.contains(&needle),
                "flags.rs 不应出现 wire 类型字面量：{needle}"
            );
        }
    }

    // ---- 解析链 F5 ----

    #[test]
    fn f5_unknown_key_fails_startup_with_key_name() {
        let unknown = "worker.capcity";
        let error = Flags::parse(&config(&[(unknown, json!(1))]), None)
            .expect_err("config 里未知 key 必须启动失败");
        assert!(matches!(error, FlagError::UnknownKey { .. }), "{error}");
        assert!(error.to_string().contains(unknown), "{error}");

        let data_dir = TempDataDir::new("f5-runtime");
        fs::write(
            data_dir.path().join(FLAGS_FILE),
            r#"{"executor.accept_direct": false, "worker.nope": true}"#,
        )
        .unwrap();
        let error = Flags::parse(&FlagsConfig::default(), Some(data_dir.path()))
            .expect_err("flags.json 里未知 key 必须启动失败");
        assert!(matches!(error, FlagError::UnknownKey { .. }), "{error}");
        assert!(error.to_string().contains("worker.nope"), "{error}");
    }

    #[test]
    fn defaults_resolve_to_registry_defaults() {
        let flags = Flags::parse(&FlagsConfig::default(), None).unwrap();
        assert_eq!(flags.all().len(), FLAG_COUNT);
        for (index, effective) in flags.all().iter().enumerate() {
            assert_eq!(effective.key(), FlagKey::ALL[index]);
            assert_eq!(effective.value(), &SPECS[index].default.to_json());
            assert_eq!(effective.source(), Source::Default);
            assert_eq!(effective.spec().key, FlagKey::ALL[index]);
        }
        assert_eq!(flags.get(FlagKey::Capacity).as_i64(), Some(1));
        assert_eq!(flags.get(FlagKey::AllowClaim).as_bool(), Some(true));
        assert_eq!(flags.get(FlagKey::HwCaptureClusters).value(), &Value::Null);
        assert!(flags.get_by_key("worker.capacity").is_some());
        assert!(flags.get_by_key("worker.capcity").is_none());
        let default_flags = Flags::default();
        assert_eq!(default_flags.all().len(), FLAG_COUNT);
    }

    #[test]
    fn config_layer_sets_values_and_sources() {
        let flags = Flags::parse(
            &config(&[
                ("worker.capacity", json!(8)),
                ("executor.accept_direct", json!(false)),
                ("hw.capture.clusters", json!(["X100", "A100"])),
            ]),
            None,
        )
        .unwrap();
        assert_eq!(flags.get(FlagKey::Capacity).value(), &json!(8));
        assert_eq!(flags.get(FlagKey::Capacity).source(), Source::Config);
        assert_eq!(flags.get(FlagKey::AcceptDirect).value(), &json!(false));
        assert_eq!(flags.get(FlagKey::AcceptDirect).source(), Source::Config);
        assert_eq!(
            flags.get(FlagKey::HwCaptureClusters).value(),
            &json!(["X100", "A100"])
        );
        assert_eq!(
            flags.get(FlagKey::HwCaptureClusters).source(),
            Source::Config
        );
        // 没被 config 覆盖的仍是默认值。
        assert_eq!(
            flags.get(FlagKey::StderrTailChars).source(),
            Source::Default
        );
        assert_eq!(flags.get(FlagKey::StderrTailChars).value(), &json!(8000));
    }

    #[test]
    fn runtime_file_overrides_config_and_clear_falls_back() {
        let data_dir = TempDataDir::new("precedence");
        fs::write(
            data_dir.path().join(FLAGS_FILE),
            r#"{"executor.accept_direct": true}"#,
        )
        .unwrap();
        let mut flags = Flags::parse(
            &config(&[("executor.accept_direct", json!(false))]),
            Some(data_dir.path()),
        )
        .unwrap();
        assert_eq!(flags.get(FlagKey::AcceptDirect).value(), &json!(true));
        assert_eq!(flags.get(FlagKey::AcceptDirect).source(), Source::Runtime);
        assert_eq!(flags.get(FlagKey::Capacity).source(), Source::Default);

        // clear 后回落到 config 层（不是默认值）。
        flags.clear_runtime(FlagKey::AcceptDirect).unwrap();
        assert_eq!(flags.get(FlagKey::AcceptDirect).value(), &json!(false));
        assert_eq!(flags.get(FlagKey::AcceptDirect).source(), Source::Config);
        let on_disk: FlagsConfig =
            serde_json::from_str(&fs::read_to_string(data_dir.path().join(FLAGS_FILE)).unwrap())
                .unwrap();
        assert!(
            on_disk.entries.is_empty(),
            "{entries:?}",
            entries = on_disk.entries
        );

        // 再解析一次，落盘的空覆盖不会改变 config 层结果。
        let reloaded = Flags::parse(
            &config(&[("executor.accept_direct", json!(false))]),
            Some(data_dir.path()),
        )
        .unwrap();
        assert_eq!(reloaded.get(FlagKey::AcceptDirect).source(), Source::Config);
    }

    #[test]
    fn set_runtime_writes_state_file_atomically_and_reloads() {
        let data_dir = TempDataDir::new("set-runtime");
        let mut flags = Flags::parse(&FlagsConfig::default(), Some(data_dir.path())).unwrap();
        flags
            .set_runtime(FlagKey::StderrTailChars, json!(1234))
            .unwrap();
        assert_eq!(flags.get(FlagKey::StderrTailChars).value(), &json!(1234));
        assert_eq!(
            flags.get(FlagKey::StderrTailChars).source(),
            Source::Runtime
        );
        let on_disk: FlagsConfig =
            serde_json::from_str(&fs::read_to_string(data_dir.path().join(FLAGS_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            on_disk.entries.get("log.stderr_tail_chars"),
            Some(&json!(1234))
        );
        assert_eq!(on_disk.entries.len(), 1);

        flags
            .set_runtime(FlagKey::AcceptDirect, json!(false))
            .unwrap();
        let reloaded = Flags::parse(&FlagsConfig::default(), Some(data_dir.path())).unwrap();
        assert_eq!(reloaded.get(FlagKey::StderrTailChars).value(), &json!(1234));
        assert_eq!(
            reloaded.get(FlagKey::StderrTailChars).source(),
            Source::Runtime
        );
        assert_eq!(reloaded.get(FlagKey::AcceptDirect).value(), &json!(false));
        assert_eq!(
            reloaded.get(FlagKey::AcceptDirect).source(),
            Source::Runtime
        );

        // 清掉一条：落盘只剩另一条，内存回落到默认值。
        flags.clear_runtime(FlagKey::StderrTailChars).unwrap();
        assert_eq!(
            flags.get(FlagKey::StderrTailChars).source(),
            Source::Default
        );
        assert_eq!(flags.get(FlagKey::StderrTailChars).value(), &json!(8000));
        let on_disk: FlagsConfig =
            serde_json::from_str(&fs::read_to_string(data_dir.path().join(FLAGS_FILE)).unwrap())
                .unwrap();
        assert!(!on_disk.entries.contains_key("log.stderr_tail_chars"));
        assert_eq!(on_disk.entries.len(), 1);
        // 幂等：再 clear 一次不算错误。
        flags.clear_runtime(FlagKey::StderrTailChars).unwrap();
    }

    #[test]
    fn audited_set_and_clear_append_f6_lines() {
        let data_dir = TempDataDir::new("audit");
        let mut flags = Flags::parse(&FlagsConfig::default(), Some(data_dir.path())).unwrap();
        flags
            .set_runtime_audited(
                FlagKey::AcceptDirect,
                json!(false),
                "2026-12-01T00:00:00Z",
                Some("127.0.0.1:1234"),
            )
            .unwrap();
        flags
            .clear_runtime_audited(FlagKey::AcceptDirect, "2026-12-01T00:00:01Z", None)
            .unwrap();

        let entries = read_audit(data_dir.path(), 50).unwrap();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0].at, "2026-12-01T00:00:00Z");
        assert_eq!(entries[0].key, "executor.accept_direct");
        assert_eq!(entries[0].action, AuditAction::Set);
        assert_eq!(entries[0].old, json!(true));
        assert_eq!(entries[0].new, json!(false));
        assert_eq!(entries[0].source, "runtime");
        assert_eq!(entries[0].remote.as_deref(), Some("127.0.0.1:1234"));
        assert_eq!(entries[1].action, AuditAction::Unset);
        assert_eq!(entries[1].old, json!(false));
        assert_eq!(entries[1].new, json!(true));
        assert_eq!(entries[1].remote, None);

        // limit 取最近 N 行；审计文件缺失时是空列表。
        assert_eq!(read_audit(data_dir.path(), 1).unwrap().len(), 1);
        assert_eq!(
            read_audit(&data_dir.path().join("missing"), 10).unwrap(),
            Vec::new()
        );

        // restart 类在写审计之前就被拒绝（校验先于落盘与审计）。
        let error = flags
            .set_runtime_audited(FlagKey::Capacity, json!(2), "2026-12-01T00:00:02Z", None)
            .expect_err("restart 类不能走 audited 写路径");
        assert!(matches!(error, FlagError::NotRuntime { .. }), "{error}");
        assert_eq!(read_audit(data_dir.path(), 50).unwrap().len(), 2);
    }

    #[test]
    fn set_runtime_rejects_restart_flags_and_requires_data_dir() {
        let data_dir = TempDataDir::new("set-restart");
        let mut flags = Flags::parse(&FlagsConfig::default(), Some(data_dir.path())).unwrap();
        let error = flags
            .set_runtime(FlagKey::Capacity, json!(4))
            .expect_err("restart 类 flag 不能热改");
        assert!(matches!(error, FlagError::NotRuntime { .. }), "{error}");
        assert!(error.to_string().contains("worker.capacity"), "{error}");
        assert!(!data_dir.path().join(FLAGS_FILE).exists());

        let mut no_dir = Flags::parse(&FlagsConfig::default(), None).unwrap();
        let error = no_dir
            .set_runtime(FlagKey::AcceptDirect, json!(false))
            .expect_err("没有 data_dir 时无法持久化 runtime flag");
        assert!(matches!(error, FlagError::NoDataDir { .. }), "{error}");
        assert!(
            error.to_string().contains("executor.accept_direct"),
            "{error}"
        );
    }

    #[test]
    fn set_runtime_validates_before_touching_disk() {
        let data_dir = TempDataDir::new("set-invalid");
        let mut flags = Flags::parse(&FlagsConfig::default(), Some(data_dir.path())).unwrap();
        let error = flags
            .set_runtime(FlagKey::StderrTailChars, json!(-1))
            .expect_err("负数超出范围");
        assert!(matches!(error, FlagError::InvalidValue { .. }), "{error}");
        assert!(
            error.to_string().contains("log.stderr_tail_chars"),
            "{error}"
        );
        assert_eq!(
            flags.get(FlagKey::StderrTailChars).value(),
            &json!(8000),
            "失败后内存必须保持旧值"
        );
        assert!(!data_dir.path().join(FLAGS_FILE).exists());
    }

    #[test]
    fn invalid_values_are_rejected_with_key_name() {
        let cases: &[(&str, Value)] = &[
            ("worker.capacity", json!("eight")),
            ("worker.capacity", json!(0)),
            ("worker.capacity", json!(1.5)),
            ("worker.capacity", json!(65)),
            ("worker.capacity", json!(2048)),
            ("worker.poll_interval_secs", json!(31)),
            ("worker.allow_claim", json!(1)),
            ("executor.max_direct_queue", json!(-1)),
            ("executor.max_direct_queue", json!(1.5)),
            ("log.stderr_tail_chars", json!(-1)),
            ("hw.capture.enabled", json!("yes")),
            ("hw.capture.samples", json!(0)),
            ("hw.capture.samples", json!(MAX_CAPTURE_SAMPLES + 1)),
            ("hw.capture.repeat_above_ms", json!("5000")),
            ("hw.capture.repeat_above_ms", json!(-1.0)),
            ("hw.capture.budget_ms", json!(-0.5)),
            ("hw.capture.timeout_secs", json!(0)),
            ("hw.capture.clusters", json!([1, 2])),
            ("hw.capture.events", json!(["cycles", ""])),
            ("flags.allow_remote", json!(0)),
        ];
        for (key, value) in cases {
            let error = Flags::parse(&config(&[(key, value.clone())]), None)
                .expect_err(&format!("{key} = {value} 应被拒绝"));
            assert!(
                matches!(error, FlagError::InvalidValue { .. }),
                "{key}: {error}"
            );
            assert!(error.to_string().contains(key), "{key}: {error}");
        }
    }

    #[test]
    fn flags_json_rejects_restart_flags_and_malformed_content() {
        let data_dir = TempDataDir::new("runtime-file");
        fs::write(
            data_dir.path().join(FLAGS_FILE),
            r#"{"worker.capacity": 8}"#,
        )
        .unwrap();
        let error = Flags::parse(&FlagsConfig::default(), Some(data_dir.path()))
            .expect_err("flags.json 出现 restart 类 flag 必须启动失败");
        assert!(
            matches!(error, FlagError::RuntimeFileRestartFlag { .. }),
            "{error}"
        );
        assert!(error.to_string().contains("worker.capacity"), "{error}");

        fs::write(data_dir.path().join(FLAGS_FILE), "{not json").unwrap();
        let error = Flags::parse(&FlagsConfig::default(), Some(data_dir.path()))
            .expect_err("坏掉的 flags.json 必须 fail closed");
        assert!(matches!(error, FlagError::ParseFile { .. }), "{error}");
        assert!(error.to_string().contains(FLAGS_FILE), "{error}");

        fs::write(
            data_dir.path().join(FLAGS_FILE),
            r#"{"executor.accept_direct": 7}"#,
        )
        .unwrap();
        let error = Flags::parse(&FlagsConfig::default(), Some(data_dir.path()))
            .expect_err("flags.json 里的值也要校验");
        assert!(matches!(error, FlagError::InvalidValue { .. }), "{error}");
        assert!(
            error.to_string().contains("executor.accept_direct"),
            "{error}"
        );
    }

    #[test]
    fn flags_config_is_transparent_json_map() {
        let parsed: FlagsConfig = serde_json::from_str(r#"{"worker.capacity": 4}"#).unwrap();
        assert_eq!(parsed.entries.get("worker.capacity"), Some(&json!(4)));
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            r#"{"worker.capacity":4}"#
        );
    }

    // ---- 文档 ----

    #[test]
    fn docs_flags_md_is_rendered_from_registry() {
        let rendered = Flags::render_markdown();
        assert!(
            rendered.contains("该文件由注册表渲染生成，勿手改"),
            "台账文件头缺少生成声明"
        );
        for key in FlagKey::ALL {
            assert!(
                rendered.contains(key.as_str()),
                "台账缺少 {name}",
                name = key.as_str()
            );
        }
        assert_eq!(
            rendered,
            include_str!("../../../docs/flags.md"),
            "docs/flags.md 与注册表渲染结果不一致：改注册表后要重新生成台账"
        );
    }

    #[test]
    fn effective_flag_json_matches_plan_8_6_shape() {
        let flags =
            Flags::parse(&config(&[("executor.accept_direct", json!(false))]), None).unwrap();
        let flag_json = flags.get(FlagKey::AcceptDirect).to_json();
        assert_eq!(flag_json["key"], json!("executor.accept_direct"));
        assert_eq!(flag_json["kind"], json!("toggle"));
        assert_eq!(flag_json["class"], json!("ops"));
        assert_eq!(flag_json["status"], json!("beta"));
        assert_eq!(flag_json["value"], json!(false));
        assert_eq!(flag_json["default"], json!(true));
        assert_eq!(flag_json["source"], json!("config"));
        assert_eq!(flag_json["affects"], json!("none"));
        assert_eq!(flag_json["settable"], json!("runtime"));
        assert_eq!(flag_json["owner"], json!(OWNER_PLACEHOLDER));
        assert_eq!(flag_json["expiry"], json!("never"));
        assert_eq!(flag_json["since"], json!("0.2.0"));
    }
}
