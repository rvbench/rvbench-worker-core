#!/bin/sh
# 依赖方向与源码边界的机械检查（PLAN v3 §6.2 / 红线 3、4、5、12、15、16、17）。
#
# 用法：
#   tools/check-boundaries.sh [all|deps|grep|vendor]
#
#   deps    用 `cargo tree` 检查各 crate 的直接依赖（需要 cargo，慢）
#   grep    源码级检查：engine 无厂家名、contract 无 UI、clap 只出现在 cli（不需要 cargo）
#   vendor  厂家目录不反向依赖 engine 内部模块（需要 vendors/*/src/providers 存在）
#   all     以上全部
#
# 退出码：0 通过；1 有违规；2 环境不满足（缺 cargo / 缺目录）。
set -eu

cd "$(dirname "$0")/.."
mode=${1:-all}
fail=0

say() { printf '%s\n' "$*"; }
bad() { say "FAIL: $*"; fail=1; }
ok()  { say "ok:   $*"; }

# 直接依赖集合（去掉版本与路径），不含自身
deps_of() {
    cargo tree -p "$1" --depth 1 --prefix none --no-dedupe 2>/dev/null \
        | sed -E 's/ v[0-9][^ ]*.*$//' \
        | grep -v "^$1\$" \
        | sort -u
}

# 传递依赖集合（含自身）
tree_of() {
    cargo tree -p "$1" --prefix none --no-dedupe 2>/dev/null \
        | sed -E 's/ v[0-9][^ ]*.*$//' \
        | sort -u
}

# 断言：crate 的直接依赖里不出现匹配 pattern 的包
forbid_direct() { # $1 crate, $2 regex, $3 label
    hits=$(deps_of "$1" | grep -E "$2" || true)
    if [ -n "$hits" ]; then
        bad "$3"
        printf '%s\n' "$hits" | sed 's/^/        /'
    else
        ok "$3"
    fi
}

check_deps() {
    command -v cargo >/dev/null 2>&1 || { say "skip: cargo not found"; return 2; }

    # 红线 4：metal 不依赖 wire，也不依赖 web 栈
    forbid_direct rvbench-metal-interface \
        '^(rvbench-worker-contract|rvbench-runtime-interface|rvbench-worker-engine|axum|reqwest|rusqlite|hyper|tokio)' \
        "metal-interface direct deps are wire/web free"

    # runtime-interface 允许 contract + metal；不允许 engine / cli / web 栈
    forbid_direct rvbench-runtime-interface \
        '^(rvbench-worker-engine|rvbench-worker-cli|rvbench-worker-webui|axum|reqwest|rusqlite|hyper)' \
        "runtime-interface direct deps exclude engine/cli/web"

    # 红线 15：contract 不反向依赖
    forbid_direct rvbench-worker-contract \
        '^(rvbench-worker-engine|rvbench-worker-cli|rvbench-worker-webui|rvbench-metal-interface|rvbench-runtime-interface|clap)' \
        "worker-contract direct deps exclude engine/cli/webui/interfaces/clap"

    # 红线 16：webui 只有 axum
    extra=$(deps_of rvbench-worker-webui | grep -vE '^axum$' || true)
    if [ -n "$extra" ]; then
        bad "worker-webui must depend on axum only"
        printf '%s\n' "$extra" | sed 's/^/        /'
    else
        ok "worker-webui depends on axum only"
    fi

    # 红线 3：engine 不得出现任何厂家 crate（直接 + 传递）
    hits=$(tree_of rvbench-worker-engine | grep -E 'spacemit|zhihe|sophgo' || true)
    if [ -n "$hits" ]; then
        bad "engine must not depend on any vendor crate"
        printf '%s\n' "$hits" | sed 's/^/        /'
    else
        ok "engine has no vendor dependency"
    fi

    # 红线 5：厂家只依赖 cli + 自己的 provider + runtime 实现 crate
    #
    # FINAL-2026-12-03 §1.2：可运行组合 = worker-spacemit + runtime-spine-runtime；
    # 厂家通过注入 Box<dyn RuntimeProvider> 使用 runtime 实现，因此允许依赖
    # rvbench-runtime-host（以及未来的 rvbench-runtime-<id> 打包 crate）。
    # 核心语义改动仍必须上游 PR（红线 21）。
    #
    # 1.5.0 / T05：白名单从固定三项（host|core|interface）放宽到整个
    # rvbench-runtime-<id> 命名空间（小写字母/数字/连字符，id 非空），这样
    # rvbench-runtime-triton-host 之类的 runtime 实现 crate 可以直接被 vendor 依赖，
    # 不必再为每个新 runtime 改一次本脚本。命名空间外（rvbench-worker-* 等）不变。
    for manifest in vendors/*/Cargo.toml; do
        [ -f "$manifest" ] || continue
        vendor=$(basename "$(dirname "$manifest")")
        [ "$vendor" = "_template" ] && continue
        extra=$(sed -n '/^\[dependencies\]/,/^\[/p' "$manifest" \
            | grep -E '^[a-zA-Z0-9_-]+ *=' \
            | sed -E 's/ *=.*$//' \
            | grep -vE '^rvbench-worker-cli$' \
            | grep -vE '^rvbench-runtime-(host|core|interface|[a-z0-9][a-z0-9-]*)$' || true)
        # 厂家自己的 provider crate 允许；当前命名约定是 rvbench-<vendor>-runtime
        extra=$(printf '%s\n' "$extra" | grep -vE "^rvbench-${vendor}-" || true)
        extra=$(printf '%s\n' "$extra" | grep -v '^$' || true)
        if [ -n "$extra" ]; then
            bad "vendors/$vendor may only depend on worker-cli (+ its own provider / runtime impl crate)"
            printf '%s\n' "$extra" | sed 's/^/        /'
        else
            ok "vendors/$vendor dependency edge is cli + runtime impl only"
        fi
    done
}

# 只在非注释行里搜索：文档里解释"这里不用 X"不算违规。
code_grep() { # $1 regex, $2 path
    grep -rnE "$1" "$2" 2>/dev/null | grep -vE '^[^:]+:[0-9]+: *//' || true
}

check_grep() {
    # 红线 3：engine 源码里不出现厂家名（大小写不敏感）
    hits=$(code_grep '[Ss]pacemit|[Zz]hihe|[Ss]ophgo' crates/worker-engine/src)
    if [ -n "$hits" ]; then
        bad "engine source mentions a vendor"
        printf '%s\n' "$hits" | sed 's/^/        /' | head -20
    else
        ok "engine source has no vendor name"
    fi

    # 红线 16：webui 不碰数据
    hits=$(code_grep 'rusqlite|Store|Console|metrics|rvbench_worker_contract' crates/worker-webui/src)
    if [ -n "$hits" ]; then
        bad "webui touches data layer"
        printf '%s\n' "$hits" | sed 's/^/        /' | head -20
    else
        ok "webui serves static assets only"
    fi

    # 红线 17：clap 只在 worker-cli
    hits=$(grep -rlE '^clap *=' crates/*/Cargo.toml vendors/*/Cargo.toml 2>/dev/null \
        | grep -vE '^crates/worker-cli/Cargo.toml$' || true)
    if [ -n "$hits" ]; then
        bad "clap may only appear in crates/worker-cli"
        printf '%s\n' "$hits" | sed 's/^/        /'
    else
        ok "clap is confined to worker-cli"
    fi

    # 红线 15：contract 不引入 UI 资源
    hits=$(code_grep 'CONSOLE_HTML|webui/' crates/worker-contract/src)
    if [ -n "$hits" ]; then
        bad "contract still owns UI assets"
        printf '%s\n' "$hits" | sed 's/^/        /' | head -20
    else
        ok "contract has no UI asset"
    fi
}

check_vendor() {
    # 红线 12：厂家 provider 不反向依赖 engine 内部模块
    hits=$(grep -rnE 'engine::(executor|control|http|pipeline)' vendors/*/src 2>/dev/null || true)
    if [ -n "$hits" ]; then
        bad "vendor providers must not reach into engine internals"
        printf '%s\n' "$hits" | sed 's/^/        /'
    else
        ok "vendor providers do not reach into engine internals"
    fi

    # 红线：厂家目录不出现第二套 flag 注册表（Phase 5 起生效）
    hits=$(grep -rn 'FlagSpec' vendors/*/src 2>/dev/null || true)
    if [ -n "$hits" ]; then
        bad "vendor must not define its own flag registry"
        printf '%s\n' "$hits" | sed 's/^/        /'
    else
        ok "no vendor-local flag registry"
    fi
}

case "$mode" in
    all)    check_grep; check_vendor; check_deps || true ;;
    deps)   check_deps || true ;;
    grep)   check_grep ;;
    vendor) check_vendor ;;
    *)      say "usage: $0 [all|deps|grep|vendor]"; exit 2 ;;
esac

if [ "$fail" -ne 0 ]; then
    say ""
    say "boundary check failed"
    exit 1
fi
say ""
say "boundary check passed ($mode)"
