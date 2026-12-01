# ADR 0001：`BackendId` 是否开放（Track B）

- **状态**：Accepted（2026-12-01 用户拍板方案 B）
- **日期**：2026-11-30（提案）；2026-12-01 转 Accepted
- **决策**：方案 B —— `BackendId` 改为受约束字符串；`"k1"` / `"k3"` 保留为历史值
- **落地进度**：manager 侧已按数据驱动改完；wire / generated / CLI 侧随后独立落地（见下节）
- **相关**：PLAN v3 §9.1、§14、§18；TICKETS W70；红线 6 / 7

## 2026-12-01 决策记录

用户拍板：**采用方案 B（开放字符串）**。`"k1"` / `"k3"` 作为历史值保留，新芯片使用
`<vendor>-<chip>`；schema 用 `pattern` + `examples`，不用 `enum`。

落地拆成两条独立轨道。K3 本身不需要这个变更，因此不能把它拖进 Phase 0–6：

| 轨道 | 状态 | 内容 |
| --- | --- | --- |
| manager 侧（W70 本轮） | ✅ 已落地（`rvbench-official-manager`） | claim 白名单 → 数据驱动；console backend/runtime 展示数据化；MCP schema 开放；PromQL 去掉固定 `backend="k3"`；未知 backend 单测 |
| wire 侧（W70 后半，独立窗口） | ⏳ 待落地 | `openapi.json` / `generated/types.rs` 的 `BackendId` 改字符串并重新生成；CLI `--backend` 字符串化；schema 换 `pattern` |

manager 侧只使用 `as_str()` / `Display` 处理 backend，不新增对 `BackendId` 的穷尽 match、
不把 `BackendId` 当 match 模式：同一份代码在当前闭集枚举与未来字符串 newtype 下都能编译
（`cargo test` / `cargo clippy --all-targets -- -D warnings` 已跑绿）。

### manager 侧落地记录（`rvbench-official-manager`）

| 位置 | 改前 | 改后 |
| --- | --- | --- |
| `src/workers/claim.rs` | `!["k1", "k3"].contains(&backend)` 拒绝其它 backend | `REJECTED_BACKENDS`（默认空表）+ `backend_admitted()`：任意非空 backend 接受，只保留运维显式黑名单 |
| `src/console.rs` capabilities | `let backends = ["k1", "k3"];` | `backend_columns()`：已知展示 seed ∪ 已注册 backend；未知值原样显示 + `known:false` + `label:"<值>（未知芯片）"`，不 panic |
| `src/console.rs` facilities | backend 只按枚举两值分组 | 按 backend 字符串分组，行内附带 `known` / `label` |
| `src/console.rs` runtime 能力 | `default_implementation(&w.worker.backend)`（K1/K3 映射） | 按 runtime id 匹配（优先 `runtimes[]` 声明）；C4 前保留旧 `implementation` 轴回退（`native-c` ⇒ `llvm`，`spacemit-ep/triton` ⇒ `llvm/triton`），注释指向 PLAN §9.2 C3/C4 |
| `src/console.rs` `RUNTIMES` | `["native-c", "triton", "tilelang"]`（implementation 轴） | `["llvm", "triton"]`（runtime id 轴），旧值 → 新值映射集中在 `canonical_runtime`，C4 时连同实现轴一起删 |
| `src/mcp.rs` | `"enum": ["k1", "k3"]`（3 处） | `pattern: ^[a-z0-9][a-z0-9-]*$` + `examples: ["k1", "k3"]` |
| `src/observability.rs` | PromQL `backend="k3"` | `backend=~".+"`（backend 改为变量/动态匹配，不再钉死 k3） |

仍未落地（属 wire 侧或 C4）：`BackendId` 类型本身、`generated/types.rs`、CLI `--backend`、
删除 `environment.implementations` 旧实现轴。旧 manager 对未知字符串返回 `BACKEND_MISMATCH`
的行为不变，上线顺序仍是**先升 manager，再放新芯片**。

## 结论

`BackendId` 当前是闭集枚举 `{ K1, K3 }`，且默认值是 `K3`。这与"未实现芯片必须显式失败、禁止回退 K3"的红线冲突，也是 K5 / A210 / SG2044 的前置阻塞。

**已决定改为开放字符串（方案 B）**（2026-12-01 用户拍板，见上节）：保留 `"k1"` / `"k3"` 作为历史值，新芯片使用 `<vendor>-<chip>`。manager 侧已按数据驱动落地；wire / generated / CLI 侧在独立窗口随后落地。K3 本身不需要这个变更，收益全在新芯片与 manager 数据驱动化。

## 背景

| 事实 | 位置 |
| --- | --- |
| wire 中 `BackendId` 是闭集枚举 `{ K1, K3 }`，`#[default]` 标在 `K3` 上 | `generated/types.rs:2222-2229` |
| 源头 schema 为 `"enum": ["k3", "k1"]` | `openapi.json:27-33` |
| manager 曾用 `!["k1","k3"].contains(&backend)` 拒绝其它 backend（已改数据驱动，见上节） | `rvbench-official-manager/src/workers/claim.rs`（改前） |
| 控制台能力矩阵曾硬编码 `["k1","k3"]`（已从注册数据收集，见上节） | `rvbench-official-manager/src/console.rs`（改前） |
| MCP 工具参数的 JSON Schema 曾只有这两个值（已换 `pattern`+`examples`，见上节） | `rvbench-official-manager/src/mcp.rs`（改前） |

两点后果：

1. **编译器级回退 K3**：`K3` 是 `#[default]`，任何走 `Default` 的构造路径都会静默落到 K3。这正是计划红线 6（未实现芯片显式失败）要禁止的行为。
2. **新芯片无法表达**：即使 worker 侧实现了 K5 / A210 / SG2044，wire 里也没有合法取值，manager 的 claim 校验会直接拒绝。

K3 在这个 ADR 里是"不能被打扰的一方"：它用现有 `"k3"` 就能工作，改造收益全在新芯片上。

**默认值为什么会回退**：`#[derive(Default)]` + `#[default]` 让 `BackendId::default()` 恒为 `K3`，任何走默认值的路径（`..Default::default()`、结构体级 `#[serde(default)]`、先构造后补字段）都会得到 K3。这不是某处 `unwrap_or` 的偶然，而是类型定义层面的默认行为；只要枚举还在，新增芯片就必须绕过它，无法根治。

## 决策

**已选方案 B（2026-12-01）。** 决策依据与落地顺序见上节「2026-12-01 决策记录」。

- 选 B 的前提（K5 / A210 / SG2044 进入排期、manager 的匹配/展示/校验要先迁移）已成立，且 manager 侧迁移已完成。
- 方案 A（加枚举变体）不再采用：它让每块新芯片都要改 wire 并联动多仓 rev，枚举永远追不上厂家。

## 方案对照

| 维度 | A · 加枚举变体（`K5` / `A210` / `Sg2044`） | B · 开放字符串（推荐） |
| --- | --- | --- |
| wire 改动 | 每加一块芯片改一次 `openapi.json` + `generated/types.rs` | 一次改成 `String` 或 newtype，之后零改动 |
| 加芯片成本 | 改 wire + 多仓 rev 联动 | 只加 worker 侧芯片实现 |
| 类型安全 | 强，编译期穷尽匹配 | 弱，需运行时校验 `pattern` |
| manager 改动 | 每加一块芯片补一次 match / 展示 | 一次性迁移匹配、展示、校验 |
| K3 影响 | `"k3"` 不变，但默认值语义仍在 | `"k3"` 不变，历史榜不改写 |
| 与 `ChipId` 的关系 | 两套枚举继续分叉 | 与 `ChipId` 同构（都是字符串标识） |
| 可逆性 | 加变体可回退 | 开放后无法再收紧为闭集 |

## B 的迁移清单（6 步）

状态：第 3 步 ✅ 已落地（manager 侧，本轮）；第 1/2/4 步 ⏳ 待落地（wire 侧，独立窗口）；第 5/6 步 manager 侧已具备、wire 侧随 schema 落地补齐。

1. **contract** ⏳：`BackendId` 从 enum 改为 `String`（或 `String` newtype）；保留 `"k1"` / `"k3"`，新值用 `<vendor>-<chip>`；schema 用 `pattern` + `examples`，删除 `enum`。
2. **generated** ⏳：重新生成 `types.rs`；保留 `as_str` / `Display`；反序列化接受任意符合 `pattern` 的字符串，空串与非法字符显式报错。
3. **manager** ✅：`admit` / `worker_supports_request` 的 `==` 比较不变；已无 `match BackendId`；claim 白名单改数据驱动；控制台 backend 列显示原值，未知值加「未知芯片」标记，不 panic；MCP schema 改 `pattern` + `examples`。
4. **CLI** ⏳：`--backend` 从枚举改为字符串；旧脚本的 `k1` / `k3` 行为不变。
5. **兼容** ◐：旧 manager 对未知字符串返回 `BACKEND_MISMATCH`（显式失败）；新 manager 接受任意非空字符串。上线顺序必须是先升 manager，再放新芯片。
6. **测试** ◐：`"k1"` / `"k3"` round-trip 由 wire 侧覆盖；manager 侧已覆盖未知 backend（`zhihe-a210`）在 claim/console 展示路径不被拒、不 panic；`"zhihe-a210"` / `"sophgo-sg2044"` 通过新 schema、旧 schema 拒绝（预期失败用例）随 wire 侧补。

B 的 schema 草案（示意，不是最终文件）：

```json
"BackendId": {
  "type": "string",
  "pattern": "^(k1|k3|[a-z0-9]+-[a-z0-9]+)$",
  "examples": ["k3", "k1", "zhihe-a210", "sophgo-sg2044"]
}
```

约束：保留 `k1` / `k3` 两个短值是历史兼容，不允许新芯片再申请无前缀的短名；`<vendor>-<chip>` 与 `ChipId` 的写法保持一致，避免出现两套命名习惯。

## 影响

- **触及红线 7**（wire 对 K3 不变）：manager 侧本轮不改 wire，wire 仍对 K3 不变（红线 7 按原样检查）；wire 侧落地时必然改 `openapi.json` / `generated/types.rs`，属于该红线允许的 "Track B/C 除外" 范围，豁免记录写进发布说明。
- **K3 身份红线（红线 1）需显式豁免一次**：`BackendId` 类型变更后，必须重新确认 `backend = "k3"` 的序列化、`environment` canonical digest、`config_sha256` 逐字节不变。豁免写进发布说明，不能默认发生。
- **不为 K3 带来收益**：K3 用现有枚举即可；Track B 的收益只在新芯片与 manager 数据驱动化。
- **跨仓顺序**：manager 必须先升级，旧 manager 遇到新 backend 只会拒绝，不会误判。
- **风险**：开放后失去编译期穷尽性，未知 backend 会进入展示层；用 `pattern` + 未知值标记 + 不 panic 兜底。

## 不做什么

- **不为 K3 改 `BackendId`**。K3 用现有枚举即可，不要为了"未来可能"把 K3 拖进 contract 评审。
- ~~不把 wire 侧改动混进 Phase 0–6~~：W70 已在独立的 "identity v2" 窗口落地 wire 侧（本 ADR §wire 侧落地记录）；Phase 0–6 的提交历史仍保持不混杂。
- 不引入动态注册或 vendor 自报 backend；wire 取值仍由 contract 定义。
- 不顺手改 `ChipId`；runtime id 属 Track C（W71，见下）。
- ~~不改变 `KernelImplementation` 的 deprecated 映射~~：C4（W71 Track C）已随同批删除整条轴，见下。

## wire 侧落地记录（2026-12-01，W70 后半）

| 步 | 内容 | 状态 |
| --- | --- | --- |
| 1 | `openapi.json` 的 `BackendId` 从 `enum [k3,k1]` 改为 `type:string + minLength/maxLength/pattern + examples`；wire 版本 1.2.0 → 1.3.0 | ✅ |
| 2 | `generated/types.rs` 用 openapi-to-rust 0.15.0 重新生成：`pub type BackendId = String;`（`as_str` / `Display` / `AsRef<str>` 由 String 原生提供） | ✅ |
| 3 | contract 的 `default_implementation` 改为按字符串匹配：`k3 → Triton`，其余 → `NativeC`（新芯片没有历史 implementation 轴；C4 会删掉整条轴） | ✅ |
| 4 | CLI：`worker-cli` 没有 `--backend` 参数（job 由 manager 提交），无需改动；示例 JSON 仍是 `k1`/`k3` 字符串 | ✅ |
| 5 | 兼容：旧 manager 对未知字符串返回 `BACKEND_MISMATCH`（显式失败）；上线顺序仍是先升 manager 再放新芯片。manager 仓依赖 git rev 的 `rvbench-protocol`，**rev bump 由用户执行**（本环境无 push 凭据） | ⏳ 待用户 bump rev |
| 6 | 测试：`crates/worker-contract/tests/backend_id_axis.rs` 5 个用例（k1/k3 逐字节 round-trip、历史 implementation 映射不变、zhihe-a210/sophgo-sg2044/spacemit-k5 通过新 schema、8 个非法值被 pattern 拒绝、registration 接受开放 backend） | ✅ |

**红线 7（wire 对 K3 不变）**：本变更属该红线明文允许的 "Track B/C 除外" 范围；`k1`/`k3` 两个历史值的序列化逐字节不变（有测试锁定），K3 的 `backend = "k3"` / `environment` 摘要不受影响。豁免记录需写进发布说明（由用户发布时记录）。

**未做**：manager 仓的 `rvbench-protocol` rev 升级（跨仓、需 push/pull 由用户代执行）；managers 侧数据驱动代码已就绪（W70 前半，manager 仓 commit `5dd3974`）。

## Track C 落地记录（2026-12-01，W71）

W71 把 identity v2 的后半（runtime id 统一 + C4）落地：

| C | 内容 | 状态 |
| --- | --- | --- |
| C1 | contract：`RUNTIME_LLVM="llvm"` / `RUNTIME_TRITON="triton"`；`default_runtime(backend)` 直接返回 runtime id（k3→triton，其余→llvm）；`runtime_ref` 缺省用它 | ✅ |
| C2 | vendor：配置块 `ep`→`llvm`、`EpConfig`→`LlvmConfig`、模块 `providers/ep.rs`→`providers/llvm.rs`（Phase 1 已完成）；wire id 缺省切到 `llvm`；旧 `ep` / 顶层 `backend` 配置块**启动失败并提示** | ✅ |
| C3 | manager：删 `canonical_runtime` 别名表与 `environment.implementations` 回退；能力矩阵/展示按 runtime id（未知 id 原样展示并标记）；MCP 参数改 `runtime`（pattern + examples） | ✅（manager commit `86c3589`） |
| C4 | 删除 `KernelImplementation` 轴：`JobRequest.implementation` / `ResultEntry.implementation` / `RankingGroup.implementation` / `default_implementation` / `runtime_of_implementation` / `RuntimeProvider::implementation()`；console 分组/结果轴改为 `runtime`（`RuntimeStamp`）；wire 1.4.0 | ✅ |

**红线 7**：W70（BackendId 开放）+ W71（runtime id 切换 + C4）都是红线 7 明文允许的 "Track B/C 除外" 变更；
`k1`/`k3` 的 `backend` 序列化逐字节不变。**无别名、无双读、无历史迁移**（D4）。

**跨仓依赖**：manager 仓仍钉旧 `rvbench-protocol` rev，pinned 协议里 `runtime_ref()` 对"未显式指定 runtime 的请求"仍推导旧默认值；
**用户 bump rev 后**自动切换为 `llvm`/`triton`（窗口期客户端应显式指定 runtime）。

## 何时回到本 ADR

| 触发条件 | 动作 |
| --- | --- |
| ~~wire 侧开始 identity v2~~ | ✅ 已完成（W70：contract `BackendId` 开放字符串，wire 1.3.0） |
| ~~C4（`KernelImplementation` 轴删除）~~ | ✅ 已完成（W71 Track C，wire 1.4.0；manager `86c3589`） |
| protocol rev 升级到含 W70/W71 的版本 | 用户 push 协议仓并 bump manager 的 `rvbench-protocol` rev；之后 manager 才能消费 `ResultEntry.runtime` 与开放 backend 的新取值 |
| 新芯片上线 | 先升 manager，再放芯片；旧 manager 对未知字符串返回 `BACKEND_MISMATCH`（显式失败，不会误判） |
| 需要收紧开放集合 | 本 ADR 已选开放，不回退为闭集；用 manager 的 `REJECTED_BACKENDS` 运维黑名单显式拒绝已知坏值 |
