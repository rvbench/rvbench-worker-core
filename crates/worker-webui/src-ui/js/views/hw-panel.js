/* ===== views/hw-panel.js (cluster-isolated hwPanel with roi_gated, tri-state stability, quirk/semantic_note, status protocol) ===== */
(function(){
  const esc = RV.esc;
  const REASON_TEXT = {
    no_counter: "无对应硬件计数器",
    event_not_supported: "当前平台不支持该事件",
    hw_counter_always_zero: "硬件计数器恒为 0",
    needs_ddrc_register: "需 DDRC 寄存器权限",
    needs_soc_pmu: "需 SoC PMU 支持",
    not_counted: "本次未计数",
    not_collected: "未开启采集",
    roi_gate_not_triggered: "ROI 门控未触发",
    unavailable: "当前不可采集",
    unsupported: "硬件不支持"
  };

  function fin(v){ return typeof v === "number" && isFinite(v); }
  function pct(v){ return fin(v) ? RV.fmt(v * 100, 1) + "%" : "—"; }
  function fmtMetric(key, v){
    if (!fin(v)) return "—";
    if (key.indexOf("rate") >= 0 || key.indexOf("ratio") >= 0 || key.indexOf("busy") >= 0) return pct(v);
    return RV.fmt(v, 2);
  }
  function stabilityBadge(st, thresholds){
    const tip = thresholds ? ("warning >= " + pct(thresholds.warning_cv) + ", unstable >= " + pct(thresholds.unstable_cv)) : "";
    if (st === "stable") return '<span title="' + esc(tip) + '">' + RV.badge("stable", "ok") + "</span>";
    if (st === "warning") return '<span title="' + esc(tip) + '">' + RV.badge("warning", "warn") + "</span>";
    if (st === "unstable") return '<span title="' + esc(tip) + '">' + RV.badge("unstable", "bad") + "</span>";
    return "";
  }
  function metricLabel(k){
    return ({
      ipc: "IPC",
      l1d_miss_rate: "L1D 缺失率",
      stall_ratio: "前端停顿比",
      branch_miss_rate: "分支预测失败",
      core_busy: "核心忙时"
    })[k] || k;
  }

  function renderClusterCard(name, info, isPrimary, thresholds){
    const st = info.stability || (info.unstable ? "unstable" : "stable");
    const phys = Array.isArray(info.physical_clusters) ? info.physical_clusters : [];
    const metrics = info.metrics || info.derived || {};
    const rows = Object.keys(metrics).map(k => {
      const raw = metrics[k];
      const obj = (raw && typeof raw === "object")
        ? raw
        : { status: fin(raw) ? "ok" : "unavailable", value: fin(raw) ? raw : null, reason: null, quirk: null, semantic_note: null };
      const stField = obj.status || (obj.supported === false ? "unsupported" : (fin(obj.value) ? "ok" : "unavailable"));
      const ok = stField === "ok" && fin(obj.value);
      const quirkHtml = obj.quirk
        ? ' <span class="vw-quirk" title="' + esc((obj.semantic_note || obj.quirk) + " [" + obj.quirk + "]") + '">⚠ ' + esc(obj.quirk) + "</span>"
        : (obj.semantic_note ? ' <span class="vw-quirk" title="' + esc(obj.semantic_note) + '">ℹ</span>' : "");
      const valHtml = ok
        ? "<b>" + esc(fmtMetric(k, obj.value)) + "</b>"
        : '<span class="muted" title="' + esc(obj.reason || stField) + '">' + esc(stField) + (obj.reason ? " (" + esc(REASON_TEXT[obj.reason] || obj.reason) + ")" : "") + "</span>";
      return '<div class="vw-metric-row' + (ok ? "" : " is-dim") + '"><span>' + esc(metricLabel(k)) + quirkHtml + "</span>" + valHtml + "</div>";
    }).join("");
    const physHtml = phys.length
      ? '<div class="vw-phys-row">' + phys.map(p => '<span class="vw-phys-pill">' + esc(p.id) + ": cpu " + esc(p.cpus) + "</span>").join("") + "</div>"
      : "";
    return '<article class="vw-cluster-card' + (isPrimary ? " primary" : "") + '">'
      + '<div class="vw-cluster-hd"><div><b>' + esc(name) + "</b>"
      + (info.cpus ? ' <span class="muted mono">cpu ' + esc(info.cpus) + "</span>" : "")
      + (isPrimary ? " " + RV.badge("primary", "info") : "")
      + "</div><div>" + stabilityBadge(st, thresholds)
      + (fin(info.cv_max) ? ' <span class="muted mono">CV ' + esc(pct(info.cv_max)) + "</span>" : "")
      + "</div></div>"
      + physHtml
      + '<div style="margin-top:8px">' + (rows || '<div class="muted">无指标字段</div>') + "</div>"
      + "</article>";
  }

  RV.renderHwPanel = function(phase, jobResult){
    const hwSum = jobResult && jobResult.metrics && jobResult.metrics.hw_summary;
    const hw = phase && phase.hardware;
    const why = phase && phase.details && phase.details.hardware_reason;
    const envFp = jobResult && jobResult.environment_fingerprint;

    if (hwSum && hwSum.captured === false && !hw) {
      return '<div class="v-results-phase"><h3>硬件指标 ' + RV.badge("未采集 trace", "muted") + '</h3>'
        + '<div class="note">默认作业不开启 L4 trace 采集（<code>hw_summary.captured = false</code>）；如需微架构 PMU 剖析，请在提交时显式开启 ROI 门控。</div></div>';
    }
    if (!hwSum && !hw) {
      return '<div class="v-results-phase"><h3>硬件指标 ' + RV.badge("未采集", "muted") + '</h3>'
        + '<div class="note">该任务未记录硬件指标' + (why ? "（" + esc(REASON_TEXT[why] || why) + "）" : "（默认关闭 trace 或未启用采集）") + "。</div></div>";
    }

    const badges = [];
    const roiGated = envFp && typeof envFp.hw_roi_gated === "boolean"
      ? envFp.hw_roi_gated
      : (hw && hw.scope && typeof hw.scope.roi_gated === "boolean" ? hw.scope.roi_gated : null);
    if (roiGated === true) badges.push(RV.badge("ROI 门控", "ok"));
    else if (roiGated === false) badges.push(RV.badge("非 ROI 门控 · 含非算子开销", "warn"));

    if (envFp && envFp.hw_spec) badges.push(RV.badge(envFp.hw_spec, "muted"));
    if (envFp && envFp.hw_privilege) badges.push(RV.badge("priv:" + envFp.hw_privilege, "muted"));
    if (hw && hw.perf_version) badges.push(RV.badge(hw.perf_version, "muted"));
    if (hw && hw.scope && hw.scope.freq_dropped === true) badges.push(RV.badge("采集期检测到降频", "warn"));

    let body = "";
    if (hwSum && hwSum.by_cluster && Object.keys(hwSum.by_cluster).length) {
      const primary = hwSum.primary_cluster || "";
      const thresholds = hwSum.stability_thresholds || null;
      const cards = Object.keys(hwSum.by_cluster).map(name =>
        renderClusterCard(name, hwSum.by_cluster[name], name === primary, thresholds)
      ).join("");
      body = '<div class="vw-cluster-grid">' + cards + "</div>";
    } else if (hw) {
      const thresholds = (hw.scope && hw.scope.stability_thresholds) || null;
      const perList = Array.isArray(hw.per_cluster) ? hw.per_cluster : [];
      const clusters = (hw.topology && Array.isArray(hw.topology.clusters)) ? hw.topology.clusters : [];
      if (perList.length) {
        const primary = hw.scope && hw.scope.cluster || "";
        const cards = perList.map(pc => {
          const topo = clusters.find(c => c.id === pc.cluster) || {};
          const cpus = Array.isArray(topo.cpus) ? topo.cpus.join(",") : (topo.cpus || "");
          return renderClusterCard(pc.cluster, {
            cpus,
            physical_clusters: topo.physical_clusters || [],
            stability: pc.stability || (hw.unstable ? "unstable" : "stable"),
            cv_max: pc.cv_max,
            derived: pc.derived || {}
          }, pc.cluster === primary, thresholds);
        }).join("");
        body = '<div class="vw-cluster-grid">' + cards + "</div>";
      } else {
        const single = renderClusterCard((hw.scope && hw.scope.cluster) || "default", {
          stability: hw.stability || (hw.unstable ? "unstable" : "stable"),
          derived: hw.derived || {}
        }, true, thresholds);
        body = '<div class="vw-cluster-grid">' + single + "</div>";
      }
      const absent = (Array.isArray(hw.counters) ? hw.counters : []).filter(c => {
        if (c.status) return c.status !== "ok";
        return c.supported === false;
      });
      if (absent.length) {
        body += '<div class="v-hw-absent">' + absent.map(c =>
          '<span class="v-hw-tag" title="' + esc(c.semantic_note || c.reason || "") + '">'
          + esc(c.name) + " · " + esc(c.status || "unsupported")
          + (c.reason ? " (" + esc(REASON_TEXT[c.reason] || c.reason) + ")" : "")
          + "</span>"
        ).join("") + "</div>";
      }
    }

    const noteLine = hw && hw.degradation_reason
      ? '<div class="vw-alert warn" style="margin-top:8px">采集降级：' + esc(REASON_TEXT[hw.degradation_reason] || hw.degradation_reason) + "</div>"
      : "";
    return '<div class="v-results-phase"><h3>硬件指标 ' + badges.join(" ") + "</h3>" + body + noteLine + "</div>";
  };
})();
