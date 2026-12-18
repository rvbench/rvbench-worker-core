//! 厂家无关的 worker 引擎：`EngineConfig` / `Pipeline` / `Executor` / `Control` /
//! `Http` / `Flags` / `WorkerBuilder`。
//!
//! 硬规则（PLAN v3 §6.2）：
//! - 本 crate **不得**出现任何厂家名或板卡常量（红线 3）；
//! - 准入、状态机、租约、outbox、HTTP 只在这里实现一份，厂家不得复制（红线 12）；
//! - 装配入口是 `WorkerBuilder`，厂家通过 `Metal` + `Box<dyn RuntimeProvider>` 注入。
//!
//! 装配分两层：
//! - [`WorkerBuilder::build_headless`]：只 probe catalogue（Phase 2 的 headless 路径及测试用）；
//! - [`WorkerBuilder::build`]：全量装配（校验 + flags + store + executor + control + http），
//!   返回值再经 [`Worker::bind`] / [`Worker::run`] 启动循环与监听。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rvbench_metal_interface::Metal;
use rvbench_runtime_interface::RuntimeProvider;
use rvbench_worker_contract::console::Console;
use rvbench_worker_contract::{
    BackendId, ObservabilityRegistration, ObservabilityRegistrationMetricsPath,
    ObservabilityRegistrationMetricsVersion, Store, WorkerRegistrationEnvironment, digest, id,
    validate,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub mod config;
pub mod control;
pub mod executor;
pub mod feedback;
pub mod flags;
pub mod http;
pub mod pipeline;
pub mod trace;

pub use config::{EngineConfig, HwConfig, RuntimeOverrides};
pub use control::Control;
pub use executor::{ExecutionLimits, Executor, Identity, LocalJob, WorkerData};
pub use flags::{FlagKey, FlagSpec, Flags};
pub use pipeline::{
    BUILD_MAX_SECS, BuiltJob, Catalogue, FailureStage, InstalledRuntime, JobFailure,
    PROBE_MAX_SECS, Pipeline, RunFailureKind,
};

/// 装配入口：`EngineConfig` + `Metal` + provider 列表。
pub struct WorkerBuilder {
    config: EngineConfig,
    metal: Box<dyn Metal>,
    providers: Vec<Box<dyn RuntimeProvider>>,
}

/// 装配的公共前半段：wire backend + data_dir + pipeline + catalogue。
struct Assembled {
    config: EngineConfig,
    backend: BackendId,
    data_dir: PathBuf,
    pipeline: Pipeline,
    catalogue: Catalogue,
}

impl WorkerBuilder {
    pub fn new(
        config: EngineConfig,
        metal: Box<dyn Metal>,
        providers: Vec<Box<dyn RuntimeProvider>>,
    ) -> Self {
        Self {
            config,
            metal,
            providers,
        }
    }

    /// 追加一个已构建好的 provider（通常厂家 `providers()` 返回的列表）。
    pub fn with_provider(mut self, provider: Box<dyn RuntimeProvider>) -> Self {
        self.providers.push(provider);
        self
    }

    /// headless 装配：只做 catalogue probe，不建 `Store`、不连 manager、不开 HTTP。
    pub fn build_headless(self) -> Result<HeadlessWorker> {
        let Assembled {
            config,
            pipeline,
            catalogue,
            ..
        } = self.assemble()?;
        Ok(HeadlessWorker {
            config,
            pipeline,
            catalogue,
        })
    }

    /// 全量装配：§7.7 的校验 + flags 解析 + store/executor/control/http。
    ///
    /// 装配期检查（fail closed，不把坏配置带到运行期）：
    /// - `metal.descriptor().id == metal.profile().chip`（P1–P6 一并校验）；
    /// - 芯片状态不是 `Planned`；
    /// - `wire_backend` 能解析成 wire 的 `BackendId`；
    /// - `listen` / `url` / `worker_id` / `board_id` / `data_dir` / `kinds` / `delivery` 必填；
    /// - `data_dir` 加独占锁 `worker.lock`（同一个 data_dir 只能有一个进程）。
    pub fn build(mut self) -> Result<Worker> {
        validate_metal(self.metal.as_ref())?;
        // flags 里的 hw.capture.* 是 restart 类部署 flag；必须在 assemble 之前
        // 叠加到 config.hw 上，否则 `flags list` 显示的值与 pipeline 实际使用的
        // HwConfig（来自 `hw` / `hw_metrics` 块）会不一致。
        let pre_data_dir = self.config.data_dir.clone().ok_or_else(|| {
            anyhow!("EngineConfig.data_dir is required: probe artefacts live under it")
        })?;
        let flags = Flags::parse(&self.config.flags, Some(&pre_data_dir))
            .map_err(|error| anyhow!("invalid flags: {error}"))?;
        self.config.hw = effective_hw(&flags, &self.config.hw);
        let Assembled {
            config,
            backend,
            data_dir,
            pipeline,
            mut catalogue,
        } = self.assemble()?;

        let listen = require(&config.listen, "listen", "127.0.0.1:18802")?;
        let url = require(&config.url, "url", "http://127.0.0.1:18802")?;
        let worker_id = require(&config.worker_id, "worker_id", "k3-1")?;
        let board_id = require(&config.board_id, "board_id", "board-name")?;
        let kinds = config
            .kinds
            .clone()
            .filter(|kinds| !kinds.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "EngineConfig.kinds is required for a full worker: enable at least one job kind"
                )
            })?;
        let delivery = config.delivery.clone().ok_or_else(|| {
            anyhow!("EngineConfig.delivery is required for a full worker: push or pull")
        })?;

        // 同一个 data_dir 只能有一个 worker 进程，否则两个写者会互相覆盖状态。
        let lock = lock_data_dir(&data_dir)?;
        let limits = ExecutionLimits::from_flags(&flags, config.capacity);
        // W51 + P0-3：同一份 SharedFlags 同时交给 /flags 路由与 Executor，
        // 确保 runtime 类 flag（accept_direct / stderr_tail_chars）即时热生效。
        let shared_flags: http::SharedFlags = Arc::new(std::sync::Mutex::new(flags.clone()));
        http::install_shared_flags(&data_dir, shared_flags.clone());

        // 旧 worker 的两段 environment 摘要：worker 自带 compiler + evaluator，
        // 以及部署配置的稳定摘要（用于区分"同一块板的不同配置"）。
        catalogue.environment["components"] =
            json!({"compiler": true, "evaluator": ["correctness", "performance"]});
        catalogue.environment["config_sha256"] = json!(digest(&config.hw));

        let environment: WorkerRegistrationEnvironment =
            serde_json::from_value(catalogue.environment.clone())
                .context("catalogue environment must be a JSON object")?;
        let identity = Identity {
            worker_id: worker_id.clone(),
            board_id: board_id.clone(),
            instance_id: id(),
            backend: backend.clone(),
            kinds,
            delivery,
            url,
            environment,
            runtimes: catalogue.runtimes.clone(),
            contexts: Some(pipeline.contexts()),
            observability: observability(config.host_metrics_url.clone())?,
        };
        let base = executor::registration(&identity, &limits);
        validate("WorkerRegistration", &serde_json::to_value(&base)?)
            .context("assembled registration violates the wire contract")?;

        let console = Console::new(
            "worker",
            Some((worker_id.clone(), board_id.clone(), backend.to_string())),
        );
        let store = Store::<WorkerData>::open(&data_dir.join("worker.sqlite"))?;
        let store = executor::with_console_observer(store, console.clone(), base)
            .map_err(|error| anyhow!(error.1))?;
        let pipeline = Arc::new(pipeline);
        let executor = Arc::new(
            Executor::new(
                data_dir.clone(),
                store,
                console.clone(),
                pipeline.clone(),
                identity.clone(),
                limits,
            )
            .with_flags(shared_flags),
        );

        let control = match config.manager.as_deref() {
            Some(manager) if !manager.trim().is_empty() => {
                let manager = manager.trim_end_matches('/').to_string();
                let token = control::resolve_token(config.manager_token.as_deref());
                let allow_claim = effective_allow_claim(&flags, &config);
                if token.is_none() && !allow_claim {
                    bail!(
                        "manager 需要凭据：设置环境变量 RVBENCH_WORKER_TOKEN、把 token 写入 {}，或在配置中填 manager_token / allow_claim",
                        control::token_path().display()
                    );
                }
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(30))
                    .build()
                    .context("build manager HTTP client")?;
                let poll_interval = Duration::from_secs(effective_poll_interval(&flags, &config));
                Some(Arc::new(Control::new(
                    client,
                    executor.clone(),
                    manager,
                    token,
                    poll_interval,
                    allow_claim,
                )))
            }
            Some(_) => bail!(
                "EngineConfig.manager is set but empty; remove it for standalone mode (manager: null)"
            ),
            None => None,
        };

        Ok(Worker {
            console,
            executor,
            control,
            pipeline,
            catalogue,
            listen,
            listener: None,
            _lock: lock,
        })
    }

    /// 公共前半段：解析 wire backend、创建 data_dir、probe catalogue。
    fn assemble(self) -> Result<Assembled> {
        self.config.validate_worker()?;
        let backend = metal_backend(self.metal.as_ref())?;
        let data_dir = self.config.data_dir.clone().ok_or_else(|| {
            anyhow!("EngineConfig.data_dir is required: probe artefacts live under it")
        })?;
        std::fs::create_dir_all(&data_dir)?;
        let config = self.config;
        let pipeline = Pipeline::new(
            backend.clone(),
            self.metal,
            self.providers,
            config.hw.clone(),
            &config,
        );
        let catalogue = pipeline.catalogue(&data_dir.join("probe"))?;
        Ok(Assembled {
            config,
            backend,
            data_dir,
            pipeline,
            catalogue,
        })
    }
}

/// 装配完成的 headless worker：执行面还没有，但 catalogue 已经 probe 完。
pub struct HeadlessWorker {
    pub config: EngineConfig,
    pub pipeline: Pipeline,
    pub catalogue: Catalogue,
}

/// 全量装配完成的 worker。
///
/// 生命周期是 [构建] → [`Worker::bind`]（拿端口 + 启动恢复）→
/// [`Worker::run_bound`]（起 execute/cluster 循环 + axum::serve）。
/// 测试用三者的拆分拿随机端口；生产用 [`Worker::run`]（= bind + run_bound）。
pub struct Worker {
    console: Arc<Console>,
    executor: Arc<Executor>,
    control: Option<Arc<Control>>,
    pipeline: Arc<Pipeline>,
    catalogue: Catalogue,
    listen: String,
    listener: Option<TcpListener>,
    /// data_dir 的独占锁；worker 活着就必须一直持有。
    _lock: std::fs::File,
}

impl Worker {
    /// 执行器（HTTP 路由、Control 与测试共用同一份）。
    pub fn executor(&self) -> Arc<Executor> {
        self.executor.clone()
    }

    pub fn console(&self) -> Arc<Console> {
        self.console.clone()
    }

    pub fn pipeline(&self) -> &Pipeline {
        &self.pipeline
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    /// 绑定端口（`listen` 支持 `127.0.0.1:0` 拿随机端口）。
    ///
    /// 同时执行启动恢复：重启后非终态作业落 Failed + outbox（红线 10 的"不静默重跑"）。
    pub async fn bind(mut self) -> Result<Self> {
        let listener = TcpListener::bind(self.listen.as_str())
            .await
            .with_context(|| format!("bind worker listener on {}", self.listen))?;
        self.executor
            .restore_after_restart()
            .await
            .map_err(|error| anyhow!(error.1))?;
        self.listener = Some(listener);
        Ok(self)
    }

    /// 已绑定端口的本地地址（未 bind 时是 `None`）。
    pub fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.listener
            .as_ref()
            .and_then(|listener| listener.local_addr().ok())
    }

    /// 生产入口：bind → 启动循环 → serve。
    pub async fn run(self) -> Result<()> {
        let bound = self.bind().await?;
        bound.run_bound().await
    }

    /// 在已绑定的 listener 上启动 execute_loop / cluster_loop 与 axum::serve。
    ///
    /// 没 bind 过会明确报错，而不是悄悄去监听某个默认端口。
    pub async fn run_bound(mut self) -> Result<()> {
        if let Some(control) = &self.control {
            // 无 token 且 allow_claim=true 时，先跑首次认领再开控制循环。
            control.ensure_token().await?;
        }
        let executor = self.executor.clone();
        tokio::spawn(executor.clone().execute_loop());
        if let Some(control) = self.control.clone() {
            tokio::spawn(control.cluster_loop());
        }
        let listener = self.listener.take().ok_or_else(|| {
            anyhow!("worker is not bound: call Worker::bind() before run_bound()")
        })?;
        // /flags 写端点的安全边界要看 peer 地址（PLAN §8.7）：用 connect info 起服务。
        axum::serve(
            listener,
            http::router(self.executor.clone())
                .into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await?;
        Ok(())
    }
}

/// 必填字符串配置；空串按"没填"处理。
fn require(value: &Option<String>, field: &str, example: &str) -> Result<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow!("EngineConfig.{field} is required for a full worker (e.g. {example})")
        })
}

/// `data_dir` 的独占锁：第二个进程启动即失败，而不是两个写者互相覆盖状态。
fn lock_data_dir(data_dir: &std::path::Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("worker.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    fs2::FileExt::try_lock_exclusive(&lock).with_context(|| {
        format!(
            "another worker is already running on {}",
            data_dir.display()
        )
    })?;
    Ok(lock)
}

/// `ChipDescriptor.wire_backend` 是 metal 里唯一与 wire 有关的字符串；
/// 在这里解析成 wire 的 `BackendId`，失败就是 `WireBackendMissing` 语义（PLAN v3 §5.1 / §7.7）。
fn metal_backend(metal: &dyn Metal) -> Result<BackendId> {
    let descriptor = metal.descriptor();
    let Some(raw) = descriptor.wire_backend else {
        bail!(
            "chip {} declares no wire backend: this deployment cannot register until the wire              BackendId exists",
            descriptor.id
        );
    };
    serde_json::from_value::<BackendId>(Value::String(raw.to_string())).map_err(|error| {
        anyhow!(
            "chip {} wire backend {raw:?} is unknown to this wire version: {error}",
            descriptor.id
        )
    })
}

/// §7.7 装配期校验：芯片身份 = profile 身份、不是 Planned、P1–P6 全过。
fn validate_metal(metal: &dyn Metal) -> Result<()> {
    let descriptor = metal.descriptor();
    if descriptor.is_planned() {
        bail!(
            "chip {} is Planned: it must not register (PLAN v3 §5.6)",
            descriptor.id
        );
    }
    metal
        .profile()
        .validate(descriptor.id)
        .map_err(|error| anyhow!("{error}"))?;
    Ok(())
}

/// 旧 worker 的 `observability` 段（metrics 端点 + 宿主转发地址）。
fn observability(host_metrics_url: Option<String>) -> Result<Option<ObservabilityRegistration>> {
    serde_json::from_value(json!({
        "metrics_version": ObservabilityRegistrationMetricsVersion::Variant100,
        "metrics_path": ObservabilityRegistrationMetricsPath::Metrics,
        "host_metrics_url": host_metrics_url,
    }))
    .map(Some)
    .map_err(Into::into)
}

/// effective `worker.poll_interval_secs`：显式 flag 优先，否则沿用旧配置字段。
fn effective_poll_interval(flags: &Flags, config: &EngineConfig) -> u64 {
    let flag = flags.get(FlagKey::PollIntervalSecs);
    match flag.source() {
        flags::Source::Default => config.poll_interval_secs.max(1),
        flags::Source::Config | flags::Source::Runtime => flag
            .as_i64()
            .map(|seconds| seconds.max(1) as u64)
            .unwrap_or_else(|| config.poll_interval_secs.max(1)),
    }
}

/// effective `worker.allow_claim`：显式 flag 优先，否则沿用旧配置字段。
fn effective_allow_claim(flags: &Flags, config: &EngineConfig) -> bool {
    let flag = flags.get(FlagKey::AllowClaim);
    match flag.source() {
        flags::Source::Default => config.allow_claim,
        flags::Source::Config | flags::Source::Runtime => {
            flag.as_bool().unwrap_or(config.allow_claim)
        }
    }
}

/// effective `HwConfig`：`flags` 里显式声明的 `hw.capture.*` 覆盖同名的
/// `EngineConfig.hw` 字段；未声明的字段（以及 flags 不覆盖的 `per_runtime`）沿用
/// 旧 `hw` 块，兼容只写 `hw` 的部署。`hw.capture.*` 都是 restart 类，所以这里
/// 在装配期一次求值即可，不需要热更新路径。
fn effective_hw(flags: &Flags, base: &HwConfig) -> HwConfig {
    let mut hw = base.clone();
    let configured = |key: FlagKey| flags.get(key).source() != flags::Source::Default;
    let list = |key: FlagKey| -> Option<Vec<String>> {
        if !configured(key) {
            return None;
        }
        let flag = flags.get(key);
        if flag.value().is_null() {
            return Some(Vec::new());
        }
        flag.as_list().map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
    };
    if configured(FlagKey::HwCaptureEnabled)
        && let Some(value) = flags.get(FlagKey::HwCaptureEnabled).as_bool()
    {
        hw.enabled = value;
    }
    if configured(FlagKey::HwCaptureSamples)
        && let Some(value) = flags.get(FlagKey::HwCaptureSamples).as_i64()
    {
        hw.samples = value;
    }
    if configured(FlagKey::HwCaptureRepeatAboveMs)
        && let Some(value) = flags.get(FlagKey::HwCaptureRepeatAboveMs).as_f64()
    {
        hw.repeat_above_ms = value;
    }
    if configured(FlagKey::HwCaptureBudgetMs)
        && let Some(value) = flags.get(FlagKey::HwCaptureBudgetMs).as_f64()
    {
        hw.budget_ms = value;
    }
    if configured(FlagKey::HwCaptureTimeoutSecs)
        && let Some(value) = flags.get(FlagKey::HwCaptureTimeoutSecs).as_i64()
    {
        hw.timeout_secs = value.max(1) as u64;
    }
    if let Some(value) = list(FlagKey::HwCaptureClusters) {
        hw.clusters = (!value.is_empty()).then_some(value);
    }
    if let Some(value) = list(FlagKey::HwCaptureEvents) {
        hw.events = (!value.is_empty()).then_some(value);
    }
    hw
}
