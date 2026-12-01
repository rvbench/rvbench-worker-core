#!/bin/sh
# capture-baseline.sh — 采集 K3 基线快照的 HTTP 侧数据。
#
# 用法：
#   ./tools/capture-baseline.sh <worker-base-url> <phase> [outdir]
# 例：
#   ./tools/capture-baseline.sh http://192.168.22.1:18801 k3-phase0-before
#
# 执行位置：
#   必须在能访问参考板 worker 的机器上执行。本仓库的 AI 沙箱没有到板端的网络，
#   在这里跑只会得到 unavailable 占位文件。
#
# 产出（outdir 内）：
#   healthz.json  capabilities.json  metrics.txt  identity.txt
#   adapters.sha256  meta.txt  SHA256SUMS
#
# 说明：
#   - /healthz、/capabilities、/metrics 任一失败都只写占位并继续，退出码仍为 0。
#   - 本脚本不依赖 jq；identity.txt 用 sed 从 JSON 里提取少量标量字段。
#   - Bench.args / samples_ms / median_ms 需要跑真实作业，由执行人另行采集。
#   - adapters 的 sha256 只在本机能访问到源码树时计算；找不到就写 note。

set -eu

usage() {
    printf 'usage: %s <worker-base-url> <phase> [outdir]\n' "$0" >&2
    printf '  e.g. %s http://192.168.22.1:18801 k3-phase0-before\n' "$0" >&2
    exit 1
}

if [ "$#" -lt 2 ]; then
    usage
fi

BASE_URL=$1
PHASE=$2

case "$BASE_URL" in
    http://*|https://*) ;;
    *)
        printf 'error: base url must start with http:// or https://\n' >&2
        usage
        ;;
esac

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT_DIR=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)

if [ "$#" -ge 3 ]; then
    OUT_DIR=$3
else
    OUT_DIR="$ROOT_DIR/baseline/$(date +%Y-%m-%d)-$PHASE"
fi

# 去掉末尾斜杠，避免拼出 //healthz。
while :; do
    case "$BASE_URL" in
        */) BASE_URL=${BASE_URL%/} ;;
        *) break ;;
    esac
done

mkdir -p "$OUT_DIR"
CAPTURED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)

# fetch <path> <outfile>：失败不中断。
fetch() {
    FETCH_PATH=$1
    FETCH_OUT=$2
    if curl -fsS --max-time 10 "$BASE_URL$FETCH_PATH" -o "$OUT_DIR/$FETCH_OUT" 2>/dev/null; then
        printf 'ok   GET %s -> %s\n' "$FETCH_PATH" "$FETCH_OUT"
    else
        printf '# unavailable: GET %s at %s\n' "$FETCH_PATH" "$CAPTURED_AT" > "$OUT_DIR/$FETCH_OUT"
        printf 'warn GET %s failed, placeholder written (continuing)\n' "$FETCH_PATH" >&2
    fi
}

fetch /healthz healthz.json
fetch /capabilities capabilities.json
fetch /metrics metrics.txt

# identity.txt：从 capabilities.json 提取标量字段，便于快速 diff。
{
    printf 'captured_at=%s\n' "$CAPTURED_AT"
    printf 'base_url=%s\n' "$BASE_URL"
    if [ -s "$OUT_DIR/capabilities.json" ]; then
        for FIELD in backend board_id environment_sha256 config_sha256; do
            FIELD_VALUE=$(tr ',' '\n' < "$OUT_DIR/capabilities.json" | sed -n "s/.*\"$FIELD\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p" | sed -n '1p')
            if [ -n "$FIELD_VALUE" ]; then
                printf '%s=%s\n' "$FIELD" "$FIELD_VALUE"
            else
                printf '%s=<missing>\n' "$FIELD"
            fi
        done
    else
        printf 'note=capabilities.json empty; identity fields unavailable\n'
    fi
} > "$OUT_DIR/identity.txt"

# adapters.sha256：仓库根或同级旧仓的 adapters/ 都试一下。
: > "$OUT_DIR/adapters.sha256"
ADAPTER_FOUND=0
for ADAPTER_DIR in "$ROOT_DIR/adapters" "$ROOT_DIR/../rvbench-spacemit-worker/adapters"; do
    if [ -d "$ADAPTER_DIR" ]; then
        for ADAPTER_FILE in native.c triton.py; do
            if [ -f "$ADAPTER_DIR/$ADAPTER_FILE" ]; then
                ( cd "$ADAPTER_DIR/.." && sha256sum "adapters/$ADAPTER_FILE" ) >> "$OUT_DIR/adapters.sha256"
                ADAPTER_FOUND=1
            fi
        done
    fi
    if [ "$ADAPTER_FOUND" -eq 1 ]; then
        break
    fi
done

if [ "$ADAPTER_FOUND" -eq 0 ]; then
    printf '# note: adapters/ not found under %s or %s; capture hashes where the source tree is available\n' \
        "$ROOT_DIR/adapters" "$ROOT_DIR/../rvbench-spacemit-worker/adapters" > "$OUT_DIR/adapters.sha256"
    printf 'warn adapters/ not found, note written (continuing)\n' >&2
fi

# meta.txt：记录采集上下文；比对时这些字段允许变化。
{
    printf 'phase=%s\n' "$PHASE"
    printf 'captured_at=%s\n' "$CAPTURED_AT"
    printf 'base_url=%s\n' "$BASE_URL"
    printf 'host=%s\n' "$(hostname 2>/dev/null || printf 'unknown')"
    printf 'out_dir=%s\n' "$OUT_DIR"
} > "$OUT_DIR/meta.txt"

# SHA256SUMS：覆盖本目录全部产出（不含自身与隐藏文件）。
: > "$OUT_DIR/.SHA256SUMS.tmp"
for SUMMARY_FILE in "$OUT_DIR"/*; do
    if [ -f "$SUMMARY_FILE" ]; then
        SUMMARY_BASE=$(basename "$SUMMARY_FILE")
        case "$SUMMARY_BASE" in
            SHA256SUMS|.*) ;;
            *)
                ( cd "$OUT_DIR" && sha256sum "$SUMMARY_BASE" ) >> "$OUT_DIR/.SHA256SUMS.tmp"
                ;;
        esac
    fi
done
mv "$OUT_DIR/.SHA256SUMS.tmp" "$OUT_DIR/SHA256SUMS"

printf 'baseline written to %s\n' "$OUT_DIR"
