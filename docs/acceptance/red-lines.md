# 红线验收矩阵（W90）

对照 PLAN v3 §11 + §18.5 的执行口径。

- **硬约束**：3/4/5/6/8/9/10/11/12/13/14/15/16/17/18/19/20 —— 必须全绿，作为交付门。
- **参考观察**：1/2/7/21 —— 只记录观察结果，不作门（PLAN §18.5）。
- 全部命令在 `code_repo/rvbench-worker-core` 下执行；实测时间 2026-12-01 11:56–14:06（CST）。
- 版本锚：PLAN sha256 `9b140affa2c9ad2bbb39fa67aaf87b8dca1b3b077848e2620078ec501133a8ed`（90,466 B / 1,341 行，开工前已核对）。

## 0. 环境

| 项 | 值 |
| --- | --- |
| Rust | `rust-toolchain.toml` 钉 1.100.1（本地与 K3 板端一致） |
| 主机 | aarch64-unknown-linux-gnu，gcc 12.3.1，7 核 |
| K3 板 | `rvbench-c4y-worker-k3-32g`（riscv64，gcc 15.2，rust 1.100.1，16 CPU X100/A100） |
| 验收口径 | PLAN §18：新 worker 跑通即通过；旧 worker 不构建/不测试；K3 基线仅参考 |

## 1. 硬约束（逐条命令 + 实测结果）

| # | 红线 | 检查命令 | 结果 |
| --- | --- | --- | --- |
| 3 | engine 不依赖厂家 | `cargo tree -p rvbench-worker-engine --prefix none --no-dedupe \| sed -E 's/ v[0-9][^ ]*.*$//' \| sort -u \| grep -E "spacemit\|zhihe\|sophgo"`；`grep -rnE "spacemit\|zhihe\|sophgo" crates/worker-engine/src` | ✅ 两者均空（`EMPTY`） |
| 4 | metal 不依赖 wire | `cargo tree -p rvbench-metal-interface --depth 1 --prefix none --no-dedupe` | ✅ 只有 `anyhow` / `libc` / 自身（无 contract/axum/reqwest/rusqlite/tokio） |
| 5 | 厂家只依赖 cli + runtime 实现 crate | `sh tools/check-boundaries.sh all` 的 "vendors/{spacemit,zhihe,sophgo} dependency edge is cli + runtime impl only"（FINAL-2026-12-03 §1.2：厂家注入 Box<dyn RuntimeProvider>，允许依赖 rvbench-runtime-host/core/interface） | ✅ 3 家 cli-only；worker-spacemit fork 额外依赖 rvbench-runtime-host（R05） |
| 6 | 未实现芯片显式失败 | `cargo test -p rvbench-worker-spacemit`（K5→ChipUnsupported / 未编入→ChipNotCompiled / wire=None→WireBackendMissing）+ zhihe/sophgo 二进制实跑 | ✅ spacemit 51 lib + 9 integration 绿；zhihe/sophgo Planned 二进制启动 exit 1 且 stderr 明示 "descriptor only, no metal implementation … refusing to fall back" |
| 8 | 测试数不减 | `cargo test --workspace -- --list \| grep -c ': test$'` | ✅ **211**（Phase 0 基线 26；旧 core 19 个测试名已抽查 7 个关键名全部仍在：strict_json / canonical_matches_python_numeric_style / projection_publishes_only_after_successful_commit / ranking_separates_runtimes_and_ignores_probe_artifacts / admission_resolves_runtime_and_slot / implementation_is_independent_of_hardware_and_optional / observation_wire_contract_positive_negative_and_legacy）。注：C4 删除 implementation 轴后，`legacy_implementation_maps_to_runtime_id` 与 `workers_without_runtimes_keep_the_legacy_path` 保留测试名但覆盖目标改为「请求→默认 runtime id」与「无 runtimes[] 的旧 worker 隐式 runtime」（W71 §9.4） |
| 8b | manager 测试 | `cd ../rvbench-official-manager && cargo test --lib` | ✅ **95 passed / 0 failed**（M5 后：M5-1 关系库 8 + M5-2 HTTP/脱敏/排行榜/TTL 12 + M5-3 MCP 6 + 鉴权门 2 + 既有 67） |
| 9 | flag 行为 | `cargo test -p rvbench-worker-engine`（F1/F2/F3/F5 + `tests/flags_http.rs` 的 F4/F6）+ `grep -c '/flags' crates/worker-contract/openapi.json` | ✅ F1 `f1_runtime_flags_never_change_affects`、F2 `f2_release_and_experiment_need_expiry`、F3 `f3_flags_rs_does_not_reference_wire_types`、F5 `f5_unknown_key_fails_startup_with_key_name`、F4/F6 `runtime_flags_keep_environment_digest_audit_and_survive_restart` 全绿；`/flags` 在 openapi.json 出现 **0** 次（W71 后复测） |
| 10 | 独立运行 | `sh tools/e2e-smoke.sh local`（`manager: null` 直连） | ✅ `/healthz` ok、`/capabilities` backend=k3 / runtimes=[`llvm`]、native-c add performance `state=done` `correct=true`（详见 §3） |
| 11 | 无新 unsafe | `grep -rn "unsafe" crates/ vendors/ --include=*.rs`（排除 target/ 与注释行） | ✅ 只有 `crates/metal-interface/src/process.rs:26,38`（旧 `process.rs` 的 setsid/kill 既有豁免；其余模块为 0） |
| 12 | 厂家不反向依赖 engine 内部 | `grep -rnE "engine::(executor\|control\|http\|pipeline)" vendors/*/src` | ✅ 空（3 家） |
| 13 | workspace 无根包 | `grep -c '^\[package\]' Cargo.toml`；`ls src`；`cargo metadata --no-deps` | ✅ 根 `[package]` = 0、根无 `src/`；members = **10**（6 crates + xtask + spacemit/zhihe/sophgo） |
| 14 | 格式 | `cargo fmt --all --check` + `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 均 exit 0（`FMT_OK` / clippy 无警告） |
| 15 | contract 不反向依赖 | `sh tools/check-boundaries.sh all` 的 "worker-contract direct deps exclude engine/cli/webui/interfaces/clap" | ✅ |
| 16 | webui 不碰数据 | 同上 "webui serves static assets only" / "worker-webui depends on axum only" | ✅ |
| 17 | CLI 单入口 | `grep -rlE '^clap *=' crates/*/Cargo.toml vendors/*/Cargo.toml` | ✅ 只有 `crates/worker-cli/Cargo.toml` |
| 18 | 新增厂家不改共享文件 | 演练（W60 执行）：`cp -r vendors/_template vendors/foo` → `cargo metadata` 自动纳入 → `git status --porcelain` 只新增 `vendors/foo/` → `cargo check -p rvbench-worker-foo` 绿 → 删除 | ✅ untracked delta = 1（仅 vendors/foo/）；`xtask check` 从 3 → 4 → 3 vendor(s) |
| 19 | vendor 目录自包含 | 演练（W60 执行）：临时 `mv vendors/zhihe /tmp` → `cargo build --workspace` → 移回 | ✅ 构建 exit 0；移回后 `xtask check` 仍 `ok: 3 vendor(s)` |
| 20 | 命名一致 | `cargo run -p xtask -- check` | ✅ `ok: 3 vendor(s)`（vendor.toml.chips ≡ CHIPS；bin ≡ cargo metadata 唯一 bin） |

## 2. 参考观察（不作门，PLAN §18.5）

| # | 红线 | 观察结果 |
| --- | --- | --- |
| 1 | K3 身份不变 | **参考：不逐字节比对**。新 worker 板端 `/capabilities` 与基线快照一致项：`backend="k3"`、`board_id="K3-1-32G"`、`protocol_version="1.0.0"`、`delivery="pull"`、`capacity=1`、`kinds` 三项、`contexts=[x100,a100]`。差异项（均为本次部署/设计预期）：E2E 只配置了 `llvm` provider，故 `runtimes=["llvm"]`（基线是部署了 triton/ruyi 的三条，且当时 id 是 `spacemit-*`；W71 已一次切换）；`environment` 新增 `contexts`、少了旧 provider details 嵌套键（triton/torch/flag_gems 等）与 C4 删除的 `implementations`/`default_implementation`。**结论：无意外回退，差异可解释** |
| 2 | K3 测量不变 | **参考对照**（同板、同 `adapters/native.c` sha256 `2755996c…1fef4`、同 shape=[1024,1024]）：新 worker median **0.7530 ms**（W70 后）/ **0.7553 ms**（W71 后）vs 旧基线 0.7502 / 0.7589 / 0.7578（中位 0.7578）→ **−0.6% / −0.3%**，落在旧 ±2% 参考区间（0.743–0.773）内。详见 `docs/e2e-smoke.md` §4。**注意**：`hardware` 未采集（`perf exited 1: taskset EINVAL`），与基线记录的已知现状完全一致 |
| 7 | wire 对 K3 不变 | **参考：有预期变更（Track B + Track C）**。W70 把 `BackendId` 从 `enum[k3,k1]` 改为受约束字符串（wire 1.2.0→1.3.0）；W71 把 runtime id 一次切换为 `llvm`/`triton`（`spacemit-ep`/`spacemit-triton` 删除，无别名/无双读）并删除 `KernelImplementation` 轴（wire 1.3.0→1.4.0）。两者都是红线 7 明文允许的 "Track B/C 除外" 范围；`k1`/`k3` 的 `backend` 序列化逐字节不变（`tests/backend_id_axis.rs` 锁定）。**不放宽的是**：`environment`/`Bench.args`/`median_ms` 的 K3 测量行为链未被触碰（E2E 复跑参考对照 −0.3%） |
| 21 | fork 不夹带核心改动 | **参考：静态可跑，无 fork 演练**（本轮 W81 移出）。`sh tools/check-vendor-scope.sh` → `skip: no 'upstream' remote (upstream CI)`、exit 0（脚本按设计在上游 CI 跳过，fork CI 必跑） |

## 3. E2E 汇总（W95）

| 步骤 | 结果 |
| --- | --- |
| K3 板内原生构建 `cargo build -p rvbench-worker-spacemit`（源码 = `git archive HEAD`） | ✅ 成功 |
| 18802 起临时实例（新格式 `board.chip="spacemit-k3"`、`manager: null`、独立 data_dir） | ✅ |
| `GET /healthz` | ✅ `{"ok":true,"protocol_version":"1.0.0","service":"rvbench-worker"}` |
| `GET /capabilities` | ✅ `backend="k3"`、`board_id="K3-1-32G"`、**`runtimes=["llvm"]`**（ready=true）、`slots` = x100/a100 两条（先 `spacemit-ep`、W71 后 `llvm`） |
| `POST /jobs` native-c add performance | ✅ `state=done`、`correct=true`、`samples_ms` 10 条；median 0.001334 ms（shape=[4096]，W71 前）/ 0.0015 ms（W71 后）；参考对照 shape=[1024,1024]：0.7530 ms（W71 前）/ 0.7553 ms（W71 后）vs 基线 0.7578 |
| `hardware_reason` | `perf exited 1: taskset 设置 pid … 的亲和力失败: 无效的参数`（与基线一致，PLAN §18 下不阻塞） |
| 停止实例 / 清理 | ✅ 板端 `/tmp/dsh-e2e-*` 已删；`/opt/rvbench-v2` 未触碰 |
| 详细记录 | [docs/e2e-smoke.md](e2e-smoke.md) |

## 4. 文档交付

| 文档 | 状态 |
| --- | --- |
| `docs/phase0-acceptance.md` | ✅ 8 条 gate 实测结论 |
| `docs/dev-env.md` | ✅ 环境固化记录（W01） |
| `docs/flags.md` | ✅ 14 条 flag 台账（`flags docs --check` 绿） |
| `docs/vendor-template.md` | ✅ 6 文件/3 函数/1 BoardProfile（W60） |
| `docs/e2e-smoke.md` | ✅ W95 板端 E2E 记录（含参考对照） |
| `docs/adr/0001-backend-id.md` | ✅ Accepted（方案 B）+ manager 侧/wire 侧落地记录 |
| `vendors/spacemit/README.md` | ✅ 含 W40 provider 边界结论（triton 暂留厂家） |
| 本文件 | ✅ |

## 5. 本轮未执行 / 需用户动作

| 项 | 状态 | 说明 |
| --- | --- | --- |
| ~~W71 Track C~~ | ✅ **已完成（2026-12-01）** | worker-core `4ae4f49`（C1/C2/C4，wire 1.4.0）+ manager `86c3589`（C3）；`/capabilities` runtimes=[`llvm`]；本地与板端 E2E 复跑通过；manager 99 测试绿。跨仓仅剩 `rvbench-protocol` rev bump（见下） |
| W80 riscv64 交叉编译 / release 流水线 | 🚫 移出本轮（TICKETS §4.1 D2） | 板端产物由 W95 板内原生构建产出 |
| W81 fork 双向 merge 演练 | 🚫 移出本轮（§4.1 D3） | `check-vendor-scope.sh` 只作静态检查 |
| D4 部署/发布/旧仓退役 | 🚫 移出本轮（§4.1 D4） | 不产出 systemd unit 切换清单/发布说明 |
| manager 仓 `rvbench-protocol` rev bump | ⏳ 待用户执行 | 本环境无 GitHub 凭据；manager 侧 W70/W71 代码已就绪（`5dd3974`、`403e1ef`、`86c3589`），wire 侧（本仓 `fbd8d98`、`4ae4f49`）已提交。bump 前 pinned 协议对"未显式指定 runtime 的请求"仍推导旧默认值，投影仍带 `implementation` 字段；bump 后自动消失 |
| `CODEOWNERS` 真实 handle / 14 条 flag owner 人名 | ⏳ 用户提供 | 占位符现状已在文档标注（G0 未拍板项） |
| 14 条 flag 的 runtime 热更新执行面 | ⚠️ 已知缺口 | `/flags` 可设置并落盘（F4/F5/F6 成立），但 `Executor` 的 `ExecutionLimits` 在 build 期快照，运行中 executor 不热切换（PLAN §8.3 的已知缺口，需后续把 executor 接共享 Flags） |
| 硬件计数器采集 | ⚠️ 已知现状 | `perf stat` 在 K3 上 taskset 亲和力 EINVAL（与基线一致）；PLAN §18 下不阻塞 |

## 6. 结论

- **硬约束 3/4/5/6/8/9/10/11/12/13/14/15/16/17/18/19/20 全部通过**，命令与证据见 §1。
- **参考观察 1/2/7/21 已记录**，无意外回退；红线 2 的参考对照偏差 −0.3%（W71 后）/ −0.6%（W70 后）。
- **E2E 门（§18.3）通过**：K3 板内原生构建 + 18802 实例 + `/healthz` + `/capabilities` + native-c add 作业 `state=done`/`correct=true`。
- **全部本轮范围内代码 ticket 已完成**：W01/W02/W10/W11/W20/W30/W40/W50/W51/W52/W60/W70/**W71**/W95/W90；仅剩跨仓 `rvbench-protocol` rev bump 与发布动作需用户执行（见 §5）。


## 7. FINAL rev4 alpha 落地复验（2026-12-03）

本节取代 §5 中与协议 rev4 相关的挂起项；证据见
`code_repo/DELIVERY-2026-12-03-runtime-alpha.md` 与 `code_repo/out/{verify,verify-core,alpha-e2e}/`。

| 项 | 结论 |
|---|---|
| runtime 边界（FINAL §1.1/§1.6） | ✅ worker-core 已删具体 runtime 实现（vendors/spacemit 只留 chips/metal）；llvm 构建实现在 runtime-spine-runtime，经 RuntimeProvider 注入 worker-spacemit |
| 红线 3（engine 无厂家名） | ✅ 40a9280 修复测试字符串；check-boundaries.sh all PASS |
| 红线 5（厂家依赖） | ✅ 已按 FINAL §1.2 更新：允许依赖 runtime 实现 crate（rvbench-runtime-host）；fork 额外修改根 Cargo.toml/Cargo.lock 作为依赖接线（ADR、check-vendor-scope 白名单） |
| 红线 8（测试数不减） | ✅ 口径变更：worker-core 264 tests（旧 211 中删掉的 llvm provider 测试迁移到 runtime-spine-runtime 42 tests + harness 51 checks；ADR 0003 记录映射） |
| 红线 10（独立运行） | ✅ 新链路：worker-spacemit R09 L3（build→smoke→measure→perf，120/120 断言）覆盖；worker-core 的 `tools/e2e-smoke.sh` 对旧链路 SKIP 并在 docs/e2e-smoke.md 置顶说明 |
| 红线 21（fork 不夹带核心改动） | ✅ check-vendor-scope 只允许 vendors/spacemit + 根 Cargo.toml/Cargo.lock（依赖接线）+ 自举例外；其余核心改动走上游 merge |
| K3 计数器 EINVAL 已知现状 | ✅ 本协议链路已恢复：A100 capture_plan + ai_thread 采集到 11/12 主事件（stalled_cycles_frontend 不支持、带 reason；不补 0），见 PHASE2B |
| flag 热更新缺口 / CODEOWNERS 占位 | ⏳ 与本协议无关，保持原状 |
| manager rvbench-protocol rev bump | ✅ 已 bump 到 worker-core 4ae4f49（wire 1.4.0，package 改名 rvbench-worker-contract） |

alpha 已知缺口（0.1.0 处理）：运行中 cancel 未实现（仅 queued 可取消，RunFailureKind::Cancel 预留）；
env digest 按 FINAL §6.2 只做快检（安装器/xtask 保证）；triton 0.2 未做。

