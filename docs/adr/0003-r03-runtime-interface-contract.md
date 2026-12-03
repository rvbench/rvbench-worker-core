# ADR 0003：R03 runtime-interface 新契约与 worker 侧独立校验镜像

- **状态**：Accepted（2026-12-03，runtime alpha R03；INTERFACES §4.2）
- **日期**：2026-12-03
- **相关**：FINAL §5.3/§5.4/§5.5/§5.7/§6.5/§7；INTERFACES §0/§4.2/§7.3；ADR 0002

## 背景

R02 之后 worker 侧仍保留旧的两段式 provider 契约（prepare/evaluate + Bench）：prepare 产出
Prepared（argv 由 runtime 给），evaluate 由 worker 调 runtime 跑测量。FINAL §5.3 把执行契约
收敛为 program.json（runtime 交给 worker 的唯一契约），worker 只按它拼命令；FINAL §5.7 把
测量结果收敛为程序 stdout 最后一行的 JSON 对象，evaluation.json 由 worker 写。旧契约因此
必须删除，否则 worker 会继续持有 runtime 内部状态、并在两处重复实现校验。

同时 runtime-core 不能成为 worker 的依赖（INTERFACES §0 用户拍板：worker-core 自带独立校验，
用 conformance fixtures 对齐）。

## 决策

1. **provider 只保留两个动词**（INTERFACES §4.2 / §7.3）：
   `accepts -> probe -> build`，返回类型 `Result<_, RuntimeFailure>`；
   删除 `Prepared` / `Bench` / `prepare` / `evaluate`。
   `probe` 的预期失败（env 缺失 / 工具链不可用）返回 `Ok(Probe { ready: false, .. })`，
   `Err` 只表示内部错误。
2. **RuntimeFailure**：`{ kind: FailureKind(7 类 kebab-case), details: Value }`；engine 落
   `details.failure` 时原样使用该分类，禁止从错误字符串猜分类。runtime-host 负责把
   runtime-core 的 BuildError/Reject 一一映射成它。
3. **worker 侧独立镜像**（不 import runtime-core，依赖方向不变）：
   - `program`：ProgramJson + FINAL §5.3 worker 校验表 + argv_for + replay_script 派生；
   - `result`：FINAL §5.7 全表校验（InvocationKey 携带 echo 期望，见下）；
   - `env`：env.json 结构校验、env_id/digest 算法、load_env、discover_installs（启动期快检）；
   - `manifest`：compile-manifest.json 哈希/profile/artifacts 校验（R04 build 阶段用）。
   fixtures 逐字节复制 runtime-core `protocol/conformance/`（F-2 后同步 job.mm rank2）。
4. **install 轴 = env_id**：Install 由 env.json 派生；`kind ∈ toolchain/python/sdk`；
   program.json.install 与 env.json 派生值逐字段相等，否则 protocol-mismatch。
5. **失败分类口径**：程序契约字段不符 -> protocol-mismatch；静态/越界 ->
   static-check-failed；能力不支持 -> reject；result 校验失败 -> measurement-invalid
   （FINAL §5.7 末段；engine 在运行阶段统一落这个 kind）。
6. **InvocationKey 扩展**：INTERFACES §4.2 只列了 7 位 argv + requested_threads，但 §5.7
   要求校验 runtime/runtime_version/status/backend 的 echo 与线程上下界；不改
   validate_result 的冻结签名就没有第二处可传这些期望值。因此 InvocationKey 追加
   runtime_id/runtime_version/status/backend/install_kind/threads_min/threads_max 字段
   （构造点仅 engine 与测试）。**需 lead 在 INTERFACES §4.2 追加此冻结修订**。
7. **evaluation() 删除**：evidence 只保留 artifact/phase/validate_shape；写 evaluation.json
   归 engine（FINAL §5.1：runtime 禁止写）。

## 影响

- `crates/runtime-interface`：provider.rs 重写；新增 program/result/env/manifest 四个模块与
  `tests/{conformance,validation}.rs`（48 tests）；Cargo 增加 serde。
- `vendors/_template`：provider 骨架迁到 `Build` 新契约（真实 build 显式未实现）。
- 旧的 provider 相关测试覆盖迁移到 runtime-spine-runtime（R06/R10），本仓只保留契约与镜像
  校验测试；测试数变化在交付报告登记。

## 不做

- 不在 worker-core 引入 runtime-core 依赖或复制其源码。
- 不在 worker 侧解释 runtime 的进程内状态：worker 只读写文件（program.json/manifest/
  artifacts），符合 FINAL §7.2 的「worker 只读写文件」原则。
