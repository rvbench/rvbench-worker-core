//! SpacemiT 通用 metal 实现：命令执行、capture 调度、Affinity（PLAN v3 §7.3 / §5.5）。
//!
//! 板级差异在 `chips/*.rs`；这里只放"怎么跑命令 / 怎么跑 perf"的通用机制：
//! - `CommandHost::run_captured`：沿用旧 `hardware.rs` 的 command/child 语义（板级 env 合并、
//!   cwd、timeout、有界输出、写 last-stdout.log / last-stderr.log）；
//! - `Affinity`：AI-thread 版本（旧 `hardware.rs:90-100` 的脚本原样迁入）；
//! - `Metal::capture`：通用 perf 采集机制（旧 `hw/mod.rs` + `hw/perf.rs`），事件表与
//!   派生公式来自芯片模块（板级事件表是数据）。

use std::{
    collections::BTreeMap,
    path::Path,
    process::Command,
    sync::OnceLock,
    time::{Duration, Instant},
};

use rvbench_worker_cli::anyhow::{self, Result};
use rvbench_worker_cli::metal::capture::CaptureScope;
use rvbench_worker_cli::metal::{
    Affinity, AffinityPlan, AffinityRequest, BoardProfile, Capture, CaptureBudget, ChipDescriptor,
    Cluster, ClusterCapture, CommandHost, CounterDecl, CounterValue, DerivedValue, HostFacts,
    Invocation, MAX_CAPTURE_SAMPLES, Metal, OutputLimits, ProcessOutput, process,
};
use rvbench_worker_cli::serde_json::Value;

use crate::chips::CapturePlan;
use crate::config::SpacemitBoardConfig;

/// 旧 `hardware.rs:90-100` 的 AI-thread 启动脚本（原样迁入，PLAN §5.5）。
///
/// 参数约定：`$0` = rvbench、`$1` = CPU 串、其余参数是原命令。
const AI_THREAD_SCRIPT: &str = "echo $$ > /proc/set_ai_thread; exec taskset -c \"$1\" \"${@:2}\"";
/// 脚本的 `$0`：让 `$1` 是 CPU 串、`$2..` 是原命令。
const AI_THREAD_ARG0: &str = "rvbench";
/// 旧 `hardware.rs` 的 AI-thread 兜底 CPU 串（K3 A100）；profile 有簇时以簇为准。
const AI_THREAD_FALLBACK_CPUS: &str = "8-15";
/// unstable 阈值：派生值跨轮 CV 超过 5% 视为不稳定（旧 `hw/perf.rs` 口径，spec 保持 hw/1）。
const UNSTABLE_CV: f64 = 0.05;
/// 参与 CV 的派生值（旧 `perf::aggregate` 口径：不含 branch_miss_rate）。
const CV_DERIVED: &[&str] = &["ipc", "stall_ratio", "l1d_miss_rate", "core_busy"];

/// 一次 perf 采集里选中的计数器：扁平名、perf 事件名、单位。
///
/// 事件表是板级的（`chips/<chip>.rs` 的 `CAPTURE`），这里只做一份展开后的快照。
#[derive(Clone, Copy)]
struct SelectedCounter {
    name: &'static str,
    event: &'static str,
    unit: &'static str,
}

/// 单轮 perf 的输出与墙钟。
struct PerfRun {
    stdout: String,
    stderr: String,
    wall_ms: f64,
}

/// 一行 `perf stat -j` 的解析结果。
#[derive(Debug, PartialEq)]
struct Reading {
    event: String,
    value: Option<f64>,
    /// 非数值的 counter-value，如 `<not supported>` / `<not counted>`。
    note: Option<String>,
}

/// SpacemiT 的绑核策略：K3 在 A100 上先注册 AI-thread 再 taskset；K1 只有配置化 taskset。
///
/// `ai_thread` 与默认 `cpus` 来自 profile 的 `execution.affinity` / 配置，不写死芯片名。
struct SpacemitAffinity {
    ai_thread: bool,
    cpus: Option<String>,
}

impl Affinity for SpacemitAffinity {
    fn plan(&self, request: &AffinityRequest<'_>) -> AffinityPlan {
        let cluster_cpus = request.cluster.map(Cluster::affinity);
        let fallback = request.fallback_cpus.map(str::to_string);
        let explicit = cluster_cpus.is_some() || fallback.is_some();
        let cpus = cluster_cpus.or(fallback).or_else(|| self.cpus.clone());
        if self.ai_thread && !explicit {
            // AI-thread 注册只能包在板级默认绑定上；显式簇/CPU 走 plain taskset
            // （旧 `hardware.rs::child` 的 `affinity.is_none()` 分支）。
            let cpus = cpus.unwrap_or_else(|| AI_THREAD_FALLBACK_CPUS.to_string());
            AffinityPlan {
                program: "bash".to_string(),
                args_prefix: vec![
                    "-c".to_string(),
                    AI_THREAD_SCRIPT.to_string(),
                    AI_THREAD_ARG0.to_string(),
                    cpus.clone(),
                ],
                cpus: Some(cpus),
                ai_thread: true,
            }
        } else if let Some(cpus) = cpus {
            AffinityPlan {
                program: "taskset".to_string(),
                args_prefix: vec!["-c".to_string(), cpus.clone()],
                cpus: Some(cpus),
                ai_thread: false,
            }
        } else {
            // 空 program = 直接用原程序（见 `SpacemitMetal::command_for`）。
            AffinityPlan::default()
        }
    }

    fn apply(&self, command: &mut Command, plan: &AffinityPlan) {
        // `std::process::Command` 不能在原地替换 program：调用方必须先用
        // `plan.program` 建 Command，这里只负责追加前缀参数（本文件内部即这么用）。
        command.args(&plan.args_prefix);
    }
}

/// SpacemiT 的 `Metal` 实现：机器事实 + 通用采集机制。
///
/// 板级差异全部来自 `profile` / `plan`；本结构不含任何芯片分支。
pub struct SpacemitMetal {
    descriptor: &'static ChipDescriptor,
    profile: BoardProfile,
    plan: CapturePlan,
    affinity: SpacemitAffinity,
    /// 板级环境变量（旧 `Hardware::environment`）：每次子进程都合并，runtime env 覆盖同名键。
    environment: BTreeMap<String, String>,
    /// `perf --version` 只探一次（旧 `hw/mod.rs::perf_version` 的 OnceLock 语义）。
    perf_version: OnceLock<Option<String>>,
}

impl SpacemitMetal {
    /// 由 profile 与配置装配。`open()` 是唯一入口；本函数不校验芯片状态。
    pub fn new(
        descriptor: &'static ChipDescriptor,
        profile: BoardProfile,
        plan: CapturePlan,
        config: &SpacemitBoardConfig,
    ) -> Self {
        let affinity = {
            let declared = profile.execution.affinity.as_ref();
            // ai_thread 的三态语义：未配置跟随 profile 声明；显式 false 强制关闭
            // （host 单测/CI 没有 /proc/set_ai_thread，必须能关掉）。
            let ai_thread = config
                .ai_thread
                .unwrap_or_else(|| declared.is_some_and(|affinity| affinity.ai_thread));
            // 默认绑定只看配置 cpus：profile 的簇是**采集**用的显式绑定，
            // 不是默认执行绑定（旧 hardware.rs 的 `self.cpus` 语义）。
            SpacemitAffinity {
                ai_thread,
                cpus: config.cpus.clone(),
            }
        };
        Self {
            descriptor,
            profile,
            plan,
            affinity,
            environment: config.environment.clone(),
            perf_version: OnceLock::new(),
        }
    }

    /// 按绑核计划构造一个子进程命令（不 spawn）。
    ///
    /// 纯构造是刻意的：单测在 host 上断言 argv 形状，不依赖真实板子、也不碰
    /// /proc/set_ai_thread 或 taskset 到不存在的核。
    fn command_for(&self, invocation: &Invocation<'_>, request: &AffinityRequest<'_>) -> Command {
        let plan = self.affinity.plan(request);
        let mut command = if plan.program.is_empty() {
            Command::new(invocation.program)
        } else {
            let mut command = Command::new(&plan.program);
            // argv = <program> <args_prefix...> <原程序> <原参数...>：
            // bash -c 脚本用 "$1" 取 CPU 串、"${@:2}" 取原命令，所以原程序必须排在前缀之后。
            command.args(&plan.args_prefix).arg(invocation.program);
            command
        };
        if plan.program.is_empty() {
            command.args(&plan.args_prefix);
        }
        command.args(invocation.args);
        self.finish_command(command, invocation)
    }

    /// `perf stat` 这类"被包装的命令"：带自己的 program/args，再套绑核前缀。
    fn wrapped_command(
        &self,
        program: &str,
        args: &[&str],
        dir: &Path,
        request: &AffinityRequest<'_>,
        env: &[(String, String)],
    ) -> Command {
        let plan = self.affinity.plan(request);
        let mut command = if plan.program.is_empty() {
            Command::new(program)
        } else {
            let mut command = Command::new(&plan.program);
            command.args(&plan.args_prefix).arg(program);
            command
        };
        if plan.program.is_empty() {
            command.args(&plan.args_prefix);
        }
        command.args(args);
        command.current_dir(dir).envs(&self.environment).envs(
            env.iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        );
        command
    }

    /// 板级 env、cwd、runtime env 的合并顺序：板级在前，runtime 覆盖同名键（旧 `child`）。
    fn finish_command(&self, mut command: Command, invocation: &Invocation<'_>) -> Command {
        command
            .current_dir(invocation.dir)
            .envs(&self.environment)
            .envs(
                invocation
                    .env
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str())),
            );
        command
    }

    /// 本轮要采的计数器：默认全部，`budget.events` 可按扁平名收窄；未知名字报错，
    /// 不把拼错的事件名当默认值跑（旧 `perf::select`）。
    fn select_counters(&self, budget: &CaptureBudget) -> Result<Vec<SelectedCounter>> {
        let declared = &self.profile.measurement.counters;
        let picked: Vec<&CounterDecl> = match &budget.events {
            Some(names) => {
                let mut picked: Vec<&CounterDecl> = Vec::new();
                for name in names {
                    let counter = declared
                        .iter()
                        .find(|counter| counter.name == name.as_str())
                        .ok_or_else(|| {
                            anyhow::anyhow!("unknown hw event {name} on {}", self.profile.chip())
                        })?;
                    if !picked.iter().any(|existing| existing.name == counter.name) {
                        picked.push(counter);
                    }
                }
                picked
            }
            None => declared.iter().collect(),
        };
        anyhow::ensure!(!picked.is_empty(), "no hw event selected");
        anyhow::ensure!(
            picked.len() <= self.plan.max_events,
            "{} events exceed the perf slot budget of {}; multiplexed counters are estimates",
            picked.len(),
            self.plan.max_events
        );
        let mut selected = Vec::with_capacity(picked.len());
        for counter in picked {
            let Some(event) = counter.event.or(counter.selector) else {
                // P5 已经拦过；这里只做防御，不 panic。
                anyhow::bail!(
                    "hw counter {} has neither an event nor a selector",
                    counter.name
                );
            };
            let unit = self
                .plan
                .all_events()
                .find_map(|entry| (entry.0 == counter.name).then_some(entry.2))
                .unwrap_or("count");
            selected.push(SelectedCounter {
                name: counter.name,
                event,
                unit,
            });
        }
        Ok(selected)
    }

    /// 本轮要采的簇：默认拓扑里的全部簇，`budget.clusters` 可按 id 收窄；未知簇报错。
    ///
    /// 顺序：执行簇（`execution.affinity.cluster`）排最前——旧 `hardware.rs::clusters`
    /// 就把它排在第一位，capture 的 scope 与顶层 derived 描述执行簇。
    fn sample_clusters(&self, budget: &CaptureBudget) -> Result<Vec<Cluster>> {
        let mut clusters = self.profile.topology.clusters.clone();
        if let Some(id) = self
            .profile
            .execution
            .affinity
            .as_ref()
            .and_then(|affinity| affinity.cluster.as_deref())
            && let Some(index) = clusters
                .iter()
                .position(|cluster| cluster.id.as_str() == id)
            && index > 0
        {
            let execution = clusters.remove(index);
            clusters.insert(0, execution);
        }
        let Some(wanted) = &budget.clusters else {
            return Ok(clusters);
        };
        let mut selected = Vec::new();
        for id in wanted {
            let cluster = clusters
                .iter()
                .find(|cluster| cluster.id.as_str() == id.as_str())
                .ok_or_else(|| anyhow::anyhow!("unknown cluster {id}"))?;
            selected.push(cluster.clone());
        }
        anyhow::ensure!(!selected.is_empty(), "no hw cluster selected");
        Ok(selected)
    }

    /// 单轮：`perf stat -j -e … -- taskset -c <cpus> <cmd>`。
    ///
    /// 用 taskset 而不是 `perf stat -a -C`，因为后者要 root，还会把同核上的其他进程算进来
    /// （旧 `hw/mod.rs::pass`）。
    fn perf_pass(
        &self,
        invocation: &Invocation<'_>,
        cluster: &Cluster,
        selected: &[SelectedCounter],
        budget: &CaptureBudget,
    ) -> Result<PerfRun> {
        let list = selected
            .iter()
            .map(|counter| counter.event)
            .collect::<Vec<_>>()
            .join(",");
        let mut argv: Vec<&str> = vec!["stat", "-j", "-e", &list, "--", invocation.program];
        argv.extend_from_slice(invocation.args);
        let request = AffinityRequest {
            cluster: Some(cluster),
            fallback_cpus: None,
        };
        let mut command =
            self.wrapped_command("perf", &argv, invocation.dir, &request, invocation.env);
        let started = Instant::now();
        let out = process::run(&mut command, Duration::from_secs(budget.timeout_secs))?;
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        anyhow::ensure!(
            !out.timed_out,
            "perf capture timed out after {}s",
            budget.timeout_secs
        );
        // 被测命令自己非零退出时 perf 仍然带着计数退出：只要有 JSON 行就算采到。
        anyhow::ensure!(
            out.code == 0 || !out.stdout.trim().is_empty(),
            "perf exited {}: {}",
            out.code,
            out.stderr.chars().take(400).collect::<String>()
        );
        Ok(PerfRun {
            stdout: out.stdout,
            stderr: out.stderr,
            wall_ms,
        })
    }

    /// 一轮 perf 输出 -> 计数器：缺事件 -> `supported: false` + 原因；非数值 -> 同理。
    /// 测不到就是 `value: None`，绝不用 0 顶替（旧 `perf::counters`）。
    fn perf_counters(
        &self,
        stdout: &str,
        stderr: &str,
        selected: &[SelectedCounter],
    ) -> Vec<CounterValue> {
        let readings = parse_perf_stdout(stdout);
        let mut counters: Vec<CounterValue> = selected
            .iter()
            .map(|selected| {
                let reading = readings
                    .iter()
                    .find(|reading| reading.event == selected.event);
                let (value, supported, reason) = match reading {
                    Some(reading) => match reading.value {
                        Some(value) => (Some(value), true, None),
                        None => (
                            None,
                            false,
                            Some(
                                reading
                                    .note
                                    .clone()
                                    .unwrap_or_else(|| "not_counted".to_string()),
                            ),
                        ),
                    },
                    None if reports_unsupported(stderr, selected.event) => {
                        (None, false, Some("not_supported".to_string()))
                    }
                    None => (None, false, Some("not_counted".to_string())),
                };
                CounterValue {
                    name: selected.name.to_string(),
                    unit: Some(selected.unit),
                    supported,
                    value,
                    reason,
                }
            })
            .collect();
        // 不可测单元显式列出，前端据此画灰块而不是猜（旧 `perf::counters` 的 ABSENT 段）。
        counters.extend(self.plan.absent.iter().map(|(name, reason)| CounterValue {
            name: (*name).to_string(),
            unit: Some("count"),
            supported: false,
            value: None,
            reason: Some((*reason).to_string()),
        }));
        counters
    }

    /// `perf --version`；探测结果进程内复用。perf 不存在时 capture 整体降级（旧语义）。
    fn perf_version(&self) -> Result<String> {
        if let Some(version) = self.perf_version.get() {
            return version
                .clone()
                .ok_or_else(|| anyhow::anyhow!("perf not found"));
        }
        let mut command = Command::new("perf");
        command.arg("--version").envs(&self.environment);
        let probed = process::run(&mut command, Duration::from_secs(10))
            .ok()
            .filter(|out| out.code == 0 && !out.stdout.trim().is_empty())
            .map(|out| out.stdout.trim().to_string());
        let _ = self.perf_version.set(probed.clone());
        probed.ok_or_else(|| anyhow::anyhow!("perf not found"))
    }

    /// 厂家机器事实：旧 `platform: "spacemit-{backend}"` 只进 `extra`，不进 environment 摘要。
    fn extra_facts(&self) -> BTreeMap<String, String> {
        let backend = self.descriptor.wire_backend.unwrap_or("unknown");
        let mut extra = BTreeMap::new();
        extra.insert("platform".to_string(), format!("spacemit-{backend}"));
        extra
    }
}

impl CommandHost for SpacemitMetal {
    /// 绑核后跑命令，返回有界捕获的输出；超时/非零退出交给调用方分类（FINAL §7.2）。
    ///
    /// 旧 `hardware.rs::command` 的落盘语义保留：每次调用覆盖 `last-stdout.log` /
    /// `last-stderr.log`（FINAL §5.1 的 Metal 产物）。
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        let request = AffinityRequest::default();
        let mut command = self.command_for(invocation, &request);
        let timeout = invocation.timeout.max(Duration::from_secs(1));
        let out = process::run_bounded(&mut command, timeout, limits)?;
        std::fs::write(invocation.dir.join("last-stdout.log"), &out.stdout)?;
        std::fs::write(invocation.dir.join("last-stderr.log"), &out.stderr)?;
        Ok(out)
    }
}

impl Metal for SpacemitMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        self.descriptor
    }

    fn profile(&self) -> &BoardProfile {
        &self.profile
    }

    fn capture(&self, invocation: &Invocation<'_>, budget: CaptureBudget) -> Result<Capture> {
        let started = Instant::now();
        if !budget.enabled {
            return Ok(Capture {
                reason: Some("capture_disabled".to_string()),
                ..Capture::default()
            });
        }
        if self.profile.measurement.counters.is_empty() || self.profile.measurement.no_counter {
            // P6：没有声明计数器就不采（K1 Legacy），也不假装有数。
            return Ok(Capture {
                reason: Some("no_counter".to_string()),
                ..Capture::default()
            });
        }
        let selected = self.select_counters(&budget)?;
        // perf 不存在时连版本都拿不到，直接降级，不浪费时间跑空采集（旧 `hw/mod.rs`）。
        let _perf_version = self.perf_version()?;
        let clusters = self.sample_clusters(&budget)?;
        let requested = budget.samples.clamp(1, MAX_CAPTURE_SAMPLES);
        let mut per_cluster: Vec<ClusterCapture> = Vec::new();
        let mut durations: Vec<f64> = Vec::new();
        let mut skipped: u32 = 0;
        for cluster in &clusters {
            let mut counted: Vec<Vec<CounterValue>> = Vec::new();
            let mut derived_rounds: Vec<Vec<DerivedValue>> = Vec::new();
            let mut walls: Vec<f64> = Vec::new();
            for _ in 0..requested {
                // 全部采集轮次的总预算：用尽即停，并在 reason 里如实记少的轮数。
                if started.elapsed().as_millis() as f64 > budget.budget_ms {
                    skipped += 1;
                    break;
                }
                let run = self.perf_pass(invocation, cluster, &selected, &budget)?;
                let counters = self.perf_counters(&run.stdout, &run.stderr, &selected);
                derived_rounds.push((self.plan.derive)(&counters, Some(run.wall_ms)));
                walls.push(run.wall_ms);
                counted.push(counters);
            }
            durations.extend(walls.iter().copied());
            if counted.is_empty() {
                // 未采到数的簇也出现在 clusters 里：engine 据此给 topology 标 sampled=false。
                per_cluster.push(ClusterCapture {
                    id: cluster.id.clone(),
                    kind: cluster.kind,
                    sampled: false,
                    ..ClusterCapture::default()
                });
                continue;
            }
            // 计数取中位、派生值由中位计数相除得到：板上手跑一遍 perf 就能核出来
            // （旧 `hw/mod.rs::capture` 的口径，spec 保持 hw/1）。
            let counters = median_counters(&counted);
            let wall_ms = median(&walls);
            let derived = (self.plan.derive)(&counters, wall_ms);
            let cv = derived_cv(&derived_rounds);
            per_cluster.push(ClusterCapture {
                id: cluster.id.clone(),
                kind: cluster.kind,
                sampled: true,
                counters,
                derived,
                cv,
                wall_ms,
                rounds: counted.len() as i64,
            });
        }
        // clusters 已把执行簇排在最前：scope 与顶层 derived 描述的都是它。
        let Some(primary_index) = per_cluster.iter().position(|cluster| cluster.sampled) else {
            anyhow::bail!("perf produced no reading on any cluster");
        };
        let primary = &per_cluster[primary_index];
        let samples = per_cluster
            .iter()
            .filter(|cluster| cluster.sampled)
            .map(|cluster| cluster.rounds)
            .min()
            .unwrap_or(0)
            .max(1);
        let cv_max = per_cluster
            .iter()
            .filter(|cluster| cluster.sampled)
            .filter_map(|cluster| cluster.cv)
            .reduce(f64::max);
        let primary_cluster = primary.id.clone();
        let primary_wall_ms = primary.wall_ms;
        let derived = primary.derived.clone();
        let counters = merge_counters(&per_cluster, self.plan.absent);
        let duration_ms = primary_wall_ms.or_else(|| median(&durations));
        Ok(Capture {
            scope: CaptureScope {
                cluster: Some(primary_cluster),
                duration_ms,
                samples,
                cv_max,
            },
            clusters: per_cluster,
            counters,
            derived,
            reason: (skipped > 0).then(|| format!("budget_exhausted:{skipped}")),
            unstable: cv_max.is_some_and(|cv| cv > UNSTABLE_CV),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            roi_gated: false,
            roi_requested: budget.roi_gated,
            roi_degradation: budget
                .roi_gated
                .then(|| "roi_gate_not_implemented".to_string()),
            roi_window_ms: None,
            telemetry_before: None,
            telemetry_after: None,
        })
    }

    fn facts(&self) -> HostFacts {
        HostFacts {
            kernel: kernel(),
            arch: std::env::consts::ARCH.to_string(),
            perf_version: self.perf_version().ok(),
            extra: self.extra_facts(),
        }
    }
}

/// 解析 `perf stat -j` 的 stdout：只认 JSON 行，无法解析的行忽略（perf 偶尔插入说明行）。
fn parse_perf_stdout(stdout: &str) -> Vec<Reading> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(value) = rvbench_worker_cli::serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(event) = value["event"].as_str() else {
            continue;
        };
        let raw = &value["counter-value"];
        let (parsed, note) = match raw {
            Value::Number(number) => (number.as_f64(), None),
            Value::String(text) => match text.trim().replace(',', "").parse::<f64>() {
                Ok(number) => (Some(number), None),
                Err(_) => (None, Some(text.trim().to_string())),
            },
            _ => (None, Some("missing counter-value".to_string())),
        };
        out.push(Reading {
            event: event
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string(),
            value: parsed,
            note,
        });
    }
    out
}

/// stderr 里指出"这个事件本机不支持"时的判定：perf 对不可用事件只在 stderr 抱怨，
/// JSON 流里干脆不出现该事件，两者要合起来读（旧 `perf::reports_unsupported`）。
fn reports_unsupported(stderr: &str, event: &str) -> bool {
    stderr
        .lines()
        .any(|line| line.contains(event) && line.contains("not supported"))
}

/// 中位数；空样本或非有限值返回 `None`（旧 `perf::median`）。
fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() || values.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    Some(if sorted.len().is_multiple_of(2) {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    })
}

/// 变异系数 `stdev / mean`；样本不足或均值为 0 时没有意义（旧 `perf::cv`）。
fn cv(values: &[f64]) -> Option<f64> {
    if values.len() < 2 || values.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    if mean <= 0.0 {
        return None;
    }
    let variance = values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (values.len() - 1) as f64;
    Some(variance.sqrt() / mean)
}

/// 逐事件的中位数；某一轮没采到的值不参与，全部缺失就保留 `None`（旧 `median_counters`）。
fn median_counters(passes: &[Vec<CounterValue>]) -> Vec<CounterValue> {
    let Some(first) = passes.first() else {
        return Vec::new();
    };
    first
        .iter()
        .map(|counter| {
            let values: Vec<f64> = passes
                .iter()
                .filter_map(|pass| {
                    pass.iter()
                        .find(|candidate| candidate.name == counter.name)
                        .and_then(|candidate| candidate.value)
                })
                .collect();
            let mut median_counter = counter.clone();
            if counter.supported && !values.is_empty() {
                median_counter.value = median(&values);
            }
            median_counter
        })
        .collect()
}

/// 跨轮派生值的最大 CV（旧 `perf::aggregate`：只比 ipc / stall / l1d / core_busy）。
fn derived_cv(rounds: &[Vec<DerivedValue>]) -> Option<f64> {
    CV_DERIVED
        .iter()
        .filter_map(|name| {
            let values: Vec<f64> = rounds
                .iter()
                .filter_map(|derived| {
                    derived
                        .iter()
                        .find(|value| value.name == *name)
                        .and_then(|value| value.value)
                })
                .collect();
            cv(&values)
        })
        .reduce(f64::max)
}

/// 多簇合并：同一事件按簇取中位后再取中位（旧 `hw/mod.rs::merge_counters` 的口径）。
///
/// 没有采到数的簇不参与；恒不可测单元在最后补一次，避免同一单元两行。
fn merge_counters(
    clusters: &[ClusterCapture],
    absent: &[(&'static str, &'static str)],
) -> Vec<CounterValue> {
    let sampled: Vec<&ClusterCapture> = clusters.iter().filter(|cluster| cluster.sampled).collect();
    let mut merged: Vec<CounterValue> = Vec::new();
    for cluster in &sampled {
        for counter in &cluster.counters {
            if merged.iter().any(|existing| existing.name == counter.name) {
                continue;
            }
            let values: Vec<f64> = sampled
                .iter()
                .filter_map(|sample| {
                    sample
                        .counters
                        .iter()
                        .find(|candidate| candidate.name == counter.name)
                        .and_then(|candidate| candidate.value)
                })
                .collect();
            let value = median(&values);
            merged.push(CounterValue {
                name: counter.name.clone(),
                unit: counter.unit,
                supported: value.is_some(),
                value,
                reason: if value.is_some() {
                    None
                } else {
                    counter
                        .reason
                        .clone()
                        .or_else(|| Some("not_counted".to_string()))
                },
            });
        }
    }
    for (name, reason) in absent {
        if merged.iter().any(|counter| counter.name == *name) {
            continue;
        }
        merged.push(CounterValue {
            name: (*name).to_string(),
            unit: Some("count"),
            supported: false,
            value: None,
            reason: Some((*reason).to_string()),
        });
    }
    merged
}

/// 内核版本（旧 `hw/mod.rs::kernel`）。
fn kernel() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|version| version.trim().to_string())
        .filter(|version| !version.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvbench_worker_cli::metal::ClusterKind;

    use crate::chips;

    const STDOUT: &str = r#"{"counter-value" : "400245408.000000", "unit" : "", "event" : "cycles", "event-runtime" : 400245408, "pcnt-running" : 100.00}
{"counter-value" : "280171785.000000", "unit" : "", "event" : "instructions", "event-runtime" : 280171785, "pcnt-running" : 100.00}
{"counter-value" : "<not supported>", "unit" : "", "event" : "L1-icache-load-misses", "event-runtime" : 0, "pcnt-running" : 0.00}
{"counter-value" : "42600.123456", "unit" : "msec", "event" : "task-clock", "event-runtime" : 42600, "pcnt-running" : 100.00}
"#;

    fn invocation<'a>(program: &'a str, args: &'a [&'a str], dir: &'a Path) -> Invocation<'a> {
        Invocation {
            program,
            args,
            dir,
            timeout: Duration::from_secs(5),
            env: &[],
        }
    }

    fn selected() -> Vec<SelectedCounter> {
        vec![
            SelectedCounter {
                name: "cycles",
                event: "cycles",
                unit: "count",
            },
            SelectedCounter {
                name: "instructions",
                event: "instructions",
                unit: "count",
            },
            SelectedCounter {
                name: "l1i_misses",
                event: "L1-icache-load-misses",
                unit: "count",
            },
            SelectedCounter {
                name: "task_clock",
                event: "task-clock",
                unit: "ms",
            },
        ]
    }

    #[test]
    fn ai_thread_plan_wraps_the_board_default_binding() {
        let affinity = SpacemitAffinity {
            ai_thread: true,
            cpus: Some("8-15".to_string()),
        };
        let plan = affinity.plan(&AffinityRequest::default());
        assert_eq!(plan.program, "bash");
        assert_eq!(
            plan.args_prefix,
            vec![
                "-c".to_string(),
                AI_THREAD_SCRIPT.to_string(),
                "rvbench".to_string(),
                "8-15".to_string(),
            ]
        );
        assert_eq!(plan.cpus.as_deref(), Some("8-15"));
        assert!(plan.ai_thread);
        // 脚本必须是旧 hardware.rs 的原样形状（argv 可逐字核）。
        assert_eq!(
            AI_THREAD_SCRIPT,
            "echo $$ > /proc/set_ai_thread; exec taskset -c \"$1\" \"${@:2}\""
        );
    }

    #[test]
    fn explicit_cluster_plan_is_plain_taskset() {
        let affinity = SpacemitAffinity {
            ai_thread: true,
            cpus: Some("8-15".to_string()),
        };
        let cpus: Vec<i64> = (8_i64..16).collect();
        let cluster = Cluster::new("A100", ClusterKind::Efficiency, cpus);
        let plan = affinity.plan(&AffinityRequest {
            cluster: Some(&cluster),
            fallback_cpus: None,
        });
        assert_eq!(plan.program, "taskset");
        assert_eq!(plan.args_prefix, vec!["-c".to_string(), "8-15".to_string()]);
        assert!(
            !plan.ai_thread,
            "显式簇不写 /proc/set_ai_thread（旧 child 语义）"
        );
    }

    #[test]
    fn plan_without_binding_keeps_the_original_program() {
        let affinity = SpacemitAffinity {
            ai_thread: false,
            cpus: None,
        };
        let plan = affinity.plan(&AffinityRequest::default());
        assert!(plan.program.is_empty());
        assert!(plan.args_prefix.is_empty());
        assert_eq!(plan.cpus, None);
    }

    #[cfg(feature = "chip-k3")]
    fn k3_metal() -> SpacemitMetal {
        let descriptor = crate::vendor::descriptor("spacemit-k3").expect("chip-k3 compiled");
        let profile = chips::k3::profile(descriptor);
        SpacemitMetal::new(
            descriptor,
            profile,
            chips::k3::CAPTURE,
            &SpacemitBoardConfig::new("spacemit-k3"),
        )
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn board_config_can_disable_the_ai_thread_wrapper() {
        // 三态语义：未配置跟随 profile（K3 声明 ai_thread），显式 false 强制关闭。
        let descriptor = crate::vendor::descriptor("spacemit-k3").expect("chip-k3 compiled");
        let profile = chips::k3::profile(descriptor);
        let mut config = SpacemitBoardConfig::new("spacemit-k3");
        config.ai_thread = Some(false);
        let metal = SpacemitMetal::new(descriptor, profile, chips::k3::CAPTURE, &config);
        let args: &[&str] = &["hi"];
        let command = metal.command_for(
            &invocation("echo", args, Path::new(".")),
            &AffinityRequest::default(),
        );
        assert_eq!(command.get_program().to_str(), Some("echo"));
        let argv: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(argv, vec!["hi".to_string()]);
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn k3_default_command_uses_the_ai_thread_wrapper() {
        let metal = k3_metal();
        let args: &[&str] = &["hi"];
        let command = metal.command_for(
            &invocation("echo", args, Path::new(".")),
            &AffinityRequest::default(),
        );
        assert_eq!(command.get_program().to_str(), Some("bash"));
        let argv: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            argv,
            vec![
                "-c".to_string(),
                AI_THREAD_SCRIPT.to_string(),
                "rvbench".to_string(),
                "8-15".to_string(),
                "echo".to_string(),
                "hi".to_string(),
            ]
        );
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn k3_cluster_command_uses_plain_taskset() {
        let metal = k3_metal();
        let profile = metal.profile();
        let cluster = profile.topology.cluster("A100").expect("A100");
        let args: &[&str] = &["hi"];
        let command = metal.command_for(
            &invocation("echo", args, Path::new(".")),
            &AffinityRequest {
                cluster: Some(cluster),
                fallback_cpus: None,
            },
        );
        assert_eq!(command.get_program().to_str(), Some("taskset"));
        let argv: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            argv,
            vec![
                "-c".to_string(),
                "8-15".to_string(),
                "echo".to_string(),
                "hi".to_string(),
            ]
        );
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn k3_sample_order_puts_the_execution_cluster_first() {
        let metal = k3_metal();
        let clusters = metal
            .sample_clusters(&CaptureBudget::default())
            .expect("clusters");
        assert_eq!(clusters[0].id, "A100");
        assert_eq!(clusters[1].id, "X100");
        // 预算可以按簇收窄，未知簇报错而不是静默跳过。
        let only = CaptureBudget {
            clusters: Some(vec!["X100".to_string()]),
            ..CaptureBudget::default()
        };
        assert_eq!(metal.sample_clusters(&only).unwrap()[0].id, "X100");
        let unknown = CaptureBudget {
            clusters: Some(vec!["E100".to_string()]),
            ..CaptureBudget::default()
        };
        assert!(metal.sample_clusters(&unknown).is_err());
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn k3_event_selection_can_narrow_but_rejects_unknown_names() {
        let metal = k3_metal();
        let all = metal
            .select_counters(&CaptureBudget::default())
            .expect("all events");
        assert_eq!(all.len(), chips::k3::MAX_EVENTS);
        let narrowed = metal
            .select_counters(&CaptureBudget {
                events: Some(vec!["cycles".to_string(), "instructions".to_string()]),
                ..CaptureBudget::default()
            })
            .expect("narrowed");
        assert_eq!(narrowed.len(), 2);
        assert_eq!(narrowed[1].event, "instructions");
        assert!(
            metal
                .select_counters(&CaptureBudget {
                    events: Some(vec!["nope".to_string()]),
                    ..CaptureBudget::default()
                })
                .is_err(),
            "拼错的事件名必须报错"
        );
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn perf_json_lines_become_supported_counters_and_absent_units_stay_unsupported() {
        let metal = k3_metal();
        let counters = metal.perf_counters(STDOUT, "", &selected());
        let cycles = counters.iter().find(|c| c.name == "cycles").unwrap();
        assert_eq!(cycles.value, Some(400245408.0));
        assert!(cycles.supported);
        // JSON 里显式 <not supported>：保留 perf 的原文，不强行归一。
        let misses = counters.iter().find(|c| c.name == "l1i_misses").unwrap();
        assert!(!misses.supported);
        assert_eq!(misses.value, None, "不可测不能用 0 顶替");
        assert_eq!(misses.reason.as_deref(), Some("<not supported>"));
        let task_clock = counters.iter().find(|c| c.name == "task_clock").unwrap();
        assert_eq!(task_clock.unit, Some("ms"));
        // 恒不可测单元一次性补在末尾。
        let absent = counters
            .iter()
            .find(|c| c.name == "l2_cache_misses")
            .unwrap();
        assert!(!absent.supported);
        assert_eq!(absent.reason.as_deref(), Some("no_counter_on_k3"));
        assert_eq!(counters.len(), selected().len() + chips::k3::ABSENT.len());
    }

    #[test]
    fn stderr_decides_not_supported_versus_not_counted() {
        let stderr = "perf: L1-icache-load-misses event is not supported.\n";
        assert!(reports_unsupported(stderr, "L1-icache-load-misses"));
        assert!(!reports_unsupported(stderr, "cycles"));
        assert!(!reports_unsupported("", "cycles"));
        // 缺事件时 stderr 决定 not_supported，否则 not_counted（旧 perf::counters 两条路径）。
        assert!(reports_unsupported(
            "event cycles is not supported",
            "cycles"
        ));
        let readings = parse_perf_stdout(STDOUT);
        assert_eq!(readings.len(), 4);
        assert_eq!(readings[0].event, "cycles");
        assert_eq!(readings[2].value, None);
        assert_eq!(readings[2].note.as_deref(), Some("<not supported>"));
        assert!(parse_perf_stdout("").is_empty());
    }

    #[test]
    fn median_and_cv_match_the_old_metric_definitions() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
        assert_eq!(cv(&[1.0]), None);
        let steady = cv(&[1.0, 1.0, 1.0]).unwrap();
        assert!(steady < 1e-12);
        let shaky = cv(&[1.0, 1.5, 0.5]).unwrap();
        assert!(shaky > 0.05);
    }

    #[test]
    fn median_counters_keep_unsupported_rows_and_ignore_missing_rounds() {
        let pass = |cycles: Option<f64>| {
            vec![
                CounterValue {
                    name: "cycles".to_string(),
                    unit: Some("count"),
                    supported: true,
                    value: cycles,
                    reason: None,
                },
                CounterValue {
                    name: "l2_cache_misses".to_string(),
                    unit: Some("count"),
                    supported: false,
                    value: None,
                    reason: Some("no_counter_on_k3".to_string()),
                },
            ]
        };
        let passes = vec![pass(Some(100.0)), pass(None), pass(Some(300.0))];
        let counters = median_counters(&passes);
        assert_eq!(counters[0].value, Some(200.0), "缺的那轮不参与中位");
        assert!(!counters[1].supported);
        assert_eq!(counters[1].value, None);
    }

    #[test]
    fn merge_counters_takes_the_median_across_clusters_then_adds_absent_once() {
        let cluster = |id: &str, cycles: f64| ClusterCapture {
            id: id.to_string(),
            kind: ClusterKind::Performance,
            sampled: true,
            counters: vec![CounterValue {
                name: "cycles".to_string(),
                unit: Some("count"),
                supported: true,
                value: Some(cycles),
                reason: None,
            }],
            rounds: 1,
            ..ClusterCapture::default()
        };
        let merged = merge_counters(
            &[cluster("X100", 100.0), cluster("A100", 300.0)],
            &[("l2_cache_misses", "no_counter_on_k3")],
        );
        assert_eq!(merged[0].value, Some(200.0), "逐簇中位再取中位");
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].name, "l2_cache_misses");
        assert_eq!(merged[1].reason.as_deref(), Some("no_counter_on_k3"));
    }

    #[test]
    fn derived_cv_ignores_missing_rounds_and_reports_the_worst_field() {
        let round = |ipc: Option<f64>, core_busy: Option<f64>| {
            vec![
                DerivedValue {
                    name: "ipc".to_string(),
                    unit: Some("ratio"),
                    value: ipc,
                    insufficient: None,
                },
                DerivedValue {
                    name: "core_busy".to_string(),
                    unit: Some("ratio"),
                    value: core_busy,
                    insufficient: None,
                },
            ]
        };
        let rounds = vec![
            round(Some(1.0), Some(0.5)),
            round(Some(1.0), Some(0.5)),
            round(Some(1.0), None),
        ];
        let cv = derived_cv(&rounds).unwrap();
        assert!(cv < 1e-12, "同一字段稳定时 CV 接近 0: {cv}");
        let shaky = vec![round(Some(1.0), Some(0.1)), round(Some(2.0), Some(0.1))];
        assert!(derived_cv(&shaky).unwrap() > 0.3);
    }

    #[cfg(feature = "chip-k3")]
    #[test]
    fn facts_put_the_platform_string_into_extra_not_environment() {
        let metal = k3_metal();
        let facts = metal.extra_facts();
        assert_eq!(
            facts.get("platform").map(String::as_str),
            Some("spacemit-k3")
        );
    }

    #[cfg(feature = "chip-k1")]
    #[test]
    fn k1_capture_returns_no_counter_without_spawning_perf() {
        let config = SpacemitBoardConfig {
            chip: Some("spacemit-k1".to_string()),
            cpus: Some("0-3".to_string()),
            ..SpacemitBoardConfig::default()
        };
        let descriptor = crate::vendor::descriptor("spacemit-k1").expect("chip-k1 compiled");
        let profile = chips::k1::profile(descriptor, &config);
        let metal = SpacemitMetal::new(descriptor, profile, chips::k1::CAPTURE, &config);
        let args: &[&str] = &[];
        let capture = metal
            .capture(
                &invocation("true", args, Path::new(".")),
                CaptureBudget::default(),
            )
            .expect("no_counter capture is not an error");
        assert_eq!(capture.reason.as_deref(), Some("no_counter"));
        assert!(capture.counters.is_empty());
        assert!(!capture.unstable);
    }
}
