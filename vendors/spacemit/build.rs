//! SpacemiT vendor 的编译期静态断言（PLAN v3 §3.3）。
//!
//! 只做断言，不生成代码；本文件不依赖任何 crate（厂家依赖面只有 worker-cli）。
//!
//! 检查项：
//! 1. 至少启用一个 `chip-*`，否则构建失败——"编出来一个什么芯片都不支持的 worker"不是合法状态；
//! 2. `provider-triton` + host target 且未设 `RVBENCH_ALLOW_HOST=0` → 警告（host 单测需要）；
//! 3. `chip-k5` 但没有启用任何 `provider-*` → 警告（Planned 芯片本无 Provider）；
//! 4. 用 `cargo::rustc-check-cfg` 声明本厂家的 feature cfg。
//!
//! 说明：Cargo 的 feature 在源码里经 `#[cfg(feature = "chip-k1")]` 使用。feature 名带
//! `-` 不能直接做 rustc 自定义 cfg（`--cfg chip-k1` 是非法参数，rustc 只接受标识符键），
//! 所以这里声明的是 `cfg(feature, values(...))`，即 chip-*/provider-* 的 feature 值。

use std::{env, process};

/// 本厂家编入的芯片（顺序即 `CHIPS` 的顺序：k1、k3、k5）。
const CHIPS: &[&str] = &["chip-k1", "chip-k3", "chip-k5"];
/// 本厂家的 Provider 编译开关。
const PROVIDERS: &[&str] = &["provider-llvm", "provider-triton"];
/// 全部 feature：check-cfg 必须一次声明全，未声明的 cfg 会触发 `unexpected_cfgs`。
const FEATURES: &[&str] = &[
    "chip-k1",
    "chip-k3",
    "chip-k5",
    "provider-llvm",
    "provider-triton",
    "hw-perf",
];

/// Cargo 把启用的 feature 暴露成 `CARGO_FEATURE_<UPPER_SNAKE>`。
fn enabled(feature: &str) -> bool {
    let key = format!("CARGO_FEATURE_{}", feature.to_uppercase().replace('-', "_"));
    env::var_os(key).is_some()
}

fn main() {
    // 只有本文件与 RVBENCH_ALLOW_HOST 会影响断言结果；feature 变化由 Cargo 自己追踪。
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=RVBENCH_ALLOW_HOST");

    // 4. check-cfg：先声明，后面任何 cfg 使用都不会触发 unexpected_cfgs。
    let declared = FEATURES
        .iter()
        .map(|feature| format!("\"{feature}\""))
        .collect::<Vec<_>>()
        .join(", ");
    println!("cargo::rustc-check-cfg=cfg(feature, values({declared}))");

    // 1. 至少一个芯片。
    let chips: Vec<&str> = CHIPS
        .iter()
        .copied()
        .filter(|feature| enabled(feature))
        .collect();
    if chips.is_empty() {
        eprintln!(
            "error: no chip-* feature enabled: rvbench-worker-spacemit would support no chip.\n\
             enable at least one of {CHIPS:?}, e.g. --no-default-features --features chip-k3."
        );
        process::exit(1);
    }

    // 2. host 上的 provider-triton 警告：triton 只在板端（riscv64）有意义，host 单测需要它编进来。
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let allow_host = env::var("RVBENCH_ALLOW_HOST").as_deref() == Ok("0");
    if enabled("provider-triton") && target_arch != "riscv64" && !allow_host {
        println!(
            "cargo::warning=provider-triton is enabled on host target {target_arch}: triton is board-only; \
             set RVBENCH_ALLOW_HOST=0 to silence this warning"
        );
    }

    // 3. Planned 芯片 + 零 Provider：不是错误，只提醒配置不会产生任何 runtime。
    if enabled("chip-k5") && !PROVIDERS.iter().any(|provider| enabled(provider)) {
        println!(
            "cargo::warning=chip-k5 (Planned) is enabled but no provider-* feature is: \
             planned chips have no runtime to offer"
        );
    }
}
