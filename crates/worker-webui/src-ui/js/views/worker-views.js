/* ===== views/worker-views.js (standalone worker views + shared /ops/flags + Phase 4 report/logs tabs) ===== */
(function(){
  const esc = RV.esc;
  let draftFromRerun = null;

  const FAILURE_HINTS = {
    "build-failed": "编译或构建失败：查看 build 日志中的编译器报错与行号。",
    "static-check-failed": "静态检查未通过：检查入口符号、ABI 签名或环境路径隔离约束。",
    "run-failed": "算子运行期崩溃或非零退出：查看 smoke/measure/observe stderr 日志。",
    "measurement-invalid": "计时样本无效或采样异常：检查算子是否正确返回输出且耗时稳定。",
    "timeout": "执行超时：调大 timeout_secs（Triton 首次 JIT 建议 >= 300s）或缩小 shape/repetitions。",
    "protocol-mismatch": "运行时协议不匹配：确认 worker 与 runtime-core 版本一致。",
    "env-missing": "未注册默认环境：请在节点上使用 xtask env register 注册对应 runtime 环境。",
    "digest-mismatch": "环境摘要漂移：请重新核对或注册 env.json。",
    "toolchain-unavailable": "工具链不可用：检查 gcc/python/triton 路径与权限。"
  };

  function sampleSource(runtimeId, op){
    if (runtimeId === "triton") {
      if (op === "mm") {
        return [
          "import triton",
          "import triton.language as tl",
          "import torch",
          "",
          "@triton.jit",
          "def mm_kernel(a_ptr, b_ptr, c_ptr, M, N, K, stride_am, stride_ak, stride_bk, stride_bn, stride_cm, stride_cn, BM: tl.constexpr, BN: tl.constexpr, BK: tl.constexpr):",
          "    pid_m = tl.program_id(0)",
          "    pid_n = tl.program_id(1)",
          "    offs_m = pid_m * BM + tl.arange(0, BM)",
          "    offs_n = pid_n * BN + tl.arange(0, BN)",
          "    offs_k = tl.arange(0, BK)",
          "    acc = tl.zeros((BM, BN), dtype=tl.float32)",
          "    for k in range(0, K, BK):",
          "        a = tl.load(a_ptr + offs_m[:, None] * stride_am + (k + offs_k[None, :]) * stride_ak, mask=(offs_m[:, None] < M) & (k + offs_k[None, :] < K), other=0.0)",
          "        b = tl.load(b_ptr + (k + offs_k[:, None]) * stride_bk + offs_n[None, :] * stride_bn, mask=(k + offs_k[:, None] < K) & (offs_n[None, :] < N), other=0.0)",
          "        acc += tl.dot(a, b)",
          "    tl.store(c_ptr + offs_m[:, None] * stride_cm + offs_n[None, :] * stride_cn, acc.to(c_ptr.dtype.element_ty), mask=(offs_m[:, None] < M) & (offs_n[None, :] < N))",
          "",
          "def candidate(a, b):",
          "    M, K = a.shape",
          "    _, N = b.shape",
          "    c = torch.empty((M, N), device=a.device, dtype=a.dtype)",
          "    grid = (triton.cdiv(M, 32), triton.cdiv(N, 32))",
          "    mm_kernel[grid](a, b, c, M, N, K, a.stride(0), a.stride(1), b.stride(0), b.stride(1), c.stride(0), c.stride(1), BM=32, BN=32, BK=32)",
          "    return c"
        ].join("\n");
      }
      return [
        "import triton",
        "import triton.language as tl",
        "import torch",
        "",
        "@triton.jit",
        "def add_kernel(x_ptr, y_ptr, out_ptr, n_elements, BLOCK: tl.constexpr):",
        "    pid = tl.program_id(0)",
        "    offs = pid * BLOCK + tl.arange(0, BLOCK)",
        "    mask = offs < n_elements",
        "    x = tl.load(x_ptr + offs, mask=mask)",
        "    y = tl.load(y_ptr + offs, mask=mask)",
        "    tl.store(out_ptr + offs, x + y, mask=mask)",
        "",
        "def candidate(a, b):",
        "    out = torch.empty_like(a)",
        "    n = a.numel()",
        "    grid = (triton.cdiv(n, 1024),)",
        "    add_kernel[grid](a, b, out, n, BLOCK=1024)",
        "    return out"
      ].join("\n");
    }
    return [
      "#include <stddef.h>",
      "",
      "void candidate(const float *a, const float *b, float *out, int n) {",
      "    for (int i = 0; i < n; ++i) {",
      "        out[i] = a[i] + b[i];",
      "    }",
      "}"
    ].join("\n");
  }

  function inferSourceKind(filename, runtimeObj){
    const lower = String(filename || "").toLowerCase();
    const allowed = (runtimeObj && Array.isArray(runtimeObj.source_kinds)) ? runtimeObj.source_kinds : [];
    if (lower.endsWith(".c") || lower.endsWith(".cc") || lower.endsWith(".cpp")) return allowed.includes("c") ? "c" : (allowed[0] || "c");
    if (lower.endsWith(".mlir")) return allowed.includes("mlir") ? "mlir" : (allowed[0] || "mlir");
    if (lower.endsWith(".py")) {
      if (allowed.includes("triton")) return "triton";
      if (allowed.includes("python")) return "python";
    }
    return allowed[0] || "c";
  }

  function buildRvbCommand(req){
    const ext = req.source_kind === "c" ? "candidate.c" : (req.source_kind === "mlir" ? "candidate.mlir" : "candidate.py");
    const parts = ["rvb", "run", ext];
    if (req.runtime) parts.push("--runtime", req.runtime);
    if (req.backend) parts.push("--backend", req.backend);
    if (req.op) parts.push("--op", req.op);
    if (Array.isArray(req.shape) && req.shape.length) parts.push("--shape", req.shape.join(","));
    if (req.dtype) parts.push("--dtype", req.dtype);
    if (req.kind) parts.push("--kind", req.kind);
    if (req.source_kind) parts.push("--source-kind", req.source_kind);
    if (req.entry && req.entry !== "candidate") parts.push("--entry", req.entry);
    if (req.warmup != null) parts.push("--warmup", String(req.warmup));
    if (req.repetitions != null) parts.push("--rep", String(req.repetitions));
    if (req.timeout_secs != null) parts.push("--timeout-secs", String(req.timeout_secs));
    const attrs = req.attributes || {};
    if (attrs.lane) parts.push("--lane", String(attrs.lane));
    Object.keys(attrs).forEach(k => {
      if (k !== "lane" && k !== "roi_trace" && attrs[k] != null && attrs[k] !== "") parts.push("--attr", k + "=" + attrs[k]);
    });
    if (attrs.roi_trace === true || req.roi_trace === true) parts.push("--roi-trace");
    parts.push("--wait");
    return parts.join(" ");
  }

  // ==================== 1. Worker /status ====================
  async function renderWorkerStatus(el){
    const [caps, sum, jobs] = await Promise.all([
      RV.load("capabilities"),
      RV.load("summary"),
      RV.load("jobs")
    ]);
    if (!caps) {
      el.innerHTML = '<div class="page">' + RV.errorState("无法读取 /capabilities，请确认 worker 进程运行正常。") + "</div>";
      return;
    }
    const h = RV.state.health || {};
    const env = caps.environment || {};
    const hw = caps.hw_metrics || env.hw_metrics || {};
    const runtimes = Array.isArray(caps.runtimes) ? caps.runtimes : [];
    const jobList = Array.isArray(jobs) ? jobs : [];
    const activeCount = jobList.filter(j => j.state === "queued" || j.state === "running").length;
    const doneCount = jobList.filter(j => j.state === "done").length;
    const failCount = jobList.filter(j => j.state === "failed" || j.state === "timeout").length;

    const gov = env.cpufreq_governor || hw.cpufreq_governor || null;
    const govWarn = gov && gov !== "performance"
      ? '<div class="vw-alert warn" style="margin-top:10px">检测到 CPU 调频策略为 <code>' + esc(gov) + '</code>（非 <code>performance</code>），测速可能出现频率波动。</div>'
      : "";

    const physClusters = Array.isArray(hw.physical_clusters) ? hw.physical_clusters
      : (Array.isArray(env.physical_clusters) ? env.physical_clusters : []);
    const physHtml = physClusters.length
      ? '<div class="vw-phys-row" style="margin-top:10px">' + physClusters.map(c =>
          '<span class="vw-phys-pill">' + esc(c.id) + (c.core_arch ? " (" + esc(c.core_arch) + ")" : "") + " · cpu " + esc(c.cpus) + "</span>"
        ).join("") + "</div>"
      : "";

    const nodeCard = RV.card({
      title: "独立 Worker 节点概览",
      sub: (caps.worker_id || "") + " · " + (caps.board_id || ""),
      actions: '<button class="btn" type="button" data-go="/submit">提交任务</button> <button class="btn" type="button" data-refresh>刷新</button>',
      body: '<div class="vw-kv-grid">'
        + '<div class="vw-kv"><span class="k">Worker ID</span><span class="v">' + esc(caps.worker_id || "—") + "</span></div>"
        + '<div class="vw-kv"><span class="k">Board ID</span><span class="v">' + esc(caps.board_id || "—") + "</span></div>"
        + '<div class="vw-kv"><span class="k">Backend</span><span class="v">' + esc(caps.backend || "—") + "</span></div>"
        + '<div class="vw-kv"><span class="k">Protocol Version</span><span class="v">' + esc(h.protocol_version || caps.protocol_version || "—") + "</span></div>"
        + '<div class="vw-kv"><span class="k">Capacity / Threads</span><span class="v">' + esc(String(caps.capacity || 1)) + " / " + esc(String((env.worker && env.worker.threads) || env.threads || "—")) + "</span></div>"
        + '<div class="vw-kv"><span class="k">Healthz RTT</span><span class="v">' + (RV.state.healthRttMs != null ? esc(RV.state.healthRttMs + " ms") : "—") + "</span></div>"
        + '<div class="vw-kv"><span class="k">Execution Backend / SoC</span><span class="v">' + esc(env.execution_backend || "silicon") + (env.soc ? " · " + esc(env.soc) : "") + "</span></div>"
        + '<div class="vw-kv"><span class="k">ISA / VLEN</span><span class="v">' + esc(env.isa || "—") + (env.vlen_bits ? " · " + esc(env.vlen_bits + "b") : "") + "</span></div>"
        + "</div>" + physHtml + govWarn
    });

    const rtCards = runtimes.length ? runtimes.map(rt => {
      const ready = rt.ready === true;
      const ops = Array.isArray(rt.ops) ? rt.ops : [];
      const dtypes = Array.isArray(rt.dtypes) ? rt.dtypes : [];
      const kinds = Array.isArray(rt.kinds) ? rt.kinds : (Array.isArray(caps.kinds) ? caps.kinds : []);
      const sk = Array.isArray(rt.source_kinds) ? rt.source_kinds : [];
      const reasonHtml = !ready
        ? '<div class="vw-alert warn"><b>不可用原因：</b>' + esc(rt.reason || "runtime not ready")
          + (FAILURE_HINTS[rt.reason] ? "<br>" + esc(FAILURE_HINTS[rt.reason]) : "") + "</div>"
        : "";
      return '<article class="vw-rt-card' + (ready ? "" : " not-ready") + '">'
        + '<div class="vw-rt-hd"><span class="vw-rt-title">' + esc(rt.id) + "@" + esc(rt.version || "?") + "</span>"
        + "<div>" + RV.badge(rt.status || "stable", "muted") + " " + RV.badge(ready ? "ready" : "not-ready", ready ? "ok" : "warn") + "</div></div>"
        + reasonHtml
        + '<div><small class="muted">Source Kinds:</small> <span class="vw-chips">' + sk.map(x => '<span class="vw-chip">' + esc(x) + "</span>").join("") + "</span></div>"
        + '<div><small class="muted">Dtypes:</small> <span class="vw-chips">' + dtypes.map(x => '<span class="vw-chip">' + esc(x) + "</span>").join("") + "</span></div>"
        + '<div><small class="muted">Kinds:</small> <span class="vw-chips">' + kinds.map(x => '<span class="vw-chip">' + esc(x) + "</span>").join("") + "</span></div>"
        + '<div><small class="muted">Ops (' + ops.length + '):</small> <span class="vw-chips">' + ops.slice(0, 14).map(x => '<span class="vw-chip">' + esc(x) + "</span>").join("") + (ops.length > 14 ? '<span class="vw-chip">+' + (ops.length - 14) + "</span>" : "") + "</span></div>"
        + "</article>";
    }).join("") : '<div class="muted">此节点未声明任何 runtime。</div>';

    const rtCard = RV.card({
      title: "Runtime 健康矩阵",
      sub: "实时读取 /capabilities.runtimes[]",
      body: '<div class="vw-grid-2">' + rtCards + "</div>"
    });

    const queueCard = RV.card({
      title: "本地队列与近期任务",
      sub: "进行中 " + activeCount + " · 完成 " + doneCount + " · 失败/超时 " + failCount + (sum && Array.isArray(sum.counts) ? " · 总计 " + sum.counts.reduce((acc, c) => acc + (Number(c.count) || 0), 0) : (sum && sum.jobs ? " · 总计 " + sum.jobs.total : "")),
      actions: '<button class="btn" type="button" data-go="/results">全部任务</button>',
      body: jobList.length ? '<div class="tblwrap"><table class="tbl"><thead><tr><th>Job ID</th><th>Runtime</th><th>算子</th><th>类型</th><th>状态</th><th>提交时间</th></tr></thead><tbody>'
        + jobList.slice(0, 8).map(j => {
            const req = j.request || {};
            return '<tr style="cursor:pointer" data-open-job="' + esc(j.job_id) + '">'
              + '<td class="mono">' + esc(String(j.job_id || "").slice(0, 12)) + "</td>"
              + '<td class="mono">' + esc(req.runtime || "—") + "</td>"
              + '<td class="mono">' + esc(req.op || "—") + " " + esc(req.dtype || "") + "</td>"
              + "<td>" + esc(RV.kindLabel(req.kind)) + "</td>"
              + "<td>" + RV.stateBadge(j.state) + "</td>"
              + '<td class="muted">' + esc(RV.rel ? RV.rel(j.submitted_at) : (j.submitted_at || "")) + "</td></tr>";
          }).join("") + "</tbody></table></div>"
        : '<div class="muted">暂无任务，可点击右上角「提交任务」快速验证。</div>'
    });

    el.innerHTML = '<div class="page" style="display:flex;flex-direction:column;gap:16px">' + nodeCard + rtCard + queueCard + "</div>";
    el.querySelectorAll("[data-open-job]").forEach(tr => {
      tr.onclick = () => RV.go("/results?job=" + encodeURIComponent(tr.dataset.openJob));
    });
  }

  // ==================== 2. Worker /submit (1.5.0 /capabilities driven) ====================
  async function renderWorkerSubmit(el){
    const caps = await RV.load("capabilities");
    if (!caps) {
      el.innerHTML = '<div class="page">' + RV.errorState("无法获取 /capabilities，无法构造提交表单。") + "</div>";
      return;
    }
    const runtimes = Array.isArray(caps.runtimes) ? caps.runtimes : [];
    const readyRuntimes = runtimes.filter(r => r.ready === true);
    const contexts = Array.isArray(caps.contexts) ? caps.contexts : [];
    const defaultRt = (draftFromRerun && readyRuntimes.find(r => r.id === draftFromRerun.runtime))
      || readyRuntimes[0] || runtimes[0] || null;

    const formState = {
      backend: caps.backend || "",
      runtime: (draftFromRerun && draftFromRerun.runtime) || (defaultRt && defaultRt.id) || "",
      kind: (draftFromRerun && draftFromRerun.kind) || "correctness",
      op: (draftFromRerun && draftFromRerun.op) || (defaultRt && defaultRt.ops && defaultRt.ops[0]) || "add",
      dtype: (draftFromRerun && draftFromRerun.dtype) || (defaultRt && defaultRt.dtypes && defaultRt.dtypes[0]) || "float32",
      shape: (draftFromRerun && Array.isArray(draftFromRerun.shape)) ? draftFromRerun.shape.join(",") : "1024",
      source_kind: (draftFromRerun && draftFromRerun.source_kind) || (defaultRt && defaultRt.source_kinds && defaultRt.source_kinds[0]) || "c",
      entry: (draftFromRerun && draftFromRerun.entry) || "candidate",
      seed: (draftFromRerun && draftFromRerun.seed != null) ? draftFromRerun.seed : 42,
      warmup: (draftFromRerun && draftFromRerun.warmup != null) ? draftFromRerun.warmup : 2,
      repetitions: (draftFromRerun && draftFromRerun.repetitions != null) ? draftFromRerun.repetitions : 10,
      timeout_secs: (draftFromRerun && draftFromRerun.timeout_secs != null) ? draftFromRerun.timeout_secs : (defaultRt && defaultRt.id === "triton" ? 600 : 180),
      lane: (draftFromRerun && draftFromRerun.attributes && draftFromRerun.attributes.lane) || (contexts[0] && contexts[0].id) || "",
      memory_tier: (draftFromRerun && draftFromRerun.attributes && draftFromRerun.attributes.memory_tier) || "",
      buffer_alignment_bytes: (draftFromRerun && draftFromRerun.attributes && draftFromRerun.attributes.buffer_alignment_bytes) || "",
      data_cache_policy: (draftFromRerun && draftFromRerun.attributes && draftFromRerun.attributes.data_cache_policy) || "",
      roi_trace: !!(draftFromRerun && ((draftFromRerun.attributes && draftFromRerun.attributes.roi_trace) || draftFromRerun.roi_trace)),
      source: (draftFromRerun && draftFromRerun.source) || (defaultRt ? sampleSource(defaultRt.id, "add") : "")
    };
    draftFromRerun = null;

    function currentRt(){ return runtimes.find(r => r.id === formState.runtime) || null; }

    function buildRequest(){
      const shape = String(formState.shape || "").split(",").map(s => Number(s.trim())).filter(n => Number.isInteger(n) && n > 0);
      const req = {
        backend: formState.backend,
        runtime: formState.runtime,
        kind: formState.kind,
        op: formState.op,
        shape,
        dtype: formState.dtype,
        seed: (formState.seed !== "" && Number.isFinite(Number(formState.seed))) ? Number(formState.seed) : 42,
        warmup: (formState.warmup !== "" && Number.isFinite(Number(formState.warmup))) ? Number(formState.warmup) : 0,
        repetitions: Number(formState.repetitions) || 1,
        timeout_secs: Number(formState.timeout_secs) || 180,
        source_kind: formState.source_kind,
        entry: formState.entry || "candidate",
        source: formState.source
      };
      const attrs = {};
      if (formState.lane) attrs.lane = formState.lane;
      if (formState.memory_tier) attrs.memory_tier = formState.memory_tier;
      if (formState.buffer_alignment_bytes) attrs.buffer_alignment_bytes = formState.buffer_alignment_bytes;
      if (formState.data_cache_policy) attrs.data_cache_policy = formState.data_cache_policy;
      if (formState.roi_trace) attrs.roi_trace = true;
      if (Object.keys(attrs).length) req.attributes = attrs;
      return req;
    }

    function validateLocal(req){
      const errs = [], warns = [];
      const rt = currentRt();
      if (!req.runtime) errs.push("必须选择 runtime");
      else if (rt && rt.ready !== true) errs.push("所选 runtime 未就绪：" + (rt.reason || "not ready"));
      if (!req.shape.length) errs.push("shape 必须为逗号分隔的正整数，如 1024 或 15,160,1024");
      if (req.op === "mm" && req.shape.length !== 2 && req.shape.length !== 3) errs.push("mm 算子要求 rank 2 [M,K] 或 rank 3 [M,K,N]");
      if (req.op === "mv" && req.shape.length !== 2) errs.push("mv 算子要求 rank 2");
      if (req.op === "conv2d" && req.shape.length !== 4) errs.push("conv2d 算子要求 4 维 NCHW");
      if (!req.source || !req.source.trim()) errs.push("候选源码不能为空");
      if (req.runtime === "triton" && req.timeout_secs < 300) warns.push("Triton 首次 JIT 耗时较长，建议 timeout_secs >= 300s");
      if (req.attributes && req.attributes.lane === "x100") warns.push("当前 lane 为 x100，非默认主簇不参与官方榜");
      return { errs, warns };
    }

    function draw(){
      const rt = currentRt();
      const ops = (rt && Array.isArray(rt.ops) && rt.ops.length) ? rt.ops : ["add", "mm"];
      const dtypes = (rt && Array.isArray(rt.dtypes) && rt.dtypes.length) ? rt.dtypes : ["float32", "float16"];
      const kinds = (rt && Array.isArray(rt.kinds) && rt.kinds.length) ? rt.kinds : (Array.isArray(caps.kinds) ? caps.kinds : ["func", "correctness", "performance"]);
      const sks = (rt && Array.isArray(rt.source_kinds) && rt.source_kinds.length) ? rt.source_kinds : ["c", "triton", "python", "mlir"];
      if (!ops.includes(formState.op)) formState.op = ops[0];
      if (!dtypes.includes(formState.dtype)) formState.dtype = dtypes[0];
      if (!kinds.includes(formState.kind)) formState.kind = kinds[0];
      if (!sks.includes(formState.source_kind)) formState.source_kind = sks[0];

      const req = buildRequest();
      const sub = { request: req };
      const check = validateLocal(req);

      const tplBtns = [];
      if (readyRuntimes.some(r => r.id === "llvm")) tplBtns.push('<button class="btn small" type="button" data-tpl="llvm-add">模板：llvm add f32</button>');
      if (readyRuntimes.some(r => r.id === "triton")) {
        tplBtns.push('<button class="btn small" type="button" data-tpl="triton-add">模板：triton add f32</button>');
        tplBtns.push('<button class="btn small" type="button" data-tpl="triton-mm">模板：triton mm f16 rank3</button>');
      }

      const rtCardsHtml = runtimes.map(r => {
        const sel = r.id === formState.runtime;
        const off = r.ready !== true;
        return '<button type="button" class="v-submit-rt' + (sel ? " sel" : "") + (off ? " off" : "") + '"'
          + (off ? ' disabled title="' + esc(r.reason || "not ready") + '"' : ' data-pick-rt="' + esc(r.id) + '"') + '>'
          + '<div class="v-submit-rt-top"><span class="v-submit-rt-name">' + esc(r.id) + "@" + esc(r.version || "?") + "</span>"
          + (sel ? '<span class="v-submit-rt-sel">已选</span>' : "") + "</div>"
          + '<div class="v-submit-rt-desc">' + (off ? "不可用：" + esc(r.reason || "not-ready") : "支持 " + (r.ops || []).length + " 个算子 · " + (r.source_kinds || []).join("/")) + "</div>"
          + "</button>";
      }).join("");

      const laneOptions = contexts.length
        ? '<option value="">（默认）</option>' + contexts.map(c => '<option value="' + esc(c.id) + '"' + (formState.lane === c.id ? " selected" : "") + ">" + esc(c.id) + (c.description ? " · " + esc(c.description) : "") + "</option>").join("")
        : '<option value="">（默认）</option>';

      const leftHtml = RV.card({
        title: "提交算子任务（契约 1.5.0）",
        sub: "自动锁定节点 backend：" + caps.backend + " · 全部选项由 /capabilities 动态驱动",
        actions: tplBtns.join(" "),
        body: '<div class="v-submit-block"><div class="v-submit-labrow"><label>选择 Runtime</label><span class="v-submit-lab-note">未就绪 runtime 已灰显</span></div>'
          + '<div class="v-submit-rts">' + (rtCardsHtml || '<div class="muted">无可用 runtime</div>') + "</div></div>"
          + '<div class="vw-form-row-3">'
          + '<div class="vw-field"><label>Backend（已锁定）</label><input class="inp mono" value="' + esc(formState.backend) + '" readonly></div>'
          + '<div class="vw-field"><label>评测类型 (kind)</label><select class="inp" id="wsKind">' + kinds.map(k => '<option value="' + esc(k) + '"' + (k === formState.kind ? " selected" : "") + ">" + esc(k) + " · " + esc(RV.kindLabel(k)) + "</option>").join("") + "</select></div>"
          + '<div class="vw-field"><label>算子 (op)</label><select class="inp mono" id="wsOp">' + ops.map(o => '<option value="' + esc(o) + '"' + (o === formState.op ? " selected" : "") + ">" + esc(o) + "</option>").join("") + "</select></div>"
          + "</div>"
          + '<div class="vw-form-row-3">'
          + '<div class="vw-field"><label>数据类型 (dtype)</label><select class="inp mono" id="wsDtype">' + dtypes.map(d => '<option value="' + esc(d) + '"' + (d === formState.dtype ? " selected" : "") + ">" + esc(d) + "</option>").join("") + "</select></div>"
          + '<div class="vw-field"><label>Shape</label><input class="inp mono" id="wsShape" value="' + esc(formState.shape) + '" placeholder="1024 或 15,160,1024">'
          + (formState.op === "mm" ? "<small>mm 支持 rank 2 [M,K] 或 rank 3 [M,K,N]</small>" : "") + "</div>"
          + '<div class="vw-field"><label>Source Kind / Entry</label><div style="display:flex;gap:6px"><select class="inp mono" id="wsSk" style="width:48%">' + sks.map(x => '<option value="' + esc(x) + '"' + (x === formState.source_kind ? " selected" : "") + ">" + esc(x) + "</option>").join("") + '</select><input class="inp mono" id="wsEntry" style="width:52%" value="' + esc(formState.entry) + '"></div></div>'
          + "</div>"
          + '<div class="vw-form-row-3">'
          + '<div class="vw-field"><label>Warmup / Repetitions</label><div style="display:flex;gap:6px"><input class="inp mono" type="number" min="0" id="wsWarmup" value="' + esc(String(formState.warmup)) + '"><input class="inp mono" type="number" min="1" id="wsRep" value="' + esc(String(formState.repetitions)) + '"></div></div>'
          + '<div class="vw-field"><label>Timeout (secs)</label><input class="inp mono" type="number" min="10" id="wsTimeout" value="' + esc(String(formState.timeout_secs)) + '"></div>'
          + '<div class="vw-field"><label>执行上下文 (lane)</label><select class="inp mono" id="wsLane">' + laneOptions + "</select></div>"
          + "</div>"
          + '<details style="margin:8px 0 14px"><summary style="cursor:pointer;font-size:12px;font-weight:600;color:var(--ink2)">高级选项（扩展属性透传 & 显式 ROI Trace）</summary>'
          + '<div style="margin-top:10px" class="vw-form-row-3">'
          + '<div class="vw-field"><label>memory_tier</label><select class="inp mono" id="wsMemTier"><option value="">（默认）</option>' + ["DDR", "TCM", "L2"].map(v => '<option value="' + v + '"' + (formState.memory_tier === v ? " selected" : "") + ">" + v + "</option>").join("") + "</select></div>"
          + '<div class="vw-field"><label>buffer_alignment_bytes</label><input class="inp mono" id="wsAlign" value="' + esc(formState.buffer_alignment_bytes) + '" placeholder="如 64 / 4096"></div>'
          + '<div class="vw-field"><label>data_cache_policy</label><select class="inp mono" id="wsCache"><option value="">（默认）</option>' + ["warm", "cold"].map(v => '<option value="' + v + '"' + (formState.data_cache_policy === v ? " selected" : "") + ">" + v + "</option>").join("") + "</select></div>"
          + "</div>"
          + '<label style="display:flex;align-items:center;gap:8px;font-size:12px;margin-top:4px;cursor:pointer"><input type="checkbox" id="wsRoiTrace"' + (formState.roi_trace ? " checked" : "") + '> 显式开启 Pass 2 ROI 门控 Trace（默认关闭；仅本地/授权 Worker 生效）</label>'
          + "</details>"
          + '<div class="vw-field" style="margin-bottom:10px">'
          + '<div class="v-submit-labrow"><label>候选源码 (source)</label><label class="btn small" style="cursor:pointer">选择文件…<input type="file" id="wsFile" accept=".c,.cc,.cpp,.py,.mlir,.txt" hidden></label></div>'
          + '<div class="vw-drop" id="wsDrop">将 .c / .py / .mlir 文件拖拽到此处，自动填充源码并推断 source_kind</div>'
          + '<textarea class="vw-code-area" id="wsSource" spellcheck="false">' + esc(formState.source) + "</textarea>"
          + "</div>"
          + '<div id="wsCheckBox">'
          + (check.errs.length ? '<div class="vw-alert bad" style="margin-bottom:10px">' + check.errs.map(e => "• " + esc(e)).join("<br>") + "</div>" : "")
          + (check.warns.length ? '<div class="vw-alert warn" style="margin-bottom:10px">' + check.warns.map(w => "⚠ " + esc(w)).join("<br>") + "</div>" : "")
          + '</div>'
          + '<div style="display:flex;gap:10px;align-items:center"><button class="primary" type="button" id="wsSubmitBtn"' + (check.errs.length ? " disabled" : "") + ">提交到 Worker (POST /jobs)</button></div>"
      });

      const rvbCmd = buildRvbCommand(req);
      const rightHtml = RV.card({
        title: "等价 rvb 命令 & 请求预览",
        sub: "可直接复制给终端或 AI Agent 复现",
        actions: '<button class="btn small" type="button" id="wsCopyRvb">复制 rvb</button> <button class="btn small" type="button" id="wsCopyJson">复制 JSON</button>',
        body: '<div style="margin-bottom:12px"><div class="v-submit-labrow"><label>rvb CLI 命令</label></div><pre class="vw-pre" id="wsRvbPreview">' + esc(rvbCmd) + "</pre></div>"
          + '<div><div class="v-submit-labrow"><label>WorkerSubmission JSON</label></div><pre class="vw-pre" id="wsJsonPreview">' + esc(JSON.stringify(sub, null, 2)) + "</pre></div>"
      });

      el.innerHTML = '<div class="page"><div class="vw-submit-layout">' + leftHtml + rightHtml + "</div></div>";

      el.querySelectorAll("[data-pick-rt]").forEach(btn => {
        btn.onclick = () => {
          formState.runtime = btn.dataset.pickRt;
          const nextRt = currentRt();
          formState.source_kind = (nextRt && nextRt.source_kinds && nextRt.source_kinds[0]) || formState.source_kind;
          formState.timeout_secs = formState.runtime === "triton" ? 600 : 180;
          draw();
        };
      });
      el.querySelectorAll("[data-tpl]").forEach(btn => {
        btn.onclick = () => {
          const t = btn.dataset.tpl;
          if (t === "llvm-add") {
            Object.assign(formState, { runtime: "llvm", op: "add", dtype: "float32", shape: "4096", kind: "correctness", source_kind: "c", entry: "candidate", warmup: 2, repetitions: 10, timeout_secs: 180, source: sampleSource("llvm", "add") });
          } else if (t === "triton-add") {
            Object.assign(formState, { runtime: "triton", op: "add", dtype: "float32", shape: "1048576", kind: "performance", source_kind: "triton", entry: "candidate", warmup: 2, repetitions: 10, timeout_secs: 600, source: sampleSource("triton", "add") });
          } else if (t === "triton-mm") {
            Object.assign(formState, { runtime: "triton", op: "mm", dtype: "float16", shape: "15,160,1024", kind: "performance", source_kind: "triton", entry: "candidate", warmup: 2, repetitions: 5, timeout_secs: 600, source: sampleSource("triton", "mm") });
          }
          draw();
        };
      });

      const bind = (id, key, redr) => {
        const node = RV.$(id);
        if (!node) return;
        const ev = (node.tagName === "SELECT" || node.type === "checkbox") ? "change" : "input";
        node.addEventListener(ev, () => {
          formState[key] = node.type === "checkbox" ? node.checked : node.value;
          if (redr) draw();
          else {
            const nextReq = buildRequest();
            const nextCheck = validateLocal(nextReq);
            const cEl = RV.$("wsCheckBox"), sBtn = RV.$("wsSubmitBtn");
            if (cEl) cEl.innerHTML = (nextCheck.errs.length ? '<div class="vw-alert bad" style="margin-bottom:10px">' + nextCheck.errs.map(e => "• " + esc(e)).join("<br>") + "</div>" : "")
              + (nextCheck.warns.length ? '<div class="vw-alert warn" style="margin-bottom:10px">' + nextCheck.warns.map(w => "⚠ " + esc(w)).join("<br>") + "</div>" : "");
            if (sBtn) sBtn.disabled = nextCheck.errs.length > 0;
            const rEl = RV.$("wsRvbPreview"), jEl = RV.$("wsJsonPreview");
            if (rEl) rEl.textContent = buildRvbCommand(nextReq);
            if (jEl) jEl.textContent = JSON.stringify({ request: nextReq }, null, 2);
          }
        });
      };
      bind("wsKind", "kind", true);
      bind("wsOp", "op", true);
      bind("wsDtype", "dtype", true);
      bind("wsShape", "shape", false);
      bind("wsSk", "source_kind", true);
      bind("wsEntry", "entry", false);
      bind("wsWarmup", "warmup", false);
      bind("wsRep", "repetitions", false);
      bind("wsTimeout", "timeout_secs", false);
      bind("wsLane", "lane", true);
      bind("wsMemTier", "memory_tier", false);
      bind("wsAlign", "buffer_alignment_bytes", false);
      bind("wsCache", "data_cache_policy", false);
      bind("wsRoiTrace", "roi_trace", false);
      bind("wsSource", "source", false);

      async function loadFile(file){
        if (!file) return;
        formState.source = await file.text();
        formState.source_kind = inferSourceKind(file.name, currentRt());
        RV.toast("已加载 " + file.name + " (" + formState.source_kind + ")", "ok");
        draw();
      }
      const fileInput = RV.$("wsFile");
      if (fileInput) fileInput.onchange = () => loadFile(fileInput.files && fileInput.files[0]);
      const drop = RV.$("wsDrop");
      if (drop) {
        drop.ondragover = e => { e.preventDefault(); drop.classList.add("over"); };
        drop.ondragleave = () => drop.classList.remove("over");
        drop.ondrop = e => { e.preventDefault(); drop.classList.remove("over"); loadFile(e.dataTransfer.files && e.dataTransfer.files[0]); };
      }

      const cpRvb = RV.$("wsCopyRvb");
      if (cpRvb) cpRvb.onclick = async () => { const ok = await RV.clipboard(buildRvbCommand(buildRequest())); RV.toast(ok ? "rvb 命令已复制" : "复制失败", ok ? "ok" : "warn"); };
      const cpJson = RV.$("wsCopyJson");
      if (cpJson) cpJson.onclick = async () => { const ok = await RV.clipboard(JSON.stringify({ request: buildRequest() }, null, 2)); RV.toast(ok ? "JSON 已复制" : "复制失败", ok ? "ok" : "warn"); };

      const submitBtn = RV.$("wsSubmitBtn");
      if (submitBtn) submitBtn.onclick = async () => {
        const finalReq = buildRequest();
        const v = validateLocal(finalReq);
        if (v.errs.length) { RV.toast(v.errs[0], "bad"); return; }
        submitBtn.disabled = true;
        submitBtn.textContent = "提交中…";
        try {
          const rec = await RV.api("/jobs", { method: "POST", body: JSON.stringify({ request: finalReq }) });
          RV.clearCache("jobs");
          RV.toast("任务已提交：" + rec.job_id, "ok");
          RV.go("/results?job=" + encodeURIComponent(rec.job_id));
        } catch (err) {
          RV.toast("提交失败：" + (err && err.message || "未知错误"), "bad");
          submitBtn.disabled = false;
          submitBtn.textContent = "提交到 Worker (POST /jobs)";
        }
      };
    }

    draw();
  }

  // ==================== 3. Worker /results + Diagnostic Drawer ====================
  async function renderWorkerResults(el){
    const q = RV.q();
    const [jobsRaw, resPage] = await Promise.all([
      RV.api("/jobs", { silent: true }).catch(() => []),
      RV.api("/results?limit=100", { silent: true }).catch(() => ({ items: [] }))
    ]);
    const jobs = Array.isArray(jobsRaw) ? jobsRaw : [];
    const byId = new Map();
    jobs.forEach(j => byId.set(j.job_id, j));
    const items = Array.isArray(resPage && resPage.items) ? resPage.items : [];
    items.forEach(it => { if (!byId.has(it.job_id)) byId.set(it.job_id, it); });
    let list = Array.from(byId.values()).sort((a, b) => String(b.submitted_at || "").localeCompare(String(a.submitted_at || "")));

    const search = (q.search || "").trim().toLowerCase();
    const stateF = q.state || "";
    const rtF = q.runtime || "";
    if (search) {
      list = list.filter(j => JSON.stringify(j).toLowerCase().includes(search));
    }
    if (stateF) list = list.filter(j => j.state === stateF);
    if (rtF) list = list.filter(j => (j.request && j.request.runtime) === rtF || j.runtime === rtF);

    const runtimes = Array.from(new Set(Array.from(byId.values()).map(j => (j.request && j.request.runtime) || j.runtime).filter(Boolean)));
    const filterBar = '<div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:12px">'
      + '<select class="inp" id="wrState" style="max-width:150px"><option value="">全部状态</option>'
      + ["queued", "running", "done", "failed", "timeout", "canceled"].map(s => '<option value="' + s + '"' + (s === stateF ? " selected" : "") + ">" + s + "</option>").join("") + "</select>"
      + '<select class="inp" id="wrRt" style="max-width:160px"><option value="">全部 Runtime</option>'
      + runtimes.map(r => '<option value="' + esc(r) + '"' + (r === rtF ? " selected" : "") + ">" + esc(r) + "</option>").join("") + "</select>"
      + '<button class="btn" type="button" data-refresh>刷新</button>'
      + "</div>";

    const rowsHtml = list.map(j => {
      const req = j.request || {};
      const ev = j.evaluation && j.evaluation.details || {};
      const med = ev.median_ms != null ? RV.fmt(ev.median_ms, 3) + " ms" : (j.median_ms != null ? RV.fmt(j.median_ms, 3) + " ms" : "—");
      const corr = ev.correct === true ? RV.badge("PASS", "ok") : (ev.correct === false ? RV.badge("FAIL", "bad") : "—");
      const active = j.state === "queued" || j.state === "running";
      return '<tr data-row-job="' + esc(j.job_id) + '" style="cursor:pointer">'
        + '<td class="mono">' + esc(String(j.job_id || "").slice(0, 12)) + "</td>"
        + '<td class="mono">' + esc(req.runtime || j.runtime || "—") + "</td>"
        + '<td class="mono">' + esc(req.op || j.op || "—") + " " + esc(req.dtype || j.dtype || "") + "</td>"
        + "<td>" + esc(RV.kindLabel(req.kind || j.kind)) + "</td>"
        + "<td>" + RV.stateBadge(j.state) + "</td>"
        + "<td>" + corr + "</td>"
        + '<td class="mono">' + esc(med) + "</td>"
        + '<td>' + (active ? '<button class="btn small" type="button" data-cancel-job="' + esc(j.job_id) + '">取消</button>' : '<span class="muted">查看</span>') + "</td>"
        + "</tr>";
    }).join("");

    el.innerHTML = '<div class="page">' + RV.card({
      title: "任务记录与诊断",
      sub: "共 " + list.length + " 条（含进行中与历史终态）",
      actions: '<button class="primary small" type="button" data-go="/submit">新建任务</button>',
      body: filterBar + (list.length
        ? '<div class="tblwrap"><table class="tbl"><thead><tr><th>Job ID</th><th>Runtime</th><th>算子</th><th>类型</th><th>状态</th><th>正确性</th><th>中位耗时</th><th>操作</th></tr></thead><tbody>' + rowsHtml + "</tbody></table></div>"
        : '<div class="muted">暂无匹配的任务记录。</div>')
    }) + "</div>";

    const stSel = RV.$("wrState"), rtSel = RV.$("wrRt");
    if (stSel) stSel.onchange = () => { RV.setQ({ state: stSel.value }); renderWorkerResults(el); };
    if (rtSel) rtSel.onchange = () => { RV.setQ({ runtime: rtSel.value }); renderWorkerResults(el); };

    el.querySelectorAll("[data-cancel-job]").forEach(btn => {
      btn.onclick = async e => {
        e.stopPropagation();
        try {
          await RV.api("/jobs/" + encodeURIComponent(btn.dataset.cancelJob), { method: "DELETE" });
          RV.toast("已发送取消请求", "ok");
          RV.clearCache("jobs");
          renderWorkerResults(el);
        } catch (err) {
          RV.toast("取消失败：" + (err && err.message || ""), "bad");
        }
      };
    });
    el.querySelectorAll("[data-row-job]").forEach(tr => {
      tr.onclick = () => openJobDrawer(tr.dataset.rowJob, () => renderWorkerResults(el));
    });
    if (q.job) openJobDrawer(q.job, () => renderWorkerResults(el));
  }

  async function openJobDrawer(jobId, onClosed){
    let stopped = false;
    let activeTab = "overview";
    let record = null, jobResult = null, jobReport = null, stageLogs = {};

    const drawer = RV.drawer({
      title: "任务诊断 · " + String(jobId).slice(0, 16),
      body: '<div id="wrDrawerBody">' + RV.skeleton(4) + "</div>",
      onClose: () => { stopped = true; RV.setQ({ job: null }); if (onClosed) onClosed(); }
    });

    async function fetchDetails(waitSec){
      try {
        const url = "/jobs/" + encodeURIComponent(jobId) + (waitSec ? "?wait=" + waitSec : "");
        record = await RV.api(url, { silent: true });
        if (stopped) return;
        const done = record && !["queued", "running"].includes(record.state);
        if (done) {
          const [r1, r2] = await Promise.all([
            RV.api("/jobs/" + encodeURIComponent(jobId) + "/result", { silent: true }).catch(() => null),
            RV.api("/jobs/" + encodeURIComponent(jobId) + "/report", { silent: true }).catch(() => null)
          ]);
          if (stopped) return;
          jobResult = r1;
          jobReport = r2;
        }
        renderDrawer();
        if (!stopped && record && ["queued", "running"].includes(record.state)) {
          setTimeout(() => { if (!stopped) fetchDetails(10); }, 500);
        }
      } catch (err) {
        if (stopped) return;
        const body = RV.$("wrDrawerBody");
        if (body) body.innerHTML = '<div class="vw-alert bad">读取任务详情失败：' + esc(err && err.message || "未知错误") + "</div>";
      }
    }

    async function loadStageLog(stage){
      if (stageLogs[stage] !== undefined) return;
      stageLogs[stage] = { loading: true };
      renderDrawer();
      try {
        const res = await RV.api("/jobs/" + encodeURIComponent(jobId) + "/logs?stage=" + encodeURIComponent(stage) + "&limit=32768", { silent: true });
        stageLogs[stage] = res;
      } catch (e) {
        stageLogs[stage] = { error: e && e.message || "该阶段日志不可用" };
      }
      renderDrawer();
    }

    function renderOverview(){
      const req = record.request || {};
      const comp = record.compilation || {};
      const evalP = record.evaluation || {};
      const det = evalP.details || {};
      const fail = (evalP.details && evalP.details.failure) || (comp.details && comp.details.failure) || null;
      const timings = record.phase_timings_seconds || {};
      const correctStr = det.correct === true ? "PASS" : (det.correct === false ? "FAIL" : "—");
      const med = det.median_ms != null ? RV.fmt(det.median_ms, 3) + " ms" : "—";
      const refMed = det.reference_median_ms != null ? RV.fmt(det.reference_median_ms, 3) + " ms" : "—";
      const sp = det.speedup != null ? RV.fmt(det.speedup, 2) + "x" : "—";
      const errMax = det.max_abs_error != null ? String(det.max_abs_error) : "—";

      const kpi = '<div class="vw-kpi-strip">'
        + '<div class="vw-kpi-box"><span>状态</span><b>' + esc(record.state) + "</b></div>"
        + '<div class="vw-kpi-box"><span>正确性</span><b>' + esc(correctStr) + "</b></div>"
        + '<div class="vw-kpi-box"><span>Candidate Median</span><b>' + esc(med) + "</b></div>"
        + '<div class="vw-kpi-box"><span>Reference Median</span><b>' + esc(refMed) + "</b></div>"
        + '<div class="vw-kpi-box"><span>Speedup</span><b>' + esc(sp) + "</b></div>"
        + '<div class="vw-kpi-box"><span>Max Abs Error</span><b>' + esc(errMax) + "</b></div>"
        + "</div>";

      let failHtml = "";
      if (fail || record.error) {
        const fKind = fail && fail.kind || "error";
        const fMsg = (fail && fail.message) || record.error || "";
        failHtml = '<div class="vw-alert bad"><b>失败诊断 [' + esc(fKind) + "]</b><br>" + esc(fMsg)
          + (FAILURE_HINTS[fKind] ? '<div style="margin-top:4px;opacity:.9">💡 ' + esc(FAILURE_HINTS[fKind]) + "</div>" : "") + "</div>";
      }

      const diagPairs = [];
      if (req.attributes && req.attributes.lane) diagPairs.push(["lane", req.attributes.lane]);
      if (det.spert_cores != null) diagPairs.push(["spert_cores", det.spert_cores]);
      if (det.spert_stream_threads != null) diagPairs.push(["spert_stream_threads", det.spert_stream_threads]);
      if (det.programs != null) diagPairs.push(["programs", det.programs]);
      if (det.coverage != null) diagPairs.push(["coverage", typeof det.coverage === "object" ? JSON.stringify(det.coverage) : det.coverage]);
      if (det.output_sha256) diagPairs.push(["output_sha256", det.output_sha256]);
      const compileSec = timings.compiler ?? timings.compile;
      const evalSec = timings.evaluator ?? timings.evaluate;
      if (compileSec != null) diagPairs.push(["compiler_s", RV.fmt(compileSec, 3) + "s"]);
      if (evalSec != null) diagPairs.push(["evaluator_s", RV.fmt(evalSec, 3) + "s"]);

      const artifacts = [].concat(comp.artifacts || [], evalP.artifacts || []);
      const diagHtml = (diagPairs.length || artifacts.length)
        ? '<details open><summary style="cursor:pointer;font-weight:600;font-size:13px">1.5.0 Runtime 扩展诊断 & 工件</summary>'
          + '<div class="vw-kv-grid" style="margin-top:8px">' + diagPairs.map(([k, v]) => '<div class="vw-kv"><span class="k">' + esc(k) + '</span><span class="v">' + esc(String(v)) + "</span></div>").join("") + "</div>"
          + (artifacts.length ? '<div style="margin-top:8px"><small class="muted">Artifacts:</small><pre class="vw-pre">' + esc(artifacts.map(a => (a.name || a.path || "artifact") + " (" + (a.size_bytes != null ? a.size_bytes + " B" : "—") + ")").join("\n")) + "</pre></div>" : "")
          + "</details>"
        : "";

      const hwHtml = RV.renderHwPanel(evalP, jobResult);
      return '<div class="v-results-drawer">' + kpi + failHtml + diagHtml + hwHtml + "</div>";
    }

    function renderReportTab(){
      if (!jobReport) {
        return '<div class="note">当前作业暂无 L2 <code>/jobs/' + esc(jobId) + '/report</code> 数据（作业尚未完成或服务端尚未升级至 2.0 反馈契约）。</div>';
      }
      const err = jobReport.error;
      const corr = jobReport.correctness;
      const perf = jobReport.performance;
      const comp = jobReport.compilation;
      let html = '<div class="v-results-drawer">';
      html += '<div class="vw-alert ' + (jobReport.outcome === "passed" ? "ok" : "bad") + '"><b>' + esc(jobReport.stage) + " · " + esc(jobReport.outcome) + "</b><br>" + esc(jobReport.summary || "") + "</div>";
      if (jobReport.redacted === true) html += '<div class="note">隐藏用例：worst_samples、total_elements 与日志入口已清空；passed / mismatch_ratio 保留用于判断是否失败。</div>';
      if (err) {
        html += '<div class="vw-alert bad"><b>' + esc(err.code || "error") + "</b>"
          + (err.location ? ' <span class="mono">' + esc((err.location.file || "") + ":" + (err.location.line || "")) + "</span>" : "")
          + "<pre class=\"vw-pre\" style=\"margin-top:6px\">" + esc(err.message || "") + "</pre>"
          + (err.hint ? '<div style="margin-top:6px">💡 ' + esc(err.hint) + "</div>" : "") + "</div>";
      }
      if (corr && corr.checked) {
        html += '<div class="v-results-phase"><h3>正确性诊断</h3><div class="vw-kv-grid">'
          + '<div class="vw-kv"><span class="k">mismatch</span><span class="v">' + esc(String(corr.mismatch_count ?? "—")) + " / " + esc(String(corr.total_elements ?? "—")) + "</span></div>"
          + '<div class="vw-kv"><span class="k">NaN / Inf</span><span class="v">' + esc(String(corr.nan_count ?? "—")) + " / " + esc(String(corr.inf_count ?? "—")) + "</span></div>"
          + '<div class="vw-kv"><span class="k">max_abs / rel</span><span class="v">' + esc(String(corr.max_abs_error ?? "—")) + " / " + esc(String(corr.max_rel_error ?? "—")) + "</span></div>"
          + "</div>";
        if (Array.isArray(corr.worst_samples) && corr.worst_samples.length) {
          html += '<div class="tblwrap" style="margin-top:8px"><table><thead><tr><th>Index</th><th>Candidate</th><th>Reference</th><th>Abs Err</th><th>Rel Err</th></tr></thead><tbody>'
            + corr.worst_samples.map(s => '<tr><td class="mono">' + esc(JSON.stringify(s.index)) + '</td><td class="mono">' + esc(String(s.candidate)) + '</td><td class="mono">' + esc(String(s.reference)) + '</td><td class="mono">' + esc(String(s.abs_err)) + '</td><td class="mono">' + esc(String(s.rel_err)) + "</td></tr>").join("")
            + "</tbody></table></div>";
        }
        html += "</div>";
      }
      if (perf && perf.measured) {
        const rb = perf.runtime_breakdown_ms || {};
        html += '<div class="v-results-phase"><h3>性能与瓶颈提示</h3>'
          + '<div class="vw-kv-grid">'
          + '<div class="vw-kv"><span class="k">median (L1 投影)</span><span class="v">' + esc(perf.candidate_ms && perf.candidate_ms.median != null ? RV.fmt(perf.candidate_ms.median, 3) + " ms" : "—") + "</span></div>"
          + '<div class="vw-kv"><span class="k">stability</span><span class="v">' + esc(perf.stability || "—") + "</span></div>"
          + '<div class="vw-kv"><span class="k">import / jit ms</span><span class="v">' + esc(String(rb.import_ms ?? "—")) + " / " + esc(String(rb.jit_compile_ms ?? "—")) + "</span></div>"
          + '<div class="vw-kv"><span class="k">warmup / wall ms</span><span class="v">' + esc(String(rb.warmup_ms ?? "—")) + " / " + esc(String(rb.measure_wall_ms ?? "—")) + "</span></div>"
          + "</div>";
        if (Array.isArray(perf.bottleneck_hints) && perf.bottleneck_hints.length) {
          html += '<div style="margin-top:8px;display:flex;flex-direction:column;gap:6px">'
            + perf.bottleneck_hints.map(h => '<div class="vw-alert ' + ((h.severity === "warning" || h.severity === "warn") ? "warn" : "ok") + '">[' + esc(h.cluster || "cluster") + "] " + esc(h.message) + "</div>").join("")
            + "</div>";
        }
        html += "</div>";
      }
      if (comp && Array.isArray(comp.optimization_hints) && comp.optimization_hints.length) {
        html += '<div class="v-results-phase"><h3>编译优化建议</h3><pre class="vw-pre">' + esc(comp.optimization_hints.join("\n")) + "</pre></div>";
      }
      html += "</div>";
      return html;
    }

    function renderLogsTab(){
      const stages = ["build", "smoke", "measure", "observe"];
      const activeStage = stageLogs._stage || "build";
      const cur = stageLogs[activeStage];
      let content = "";
      if (!cur || cur.loading) content = '<div class="muted">正在加载 ' + esc(activeStage) + " 阶段日志…</div>";
      else if (cur.error) content = '<div class="note">' + esc(cur.error) + (record.logs ? '<div style="margin-top:8px"><b>Legacy 合并日志：</b><pre class="vw-pre">' + esc(record.logs) + "</pre></div>" : "") + "</div>";
      else {
        const text = typeof cur === "string" ? cur : (cur.content != null ? cur.content : JSON.stringify(cur, null, 2));
        content = '<pre class="vw-pre">' + esc(text || "(空日志)") + "</pre>";
      }
      return '<div style="display:flex;gap:6px;margin-bottom:10px;flex-wrap:wrap">'
        + stages.map(st => '<button class="btn small' + (st === activeStage ? " primary" : "") + '" type="button" data-log-stage="' + st + '">' + st + "</button>").join("")
        + "</div>" + content;
    }

    function renderDrawer(){
      const body = RV.$("wrDrawerBody");
      if (!body || !record) return;
      const req = record.request || {};
      const actions = '<div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:10px">'
        + '<button class="btn small" type="button" id="wrRerun">基于此任务修改重跑</button>'
        + '<button class="btn small" type="button" id="wrCopyRvb">复制 rvb 命令</button>'
        + '<button class="btn small" type="button" id="wrCopyJson">复制 Job JSON</button>'
        + "</div>";
      const tabs = '<div class="vw-tabs">'
        + [["overview", "概览 & 硬件"], ["report", "Report (L2)"], ["logs", "Logs (L3)"], ["raw", "原始 JSON"]].map(([k, lbl]) =>
            '<button type="button" class="vw-tab' + (activeTab === k ? " active" : "") + '" data-dtab="' + k + '">' + lbl + "</button>"
          ).join("") + "</div>";
      let pane = "";
      if (activeTab === "overview") pane = renderOverview();
      else if (activeTab === "report") pane = renderReportTab();
      else if (activeTab === "logs") pane = renderLogsTab();
      else pane = '<pre class="vw-pre">' + esc(JSON.stringify(record, null, 2)) + "</pre>";

      body.innerHTML = actions + tabs + pane;
      body.querySelectorAll("[data-dtab]").forEach(btn => {
        btn.onclick = () => {
          activeTab = btn.dataset.dtab;
          if (activeTab === "logs") {
            stageLogs._stage = stageLogs._stage || "build";
            loadStageLog(stageLogs._stage);
          }
          renderDrawer();
        };
      });
      body.querySelectorAll("[data-log-stage]").forEach(btn => {
        btn.onclick = () => {
          stageLogs._stage = btn.dataset.logStage;
          loadStageLog(stageLogs._stage);
        };
      });
      const rerun = RV.$("wrRerun");
      if (rerun) rerun.onclick = () => { draftFromRerun = Object.assign({}, req); drawer.close(); RV.go("/submit"); };
      const cpRvb = RV.$("wrCopyRvb");
      if (cpRvb) cpRvb.onclick = async () => { const ok = await RV.clipboard(buildRvbCommand(req)); RV.toast(ok ? "rvb 命令已复制" : "复制失败", ok ? "ok" : "warn"); };
      const cpJson = RV.$("wrCopyJson");
      if (cpJson) cpJson.onclick = async () => { const ok = await RV.clipboard(JSON.stringify(record, null, 2)); RV.toast(ok ? "JSON 已复制" : "复制失败", ok ? "ok" : "warn"); };
    }

    fetchDetails(0);
  }

  // ==================== 4. Worker /leaderboard ====================
  async function renderWorkerLeaderboard(el){
    const caps = await RV.load("capabilities");
    const q = RV.q();
    const params = new URLSearchParams();
    if (q.op) params.set("op", q.op);
    if (q.metric) params.set("metric", q.metric);
    const page = await RV.api("/leaderboard" + (params.toString() ? "?" + params.toString() : ""), { silent: true }).catch(() => ({ groups: [], entries: [] }));
    const entries = Array.isArray(page && page.entries) ? page.entries : [];
    const groups = Array.isArray(page && page.groups) ? page.groups : [];
    const rows = entries.length ? entries : groups.flatMap(g => Array.isArray(g.entries) ? g.entries : []);
    const allOps = Array.from(new Set((caps && caps.runtimes || []).flatMap(r => r.ops || [])));

    const toolbar = '<div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:12px">'
      + '<select class="inp" id="wlOp" style="max-width:160px"><option value="">全部算子</option>'
      + allOps.map(o => '<option value="' + esc(o) + '"' + (o === (q.op || "") ? " selected" : "") + ">" + esc(o) + "</option>").join("") + "</select>"
      + '<select class="inp" id="wlMetric" style="max-width:180px">'
      + [["", "延迟 (median_ms)"], ["ipc", "IPC"], ["l1d_miss_rate", "L1D 缺失率"], ["stall_ratio", "前端停顿比"]].map(([v, l]) =>
          '<option value="' + v + '"' + (v === (q.metric || "") ? " selected" : "") + ">" + l + "</option>"
        ).join("") + "</select>"
      + '<button class="btn" type="button" data-refresh>刷新</button></div>';

    const tbl = rows.length
      ? '<div class="tblwrap"><table class="tbl"><thead><tr><th>#</th><th>Job ID</th><th>Runtime</th><th>算子 / Dtype</th><th>Shape</th><th>Median (ms)</th><th>Speedup</th><th>稳定性</th></tr></thead><tbody>'
        + rows.map((r, i) => {
          const job = r.job || r;
          const rankNo = r.rank != null ? r.rank : (i + 1);
          const sp = r.speedup != null ? r.speedup : job.speedup;
          const stab = job.stability || (job.hardware && job.hardware.stability) || (job.unstable === true ? "unstable" : null);
          return '<tr style="cursor:pointer" data-lb-job="' + esc(job.job_id) + '">'
            + '<td><span class="v-rank-no' + (rankNo === 1 ? " is-first" : "") + '">' + esc(String(rankNo)) + "</span></td>"
            + '<td class="mono">' + esc(String(job.job_id || "").slice(0, 12)) + "</td>"
            + '<td class="mono">' + esc(typeof job.runtime === "object" && job.runtime ? (job.runtime.id + (job.runtime.version ? "@" + job.runtime.version : "")) : (job.runtime || "—")) + "</td>"
            + '<td class="mono">' + esc(job.op || "—") + " " + esc(job.dtype || "") + "</td>"
            + '<td class="mono">' + esc(Array.isArray(job.shape) ? job.shape.join("x") : "—") + "</td>"
            + '<td class="mono">' + (job.median_ms != null ? esc(RV.fmt(job.median_ms, 3)) : "—") + "</td>"
            + '<td class="mono">' + (sp != null ? esc(RV.fmt(sp, 2) + "x") : "—") + "</td>"
            + "<td>" + (stab ? RV.badge(stab, stab === "stable" ? "ok" : "warn") : "—") + "</td></tr>";
        }).join("") + "</tbody></table></div>"
      : '<div class="muted">当前筛选下暂无排行榜记录。</div>';

    el.innerHTML = '<div class="page">' + RV.card({
      title: "本地排行榜",
      sub: "严格同口径排序 · 自动过滤 unstable 记录",
      body: toolbar + tbl
    }) + "</div>";
    const opSel = RV.$("wlOp"), mSel = RV.$("wlMetric");
    if (opSel) opSel.onchange = () => { RV.setQ({ op: opSel.value }); renderWorkerLeaderboard(el); };
    if (mSel) mSel.onchange = () => { RV.setQ({ metric: mSel.value }); renderWorkerLeaderboard(el); };
    el.querySelectorAll("[data-lb-job]").forEach(tr => { tr.onclick = () => RV.go("/results?job=" + encodeURIComponent(tr.dataset.lbJob)); });
  }

  // ==================== 5. Worker /ops/flags ====================
  async function renderOpsFlags(el){
    let localOnlyBanner = "";
    async function loadAndDraw(){
      const [flagsData, auditData] = await Promise.all([
        RV.api("/flags", { silent: true }).catch(e => ({ _error: e && e.message || "读取失败" })),
        RV.api("/flags/audit?limit=50", { silent: true }).catch(() => ({ entries: [] }))
      ]);
      if (flagsData._error) {
        el.innerHTML = '<div class="page">' + RV.errorState("无法读取 /flags：" + flagsData._error) + "</div>";
        return;
      }
      const list = Array.isArray(flagsData.flags) ? flagsData.flags : [];
      const audit = Array.isArray(auditData.entries) ? auditData.entries : (Array.isArray(auditData) ? auditData : []);

      const rows = list.map(f => {
        const runtimeSettable = f.settable === "runtime";
        const valStr = typeof f.value === "object" ? JSON.stringify(f.value) : String(f.value);
        const defStr = typeof f.default === "object" ? JSON.stringify(f.default) : String(f.default);
        const boundsStr = f.bounds ? (typeof f.bounds === "object" ? JSON.stringify(f.bounds) : String(f.bounds)) : "—";
        const editCtrl = runtimeSettable
          ? '<div class="vw-flag-edit"><input class="inp" data-flag-input="' + esc(f.key) + '" value="' + esc(valStr) + '">'
            + '<button class="btn small primary" type="button" data-flag-save="' + esc(f.key) + '" data-flag-type="' + esc(typeof f.default) + '">保存</button>'
            + (f.source === "runtime" ? '<button class="btn small" type="button" data-flag-reset="' + esc(f.key) + '">重置</button>' : "")
            + "</div>"
          : '<span class="muted">需重启修改</span>';
        return "<tr>"
          + '<td class="mono"><b>' + esc(f.key) + "</b>" + (f.description ? '<div class="muted" style="font-size:11px">' + esc(f.description) + "</div>" : "") + "</td>"
          + '<td class="mono">' + esc(valStr) + "</td>"
          + "<td>" + RV.badge(f.source || "default", f.source === "runtime" ? "info" : (f.source === "config" ? "warn" : "muted")) + "</td>"
          + "<td>" + RV.badge(f.settable || "restart", runtimeSettable ? "ok" : "muted") + "</td>"
          + '<td class="mono muted">' + esc(boundsStr) + "</td>"
          + '<td class="mono muted">' + esc(defStr) + "</td>"
          + "<td>" + editCtrl + "</td>"
          + "</tr>";
      }).join("");

      const auditRows = audit.map(a =>
        "<tr><td class=\"mono muted\">" + esc(a.at || a.timestamp || "—") + "</td>"
        + '<td class="mono">' + esc(a.key || "—") + "</td>"
        + '<td class="mono">' + esc(a.action || a.op || "set") + "</td>"
        + '<td class="mono">' + esc(JSON.stringify(a.old ?? a.before ?? a.old_value ?? null)) + " → " + esc(JSON.stringify(a.new ?? a.after ?? a.new_value ?? a.value ?? null)) + "</td>"
        + '<td class="mono muted">' + esc(a.remote || "local") + "</td></tr>"
      ).join("");

      el.innerHTML = '<div class="page" style="display:flex;flex-direction:column;gap:16px">'
        + localOnlyBanner
        + RV.card({
            title: "Worker 运维配置 (/flags)",
            sub: "worker_id: " + (flagsData.worker_id || "—") + " · 共 " + list.length + " 项（动态渲染服务端全部 flag）",
            actions: '<button class="btn" type="button" id="wfRefresh">刷新</button>',
            body: '<div class="tblwrap"><table class="tbl"><thead><tr><th>Key</th><th>当前值</th><th>Source</th><th>Settable</th><th>Bounds</th><th>Default</th><th>热改操作</th></tr></thead><tbody>' + rows + "</tbody></table></div>"
          })
        + RV.card({
            title: "变更审计日志 (最近 50 条)",
            sub: "来源：GET /flags/audit",
            body: audit.length
              ? '<div class="tblwrap"><table class="tbl"><thead><tr><th>时间</th><th>Key</th><th>动作</th><th>变更</th><th>来源</th></tr></thead><tbody>' + auditRows + "</tbody></table></div>"
              : '<div class="muted">暂无热改审计记录。</div>'
          })
        + "</div>";

      const refBtn = RV.$("wfRefresh");
      if (refBtn) refBtn.onclick = () => loadAndDraw();

      function parseTyped(raw, typ){
        const s = String(raw).trim();
        if (typ === "boolean") {
          if (s === "true") return true;
          if (s === "false") return false;
        }
        if (typ === "number") {
          const n = Number(s);
          if (!isNaN(n)) return n;
        }
        try { return JSON.parse(s); } catch (_) { return s; }
      }

      el.querySelectorAll("[data-flag-save]").forEach(btn => {
        btn.onclick = async () => {
          const key = btn.dataset.flagSave;
          const inp = el.querySelector('[data-flag-input="' + key.replace(/"/g, '\\"') + '"]');
          if (!inp) return;
          const val = parseTyped(inp.value, btn.dataset.flagType);
          try {
            await RV.api("/flags/" + encodeURIComponent(key), { method: "POST", body: JSON.stringify({ value: val }) });
            localOnlyBanner = "";
            RV.toast("已更新 " + key, "ok");
            await loadAndDraw();
          } catch (err) {
            const msg = (err && err.message) || "";
            if ((err && err.status === 403) || msg.includes("FLAG_LOCAL_ONLY")) {
              localOnlyBanner = '<div class="vw-alert warn"><b>当前为远程访问（403 FLAG_LOCAL_ONLY）</b>：写操作默认仅限 loopback；如需远程修改，请在配置中设置 <code>flags.allow_remote = true</code> 并重启 worker。</div>';
              await loadAndDraw();
            } else {
              RV.toast("更新失败：" + msg, "bad");
            }
          }
        };
      });

      el.querySelectorAll("[data-flag-reset]").forEach(btn => {
        btn.onclick = async () => {
          const key = btn.dataset.flagReset;
          try {
            await RV.api("/flags/" + encodeURIComponent(key), { method: "DELETE" });
            localOnlyBanner = "";
            RV.toast("已重置 " + key + " 为默认值", "ok");
            await loadAndDraw();
          } catch (err) {
            const msg = (err && err.message) || "";
            if ((err && err.status === 403) || msg.includes("FLAG_LOCAL_ONLY")) {
              localOnlyBanner = '<div class="vw-alert warn"><b>当前为远程访问（403 FLAG_LOCAL_ONLY）</b>：写操作默认仅限 loopback；如需远程修改，请在配置中设置 <code>flags.allow_remote = true</code> 并重启 worker。</div>';
              await loadAndDraw();
            } else {
              RV.toast("重置失败：" + msg, "bad");
            }
          }
        };
      });
    }
    await loadAndDraw();
  }

  // Wrap existing 4 core routes so manager mode keeps its exact original views
  // while standalone worker mode gets the zero-404 1.5.0/2.0 views.
  const WORKER_HANDLERS = {
    status: renderWorkerStatus,
    submit: renderWorkerSubmit,
    results: renderWorkerResults,
    leaderboard: renderWorkerLeaderboard
  };
  (RV.routes || []).forEach(route => {
    const handler = WORKER_HANDLERS[route.key];
    if (!handler) return;
    const origRender = route.render;
    route.workerNav = true;
    route.render = async function(el){
      if (RV.state.service === "worker") return handler(el);
      return origRender.call(route, el);
    };
  });

  RV.register({
    key: "ops-flags",
    path: "/ops/flags",
    title: "运维配置",
    group: "运维",
    nav: true,
    workerNav: true,
    workerOnly: true,
    render: renderOpsFlags
  });
})();
