#!/bin/sh
# 厂家 fork 的改动范围检查（PLAN v3 §2.3 / 红线 21）。
#
# 规则：相对 upstream merge-base 的 diff 只允许落在
#   - vendors/<自己>/
#   - .github/workflows/fork-*.yml
# 其它任何路径（crates/**、tools/**、ci/**、根清单、CODEOWNERS）都算越界。
#
# 用法：
#   VENDOR=spacemit tools/check-vendor-scope.sh
#   tools/check-vendor-scope.sh spacemit
#
# 上游 CI 没有 upstream remote 时自动跳过（退出 0）；厂家 fork CI 必跑。
set -eu

cd "$(dirname "$0")/.."

vendor=${1:-${VENDOR:-}}
if [ -z "$vendor" ]; then
    root=$(basename "$(pwd)")
    case "$root" in
        rvbench-worker-*) vendor=${root#rvbench-worker-} ;;
        *) echo "usage: VENDOR=<vendor> $0 [vendor]"; exit 2 ;;
    esac
fi

if ! command -v git >/dev/null 2>&1; then
    echo "skip: git not found"
    exit 0
fi

if ! git remote get-url upstream >/dev/null 2>&1; then
    echo "skip: no 'upstream' remote (upstream CI); fork CI must configure it"
    exit 0
fi

upstream=${UPSTREAM_REF:-upstream/main}
base=$(git merge-base HEAD "$upstream")

files=$(git diff --name-only "$base"..HEAD)

# 1. 白名单之外的任何改动
outside=$(printf '%s\n' "$files" \
    | grep -vE '^(vendors/[^/]+/|\.github/workflows/fork-)' || true)
if [ -n "$outside" ]; then
    echo "vendor scope violation: changes outside vendors/$vendor/ and fork-*.yml" >&2
    printf '%s\n' "$outside" | sed 's/^/  /' >&2
    echo "" >&2
    echo "核心改动必须提上游 PR，合入后再向下 merge（PLAN v3 §2.2 R2/R3）。" >&2
    exit 1
fi

# 2. 动到了别的厂家目录
foreign=$(printf '%s\n' "$files" \
    | grep -E '^vendors/' \
    | grep -vE "^vendors/${vendor}/" || true)
if [ -n "$foreign" ]; then
    echo "vendor scope violation: touched another vendor's directory" >&2
    printf '%s\n' "$foreign" | sed 's/^/  /' >&2
    exit 1
fi

echo "vendor scope ok: $vendor (base $base)"
