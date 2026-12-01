//! Runtime provider 合同：一个软件栈的安装面（probe / prepare / evaluate）。
//!
//! provider 不认识 worker，也不认识板卡：三个 phase 方法只拿到
//! [`rvbench_metal_interface::CommandHost`]（跑命令）与 [`Deadline`]（剩余预算），
//! 因此同一个 provider 可以被不同厂家、不同板卡复用（PLAN v3 §5.3 / §6.1）。
//!
//! 依赖方向（PLAN v3 §2.4）：本 crate 只依赖 `metal-interface` + `worker-contract` +
//! `serde_json` / `sha2` / `anyhow`；不依赖 engine / cli / 任何 provider 实现。

use anyhow::Result;
use rvbench_metal_interface::{CommandHost, Deadline, Requirement};
use rvbench_worker_contract::{
    JobRequest, KernelImplementation, PhaseResult, RuntimeDecl, RuntimeDeclEntry, SourceKind,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What `prepare` leaves behind for `evaluate`.
#[derive(Debug)]
pub struct Prepared {
    pub dir: PathBuf,
    pub compilation: PhaseResult,
    /// Entry symbol the runtime bound the candidate to.
    pub entry: String,
    /// Runtime id (no version) that produced this preparation.
    pub runtime: String,
    /// The exact measured invocation, replayable by the hardware collector.
    /// It is `None` when a runtime cannot describe its command (nothing to count).
    pub bench: Option<Bench>,
}

/// A measured invocation: enough to run the same work again under `perf stat`.
/// Replaying the identical command is the only way the counters describe the
/// run that produced `median_ms`, rather than a hand-written approximation.
#[derive(Clone, Debug)]
pub struct Bench {
    pub dir: PathBuf,
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// What a provider found on this machine: the declaration the manager
/// schedules against, plus the legacy per-implementation details object that
/// older managers still read.
#[derive(Debug)]
pub struct Probe {
    pub runtime: RuntimeDecl,
    pub details: Value,
}

/// A software stack: source text in, artifacts and one timed call out.
///
/// It does not own the machine. The three phase methods take `&dyn CommandHost`
/// rather than a worker/board type on purpose: a provider that named the board
/// type could not live in its own crate, and would start branching on which
/// board it happens to run on.
pub trait RuntimeProvider: Send + Sync {
    /// Stable id. `&str` rather than `&'static str` so one crate can serve two
    /// ids from configuration; a `'static` return forces one impl per id.
    fn id(&self) -> &str;

    fn version(&self) -> &str;

    /// Legacy implementation this provider supersedes, if any. Runtime ids that
    /// arrived after `implementation` was deprecated return `None` and are
    /// advertised through `runtimes[]` only.
    fn implementation(&self) -> Option<KernelImplementation>;

    /// `&[..]` for the same reason as `id`: a stack whose dialect is switched by
    /// configuration cannot return a `'static` slice.
    fn source_kinds(&self) -> &[SourceKind];

    /// Machine requirements this stack imposes (PLAN v3 §5.2).
    ///
    /// Default empty: today's providers do not impose any, and a provider that
    /// does gets `ready=false` + per-requirement reasons in the catalogue
    /// instead of a silently missing runtime.
    fn requirements(&self) -> &[Requirement] {
        &[]
    }

    fn accepts(&self, request: &JobRequest) -> Result<()>;

    fn probe(&self, host: &dyn CommandHost, dir: &Path) -> Result<Probe>;

    /// The smoke invocation must fit in whatever `deadline` has left; a phase
    /// that makes several calls shrinks the budget per call.
    fn prepare(
        &self,
        request: &JobRequest,
        host: &dyn CommandHost,
        dir: &Path,
        deadline: Deadline,
    ) -> Result<Prepared>;

    fn evaluate(
        &self,
        request: &JobRequest,
        host: &dyn CommandHost,
        prepared: &Prepared,
    ) -> Result<PhaseResult>;

    /// Declaration advertised when the probe fails: identity only, not ready.
    fn unavailable(&self) -> RuntimeDecl {
        RuntimeDecl {
            default: None,
            dtypes: Vec::new(),
            entry: RuntimeDeclEntry {
                abi: self.entry_abi().into(),
                symbol: "candidate".into(),
            },
            evidence: None,
            id: self.id().into(),
            isolation: None,
            kinds: None,
            limits: None,
            ops: Vec::new(),
            ready: false,
            source_kinds: self.source_kinds().to_vec(),
            timing_profile: None,
            toolchain: None,
            version: self.version().into(),
        }
    }

    fn entry_abi(&self) -> &'static str {
        match self.implementation() {
            Some(KernelImplementation::NativeC) => "c",
            _ => "python",
        }
    }
}
