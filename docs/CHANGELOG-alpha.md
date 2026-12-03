# CHANGELOG · worker-core alpha（协议 rev4，2026-12-03）

## 0.1.0-alpha.1

### Added
- metal-interface：CommandHost::run_captured + OutputLimits（有界读取/1GiB 不 OOM/截断提示只写 stderr）+ provided run()。
- runtime-interface：RuntimeProvider 新契约（accepts/probe/build，删 evaluate/Prepared/Bench）；RuntimeFailure{kind,details}；
  ProgramJson/ResultObject/EnvManifest/CompileManifest worker 侧独立镜像与 §5.3/§5.4/§5.5/§5.7 校验表（fixtures 与 runtime-core 对齐）。
- worker-engine：build→validate→smoke→measure→perf Runner；worker 写 request.json/evaluation.json/smoke.json/replay.sh；
  build 预算 min(job.timeout,300s)、smoke 25%、measure 剩余、perf 独立 capture；threads→RVBENCH_THREADS、backend→RVBENCH_BACKEND；
  envs_root discover_installs（缺 env = not-ready 不崩溃）；失败映射 FINAL §7.2；config 增 envs_root/worker.{threads,backend}。
- tools/check-boundaries.sh：红线 5 放行 runtime 实现 crate（FINAL §1.2 注入）。

### Removed / Changed
- 删除 vendors/spacemit 的 llvm provider、adapters/native.c 与 provider 专属配置（迁移到 runtime-spine-runtime，ADR 0003）。
- docs/e2e-smoke.md 旧链路置顶标记失效；旧 W95 local/board 冒烟 SKIP。

### Known gaps
- 运行中 cancel 未实现（queued direct job 可取消；RunFailureKind::Cancel 预留）。
- env digest 按 FINAL §6.2 只做快检（安装器/xtask 保证）。
