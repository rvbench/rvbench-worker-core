# 开发环境说明（W01）

本文件记录**可复核**的开发环境事实，供后续 ticket 的 `cargo check/test/clippy/fmt`、git 提交与板端 G-gate 复用。
完整扫描记录见 `code_repo/ENV-READINESS-2026-12-01.md`（工作区根，非本仓）。

> **本机编译 ≠ CI ≠ 板端。** 本地是 `aarch64-unknown-linux-gnu` 宿主，K3 板是 `riscv64gc` 真机，
> CI 是独立 runner。三者工具链大版本已统一到 Rust 1.100.1（见 §1），但 gcc / libc 仍不同：
> 本地 gcc 12.3.1，板端 gcc 15.2。跨平台的构建/行为差异由 W95（板端原生构建 + 端到端 smoke）暴露。

## 1. 工具链

| 项 | 版本 | 说明 |
| --- | --- | --- |
| Rust | **1.100.1**（1.100.1-stable，commit 20ddd0171 2026-11-25） | `rust-toolchain.toml` 钉死该版本；`rustup` 自动安装 |
| rustfmt | 1.11.0-stable | `components = ["rustfmt", "clippy"]` |
| clippy | 0.1.100 | 同上 |
| C 工具链 | gcc 12.3.1 / cc / ld 2.41 / ar / as / make 4.4.1 | `adapters/native.c` 与 `rusqlite` bundled 需要 |
| git | 2.43.0 | 全局身份 `c4y <account+github@c4y.dev>` |
| python3 | 3.11.6 | 只用于 `cargo metadata` 的行内脚本 |
| openapi-to-rust | 0.15.0 | W70 重新生成 `generated/types.rs`；`cargo install` 用户级 |
| sqlite3 | 有 | rusqlite fallback 调试 |

- **已装 target**：仅 `aarch64-unknown-linux-gnu`（host）。**本轮不做 riscv64 交叉编译**（TICKETS §4.1 D2/W80 移出），
  板端产物由 K3 板内 `cargo build` 原生构建（W95）。
- **系统包**：本轮无必需项；本地 sudo 需要密码，系统包只能由用户安装。

## 2. 仓库配置（每个仓一次）

```sh
git config core.fileMode false
```

共享盘挂载成 777，不关 fileMode 会在每次 `git status` 里产生约 38 处纯权限噪声，污染 Phase 提交。
以上配置已对 `rvbench`、`rvbench-worker-core`、`rvbench-official-manager`、`rvbench-official-suites`、
`rvbench-spacemit-worker`、`rvbench-triton-runtime` 六个仓执行（2026-12-01）。

git 身份是**全局**配置（`~/.gitconfig`）：

```
user.name  = c4y
user.email = account+github@c4y.dev
```

## 3. 冒烟命令（改动后按需跑）

```sh
cd code_repo/rvbench-worker-core

cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["packages"]))'  # 8
cargo check --workspace --all-targets
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p xtask -- check
sh tools/check-boundaries.sh all
cargo check --manifest-path vendors/_template/Cargo.toml
```

Phase 0 的 8 条 gate 实测结论见 `docs/phase0-acceptance.md` §2。

## 4. 网络与外部依赖

| 目标 | 状态 | 用途 |
| --- | --- | --- |
| crates.io | ✅ 直连（registry 缓存 ~313 MB） | cargo 依赖 |
| github.com 只读（公开仓） | ✅ 匿名可读 | `rvbench-worker-core` / `rvbench-core-rust` / `rvbench-official-manager` |
| github.com 私有仓 | ❌ 匿名 DENIED（`rvbench-ruyi-runtime` 等） | **不再需要**：旧 worker 不构建（PLAN §18 R-2） |
| github push | ❌ 无凭据 | **本地只 commit / 建分支，push / pull 由用户代执行** |
| static.rust-lang.org | ✅ | 工具链下载 |
| K3 板 SSH | ✅ `rvbench-c4y-worker-k3-32g`（Tailscale，NOPASSWD sudo） | W95 板端 E2E、基线参考 |

## 5. K3 参考板

| 项 | 值 |
| --- | --- |
| 主机 | `rvbench-c4y-worker-k3-32g`（Tailscale，免密，NOPASSWD sudo） |
| 工具链 | rust 1.100.1（2026-12-01 升级并设为默认）；gcc 15.2 |
| crates 镜像 | 板端配置可用（aliyun / static.rust-lang.org 均可达） |
| 旧 worker | **2026-12-01 11:32 已 `systemctl stop` + `disable`**，18801 端口释放；`/opt/rvbench-v2` 二进制与配置保留供参考 |
| 候选实例端口 | **18802**（W95 E2E 用，独立 `data_dir`，不动 `/opt/rvbench-v2`） |
| 已知现状 | 硬件计数器采不到（`perf exited 1: taskset EINVAL`）；PLAN §18 下不阻塞，只需不 panic / 不阻塞 |

## 6. 不做的事

- 不做 riscv64 交叉编译 / release 流水线（W80 移出本轮）。
- 不做厂家 fork 双向 merge 演练（W81 移出本轮）。
- 不构建、不测试旧仓 `rvbench-spacemit-worker`（PLAN §18 R-2）；它只作 §6.3 迁移映射的源码参考。
- 不在本机安装系统包（sudo 需要密码；本轮无必需项）。
