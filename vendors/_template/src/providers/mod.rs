//! 一个最小 `RuntimeProvider`：只声明 op=add 的 native-c，probe 恒 ready。
//!
//! 真实厂家在这里接自己的软件栈（llvm / triton / 厂商工具链）。方法只拿
//! `CommandHost`（跑命令 + 有界输出）与 `Deadline`（剩余预算），看不到 `BoardProfile`，
//! 因此同一个 provider 可以被不同厂家复用（PLAN §5.3 / §6.1）。
//!
//! R03 起 provider 契约是 **probe + build**（INTERFACES §4.2 / FINAL §6.2/§6.3）；
//! 模板的 `build` 是显式未实现（真实 runtime 由 runtime-spine-runtime 的 runtime-host
//! 提供）：绝不伪造 program.json / manifest。
//!
//! 复制后要改：runtime id（`example-runtime`）、实现类型、op/dtype 集合、
//! 以及 `build()` 里真正编译/生成入口的命令。`provider-example` feature 关掉时
//! 本模块不构造任何 provider（`providers()` 返回空列表）。

use std::path::Path;

use rvbench_worker_cli::anyhow::Result;
use rvbench_worker_cli::contract::{JobRequest, RuntimeDeclDtypesItem, SourceKind};
use rvbench_worker_cli::metal::{CommandHost, Deadline};
use rvbench_worker_cli::runtime::{
    Build, FailureKind, Install, Probe, RuntimeFailure, RuntimeProvider,
};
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

    fn source_kinds(&self) -> &[SourceKind] {
        &[SourceKind::C]
    }

    fn entry_abi(&self) -> &'static str {
        "c"
    }

    fn accepts(&self, request: &JobRequest) -> Result<(), RuntimeFailure> {
        if request.op != "add" {
            return Err(RuntimeFailure::reject(
                "op",
                json!(request.op),
                json!(["add"]),
            ));
        }
        Ok(())
    }

    fn probe(
        &self,
        _host: &dyn CommandHost,
        _dir: &Path,
        install: Option<&Install>,
        _deadline: Deadline,
    ) -> Result<Probe, RuntimeFailure> {
        let mut runtime = self.unavailable();
        if install.is_none() {
            return Ok(Probe {
                runtime,
                details: json!({
                    "ready": false,
                    "reason": "env-missing",
                    "backend": "example-backend",
                    "status": "not-ready"
                }),
            });
        }
        runtime.ready = true;
        runtime.ops = vec!["add".to_string()];
        runtime.dtypes = vec![RuntimeDeclDtypesItem::Float32];
        Ok(Probe {
            runtime,
            details: json!({
                "ops": ["add"],
                "dtypes": ["float32"],
                "backend": "example-backend",
                "status": "dev"
            }),
        })
    }

    fn build(
        &self,
        _request: &JobRequest,
        _host: &dyn CommandHost,
        _dir: &Path,
        _install: &Install,
        _deadline: Deadline,
    ) -> Result<Build, RuntimeFailure> {
        // 模板不伪造构建证据：真实 provider 在这里写 program.json + compile-manifest.json
        // （见 runtime-spine-runtime 的 runtime-host/R06）。
        Err(RuntimeFailure::with_check(
            FailureKind::BuildFailed,
            "template-build",
            json!({
                "message": "the template provider does not build: replace build() with a real runtime",
            }),
        ))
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
