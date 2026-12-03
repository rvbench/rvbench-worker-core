#!/bin/sh
# W95 · 新 worker 端到端 smoke（本地 host 或 K3 板内原生构建）。
#
# 用法：
#   tools/e2e-smoke.sh local                  # 本机 aarch64 host：构建 + 18802 起实例 + 跑一个 add 作业
#   tools/e2e-smoke.sh board [PORT] [OUTDIR]  # K3 板内原生构建 + 18802 起临时实例 + 跑一个 add 作业
#
# 约束（PLAN §18.3）：
#   - 板端用**板内原生构建**，不做交叉编译；
#   - 不动生产 worker 与 /opt/rvbench-v2；旧 worker 已 stop+disable，18801 空闲，候选实例用 18802；
#   - 板端产物与日志全在 /tmp/dsh-e2e-* 下，结束即清理（保留 OUTDIR 里的摘要）。
#
# 退出码：0 全绿；1 有步骤失败；2 用法/环境不满足。
#
# R02 起 worker-core 不再携带具体 runtime 实现（FINAL §1.1/§1.6）：local/board 冒烟
# 依赖的 llvm provider 已迁移到 runtime-spine-runtime 的 runtime-host。**新链路见
# runtime-spine-runtime 的 L2 验证与 worker-spacemit R09（K3 板端）**；本脚本在
# worker-core 里对 local/board 模式直接 SKIP（退出 0），不留下会误报的 CI 路径。
# run-on-board 子命令结构保留给 fork（R05/R09）复用。
set -eu

MODE=${1:-local}
PORT=${2:-18802}
cd "$(dirname "$0")/.."
REPO=$(pwd)
STAMP=$(date +%Y%m%d-%H%M%S)

BOARD_HOST=${BOARD_HOST:-rvbench-c4y-worker-k3-32g}

say()  { printf '%s\n' "$*"; }
step() { printf '\n=== %s ===\n' "$*"; }
die()  { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

need() { command -v "$1" >/dev/null 2>&1 || die "缺少命令 $1"; }

# 生成新格式配置（board.chip；manager:null 直连；独立 data_dir）。
write_config() { # $1 = 输出路径, $2 = data_dir, $3 = listen, $4 = url, $5 = worker_id, $6 = ai_thread
    cat > "$1" <<EOF
{
  "listen": "$3",
  "url": "$4",
  "worker_id": "$5",
  "board_id": "K3-1-32G",
  "data_dir": "$2",
  "kinds": ["func", "correctness", "performance"],
  "delivery": "pull",
  "manager": null,
  "board": {
    "chip": "spacemit-k3",
    "ai_thread": $6
  },
  "hw": {
    "enabled": true,
    "samples": 3,
    "repeat_above_ms": 5000,
    "budget_ms": 120000,
    "timeout_secs": 300
  },
  "llvm": {
    "cc": "gcc"
  }
}
EOF
}

JOB_BODY=${E2E_JOB_BODY:-'{"backend":"k3","runtime":"llvm","kind":"performance","op":"add","shape":[4096],"dtype":"float32","seed":42,"warmup":3,"repetitions":10,"timeout_secs":180}'}

run_smoke() { # $1 = 输出目录, $2 = 二进制, $3 = config, $4 = job body JSON
    OUT=$1
    BIN=$2
    CONFIG=$3
    mkdir -p "$OUT"
    say "output: $OUT"

    step "1. 启动候选实例（端口 $PORT，manager:null）"
    ( "$BIN" run --config "$CONFIG" >"$OUT/worker.log" 2>&1 & echo $! >"$OUT/worker.pid" )
    PID=$(cat "$OUT/worker.pid")
    say "pid=$PID log=$OUT/worker.log"
    STOP="kill -TERM $PID 2>/dev/null || true"
    trap "$STOP; exit 1" INT TERM

    step "2. GET /healthz"
    ok=0
    for _ in $(seq 1 120); do
        if curl -fsS "http://127.0.0.1:$PORT/healthz" -o "$OUT/healthz.json" 2>/dev/null; then ok=1; break; fi
        if ! kill -0 "$PID" 2>/dev/null; then
            say "worker 进程已退出，日志尾部："; tail -40 "$OUT/worker.log" || true
            die "worker 启动失败"
        fi
        sleep 0.5
    done
    [ "$ok" = 1 ] || { tail -40 "$OUT/worker.log" || true; die "healthz 超时"; }
    say "ok: $(cat "$OUT/healthz.json")"

    step "3. GET /capabilities"
    curl -fsS "http://127.0.0.1:$PORT/capabilities" -o "$OUT/capabilities.json"
    python3 - "$OUT/capabilities.json" <<'PY'
import json,sys
c=json.load(open(sys.argv[1]))
assert c.get("backend")=="k3", f"backend != k3: {c.get('backend')}"
assert c.get("board_id"), "board_id missing"
rs=c.get("runtimes") or []
assert rs, "runtimes[] empty"
ids=[r.get("id") for r in rs]
print("backend =", c["backend"])
print("board_id =", c["board_id"])
print("runtimes =", ids)
assert "llvm" in ids, f"llvm runtime missing: {ids}"
PY

    step "4. POST /jobs（native-c add performance）"
    # contract 的提交体是 WorkerSubmission：{"request": <JobRequest>}
    SUBMIT_BODY=$(python3 -c 'import json,sys;print(json.dumps({"request": json.loads(sys.argv[1])}))' "$JOB_BODY")
    curl -fsS -X POST "http://127.0.0.1:$PORT/jobs" \
        -H 'content-type: application/json' -d "$SUBMIT_BODY" -o "$OUT/job-submitted.json"
    JOB=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["job_id"])' "$OUT/job-submitted.json")
    say "job_id=$JOB"
    say "等待终态（最多 300s）..."
    for _ in $(seq 1 60); do
        curl -fsS "http://127.0.0.1:$PORT/jobs/$JOB?wait=5" -o "$OUT/job.json"
        STATE=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["state"])' "$OUT/job.json")
        say "  state=$STATE"
        case "$STATE" in
            queued|running) sleep 1 ;;
            *) break ;;
        esac
    done

    step "5. 校验作业结果"
    python3 - "$OUT/job.json" <<'PY'
import json,statistics,sys
j=json.load(open(sys.argv[1]))
assert j["state"]=="done", f"state={j['state']} error={j.get('error')}"
e=j.get("evaluation") or {}
d=e.get("details") or {}
assert d.get("correct") is True, f"correct={d.get('correct')}"
samples=[s for s in (d.get("samples_ms") or []) if isinstance(s,(int,float))]
assert samples, "samples_ms missing"
print("state    =", j["state"])
print("correct  =", d["correct"])
print("samples  =", [round(s,4) for s in samples])
print("median_ms=", round(statistics.median(samples),4))
hw=j.get("evaluation",{}).get("hardware")
reason=(d.get("hardware_reason") or "")
print("hardware =", "collected" if hw else f"not collected ({reason or 'n/a'})")
PY

    step "6. 停止候选实例"
    kill -TERM "$PID" 2>/dev/null || true
    for _ in $(seq 1 20); do kill -0 "$PID" 2>/dev/null || break; sleep 0.25; done
    kill -KILL "$PID" 2>/dev/null || true
    trap - INT TERM
    say "已停止 pid=$PID"
}

case "$MODE" in
local)
    say "SKIP: worker-core 不携带 llvm provider（FINAL §1.1/§1.6）。"
    say "新链路：runtime-spine-runtime L2（host 构建/执行）；K3 板端见 worker-spacemit R09。"
    exit 0
    ;;
board)
    say "SKIP: worker-core 不携带 llvm provider（FINAL §1.1/§1.6）。"
    say "新链路：runtime-spine-runtime L2（host 构建/执行）；K3 板端见 worker-spacemit R09。"
    exit 0
    ;;
legacy-local)
    need cargo; need curl; need python3
    step "构建（host 原生）"
    cargo build -p rvbench-worker-spacemit
    OUT=$REPO/target/e2e-smoke-local-$STAMP
    DATA=$OUT/worker-data
    mkdir -p "$DATA"
    write_config "$OUT/config.json" "$DATA" "127.0.0.1:$PORT" "http://127.0.0.1:$PORT" "rvbench-worker-k3-1-e2e" false
    run_smoke "$OUT" "$REPO/target/debug/rvbench-worker-spacemit" "$OUT/config.json" "$JOB_BODY"
    say ""
    say "PASS: local e2e（产物在 $OUT）"
    ;;
legacy-board)
    need ssh; need tar; need split
    # 本环境（Tailscale）上 ssh 单次 stdin 超过 ~400KB 会卡死，所以：
    #   1) 源码先打成本地 tar.gz，只排除 target/.git（--exclude 必须写 'target'，写 './target' 匹配不到）；
    #   2) 按 256KB 分块用独立的 ssh 会话 append 到板端文件，再在板端解包；
    #   3) 产物回收同理（产物很小，一次 cat 即可）。
    SSH_OPTS="-o BatchMode=yes -o ConnectTimeout=15"
    REMOTE=/tmp/dsh-e2e-$STAMP
    TARBALL=/tmp/dsh-e2e-$STAMP.tgz
    step "0. 打包源码（排除 target/.git）并分块同步到板（$BOARD_HOST:$REMOTE）"
    if [ "${E2E_SOURCE:-worktree}" = "head" ]; then
        # 可复现：只打已提交的 HEAD（不含其他并行 agent 的在飞改动）
        git archive --format=tar.gz -o "$TARBALL" HEAD
    else
        tar czf "$TARBALL" --exclude='target' --exclude='.git' .
    fi
    say "源码包: $(wc -c <"$TARBALL") bytes (source=${E2E_SOURCE:-worktree})"
    ssh -n $SSH_OPTS "$BOARD_HOST" "rm -rf $REMOTE $REMOTE.tgz && mkdir -p $REMOTE"
    split -b 262144 "$TARBALL" "/tmp/dsh-e2e-$STAMP.part."
    parts=0
    for part in "/tmp/dsh-e2e-$STAMP.part."*; do
        ssh $SSH_OPTS "$BOARD_HOST" "cat >> $REMOTE.tgz" < "$part" || die "分块上传失败: $part"
        parts=$((parts + 1))
    done
    rm -f "/tmp/dsh-e2e-$STAMP.part."* "$TARBALL"
    say "已上传 $parts 块"
    ssh -n $SSH_OPTS "$BOARD_HOST" "set -e; tar xzf $REMOTE.tgz -C $REMOTE && rm -f $REMOTE.tgz && echo EXTRACTED"
    step "1. 板内原生构建（不是交叉编译）"
    ssh -n $SSH_OPTS "$BOARD_HOST" "set -e
        export PATH=\$HOME/.cargo/bin:\$PATH
        cd $REMOTE
        cargo build -p rvbench-worker-spacemit
        mkdir -p $REMOTE/out $REMOTE/worker-data
    "
    step "2. 写新格式配置"
    write_config /tmp/dsh-e2e-config-$STAMP.json "$REMOTE/worker-data" "0.0.0.0:$PORT" "http://rvbench-worker-k3-1-32g:$PORT" "rvbench-worker-k3-1-e2e" true
    ssh $SSH_OPTS "$BOARD_HOST" "cat > $REMOTE/config.json" < /tmp/dsh-e2e-config-$STAMP.json
    step "3. 在板上跑 smoke"
    ssh -n $SSH_OPTS "$BOARD_HOST" "set -e
        export PATH=\$HOME/.cargo/bin:\$PATH
        cd $REMOTE
        E2E_JOB_BODY='$JOB_BODY' sh tools/e2e-smoke.sh run-on-board $PORT
    " 2>&1 | tee "$REPO/target/e2e-board-$STAMP.log"
    step "4. 拉回产物并清理板端"
    OUT=$REPO/target/e2e-smoke-board-$STAMP
    mkdir -p "$OUT"
    ssh -n $SSH_OPTS "$BOARD_HOST" "tar czf - -C $REMOTE out" > "$OUT/out.tgz"
    tar xzf "$OUT/out.tgz" -C "$OUT" && rm -f "$OUT/out.tgz"
    ssh -n $SSH_OPTS "$BOARD_HOST" "rm -rf $REMOTE" || true
    rm -f /tmp/dsh-e2e-config-$STAMP.json
    say "PASS: board e2e（产物在 $OUT）"
    ;;
run-on-board)
    # 板内子命令：由 board 模式通过 ssh 调用；复用本脚本的 run_smoke。
    need curl; need python3
    [ -x "target/debug/rvbench-worker-spacemit" ] || die "二进制不存在：target/debug/rvbench-worker-spacemit"
    mkdir -p out
    run_smoke "$(pwd)/out" "$(pwd)/target/debug/rvbench-worker-spacemit" "$(pwd)/config.json" "$JOB_BODY"
    ;;
*)
    say "usage: $0 [local|board] [PORT]"
    exit 2
    ;;
esac