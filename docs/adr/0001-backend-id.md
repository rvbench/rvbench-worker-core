# ADR 0001：`BackendId` 是否开放（Track B）

- **状态**：Proposed（未落地）
- **日期**：2026-11-30
- **决策**：建议方案 B（开放字符串）；**待用户拍板**
- **相关**：PLAN v3 §9.1、§11 红线 7、§15 Q1

## 结论

`BackendId` 当前是闭集枚举 `{ K1, K3 }`，且默认值是 `K3`。这与"未实现芯片必须显式失败、禁止回退 K3"的红线冲突，也是 K5 / A210 / SG2044 的前置阻塞。

建议改为开放字符串（方案 B），保留 `"k1"` / `"k3"` 作为历史值，新芯片使用 `<vendor>-<chip>`。**但本 ADR 只是提案，未修改 wire、未改代码，最终取 A 还是 B 由用户决定。**K3 本身不需要这个变更。

## 背景

| 事实 | 位置 |
| --- | --- |
| wire 中 `BackendId` 是闭集枚举 `{ K1, K3 }`，`#[default]` 标在 `K3` 上 | `generated/types.rs:2222-2229` |
| 源头 schema 为 `"enum": ["k3", "k1"]` | `openapi.json:27-33` |
| manager 用 `!["k1","k3"].contains(&backend)` 拒绝其它 backend | `rvbench-official-manager/src/workers/claim.rs:68` |
| 控制台能力矩阵硬编码 `["k1","k3"]` | `rvbench-official-manager/src/console.rs:338` |
| MCP 工具参数的 JSON Schema 也只有这两个值 | `rvbench-official-manager/src/mcp.rs:101,118,167` |

两点后果：

1. **编译器级回退 K3**：`K3` 是 `#[default]`，任何走 `Default` 的构造路径都会静默落到 K3。这正是计划红线 6（未实现芯片显式失败）要禁止的行为。
2. **新芯片无法表达**：即使 worker 侧实现了 K5 / A210 / SG2044，wire 里也没有合法取值，manager 的 claim 校验会直接拒绝。

K3 在这个 ADR 里是"不能被打扰的一方"：它用现有 `"k3"` 就能工作，改造收益全在新芯片上。

**默认值为什么会回退**：`#[derive(Default)]` + `#[default]` 让 `BackendId::default()` 恒为 `K3`，任何走默认值的路径（`..Default::default()`、结构体级 `#[serde(default)]`、先构造后补字段）都会得到 K3。这不是某处 `unwrap_or` 的偶然，而是类型定义层面的默认行为；只要枚举还在，新增芯片就必须绕过它，无法根治。

## 决策

**建议方案 B，待用户拍板。** 本 ADR 不宣称已决定，也不作为 Phase 0–6 的实施依据。

- 选 B 的前提：确认 K5 / A210 / SG2044 进入排期。没有新芯片时，改 wire 只有成本没有收益。
- 选 A 的前提：只规划一块新芯片、且能接受每次加芯片都改 wire 并联动多仓 rev。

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

1. **contract**：`BackendId` 从 enum 改为 `String`（或 `String` newtype）；保留 `"k1"` / `"k3"`，新值用 `<vendor>-<chip>`；schema 用 `pattern` + `examples`，删除 `enum`。
2. **generated**：重新生成 `types.rs`；保留 `as_str` / `Display`；反序列化接受任意符合 `pattern` 的字符串，空串与非法字符显式报错。
3. **manager**：`admit` / `worker_supports_request` 的 `==` 比较不变；删除 `match BackendId`；控制台 backend 列显示原值，未知值加"未知芯片"标记，不 panic。
4. **CLI**：`--backend` 从枚举改为字符串；旧脚本的 `k1` / `k3` 行为不变。
5. **兼容**：旧 manager 对未知字符串返回 `BACKEND_MISMATCH`（显式失败）；新 manager 接受任意字符串。上线顺序必须是先升 manager，再放新芯片。
6. **测试**：`"k1"` / `"k3"` round-trip；`"zhihe-a210"` / `"sophgo-sg2044"` 通过新 schema；旧 schema 拒绝它们（预期失败用例）。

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

- **触及红线 7**（wire 对 K3 不变）：Track B 落地必然改 `openapi.json` / `generated/types.rs`，属于该红线允许的"Track B/C 除外"范围；ADR 存在但未落地时，红线 7 仍按原样检查。
- **K3 身份红线（红线 1）需显式豁免一次**：`BackendId` 类型变更后，必须重新确认 `backend = "k3"` 的序列化、`environment` canonical digest、`config_sha256` 逐字节不变。豁免写进发布说明，不能默认发生。
- **不为 K3 带来收益**：K3 用现有枚举即可；Track B 的收益只在新芯片与 manager 数据驱动化。
- **跨仓顺序**：manager 必须先升级，旧 manager 遇到新 backend 只会拒绝，不会误判。
- **风险**：开放后失去编译期穷尽性，未知 backend 会进入展示层；用 `pattern` + 未知值标记 + 不 panic 兜底。

## 不做什么

- **不为 K3 改 `BackendId`**。K3 用现有枚举即可，不要为了"未来可能"把 K3 拖进 contract 评审。
- **不在 Phase 0–6 内落地**。本 ADR 只在 Phase 0 写出、Phase 6 评审，实施属于独立的 "identity v2"。
- 不引入动态注册或 vendor 自报 backend；wire 取值仍由 contract 定义。
- 不顺手改 `ChipId` 与 runtime id（后者属于 Track C，见 PLAN §9.2）。
- 不改变 `KernelImplementation` 的 deprecated 映射；它与本 ADR 正交。

## 何时回到本 ADR

| 触发条件 | 动作 |
| --- | --- |
| K5 / A210 / SG2044 进入排期 | 用户拍板 A / B，转 Accepted，排入 "identity v2" |
| 三块新芯片仍在规划外 | 保持 Proposed，不改 wire |
| 已选 B 但未改 manager | 不允许放新芯片；旧 manager 只会返回 `BACKEND_MISMATCH` |
