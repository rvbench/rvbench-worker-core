//! 五个 profile set + 派生视图 + 跨 set 校验（PLAN v3 §5.2）。
//!
//! 切分标准是"消费者 + 变更轴"，不是概念完整性：
//!
//! | set | 消费者 | wire 投影 | 变更轴 |
//! | --- | --- | --- | --- |
//! | IdentitySet | 装配校验、registration | platform、backend | 芯片身份 |
//! | ExecutionSet | executor 绑核与调度 | HwScope、ExecutionContext[] | 部署配置 |
//! | TopologySet | 采集、热力图 | HwTopology、HwCpu | 硬件后端 |
//! | MeasurementSet | capture、engine | HwPmu、HwCounter、HwDerived、scope.samples | 硬件后端 + 语义版本 |
//! | ToolchainSet | comparability、registration | HwCollector、HwToolchain、HwComparability | 工具链 |
//!
//! **spec 必须住在 MeasurementSet**（不放 profile 顶层）：结构版本（info.version）
//! 与测量语义版本（spec = hw/N）必须能独立升；放顶层会让"加一个展示字段"与
//! "改测量语义"共用一次版本号。
//!
//! **不做可写的 CapabilitySet**：能力匹配用派生的 BoardProperties，否则同一事实有两份真相。

use std::collections::{BTreeMap, BTreeSet};

use crate::capture::CaptureBudget;
use crate::chip::{ChipDescriptor, ChipId, ChipStatus};

/// profile 的身份段：直接引用厂家 CHIPS 里的那一项，不复制字段。
pub type IdentitySet = &'static ChipDescriptor;

/// 一个 CPU 簇。K3 上 X100 与 A100 各 8 核；K1 单簇。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cluster {
    pub id: String,
    pub kind: ClusterKind,
    pub cpus: Vec<i64>,
    /// 逻辑簇内部的物理簇（每 `size` 核一个），如 K3 的 `X100-0: 0-3`。
    ///
    /// 只描述"核怎么分块"，不改变采集口径：计数器仍按逻辑簇上报，
    /// 物理簇只是让 L1/UI 能把一个逻辑簇按物理分组展示。空表示厂家没声明
    /// （未知时不要猜，猜错会让跨板比较悄悄错位）。
    pub physical_clusters: Vec<PhysicalCluster>,
}

/// 逻辑簇内的一个物理簇：`id` 是 `parent-<序号>`，`cpus` 是它占的核。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhysicalCluster {
    pub id: String,
    pub cpus: Vec<i64>,
}

/// 簇的调度角色。metal 自己的小枚举，**不直接用** wire 的
/// HwTopologyClustersItemKind（映射在 engine）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClusterKind {
    Performance,
    Efficiency,
    #[default]
    Unknown,
}

impl Cluster {
    pub fn new(id: impl Into<String>, kind: ClusterKind, cpus: Vec<i64>) -> Self {
        Self {
            id: id.into(),
            kind,
            cpus,
            physical_clusters: Vec::new(),
        }
    }

    /// 声明逻辑簇内部的物理分块：`size` 核一个，按 `cpus` 现有顺序切。
    ///
    /// id 形如 `<逻辑簇 id>-<序号>`（K3：`X100-0` / `X100-1` / `A100-0` / `A100-1`）。
    /// `size <= 0` 或 `cpus` 不能整除时不切（返回原样），宁可留空也不猜一个错位的分块。
    pub fn with_physical_clusters(mut self, size: i64) -> Self {
        if size <= 0 || self.cpus.is_empty() || self.cpus.len() as i64 % size != 0 {
            return self;
        }
        let parent = self.id.clone();
        self.physical_clusters = self
            .cpus
            .chunks(size as usize)
            .enumerate()
            .map(|(index, chunk)| PhysicalCluster {
                id: format!("{parent}-{index}"),
                cpus: chunk.to_vec(),
            })
            .collect();
        self
    }

    /// taskset -c 的写法，连续区间压缩成 0-7。
    pub fn affinity(&self) -> String {
        let mut parts = Vec::new();
        let mut iter = self.cpus.iter().copied().peekable();
        while let Some(start) = iter.next() {
            let mut end = start;
            while iter.peek() == Some(&(end + 1)) {
                end = iter.next().unwrap();
            }
            parts.push(if start == end {
                start.to_string()
            } else {
                format!("{start}-{end}")
            });
        }
        parts.join(",")
    }
}

/// 一个执行上下文（manager 调度与绑核的最小单位）。
///
/// id 用 &'static str：K3 是常量 x100/a100；K1 一条配置化上下文也用 x100。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextDecl {
    pub id: &'static str,
    /// None = 不绑核。
    pub cpus: Option<String>,
    /// 是否要求写 /proc/set_ai_thread；None = 不声明。
    ///
    /// K3 专有字段：`v0.1.0-alpha` 保留以兼容 K3/wire 既有声明，待 `v0.2.0` 泛型化（metal D5）。
    pub ai_thread: Option<bool>,
    /// 归属簇 id；None = 不声明。
    pub cluster: Option<String>,
}

impl ContextDecl {
    pub fn new(id: &'static str) -> Self {
        Self {
            id,
            cpus: None,
            ai_thread: None,
            cluster: None,
        }
    }

    pub fn cpus(mut self, cpus: impl Into<String>) -> Self {
        self.cpus = Some(cpus.into());
        self
    }

    pub fn ai_thread(mut self, ai_thread: bool) -> Self {
        self.ai_thread = Some(ai_thread);
        self
    }

    pub fn cluster(mut self, cluster: impl Into<String>) -> Self {
        self.cluster = Some(cluster.into());
        self
    }
}

/// 绑核声明：引用一个簇，并可选启用 AI-thread 注册。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AffinityDecl {
    pub cluster: Option<String>,
    /// 是否启用 K3 `/proc/set_ai_thread` 注册。
    ///
    /// K3 专有字段：`v0.1.0-alpha` 保留，待 `v0.2.0` 泛型化（metal D5）。
    pub ai_thread: bool,
}

/// 执行段：部署配置的变更轴（哪些 context、怎么绑定、隔离方式）。
#[derive(Clone, Debug, Default)]
pub struct ExecutionSet {
    pub contexts: Vec<ContextDecl>,
    pub affinity: Option<AffinityDecl>,
    pub isolation: Option<String>,
}

/// CPU 事实，投影到 wire 的 HwCpu。
#[derive(Clone, Debug, Default)]
pub struct CpuFacts {
    pub arch: String,
    pub isa: Option<String>,
    pub vlen_bits: Option<i64>,
}

/// 拓扑段：硬件后端的变更轴。
#[derive(Clone, Debug, Default)]
pub struct TopologySet {
    pub clusters: Vec<Cluster>,
    pub cpus_total: i64,
    pub cpu: CpuFacts,
}

impl TopologySet {
    pub fn new(clusters: Vec<Cluster>, cpus_total: i64, cpu: CpuFacts) -> Self {
        Self {
            clusters,
            cpus_total,
            cpu,
        }
    }

    /// 双簇构造器（K3：X100 performance + A100 efficiency，各 8 核）。
    ///
    /// `physical_cores_per_cluster` 是每个物理簇的核数（K3 是 4）；
    /// 传 `None` 表示厂家不声明物理分块，L1 的 `physical_clusters` 会留空数组。
    pub fn dual_cluster(
        first: (&'static str, ClusterKind, i64),
        second: (&'static str, ClusterKind, i64),
        cpu: CpuFacts,
        physical_cores_per_cluster: Option<i64>,
    ) -> Self {
        let mut a = Cluster::new(first.0, first.1, (0..first.2).collect());
        let mut b = Cluster::new(second.0, second.1, (first.2..first.2 + second.2).collect());
        if let Some(size) = physical_cores_per_cluster {
            a = a.with_physical_clusters(size);
            b = b.with_physical_clusters(size);
        }
        let total = first.2 + second.2;
        Self::new(vec![a, b], total, cpu)
    }

    /// 单簇构造器（K1：核数由配置或 /proc/cpuinfo 决定）。
    pub fn single(id: &'static str, kind: ClusterKind, cpus: Vec<i64>, cpu: CpuFacts) -> Self {
        let total = cpus.len() as i64;
        Self::new(vec![Cluster::new(id, kind, cpus)], total, cpu)
    }

    /// 拓扑里出现过的全部 CPU 编号。
    pub fn cpus(&self) -> BTreeSet<i64> {
        self.clusters
            .iter()
            .flat_map(|c| c.cpus.iter().copied())
            .collect()
    }

    pub fn cluster(&self, id: &str) -> Option<&Cluster> {
        self.clusters.iter().find(|cluster| cluster.id == id)
    }
}

/// PMU 事实（HwPmu 的来源）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PmuFacts {
    pub driver: Option<String>,
    pub sbi: Option<String>,
    pub firmware: Option<String>,
}

/// 一条计数器声明。event 与 selector 至少有一个（P5）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterDecl {
    pub name: &'static str,
    /// perf stat -e 的事件名（cycles / instructions …）。
    pub event: Option<&'static str>,
    /// 直接给出的 selector（r00000 / event=0x..），与 event 二选一或并用。
    pub selector: Option<&'static str>,
}

impl CounterDecl {
    pub const fn event(name: &'static str, event: &'static str) -> Self {
        Self {
            name,
            event: Some(event),
            selector: None,
        }
    }
}

/// 一条派生值声明：名字是口径的一部分（ipc 只在这里定义一次）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DerivedDecl {
    pub name: &'static str,
    pub unit: Option<&'static str>,
}

/// 测量段：硬件后端 + 测量语义版本的变更轴。
#[derive(Clone, Debug)]
pub struct MeasurementSet {
    /// 测量语义版本，必须匹配 ^hw/[0-9]+$（P4）。搬代码不改口径就不 bump：
    /// 事件表、派生公式、聚合方式、采样口径、unstable 阈值任一变化才 bump。
    pub spec: String,
    pub pmu: Option<PmuFacts>,
    pub counters: Vec<CounterDecl>,
    pub derived: Vec<DerivedDecl>,
    /// capture 默认预算（旧的 HwConfig 全局默认）。
    pub capture: CaptureBudget,
    /// 计数器为空时必须为 true（P6：不允许静默空采集）。
    pub no_counter: bool,
}

impl Default for MeasurementSet {
    fn default() -> Self {
        Self {
            spec: "hw/1".to_string(),
            pmu: None,
            counters: Vec::new(),
            derived: Vec::new(),
            capture: CaptureBudget::default(),
            no_counter: false,
        }
    }
}

/// 工具链段：工具链的变更轴。Phase 1 允许最小字段（perf + compiler）。
#[derive(Clone, Debug, Default)]
pub struct ToolchainSet {
    /// 采集器程序（perf）。
    pub collector: Option<String>,
    /// 编译工具链指纹（cc --version 首行等）。
    pub compiler: Option<String>,
    /// 额外的 comparability 指纹规则（自由文本，只做展示）。
    pub fingerprint: Option<String>,
}

/// 目标机器的 profile：五个 plain-data set。
#[derive(Clone, Debug)]
pub struct BoardProfile {
    pub identity: IdentitySet,
    pub execution: ExecutionSet,
    pub topology: TopologySet,
    pub measurement: MeasurementSet,
    pub toolchain: ToolchainSet,
}

impl BoardProfile {
    /// 芯片 id 快捷方式（identity.chip）。
    pub fn chip(&self) -> ChipId {
        self.identity.id
    }

    /// 启动期一次性的跨 set 校验（P1–P6）。expected_chip 是配置选中的芯片。
    pub fn validate(&self, expected_chip: ChipId) -> Result<(), ProfileError> {
        // P1：identity.chip == 配置选择的芯片；status != Planned。
        if self.identity.id != expected_chip {
            return Err(ProfileError::ChipMismatch {
                expected: expected_chip,
                found: self.identity.id,
            });
        }
        if self.identity.status == ChipStatus::Planned {
            return Err(ProfileError::ChipPlanned {
                chip: self.identity.id,
            });
        }
        // P2：每个 context.cpus 是 topology 的 CPU 集合的子集。
        let known = self.topology.cpus();
        for context in &self.execution.contexts {
            let Some(cpus) = &context.cpus else { continue };
            let Some(parsed) = parse_cpus(cpus) else {
                return Err(ProfileError::ContextCpusUnparsable {
                    context: context.id.to_string(),
                    cpus: cpus.clone(),
                });
            };
            let outside: Vec<i64> = parsed
                .iter()
                .copied()
                .filter(|cpu| !known.contains(cpu))
                .collect();
            if !outside.is_empty() {
                return Err(ProfileError::ContextCpusOutOfRange {
                    context: context.id.to_string(),
                    outside,
                });
            }
        }
        // P3：execution.affinity 引用的 cluster 存在。
        if let Some(affinity) = &self.execution.affinity
            && let Some(cluster) = &affinity.cluster
            && self.topology.cluster(cluster).is_none()
        {
            return Err(ProfileError::UnknownCluster {
                cluster: cluster.clone(),
            });
        }
        // P4：measurement.spec 匹配 ^hw/[0-9]+$。
        if !spec_is_valid(&self.measurement.spec) {
            return Err(ProfileError::InvalidSpec {
                spec: self.measurement.spec.clone(),
            });
        }
        // P5：counters 的 name 唯一；event 与 selector 至少有一个。
        let mut seen = BTreeSet::new();
        for counter in &self.measurement.counters {
            if !seen.insert(counter.name) {
                return Err(ProfileError::DuplicateCounter {
                    name: counter.name.to_string(),
                });
            }
            if counter.event.is_none() && counter.selector.is_none() {
                return Err(ProfileError::CounterWithoutSource {
                    name: counter.name.to_string(),
                });
            }
        }
        // P6：counters 为空 ⇒ capture 必须声明 no_counter。
        if self.measurement.counters.is_empty() && !self.measurement.no_counter {
            return Err(ProfileError::EmptyCountersWithoutNoCounter);
        }
        Ok(())
    }
}

/// BoardProfile::validate() 的失败原因（原因而非 bool：/capabilities 要能回答"为什么"）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// P1：profile 的芯片与配置选择不一致。
    ChipMismatch { expected: ChipId, found: ChipId },
    /// P1：Planned 芯片不允许有 profile。
    ChipPlanned { chip: ChipId },
    /// P2：context 的 cpus 字符串解析不了。
    ContextCpusUnparsable { context: String, cpus: String },
    /// P2：context 引用了拓扑里不存在的 CPU。
    ContextCpusOutOfRange { context: String, outside: Vec<i64> },
    /// P3：affinity 引用了不存在的簇。
    UnknownCluster { cluster: String },
    /// P4：spec 不是 hw/N。
    InvalidSpec { spec: String },
    /// P5：counter 名重复。
    DuplicateCounter { name: String },
    /// P5：counter 既没有 event 也没有 selector。
    CounterWithoutSource { name: String },
    /// P6：没有计数器却没有声明 no_counter。
    EmptyCountersWithoutNoCounter,
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProfileError::ChipMismatch { expected, found } => write!(
                f,
                "profile chip mismatch: configured {}, profile carries {}",
                expected, found
            ),
            ProfileError::ChipPlanned { chip } => write!(
                f,
                "chip {} is Planned: it has a descriptor but no board profile",
                chip
            ),
            ProfileError::ContextCpusUnparsable { context, cpus } => write!(
                f,
                "context {}: cpus {} is not a valid CPU list (e.g. 0-7 or 0,2-4)",
                context, cpus
            ),
            ProfileError::ContextCpusOutOfRange { context, outside } => write!(
                f,
                "context {} binds CPUs {:?} that the topology does not contain",
                context, outside
            ),
            ProfileError::UnknownCluster { cluster } => {
                write!(f, "affinity references unknown cluster {}", cluster)
            }
            ProfileError::InvalidSpec { spec } => {
                write!(f, "measurement spec {} must match ^hw/[0-9]+$", spec)
            }
            ProfileError::DuplicateCounter { name } => {
                write!(f, "duplicate counter name {}", name)
            }
            ProfileError::CounterWithoutSource { name } => {
                write!(f, "counter {} has neither an event nor a selector", name)
            }
            ProfileError::EmptyCountersWithoutNoCounter => write!(
                f,
                "no counters declared but no_counter is not set: silent empty capture is not allowed"
            ),
        }
    }
}

impl std::error::Error for ProfileError {}

/// 派生的能力视图（**只读**，不做可写 CapabilitySet）。
#[derive(Clone, Debug, Default)]
pub struct BoardProperties {
    /// 观测做法：std::env::consts::ARCH。
    pub arch: String,
    /// 数 /proc/cpuinfo，不信 available_parallelism。
    pub cores: usize,
    pub memory_bytes: Option<u64>,
    /// 工具链程序 → 版本串。
    pub toolchains: BTreeMap<String, String>,
    pub clusters: Vec<Cluster>,
}

impl BoardProperties {
    /// 从 profile 派生（不读 /proc）：arch/cores 来自 profile，toolchains 来自 ToolchainSet。
    pub fn from_profile(profile: &BoardProfile) -> Self {
        let mut toolchains = BTreeMap::new();
        if let Some(compiler) = &profile.toolchain.compiler {
            toolchains.insert("cc".to_string(), compiler.clone());
        }
        if let Some(collector) = &profile.toolchain.collector {
            toolchains.insert(collector.clone(), String::new());
        }
        Self {
            arch: profile.topology.cpu.arch.clone(),
            cores: profile.topology.cpus_total.max(0) as usize,
            memory_bytes: None,
            toolchains,
            clusters: profile.topology.clusters.clone(),
        }
    }

    /// 观测本机事实（/proc 可用时才有值）。
    pub fn observe(profile: &BoardProfile) -> Self {
        let cores = std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .map(|body| {
                body.lines()
                    .filter(|line| line.starts_with("processor"))
                    .count()
            })
            .filter(|n| *n > 0)
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1)
            });
        let mut props = Self::from_profile(profile);
        props.arch = std::env::consts::ARCH.to_string();
        props.cores = cores;
        props.memory_bytes = meminfo_total_bytes();
        props
    }
}

/// provider 的能力要求。requirements() 默认空实现：现有 provider 不需要改。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Requirement {
    Arch {
        any_of: Vec<String>,
    },
    Cores {
        min: usize,
    },
    MemoryBytes {
        min: u64,
    },
    Toolchain {
        program: String,
        min_version: Option<String>,
    },
    SharedLibrary {
        soname: String,
    },
}

/// 空 vec = 可用；非空 = 逐条原因（原因而非 bool：/capabilities 要回答"为什么这个 runtime 没出现"）。
pub fn unmet(requirements: &[Requirement], properties: &BoardProperties) -> Vec<String> {
    let mut reasons = Vec::new();
    for requirement in requirements {
        match requirement {
            Requirement::Arch { any_of } => {
                if !any_of.iter().any(|arch| arch == &properties.arch) {
                    reasons.push(format!("arch {} is not in {:?}", properties.arch, any_of));
                }
            }
            Requirement::Cores { min } => {
                if properties.cores < *min {
                    reasons.push(format!(
                        "{} cores available, {} required",
                        properties.cores, min
                    ));
                }
            }
            Requirement::MemoryBytes { min } => match properties.memory_bytes {
                Some(bytes) if bytes >= *min => {}
                Some(bytes) => reasons.push(format!("{} bytes of memory, {} required", bytes, min)),
                None => reasons.push(format!("memory size unknown, {} bytes required", min)),
            },
            Requirement::Toolchain {
                program,
                min_version,
            } => match properties.toolchains.get(program) {
                None => reasons.push(format!("toolchain {} is not installed", program)),
                Some(version) => {
                    if let Some(min) = min_version
                        && !version_at_least(version, min)
                    {
                        reasons.push(format!(
                            "toolchain {} version {} is below {}",
                            program, version, min
                        ));
                    }
                }
            },
            Requirement::SharedLibrary { soname } => {
                if !shared_library_present(soname) {
                    reasons.push(format!("shared library {} is not loaded/available", soname));
                }
            }
        }
    }
    reasons
}

/// 0-7 / 0,2-4 展开成 CPU 编号；解析不了返回 None。
pub fn parse_cpus(spec: &str) -> Option<Vec<i64>> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b): (i64, i64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
                if b < a {
                    return None;
                }
                out.extend(a..=b);
            }
            None => out.push(part.parse().ok()?),
        }
    }
    (!out.is_empty()).then_some(out)
}

fn spec_is_valid(spec: &str) -> bool {
    match spec.strip_prefix("hw/") {
        Some(number) => !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

fn meminfo_total_bytes() -> Option<u64> {
    let body = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in body.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

/// 版本比较：只比 numeric 段（0.3.1 vs 0.3 视为满足）。
fn version_at_least(version: &str, min: &str) -> bool {
    let parse = |text: &str| -> Vec<u64> {
        text.split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse().ok())
            .collect()
    };
    let actual = parse(version);
    let wanted = parse(min);
    if wanted.is_empty() {
        return true;
    }
    for (i, want) in wanted.iter().enumerate() {
        let have = actual.get(i).copied().unwrap_or(0);
        if have != *want {
            return have > *want;
        }
    }
    true
}

/// 共享库是否可用：查 /proc/self/maps 与常见库目录。不做 dlopen（避免 unsafe）。
fn shared_library_present(soname: &str) -> bool {
    if let Ok(maps) = std::fs::read_to_string("/proc/self/maps")
        && maps.contains(soname)
    {
        return true;
    }
    for dir in [
        "/usr/lib",
        "/usr/lib64",
        "/usr/local/lib",
        "/lib",
        "/lib64",
        "/lib/riscv64-linux-gnu",
        "/usr/lib/riscv64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib/x86_64-linux-gnu",
    ] {
        if std::path::Path::new(dir).join(soname).exists() {
            return true;
        }
    }
    false
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::ChipStatus;

    const K3: ChipDescriptor = ChipDescriptor::new(
        "spacemit-k3",
        "spacemit",
        "SpacemiT K3",
        ChipStatus::Ga,
        Some("k3"),
    );
    const K5: ChipDescriptor = ChipDescriptor::new(
        "spacemit-k5",
        "spacemit",
        "SpacemiT K5",
        ChipStatus::Planned,
        None,
    );

    fn k3_profile() -> BoardProfile {
        let topology = TopologySet::dual_cluster(
            ("X100", ClusterKind::Performance, 8),
            ("A100", ClusterKind::Efficiency, 8),
            CpuFacts {
                arch: "riscv64".to_string(),
                isa: Some("rv64gcv".to_string()),
                vlen_bits: Some(256),
            },
            Some(4),
        );
        BoardProfile {
            identity: &K3,
            execution: ExecutionSet {
                contexts: vec![
                    ContextDecl::new("x100").cpus("0-7").cluster("X100"),
                    ContextDecl::new("a100")
                        .cpus("8-15")
                        .ai_thread(true)
                        .cluster("A100"),
                ],
                affinity: Some(AffinityDecl {
                    cluster: Some("A100".to_string()),
                    ai_thread: true,
                }),
                isolation: None,
            },
            topology,
            measurement: MeasurementSet {
                spec: "hw/1".to_string(),
                pmu: None,
                counters: vec![
                    CounterDecl::event("cycles", "cycles"),
                    CounterDecl::event("instructions", "instructions"),
                ],
                derived: vec![DerivedDecl {
                    name: "ipc",
                    unit: Some("ratio"),
                }],
                capture: CaptureBudget::default(),
                no_counter: false,
            },
            toolchain: ToolchainSet {
                collector: Some("perf".to_string()),
                compiler: Some("gcc 15.2".to_string()),
                fingerprint: None,
            },
        }
    }

    #[test]
    fn p1_chip_must_match_and_must_not_be_planned() {
        let profile = k3_profile();
        assert_eq!(profile.validate(K3.id), Ok(()));
        assert_eq!(
            profile.validate("spacemit-k1"),
            Err(ProfileError::ChipMismatch {
                expected: "spacemit-k1",
                found: "spacemit-k3",
            })
        );

        let planned = BoardProfile {
            identity: &K5,
            ..k3_profile()
        };
        assert_eq!(
            planned.validate(K5.id),
            Err(ProfileError::ChipPlanned {
                chip: "spacemit-k5"
            })
        );
    }

    #[test]
    fn p2_context_cpus_must_be_a_topology_subset() {
        let mut profile = k3_profile();
        profile.execution.contexts[1].cpus = Some("8-17".to_string());
        assert_eq!(
            profile.validate(K3.id),
            Err(ProfileError::ContextCpusOutOfRange {
                context: "a100".to_string(),
                outside: vec![16, 17],
            })
        );

        let mut profile = k3_profile();
        profile.execution.contexts[0].cpus = Some("not-a-cpu-list".to_string());
        assert!(matches!(
            profile.validate(K3.id),
            Err(ProfileError::ContextCpusUnparsable { .. })
        ));
    }

    #[test]
    fn p3_affinity_cluster_must_exist() {
        let mut profile = k3_profile();
        profile.execution.affinity = Some(AffinityDecl {
            cluster: Some("E100".to_string()),
            ai_thread: false,
        });
        assert_eq!(
            profile.validate(K3.id),
            Err(ProfileError::UnknownCluster {
                cluster: "E100".to_string()
            })
        );
    }

    #[test]
    fn p4_spec_must_look_like_hw_slash_number() {
        for bad in ["hw/", "hw/x", "v1", "hw/1.2", ""] {
            let mut profile = k3_profile();
            profile.measurement.spec = bad.to_string();
            assert_eq!(
                profile.validate(K3.id),
                Err(ProfileError::InvalidSpec {
                    spec: bad.to_string()
                }),
                "spec {bad:?} should be rejected"
            );
        }
        let mut profile = k3_profile();
        profile.measurement.spec = "hw/2".to_string();
        assert_eq!(profile.validate(K3.id), Ok(()));
    }

    #[test]
    fn p5_counters_need_unique_names_and_a_source() {
        let mut profile = k3_profile();
        profile.measurement.counters = vec![
            CounterDecl::event("cycles", "cycles"),
            CounterDecl::event("cycles", "instructions"),
        ];
        assert_eq!(
            profile.validate(K3.id),
            Err(ProfileError::DuplicateCounter {
                name: "cycles".to_string()
            })
        );

        let mut profile = k3_profile();
        profile.measurement.counters = vec![CounterDecl {
            name: "cycles",
            event: None,
            selector: None,
        }];
        assert_eq!(
            profile.validate(K3.id),
            Err(ProfileError::CounterWithoutSource {
                name: "cycles".to_string()
            })
        );

        let mut profile = k3_profile();
        profile.measurement.counters = vec![CounterDecl {
            name: "cycles",
            event: None,
            selector: Some("r0000"),
        }];
        assert_eq!(profile.validate(K3.id), Ok(()));
    }

    #[test]
    fn p6_empty_counters_require_no_counter() {
        let mut profile = k3_profile();
        profile.measurement.counters = Vec::new();
        assert_eq!(
            profile.validate(K3.id),
            Err(ProfileError::EmptyCountersWithoutNoCounter)
        );
        profile.measurement.no_counter = true;
        assert_eq!(profile.validate(K3.id), Ok(()));
    }

    #[test]
    fn derived_views_match_the_runbook() {
        let profile = k3_profile();
        let properties = BoardProperties::from_profile(&profile);
        assert_eq!(properties.arch, "riscv64");
        assert_eq!(properties.cores, 16);
        assert_eq!(properties.clusters.len(), 2);
        assert!(unmet(&[], &properties).is_empty());
        let reasons = unmet(
            &[
                Requirement::Arch {
                    any_of: vec!["x86_64".to_string()],
                },
                Requirement::Cores { min: 32 },
                Requirement::Toolchain {
                    program: "clang".to_string(),
                    min_version: None,
                },
            ],
            &properties,
        );
        assert_eq!(reasons.len(), 3, "{reasons:?}");
        assert!(
            unmet(
                &[Requirement::Toolchain {
                    program: "cc".to_string(),
                    min_version: Some("12.0".to_string()),
                }],
                &properties
            )
            .is_empty()
        );
        assert_eq!(
            unmet(
                &[Requirement::Toolchain {
                    program: "cc".to_string(),
                    min_version: Some("16.0".to_string()),
                }],
                &properties
            )
            .len(),
            1
        );
    }

    #[test]
    fn cpu_lists_parse_and_clusters_compress() {
        assert_eq!(parse_cpus("0-7"), Some((0..8).collect()));
        assert_eq!(parse_cpus("0,2-4"), Some(vec![0, 2, 3, 4]));
        assert_eq!(parse_cpus(""), None);
        assert_eq!(parse_cpus("5-3"), None);
        let cluster = Cluster::new("X100", ClusterKind::Performance, (0..8).collect());
        assert_eq!(cluster.affinity(), "0-7");
        let cluster = Cluster::new("A", ClusterKind::Unknown, vec![1, 3, 4, 5]);
        assert_eq!(cluster.affinity(), "1,3-5");
    }

    #[test]
    fn version_comparison_ignores_suffixes() {
        assert!(version_at_least("0.3.1", "0.3"));
        assert!(version_at_least("gcc 15.2.0", "15.2"));
        assert!(version_at_least("1.100.1", "1.100.1"));
        assert!(!version_at_least("0.2.9", "0.3"));
        assert!(!version_at_least("gcc 12.3.1", "15.0"));
    }
}
