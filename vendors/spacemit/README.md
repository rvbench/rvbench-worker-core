# vendors/spacemit

进迭（SpacemiT）厂家目录。**厂家 fork 后由厂家维护；上游只把这里当作参考实现。**

## 芯片

| Chip id        | 状态      | 说明                                        |
| -------------- | ------- | ----------------------------------------- |
| `spacemit-k1`  | Legacy  | 单 context，`cpus` 由配置钉；不作为本次验收目标            |
| `spacemit-k3`  | Ga      | 完整 profile：X100(0-7) + A100(8-15, ai_thread) |
| `spacemit-k5`  | Planned | 只有 descriptor；`open()` 必须返回 `ChipUnsupported`，禁止回退 K3 |

## 来源

本目录由旧仓 `rvbench-spacemit-worker` 迁入。旧仓基线：

- 仓库：`rvbench-spacemit-worker`，基线 commit `cfeb982`（37 个 `#[test]`）
- package / bin：`rvbench-worker`（单仓单芯片族）
- 迁移映射见 PLAN v3 §6.3；旧仓在 Phase 3 切换完成后保留一个发布周期用于回滚，然后归档。
- **不迁 git 历史**（PLAN v3 §15 Q2）；需要追溯时回到旧仓看 commit。

## 当前状态（Phase 0）

只有 `Cargo.toml` / `vendor.toml` / `src/main.rs` 三件，二进制运行即打印骨架提示并退出 2。
`CHIPS`、`BoardProfile`、`Metal`、provider 在 Phase 1–4 逐步补齐。

## 改动边界

- 允许：本目录内任意改动。
- 不允许：`crates/**`、`tools/**`、`ci/**`、根清单、`CODEOWNERS`、`rust-toolchain.toml`。
  需要改 interface 或 engine，提上游 PR（PLAN v3 §2.2 R2）。
- 提交前跑 `tools/check-vendor-scope.sh`；fork CI 会硬失败。
