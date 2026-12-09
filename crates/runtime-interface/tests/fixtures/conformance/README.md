# protocol/conformance

FINAL-2026-12-03 §10.2 的正反例正本（R01 落盘，R10/worker-core 复用）。
命名与 §10.2 逐名对应，共 41 个 *.json（40 个 §10.2 正反例 + T12 新增的 `job.mm.f32.n.json`）；由 crates/runtime-core/tests/conformance.rs
用 cargo test 消费：\`.ok.\` 必须通过、\`.bad.\` 必须在下列「检查点」失败
（失败断言 = BuildError.kind + details.check，见 docs/protocol.md 的错误码映射表）。

## 目录

    *.json                  §10.2 fixtures（正例/反例）
    files/                  需要真实字节的 fixture：
                              request.json（= job.add.f32.json 的逐字节副本）
                              candidate / build.log / native.c / harness.py / harness.cpp / launcher.py
    envfiles/<kind>/        env digest 向量的真实文件树（llvm/triton/sdk）
                              digest = sha256( concat sorted(rel || 0x00 || sha256(file) || 0x00) )

## job fixtures 语义（F-2 裁决）

- `job.mm.f32.json`：mm 的 rank2 约定 = **rank2 [M,K]**（A=[M,K]、B=[K,K]、C=[M,K]；
  R06 harness 的 mm=[M,K]），fixture 用 `[128, 128]`；`crates/runtime-core/tests/conformance.rs`
  断言 `shape.len() == 2` 防漂移。
- `job.mm.f32.n.json`（T12 / D-T20 新增）：mm 的 rank3 约定 = **rank3 [M,K,N]**
  （A=[M,K]、B=[K,N]、C=[M,N]），fixture 用 `[15, 160, 1024]`（与官方 suites
  `nano.mm.C01` 的形状语义一致）；同一测试断言 `shape.len() == 3`。
  **wire 的 `shape` 本就允许 1–6 维，本次只改 op 契约**（worker-contract `validate_request`：
  mm 允许 rank 2 或 3，mv 仍只允许 rank 2），不改任何 schema。rank2 保持兼容。
  llvm 0.2.0 仍只支持 rank2，rank3 请求在运行期被它 reject（EXIT_REJECT）。
- `job.add.f32.json`：add 的 shape 是 1–6 维任意形状，fixture 用 `[64, 64]`。

## 交叉一致性（测试强制，编辑 fixture 时必须同步）

- env.ok.<runtime> 的 digest 必须等于 envfiles/<kind>/ 按固定算法算出的值；
- program.ok.* / manifest.ok.* / manifest.bad.sdk-abi 的 install 必须等于
  install_from_env(env.ok.<runtime>, sha256(env.json 字节))；
- manifest.ok.llvm.request_sha256 == sha256(files/request.json)，
  manifest.ok.*.program_json_sha256 == sha256(program.ok.*.json 字节)，
  harness.sha256 == sha256(files/native.c | files/harness.py | files/harness.cpp)；
- runtime.ok.triton/sdk 的 harness.sha256 与 manifest.ok.triton / manifest.bad.sdk-abi 一致，
  env.{kind,program_path,digest_files} 与 env.ok.* 逐字段一致；
- manifest.ok.llvm.triton 的 artifacts 在 files/ 下可 verify_artifacts（存在/size/sha/containment）。

## 反例检查点（每个文件只应命中一个）

| fixture | kind | details.check |
|---|---|---|
| program.bad.no-program | protocol-mismatch | program-json-parse |
| program.bad.no-kind | reject | kinds |
| program.bad.program-outside-root | static-check-failed | program-containment |
| program.bad.cwd-outside | static-check-failed | cwd-workspace |
| program.bad.threads | static-check-failed | requested-threads |
| program.bad.backend | reject | backend |
| program.bad.env-path | static-check-failed | env-path |
| manifest.bad.profile-clock | static-check-failed | profile-clock |
| manifest.bad.total-less-than-sum | static-check-failed | profile-total |
| manifest.bad.sdk-abi | protocol-mismatch | sdk-abi |
| result.bad.missing-correct | protocol-mismatch | result-parse（缺 required 字段） |
| result.bad.echo-mismatch | protocol-mismatch | echo-shape |
| result.bad.kind-echo | protocol-mismatch | echo-kind |
| result.bad.missing-reference-samples | protocol-mismatch | reference-samples-required |
| result.bad.samples-too-long | static-check-failed | samples-length |
| result.bad.nan | protocol-mismatch 或 static-check-failed | result-parse 或 samples-finite |
| result.bad.granted-threads | static-check-failed | granted-threads |
| result.bad.wrong-protocol | protocol-mismatch | protocol |
| env.bad.digest-mismatch | static-check-failed | env-digest（root 指向 envfiles/llvm） |
| env.bad.symlink-escape | static-check-failed | env-digest-containment（临时目录造 symlink） |
| env.bad.no-default | static-check-failed | env-default（集合级校验） |
| runtime.bad.status-drift | internal | identity-status |
| runtime.bad.ops-expand | internal | capability-expand |
| runtime.bad.abs-path | static-check-failed | runtime-abs-path |
| runtime.bad.manifest-hash | static-check-failed | harness-sha256 |
| runtime.bad.sdk-abi | protocol-mismatch | sdk-abi |

\`result.bad.nan\` 说明：JSON 无法表达 NaN，fixture 用 1e400；serde_json 可能解析为 inf
（在 samples-finite 检查点拒绝）或在解析层拒绝，两条路径都等价于"拒绝非有限样本"。

## schema 与语义反例的边界

JSON Schema（protocol/schema/）能表达的规则（required / const / enum / pattern /
minItems / min+max 等）反例必须同时被 schema 拒绝；只能由 Rust 校验表达的规则
（containment、total_ms >= Σphases、sdk_abi 交叉相等、PATH/凭据、qemu->dev、
echo 相等、长度关系）允许 fixture 满足 schema 而在 Rust 检查点失败。
该划分固定在 tests/conformance.rs 的 \`BAD_SCHEMA_VALID\` 常量里，新增反例时必须登记。

## 复用

worker-core（R03 的 program/result/env 独立镜像）与 runtime-spine-runtime（R06/R07）
应复制本目录作为对齐 fixture；两边的校验器必须对本目录给出相同的接受/拒绝与
相同失败分类（worker 侧对应 protocol-mismatch / static-check-failed / reject 等语义）。
