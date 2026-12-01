# K3 基线快照方案

> **本文件是方案 + 实测记录。** 2026-12-01 已通过 SSH（`rvbench-c4y-worker-k3-32g`）首次执行基线采集，
> 快照见 `baseline/2026-12-01-k3-phase1-before/`（含 `SHA256SUMS`），实测摘要见 §8。§5 的比对规则与 §4 的 gate 仍然有效。
>
> 已知偏差（§8.3）：Phase 0 **改造前**的快照从未采集；本快照是"Phase 1 前"的参照，Phase 0 的行为不变只能靠代码搬家审查 + 测试名集合证明。

## 1. 目的

重构（Phase 0–6）期间，K3 的行为必须可证明地不变。证明方式不是"测试通过"，而是**同一块参考板、同一份配置、同一个 add case，在改造前后各取一次快照，逐字段比对**。本方案定义取什么、存到哪、怎么判。

对应 PLAN v3 §11 的红线 1（K3 身份不变）与红线 2（K3 测量不变）。

## 2. 目录约定

```text
baseline/
  2026-11-30-k3-phase0-before/  # 改造前
  2026-11-30-k3-phase0-after/   # 改造后
  2026-12-02-k3-phase1-before/
  2026-12-02-k3-phase1-after/
  ...
  SHA256SUMS                    # 全部快照的汇总清单
```

- 快照目录命名：`YYYY-MM-DD-<phase>`，其中 `<phase>` 自带前后标记，例如 `k3-phase0-before`、`k3-phase0-after`。日期用采集当天，不用计划日期。
- 每个快照目录内自带 `SHA256SUMS`（`tools/capture-baseline.sh` 生成，覆盖该目录全部文件）。
- 仓库级 `baseline/SHA256SUMS` 是各快照清单的合并汇总；Phase 通过后由执行人追加，用于事后证明"拿来比对的就是当时那一份"。
- 快照目录进入版本库（JSON 很小），二进制 sha256 只存文本，不存二进制。

## 3. 采集清单

### 3.1 身份（红线 1）

来源：参考板上 worker 的 `GET /capabilities`，保存**完整响应体**，不要裁剪、不要重新序列化。

| 字段 | 说明 | 存放 |
| --- | --- | --- |
| `environment` | 完整对象（簇、核、PMU、固件等） | `capabilities.json` |
| `environment_sha256` | worker 自算的摘要，必须与本地重算一致 | `capabilities.json` + `identity.txt` |
| `config_sha256` | 生效配置的摘要；配置一字不改才允许相同 | `capabilities.json` |
| `backend` | 必须是 `"k3"` | `capabilities.json` + `identity.txt` |
| `board_id` | 参考板标识；换板则基线作废 | `capabilities.json` |
| `runtimes[]` | 运行时 id、版本、能力；顺序也是身份的一部分 | `capabilities.json` |

附加：保存当次使用的配置文件原文（`config.json`）与 `config_sha256` 并列存放，便于确认"同一配置"。

### 3.2 测量（红线 2）

固定一个 add case（suite / case 名写进 `meta.txt`），跑一次真实作业，采集：

| 字段 | 说明 |
| --- | --- |
| `Bench.args` | 逐字节比对；argv 顺序与分隔符都算 |
| `env` | 作业环境变量，逐字节比对 |
| `samples_ms[]` | 每次采样值；数量与量级都要看 |
| `median_ms` | 主判据，允许 ±2% |

同时保存两个 adapter 的 sha256：

- `adapters/native.c`
- `adapters/triton.py`

adapter 改动必然改变测量口径，sha256 不等即视为基线失效，不进入数值比对。

### 3.3 运行时

| 项 | 采集方式 | 说明 |
| --- | --- | --- |
| worker 版本 | `rvbench-worker --version`（若二进制支持） | 不支持就记录"无 --version"，不要伪造 |
| 二进制 sha256 | `sha256sum` 部署在板上的实际二进制 | 用于确认比对的是同一构建 |
| 构建信息 | `cargo metadata` 或 CI 构建号（可选） | 辅助定位 |

### 3.4 测试基线

`cargo test -- --list` 的输出，保存**测试名清单**，不是数量。红线 8 要求"Phase 0 的测试名集合是基线超集"，只有名字能证明这一点；数量相同但换了一个测试是检测不出来的。

## 4. 每 Phase 的 gate

每个 Phase 开工前、收工后各采一次；不通过不进下一 Phase。开工前的那次用于确认"起点仍等于上一个收工点"，收工后的那次才是该 Phase 的验收。

| Gate | 时点 | 通过条件 |
| --- | --- | --- |
| G0-before | Phase 0 开工前 | 基线建立，`SHA256SUMS` 入库 |
| G0-after | Phase 0 收工后 | 身份与测量全部一致；测试名集合 ⊇ 基线 |
| G1-before | Phase 1 开工前 | 与 G0-after 一致（工作区没有夹带改动） |
| G1-after | Phase 1 收工后 | `environment` / argv / counter 逐字节相同 |
| G2-before | Phase 2 开工前 | 与 G1-after 一致 |
| G2-after | Phase 2 收工后 | 同上；K3 仍走旧路径 |
| G3-before | Phase 3 开工前 | 与 G2-after 一致 |
| G3-after | Phase 3 收工后 | `median_ms` 偏差 < 2%；二进制 sha256 变更需说明 |
| G4-before | Phase 4 开工前 | 与 G3-after 一致 |
| G4-after | Phase 4 收工后 | `native.c` sha256 不变；`median_ms` 偏差 < 2% |

说明：

- Phase 5（flags）、Phase 6（跨厂家）不触碰 K3 身份与测量，可按需抽检，不作为硬 gate。
- G3-after 允许二进制变化（改名、拆 crate 都会变），所以二进制 sha256 只记录、不要求相等；要求相等的是 adapter 与 `Bench.args`。
- 任一 gate 失败：停止推进，定位到具体字段；不允许"先过、后面再补"。开工前的 gate 失败说明上一轮的验收没有真正落地，先回查上一 Phase。

## 5. 比对规则

### 5.1 逐字节比对

- `environment`：序列化后逐字节 diff；键顺序不同也算不同（canonical 序列化由 worker 负责，比对端不重排）。
- `environment_sha256` / `config_sha256`：字符串全等。
- `Bench.args`、`env`：逐字节 diff，空白与顺序都算。
- `adapters/native.c`、`adapters/triton.py`：sha256 全等。
- `runtimes[]`：按顺序逐项比对；新增运行时即视为身份变更。

### 5.2 数值容差

- `median_ms`：`|after - before| / before ≤ 2%`。
- `samples_ms[]` 不要求逐点相等，但采样数量必须相同、中位数必须落在容差内；若分布明显变形（例如双峰），即使中位数通过也要复查。

### 5.3 允许变化的字段

以下差异不算失败，比对时先剔除再 diff：

| 类别 | 具体字段 |
| --- | --- |
| 时间 | 采集时间、`sampled_at`、worker 启动时间、`uptime` |
| 标识 | `instance_id`、`job_id`、`worker_id`（若按进程生成）、PID |
| 路径 | 临时目录、日志路径、部署目录 |
| 计数 | HTTP 指标计数器（`/metrics` 的 job/请求计数，不含 PMU 性能计数器） |
| 网络 | 采集端 IP、manager URL（若配置中带环境相关值） |

剔除必须显式记录在 `diff-notes.md`，不能悄悄忽略。

### 5.4 失败处理

| 现象 | 判定 |
| --- | --- |
| `environment` 有任意差异 | 红线 1 失败，回退该 Phase |
| `backend` 不是 `"k3"` | 立即失败，检查是否发生回退 |
| `Bench.args` / `env` 差异 | 红线 2 失败 |
| adapter sha256 差异 | 基线失效，重新取 before 再比 |
| `median_ms` 超 2% | 先查环境（负载、频率、散热），再查代码 |

## 6. 执行步骤（待有环境的人执行）

1. 确认参考板空闲、频率策略与上一轮一致，记录在 `meta.txt`。
2. 用同一份配置启动 worker（`config.example.json` 的副本，路径固定）。
3. 采身份与健康：`./tools/capture-baseline.sh http://<board>:18801 k3-phase0-before`（省略第三个参数时自动落到 `baseline/YYYY-MM-DD-k3-phase0-before/`）。
4. 跑固定 add case，保存 `job.json` 与结果（含 `Bench.args` / `env` / `samples_ms` / `median_ms`）。
5. 对 `adapters/native.c`、`adapters/triton.py`、板上二进制做 `sha256sum`，写入 `adapters.sha256` / `binaries.sha256`。
6. 在源码树跑 `cargo test -- --list > test-names.txt`（本机或 CI，需与快照同 commit）。
7. 生成/校验 `SHA256SUMS`，把目录提交入库，并在 `baseline/SHA256SUMS` 追加汇总。

## 7. 限制

- 本方案不覆盖跨板可比性：换板、换固件、换散热条件都必须重建基线。
- 不覆盖性能绝对值：`median_ms` 只做同板相对比较，不作为对外指标。
- 不替代单元测试：测试名集合一致只证明覆盖面，不证明行为；两者都要。
- 脚本只采 `/healthz`、`/capabilities`、`/metrics` 与 adapter 摘要；`Bench.args`、`samples_ms`、`median_ms` 需要跑真实作业，由执行人补充。

## 8. 实测记录（2026-12-01 首次采集）

### 8.1 快照

| 项 | 值 |
| --- | --- |
| 目录 | `baseline/2026-12-01-k3-phase1-before/`（含 `SHA256SUMS`，已 `sha256sum -c` 校验） |
| 参考板 | `rvbench-worker-k3-1-32g` / board_id `K3-1-32G` / Bianbu 4.0.8 / kernel 6.18.3-generic / riscv64 |
| 采集通道 | SSH `rvbench-c4y-worker-k3-32g`（Tailscale，100.106.201.82:18622），worker 在本机 127.0.0.1:18801 |
| 部署 worker | `/opt/rvbench-v2/rvbench-worker`，sha256 `07c2df851fe27ef5…`，13,195,152 B，mtime 2026-11-23 03:59 |
| worker 配置 | `/opt/rvbench-v2/config.json`（raw sha256 `ef580607a6c5f504…`） |
| 源码基线 | `code_repo/rvbench-spacemit-worker @ cfeb982`（本地检出，37 个 `#[test]`） |

**身份锚（红线 1）**：

| 字段 | 值 |
| --- | --- |
| `environment_sha256`（本地按 contract canonical JSON 规则计算，原始 environment） | `77aa01c538dfbf642c248eb48b66f219ccc69bd472f688258596bbf22af40558` |
| `environment_sha256`（剔除 `probe_compilation`，console 分组口径） | `bdd4ede511c7d9707ed59431c204702e319781abc24f8b365c23f4096f7f98af` |
| `environment.config_sha256`（worker 自算） | `e9de019c0a248f7080a700264daa2c3fc6555bce724bccac3a3800cefedaf1fd` |
| `backend` / `board_id` | `k3` / `K3-1-32G` |
| `runtimes[]` | `spacemit-ep@0.2.0`（默认 false）、`spacemit-triton@0.3.1`（默认 true）、`ruyiai-sdk@0.2.0`（false） |
| contexts | `x100 0-7`、`a100 8-15 (ai_thread)` |

注意：**部署版本没有在 `/capabilities` 里暴露 `environment_sha256`**（只有 `environment.config_sha256`）。
上面的本地 digest 按 worker-contract 的 `canonical_json + sha256` 规则计算（键排序、UTF-8、无空格），
后续新旧二进制都按同一规则重算比对；五个基线作业剔除 `probe_compilation` 后的 env digest 全部一致
（`bdd4ede5…`），说明口径自洽。

### 8.2 测量（红线 2 的可比 case）

| case | 采样中位数 | 说明 |
| --- | --- | --- |
| `spacemit-ep` / native-c / add float32 [1024,1024] / seed 42 / warmup 3 / reps 10 | 0.7502 / 0.7589 / 0.7578 ms（3 次） | **红线 2 的验收 case**；run-to-run spread **1.16% < 2%** |
| `spacemit-triton` / python / 同 case | 17.196 / 16.095 ms（2 次） | run-to-run spread **6.8%**，噪声过大，**只作参考，不作 ±2% 验收 case** |

对应 5 个作业（全部 `done`、`correct=true`）：
`k3-baseline-add-perf-ep-20261201-{1,2,3}`、`k3-baseline-add-perf-triton-20261201-{1,2}`；
完整 record 在 `jobs/`，摘要与 `Bench.args` 等价信息在 `measurement.txt` / `measurement-summary.json`。

**硬件计数器未采到**：每个作业的 `evaluation.details.hardware_reason` 都是
`hardware not collected: perf exited 1: taskset: … 无效的参数`（A100 8-15 亲和力）。这是**部署版本的现状**，
重构期间必须原样复现这个 reason（不能静默变成"有计数"或"无 reason"）；修复属于独立变更，不在 Phase 0–6。

### 8.3 与方案的偏差（必须知悉）

1. **Phase 0 前基线缺失**：从未取过 `k3-phase0-before`。本快照命名 `…-phase1-before`，作为后续 Phase 的参照；
   Phase 0 的"行为不变"只能用代码搬家审查 + 测试名集合（37 个）证明，不能逐字节证明。
2. **快照通过 SSH 在板内采集**（沙箱直连板不可达时用 Tailscale + SSH），不是从外部 `capture-baseline.sh` 直连；
   采到的内容与脚本口径一致（healthz / capabilities / metrics / 身份 / adapter 摘要 / 真实作业）。
3. **`Bench.args` / `env`**：deployed worker 的 record 没有单列 `Bench.args` 字段，等价信息是
   `compilation.artifacts[]` 的 `request.json`/`harness.*` sha256 + 请求体本身；已按 record 原样保存，
   后续比对用 `request_sha256` + 请求体逐字节 diff。
4. **测试名清单**来自本地旧仓 `cfeb982`（37 个），不是从板上取的；与回盘前的旧仓一致。

### 8.4 复现命令

```sh
# 1) 身份（板内）
ssh rvbench-c4y-worker-k3-32g 'curl -s http://127.0.0.1:18801/capabilities' > capabilities.json
# 2) 作业（板内 python，示例：native-c add case 见 jobs/）
# 3) 校验
cd baseline/2026-12-01-k3-phase1-before && sha256sum -c SHA256SUMS
```

### 8.5 下一步

- Phase 1 开工前：把本快照当作 G1-before 的对照；新二进制上板后用同样 5 个 case 重跑，比对
  `environment_sha256`、`runtimes[]`、`request_sha256`、`median_ms`（native-c case，±2%）。
- 每次上板前确认 `sha256sum -c SHA256SUMS`，防止"拿错基线"。
