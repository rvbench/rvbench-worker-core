//! 一个最小 `RuntimeProvider`：只声明 op=add 的 native-c，probe 恒 ready。
//!
//! 真实厂家在这里接自己的软件栈（llvm / triton / 厂商工具链）。三个 phase 只拿
//! `CommandHost`（跑命令）与 `Deadline`（剩余预算），看不到 `BoardProfile`，因此
//! 同一个 provider 可以被不同厂家复用（PLAN §5.3 / §6.1）。
//!
//! 复制后要改：runtime id（`example-runtime`）、实现类型、op/dtype 集合、
//! 以及 `prepare()` 里真正编译/生成入口的命令。`provider-example` feature 关掉时
//! 本模块不构造任何 provider（`providers()` 返回空列表）。

use std::path::Path;

use rvbench_worker_cli::anyhow::{self, Context, Result};
use rvbench_worker_cli::contract::{
    JobRequest, KernelImplementation, PhaseResult, RuntimeDeclDtypesItem, SourceKind,
};
use rvbench_worker_cli::metal::{CommandHost, Deadline};
use rvbench_worker_cli::runtime::{Bench, Prepared, Probe, RuntimeProvider, phase};
use rvbench_worker_cli::serde_json::json;

use crate::config::ExampleConfig;

/// 模板 runtime 的稳定 id（真实厂家换成自己的，例如 "llvm"）。
pub const RUNTIME_ID: &str = "example-runtime";

/// 只声明 op=add 的 native-c 栈。
pub struct ExampleProvider;

impl ExampleProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ExampleProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeProvider for ExampleProvider {
    fn id(&self) -> &str {
        RUNTIME_ID
    }

    fn version(&self) -> &str {
        "0.1.0"
    }

    fn implementation(&self) -> Option<KernelImplementation> {
        Some(KernelImplementation::NativeC)
    }

    fn source_kinds(&self) -> &[SourceKind] {
        &[SourceKind::C]
    }

    fn accepts(&self, request: &JobRequest) -> Result<()> {
        if request.op != "add" {
            anyhow::bail!(
                "{} only dispatches op=add, got {:?}",
                RUNTIME_ID,
                request.op
            );
        }
        Ok(())
    }

    fn probe(&self, _host: &dyn CommandHost, _dir: &Path) -> Result<Probe> {
        let mut runtime = self.unavailable();
        runtime.ready = true;
        runtime.ops = vec!["add".to_string()];
        runtime.dtypes = vec![RuntimeDeclDtypesItem::Float32];
        Ok(Probe {
            runtime,
            details: json!({"ops": ["add"], "dtypes": ["float32"]}),
        })
    }

    fn prepare(
        &self,
        _request: &JobRequest,
        _host: &dyn CommandHost,
        dir: &Path,
        _deadline: Deadline,
    ) -> Result<Prepared> {
        let compilation = phase(json!({"implementation": "example"}), Vec::new())
            .context("build example compilation phase")?;
        Ok(Prepared {
            dir: dir.to_path_buf(),
            compilation,
            entry: "candidate".to_string(),
            runtime: self.id().to_string(),
            // 真实 provider 在这里返回"可被 perf stat 重放"的测量命令。
            bench: Some(Bench {
                dir: dir.to_path_buf(),
                program: "true".to_string(),
                args: Vec::new(),
                env: Vec::new(),
            }),
        })
    }

    fn evaluate(
        &self,
        _request: &JobRequest,
        _host: &dyn CommandHost,
        _prepared: &Prepared,
    ) -> Result<PhaseResult> {
        phase(
            json!({"correct": true, "samples_ms": [1.0, 2.0, 3.0]}),
            Vec::new(),
        )
        .context("evaluate example phase")
    }
}

/// 本部署声明的 provider 列表。
///
/// feature 关闭时返回空列表：编了没配 / 配了没编都必须在启动期表现成"没有 runtime"，
/// 而不是静默降级（PLAN §3.2）。
#[cfg(feature = "provider-example")]
pub fn providers(_config: &ExampleConfig) -> Result<Vec<Box<dyn RuntimeProvider>>> {
    Ok(vec![Box::new(ExampleProvider::new())])
}

#[cfg(not(feature = "provider-example"))]
pub fn providers(_config: &ExampleConfig) -> Result<Vec<Box<dyn RuntimeProvider>>> {
    Ok(Vec::new())
}
