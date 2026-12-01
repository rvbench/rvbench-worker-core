//! LLVM native-C provider：旧 `runtime/ep.rs` 的 `Ep`（Q9：Phase 1 只改代码内命名）。
//!
//! 候选 C 源码由系统编译器（clang/LLVM 或 gcc）编译成 ELF，由 `adapters/native.c`
//! 的派发表执行与计时。wire id 仍取 contract 的 `RUNTIME_EP`（`"spacemit-ep"`），
//! Track C 再换值；模块名与配置块已经改成 `llvm`（PLAN §7.6 / Q9）。
//!
//! 边界（PLAN §5.3）：provider 只拿 `&dyn CommandHost`，看不到板卡、簇与 engine。

use std::path::Path;
use std::time::Duration;

use rvbench_worker_cli::anyhow::{self, Result};
use rvbench_worker_cli::contract::{
    JobRequest, JobRequestDtype, KernelImplementation, PhaseResult, RUNTIME_EP, RuntimeDecl,
    RuntimeDeclDtypesItem, RuntimeDeclEntry, RuntimeDeclLimits, RuntimeDeclToolchain, SourceKind,
    digest,
};
use rvbench_worker_cli::metal::{CommandHost, Deadline, Invocation};
use rvbench_worker_cli::runtime::{
    Bench, Prepared, Probe, RuntimeProvider, artifact, evaluation, phase, validate_shape,
};
use rvbench_worker_cli::serde_json::{self, json};

use crate::config::LlvmConfig;

/// 编译产物名（Windows 后缀只为与旧 worker 一致；板端是 Linux）。
pub const NATIVE_BINARY: &str = if cfg!(windows) {
    "candidate.exe"
} else {
    "candidate"
};

/// 本 provider 只吃 C 源码。
const SOURCE_KINDS: &[SourceKind] = &[SourceKind::C];

/// `cc --version` 在正常工具链上远低于 1 秒；唯一变慢的情况是会挂的 wrapper，这里给它上界。
const PROBE_TIMEOUT_SECS: u64 = 20;

/// wire runtime id 的历史缺省值（Q9 Phase 1 口径：`spacemit-ep`）。
///
/// W40 起 provider 的 id 由 vendor 配置注入（`llvm.id`），这里是缺省值；
/// Track C（W71）把该缺省值一次性切到 `llvm`。
pub const DEFAULT_RUNTIME_ID: &str = RUNTIME_EP;

/// 源码上限（与旧 worker 的 `RuntimeDeclLimits` 一致）。
const MAX_SOURCE_BYTES: i64 = 1024 * 1024;

/// `adapters/native.c` 能派发的 op。
///
/// 这不是能力声明：adapter 随本 crate 走，它的 `main` 按 `argv[1]` 分支，
/// [`tests::the_op_table_matches_the_c_harness`] 读 adapter 源码并在两者漂移时失败。
/// 拓宽它是改 harness，不是配置项——harness 用 op 名派生参考值，没被派发的 op
/// 会被算成 `abs` 并且仍然通过正确性检查。
pub const HARNESS_OPS: &[&str] = &["add", "abs"];

impl LlvmConfig {
    /// 校验：cc 非空；ops 只能是 harness 能派发的子集（旧 `EpConfig::validate`）。
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(!self.cc.trim().is_empty(), "llvm.cc must name a C compiler");
        if let Some(ops) = &self.ops {
            anyhow::ensure!(!ops.is_empty(), "llvm.ops must contain at least one op");
            for op in ops {
                anyhow::ensure!(
                    HARNESS_OPS.contains(&op.as_str()),
                    "llvm.ops entry {op} is not dispatched by adapters/native.c \
                     (dispatchable: {HARNESS_OPS:?})"
                );
            }
        }
        Ok(())
    }

    /// Advertised ops: the harness dispatch set, narrowed by configuration.
    pub fn ops(&self) -> Vec<String> {
        match &self.ops {
            Some(ops) => ops.clone(),
            None => HARNESS_OPS.iter().map(|op| (*op).to_string()).collect(),
        }
    }
}

/// 这个板子上的一份 LLVM native-C 安装（一个 cc + 一个可声明的 op 集）。
pub struct Llvm {
    config: LlvmConfig,
    ops: Vec<String>,
    /// effective wire runtime id（由 vendor 配置注入，缺省 DEFAULT_RUNTIME_ID）
    id: String,
}

impl Llvm {
    pub fn new(config: LlvmConfig) -> Result<Self> {
        config.validate()?;
        let ops = config.ops();
        let id = config.runtime_id().to_string();
        Ok(Self { config, ops, id })
    }

    /// 声明的 op 集（probe 与测试用）。
    pub fn ops(&self) -> &[String] {
        &self.ops
    }
}

impl RuntimeProvider for Llvm {
    fn id(&self) -> &str {
        // W40：id 由 vendor 配置注入（llvm.id），缺省仍是 RUNTIME_EP（Q9 Phase 1 口径），
        // Track C 只改缺省值/配置，不动 provider 代码。
        &self.id
    }

    fn version(&self) -> &str {
        "0.2.0"
    }

    fn implementation(&self) -> Option<KernelImplementation> {
        Some(KernelImplementation::NativeC)
    }

    fn source_kinds(&self) -> &[SourceKind] {
        SOURCE_KINDS
    }

    fn accepts(&self, request: &JobRequest) -> Result<()> {
        anyhow::ensure!(
            self.ops.iter().any(|op| op == &request.op),
            "unsupported op {}",
            request.op
        );
        anyhow::ensure!(
            request.dtype == JobRequestDtype::Float32,
            "native C supports float32"
        );
        validate_shape(request)
    }

    fn probe(&self, host: &dyn CommandHost, dir: &Path) -> Result<Probe> {
        let version = host.run(&Invocation {
            program: &self.config.cc,
            args: &["--version"],
            dir,
            timeout: Duration::from_secs(PROBE_TIMEOUT_SECS),
            env: &[],
        })?;
        Ok(Probe {
            runtime: RuntimeDecl {
                default: None,
                dtypes: vec![RuntimeDeclDtypesItem::Float32],
                entry: RuntimeDeclEntry {
                    abi: self.entry_abi().into(),
                    symbol: "candidate".into(),
                },
                evidence: None,
                id: self.id().into(),
                isolation: None,
                kinds: None,
                limits: Some(RuntimeDeclLimits {
                    max_source_bytes: MAX_SOURCE_BYTES,
                }),
                ops: self.ops.clone(),
                ready: true,
                source_kinds: self.source_kinds().to_vec(),
                timing_profile: None,
                toolchain: Some(RuntimeDeclToolchain {
                    additional_properties: [("cc".to_string(), self.config.cc.clone())]
                        .into_iter()
                        .collect(),
                }),
                version: self.version().into(),
            },
            details: json!({
                "compiler": version.lines().next(),
                "compiler_flags": "-O3 -fno-fast-math",
                "ops": self.ops,
                "dtypes": ["float32"]
            }),
        })
    }

    fn prepare(
        &self,
        request: &JobRequest,
        host: &dyn CommandHost,
        dir: &Path,
        deadline: Deadline,
    ) -> Result<Prepared> {
        let source = request.source.clone().unwrap_or_else(|| {
            if request.op == "add" {
                "void candidate(const float*a,const float*b,float*out,int n){for(int i=0;i<n;i++)out[i]=a[i]+b[i];}".into()
            } else {
                "#include <math.h>\nvoid candidate(const float*a,const float*b,float*out,int n){(void)b;for(int i=0;i<n;i++)out[i]=fabsf(a[i]);}".into()
            }
        });
        std::fs::write(dir.join("candidate.c"), source)?;
        std::fs::write(
            dir.join("harness.c"),
            include_str!("../../adapters/native.c"),
        )?;
        host.run(&Invocation {
            program: &self.config.cc,
            args: &[
                "-O3",
                "-fno-fast-math",
                "harness.c",
                "candidate.c",
                "-lm",
                "-o",
                NATIVE_BINARY,
            ],
            dir,
            timeout: deadline.remaining(),
            env: &[],
        })?;
        let binary = dir.join(NATIVE_BINARY).canonicalize()?;
        let binary = binary.to_string_lossy();
        let n = request.shape.iter().product::<i64>().to_string();
        // A real invocation: compile errors, allocation and the first call are all paid here
        // and never counted in the samples.
        host.run(&Invocation {
            program: &binary,
            args: &[&request.op, &n, "func", "0", "1", &request.seed.to_string()],
            dir,
            timeout: deadline.remaining(),
            env: &[],
        })?;
        let names = ["request.json", "candidate.c", "harness.c", NATIVE_BINARY];
        let mut artifacts = names
            .into_iter()
            .map(|name| artifact(dir, name))
            .collect::<Result<Vec<_>>>()?;
        std::fs::write(
            dir.join("compile-manifest.json"),
            serde_json::to_vec_pretty(&artifacts)?,
        )?;
        artifacts.push(artifact(dir, "compile-manifest.json")?);
        let compilation = phase(
            json!({
                "implementation": KernelImplementation::NativeC,
                "compiler": "native-c",
                "request_sha256": digest(request),
                "source_sha256": digest(&request.source),
                "smoke_invocation": true
            }),
            artifacts,
        )?;
        Ok(Prepared {
            dir: dir.into(),
            compilation,
            entry: request.entry.clone().unwrap_or_else(|| "candidate".into()),
            runtime: self.id().into(),
            // Same argv the evaluator will use; the collector replays it verbatim.
            bench: Some(Bench {
                dir: dir.into(),
                program: binary.into_owned(),
                args: vec![
                    request.op.clone(),
                    request.shape.iter().product::<i64>().to_string(),
                    request.kind.as_str().to_string(),
                    request.warmup.to_string(),
                    request.repetitions.to_string(),
                    request.seed.to_string(),
                ],
                env: Vec::new(),
            }),
        })
    }

    fn evaluate(
        &self,
        request: &JobRequest,
        host: &dyn CommandHost,
        prepared: &Prepared,
    ) -> Result<PhaseResult> {
        let bench = prepared
            .bench
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("native-c prepared without a benchmark command"))?;
        let args: Vec<&str> = bench.args.iter().map(String::as_str).collect();
        let out = host.run(&Invocation {
            program: &bench.program,
            args: &args,
            dir: &prepared.dir,
            timeout: Duration::from_secs(request.timeout_secs as u64),
            env: &bench.env,
        })?;
        evaluation(&prepared.dir, &out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The advertised dispatch set must stay in step with the adapter.
    ///
    /// `adapters/native.c` names `add` explicitly and treats every other op as
    /// `abs` — so the fallback is what makes a third op dangerous: it would be
    /// computed as `abs` and still pass, because the harness derives its
    /// reference from the same op name. The count is the tripwire: listing an op
    /// here without teaching the harness to reject unknown ops fails the build.
    #[test]
    fn wire_id_is_injected_by_vendor_config() {
        // W40：provider id 由 vendor 配置注入，缺省保持 Q9 Phase 1 的 RUNTIME_EP。
        let default = Llvm::new(LlvmConfig::new("gcc")).unwrap();
        assert_eq!(default.id(), DEFAULT_RUNTIME_ID);
        assert_eq!(default.id(), rvbench_worker_cli::contract::RUNTIME_EP);

        let injected = Llvm::new(LlvmConfig {
            id: Some("llvm".into()),
            ..LlvmConfig::new("gcc")
        })
        .unwrap();
        assert_eq!(injected.id(), "llvm");
    }

    #[test]
    fn the_op_table_matches_the_c_harness() {
        let harness = include_str!("../../adapters/native.c");
        assert!(
            harness.contains(r#"strcmp(argv[1],"add")"#),
            "adapters/native.c no longer dispatches add"
        );
        assert!(
            harness.contains("fabsf(a[i])"),
            "adapters/native.c no longer falls back to abs"
        );
        assert_eq!(
            HARNESS_OPS.len(),
            2,
            "teaching the harness a new op means naming it in adapters/native.c \
             and stopping the fallback from swallowing unknown names; update both \
             before widening this table"
        );
    }

    #[test]
    fn configuration_may_narrow_but_never_widen_the_dispatch_set() {
        let narrowed = LlvmConfig {
            ops: Some(vec!["add".into()]),
            ..LlvmConfig::new("gcc")
        };
        assert_eq!(Llvm::new(narrowed).unwrap().ops, ["add"]);

        let widened = LlvmConfig {
            ops: Some(vec!["softmax".into()]),
            ..LlvmConfig::new("gcc")
        };
        let error = Llvm::new(widened).err().unwrap().to_string();
        assert!(error.contains("not dispatched"), "{error}");
    }

    #[test]
    fn an_unconfigured_installation_exposes_the_whole_harness() {
        let llvm = Llvm::new(LlvmConfig::new("gcc")).unwrap();
        assert_eq!(llvm.ops, HARNESS_OPS);
    }

    #[test]
    fn the_wire_id_still_comes_from_the_legacy_constant() {
        // Q9：代码内命名改成 llvm，wire id 暂时仍是 contract 的 RUNTIME_EP。
        let llvm = Llvm::new(LlvmConfig::new("gcc")).unwrap();
        assert_eq!(llvm.id(), rvbench_worker_cli::contract::RUNTIME_EP);
        assert_eq!(llvm.implementation(), Some(KernelImplementation::NativeC));
    }
}
