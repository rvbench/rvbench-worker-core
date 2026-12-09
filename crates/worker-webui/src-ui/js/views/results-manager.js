(function(){const t=20,e=[{value:"",label:"所有后端"},{value:"k3",label:"K3"},{value:"k1",label:"K1"}],n=[{value:"",label:"所有类型"},{value:"func",label:"编译验证"},{value:"correctness",label:"正确性"},{value:"performance",label:"性能"}],a=[{value:"",label:"所有状态"},{value:"queued",label:"排队中"},{value:"running",label:"执行中"},{value:"done",label:"完成"},{value:"failed",label:"失败"},{value:"timeout",label:"超时"},{value:"canceled",label:"已取消"}],s={"native-c":"Native C",triton:"Triton",tilelang:"TileLang"};let r=0,i=null,o="";function l(t,e){const n=e||RV.defaultImplementation(t);return s[n]||n||"—"}function c(){const t=RV.q();return t&&"object"==typeof t?t:{}}function d(t){const e=parseInt(t.offset,10);return Number.isFinite(e)&&e>0?e:0}function u(t,e){const n=URL.createObjectURL(new Blob([JSON.stringify(t,null,2)],{type:"application/json"})),a=document.createElement("a");a.href=n,a.download=e,a.click(),setTimeout(function(){URL.revokeObjectURL(n)},1e3)}function v(t){return Number.isFinite(t)?RV.fmt(t,3)+" s":"—"}function p(t){return new Promise(function(e){setTimeout(e,t)})}function m(t){const e=t.map(function(t){const e=String(t.job_id||""),n=Array.isArray(t.shape)?t.shape.join(" × "):"";return'<tr class="clickrow'+(o&&e===o?" v-results-hit":"")+'" data-job="'+RV.esc(e)+'"><td class="mono">'+RV.esc(e.slice(0,8))+"</td><td>"+RV.esc(t.op||"—")+(n?' <span class="muted mono">'+RV.esc(n)+"</span>":"")+'</td><td class="nowrap">'+RV.esc(String(t.backend||"—").toUpperCase())+'</td><td class="nowrap">'+RV.esc(l(t.backend,t.implementation))+'</td><td class="nowrap">'+RV.esc(RV.kindLabel(t.kind))+"</td><td>"+RV.stateBadge(t.state)+'</td><td class="numeric mono">'+RV.ms(t.median_ms)+'</td><td class="nowrap muted">'+RV.esc(RV.date(t.submitted_at))+"</td></tr>"});return RV.table({head:["任务 ID","算子","后端","运行时","类型","状态","中位延迟","提交时间"],rows:e,numeric:[6],empty:{title:"没有匹配的任务",desc:"调整筛选条件，或提交一条新的评测",action:'<button class="small" data-go="/submit">去提交任务</button>'}})}async function b(e){const n=++r,a=c(),s=d(a),o=e.querySelector("#resultsBody"),l=e.querySelector("#resultsPagerSlot");o.innerHTML='<div class="card"><div class="card-bd">'+RV.skeleton(7)+"</div></div>",l.innerHTML="";try{const e=await RV.api("/results?"+function(e,n){const a=new URLSearchParams;return e.search&&a.set("search",e.search),e.backend&&a.set("backend",e.backend),e.kind&&a.set("kind",e.kind),e.state&&a.set("state",e.state),a.set("offset",String(n)),a.set("limit",String(t)),a.toString()}(a,s));if(n!==r)return;i=e;const c=Array.isArray(e.items)?e.items:[];o.innerHTML=RV.card({body:m(c),tight:!0}),c.length&&(l.innerHTML=RV.pager({page:Math.floor((Number(e.offset)||0)/t)+1,pages:Math.max(1,Math.ceil((Number(e.total)||0)/t)),total:Number(e.total)||0,perPage:t,id:"resultsPager"}))}catch(t){if(n!==r)return;i=null,t&&403===t.status?o.innerHTML='<div class="note warn" role="status">没有查看任务记录的权限（需要 <span class="mono">job:read:self</span>）。请使用本人账号登录，或联系管理员授予该权限。</div>':o.innerHTML=RV.errorState("任务列表读取失败："+(t&&t.message?t.message:"未知错误"),"resultsRetry")}}function f(t){function e(e){const n=t.querySelector('[name="'+e+'"]');return n?String(n.value||"").trim():""}RV.setQ({search:e("search"),backend:e("backend"),kind:e("kind"),state:e("state"),offset:""}),b(t)}let C=null,h=null,g=0,y=!1,k="";function w(){h=null,g++,k="";const t=C;if(C=null,t)try{t.close()}catch(t){}}function R(t){if(t&&(401===t.status||404===t.status))return w(),void RV.toast("无权查看该任务详情");const e=RV.$("rvJobBody");e&&(e.innerHTML='<div class="note bad" role="status">任务详情读取失败：'+RV.esc(t&&t.message?t.message:"未知错误")+"</div>")}function V(t,e){if(!e)return'<div class="v-results-phase"><h3>'+RV.esc(t)+" "+RV.badge("尚无结果","muted")+"</h3></div>";const n="passed"===e.status,a="failed"===e.status,s=Array.isArray(e.artifacts)?e.artifacts:[],r=s.map(function(t){return'<tr><td class="mono">'+RV.esc(t.path)+'</td><td class="numeric mono">'+RV.esc(RV.bytes(t.size_bytes))+'</td><td class="mono">'+RV.esc(t.sha256)+"</td></tr>"}),i=s.length?'<div class="tblwrap"><table class="tbl"><thead><tr><th scope="col">证据文件</th><th scope="col" class="numeric">字节</th><th scope="col">SHA-256</th></tr></thead><tbody>'+r.join("")+"</tbody></table></div>":'<div class="muted">本阶段没有归档证据文件</div>';return'<div class="v-results-phase"><h3>'+RV.esc(t)+" "+RV.badge(n?"通过":a?"失败":"尚无结果",n?"ok":a?"bad":"muted")+"</h3><details"+("评估"===t?" open":"")+'><summary>查看结果与证据清单</summary><pre class="mono v-results-pre">'+RV.esc(JSON.stringify(null==e.details?null:e.details,null,2))+"</pre>"+i+"</details></div>"}function hwFin(v){return null!=v&&""!==v&&Number.isFinite(Number(v))}
function hwPct(v){return hwFin(v)?RV.fmt(Number(v)*100,1)+"%":"—"}
function hwHeat(v){return !hwFin(v)?"var(--ink3)":.8<=v?"var(--bad)":.6<=v?"var(--warn)":.4<=v?"var(--plot)":.2<=v?"var(--ok)":"var(--ink3)"}
function hwList(v){return Array.isArray(v)?v:[]}
var WHY={no_counter_on_k3:"perf 无计数器",needs_ddrc_register:"需 DDRC 寄存器",needs_soc_pmu:"需 SoC PMU",not_counted:"本次未计数",not_supported:"perf 不支持",semantics_unverified:"语义未验证"};

// ---- Manager 抽屉的 Report (L2) / Logs (L3) 标签页 ----
// L2/L3 只在作业到终态后才有；未终态时如实说"还没有"，不拿 L1 冒充。
var tab="overview",fbReport=null,fbLogs={},fbJob="";

function fbReset(jobId){
  if(fbJob===jobId)return;
  fbJob=jobId;tab="overview";fbReport=null;fbLogs={};
}

function fbLoadReport(jobId){
  if(fbReport!==null)return;
  fbReport={loading:true};
  RV.api("/jobs/"+encodeURIComponent(jobId)+"/report",{silent:true})
    .then(function(v){fbReport=v||{_fetchError:"该作业暂无 L2 报告"}},function(e){
      // 404 = 作业不存在或报告还没采集到。
      // 注意不能复用 `error` 字段：L2 报告本身的 `error` 是一个对象（失败作业的诊断），
      // 拿它判断拉取失败会把正常报告渲染成 [object Object]。
      fbReport={_fetchError:(e&&e.message)||"L2 报告不可用"};
    })
    .then(function(){var b=RV.$("rvTabPane");b&&tab==="report"&&(b.innerHTML=fbRenderReport())});
}

function fbLoadLog(jobId,stage){
  var key=stage;
  if(fbLogs[key]!==undefined)return;
  fbLogs[key]={loading:true};
  var b=RV.$("rvTabPane");
  b&&tab==="logs"&&(b.innerHTML=fbRenderLogs());
  RV.api("/jobs/"+encodeURIComponent(jobId)+"/logs?stage="+encodeURIComponent(stage)+"&limit=32768",{silent:true})
    .then(function(v){fbLogs[key]=v},function(e){
      fbLogs[key]={_fetchError:(e&&e.message)||"该阶段日志不可用"};
    })
    .then(function(){
      var p=RV.$("rvTabPane");
      // 重画后必须重绑阶段按钮的点击，否则第二次切换就没反应了。
      if(p&&tab==="logs"){p.innerHTML=fbRenderLogs();fbBindLogs(p,jobId)}
    });
}

// 阶段按钮的点击委托到容器上，避免重画丢监听。
function fbBindLogs(pane,jobId){
  pane.querySelectorAll("[data-mlog]").forEach(function(b){
    b.addEventListener("click",function(){
      fbLogs._stage=b.getAttribute("data-mlog");
      fbLoadLog(jobId,fbLogs._stage);
    });
  });
}

function fbRenderReport(){
  var r=fbReport;
  if(!r)return '<div class="note">尚未加载。</div>';
  if(r.loading)return '<div class="muted">正在加载 L2 报告…</div>';
  if(r._fetchError)return '<div class="note">'+RV.esc(r._fetchError)+'<div style="margin-top:6px" class="muted">L2 由 manager 在作业终态后从 worker 拉取；刚完成的作业可能还在采集。</div></div>';
  var err=r.error,corr=r.correctness,perf=r.performance,comp=r.compilation,html="";
  html+='<div class="vw-alert '+(r.outcome==="passed"?"ok":"bad")+'"><b>'+RV.esc(r.stage)+" · "+RV.esc(r.outcome)+"</b><br>"+RV.esc(r.summary||"")+"</div>";
  if(r.redacted===true)html+='<div class="note">隐藏用例：worst_samples、total_elements 与日志入口已清空；passed / mismatch_ratio 保留用于判断是否失败。</div>';
  if(err){
    html+='<div class="vw-alert bad"><b>'+RV.esc(err.code||"error")+"</b>"
      +(err.location?' <span class="mono">'+RV.esc((err.location.file||"")+":"+(err.location.line||""))+"</span>":"")
      +'<pre class="vw-pre" style="margin-top:6px">'+RV.esc(err.message||"")+"</pre>"
      +(err.hint?'<div style="margin-top:6px">💡 '+RV.esc(err.hint)+"</div>":"")+"</div>";
  }
  if(corr&&corr.checked){
    html+='<div class="v-results-phase"><h3>正确性诊断</h3><div class="vw-kv-grid">'
      +'<div class="vw-kv"><span class="k">mismatch</span><span class="v">'+RV.esc(String(corr.mismatch_count==null?"—":corr.mismatch_count))+" / "+RV.esc(String(corr.total_elements==null?"—":corr.total_elements))+"</span></div>"
      +'<div class="vw-kv"><span class="k">NaN / Inf</span><span class="v">'+RV.esc(String(corr.nan_count==null?"—":corr.nan_count))+" / "+RV.esc(String(corr.inf_count==null?"—":corr.inf_count))+"</span></div>"
      +'<div class="vw-kv"><span class="k">max_abs / rel</span><span class="v">'+RV.esc(String(corr.max_abs_error==null?"—":corr.max_abs_error))+" / "+RV.esc(String(corr.max_rel_error==null?"—":corr.max_rel_error))+"</span></div>"
      +"</div>";
    if(Array.isArray(corr.worst_samples)&&corr.worst_samples.length){
      html+='<div class="tblwrap" style="margin-top:8px"><table><thead><tr><th>Index</th><th>Candidate</th><th>Reference</th><th>Abs Err</th><th>Rel Err</th></tr></thead><tbody>'
        +corr.worst_samples.map(function(x){return '<tr><td class="mono">'+RV.esc(JSON.stringify(x.index))+'</td><td class="mono">'+RV.esc(String(x.candidate))+'</td><td class="mono">'+RV.esc(String(x.reference))+'</td><td class="mono">'+RV.esc(String(x.abs_err))+'</td><td class="mono">'+RV.esc(String(x.rel_err==null?"—":x.rel_err))+"</td></tr>"}).join("")
        +"</tbody></table></div>";
    }
    html+="</div>";
  }
  if(perf&&perf.measured){
    var rb=perf.runtime_breakdown_ms||{};
    html+='<div class="v-results-phase"><h3>性能与瓶颈提示</h3><div class="vw-kv-grid">'
      +'<div class="vw-kv"><span class="k">median</span><span class="v">'+RV.esc(perf.candidate_ms&&perf.candidate_ms.median!=null?RV.fmt(perf.candidate_ms.median,3)+" ms":"—")+"</span></div>"
      +'<div class="vw-kv"><span class="k">stability</span><span class="v">'+RV.esc(perf.stability||"—")+"</span></div>"
      +'<div class="vw-kv"><span class="k">import / jit ms</span><span class="v">'+RV.esc(String(rb.import_ms==null?"—":rb.import_ms))+" / "+RV.esc(String(rb.jit_compile_ms==null?"—":rb.jit_compile_ms))+"</span></div>"
      +'<div class="vw-kv"><span class="k">warmup / wall ms</span><span class="v">'+RV.esc(String(rb.warmup_ms==null?"—":rb.warmup_ms))+" / "+RV.esc(String(rb.measure_wall_ms==null?"—":rb.measure_wall_ms))+"</span></div>"
      +"</div>";
    if(Array.isArray(perf.bottleneck_hints)&&perf.bottleneck_hints.length){
      html+='<div style="margin-top:8px;display:flex;flex-direction:column;gap:6px">'
        +perf.bottleneck_hints.map(function(h){return '<div class="vw-alert '+(h.severity==="warning"?"warn":"ok")+'">['+RV.esc(h.cluster||"cluster")+"] "+RV.esc(h.message)+"</div>"}).join("")
        +"</div>";
    }
    html+="</div>";
  }
  if(comp&&Array.isArray(comp.optimization_hints)&&comp.optimization_hints.length){
    html+='<div class="v-results-phase"><h3>编译优化建议</h3><pre class="vw-pre">'+RV.esc(comp.optimization_hints.join("\n"))+"</pre></div>";
  }
  return html;
}

function fbRenderLogs(){
  var stages=["build","smoke","measure","observe"],cur=fbLogs._stage||"build",v=fbLogs[cur],content="";
  if(!v||v.loading)content='<div class="muted">正在加载 '+RV.esc(cur)+" 阶段日志…</div>";
  else if(v._fetchError)content='<div class="note">'+RV.esc(v._fetchError)+"</div>";
  else content='<pre class="vw-pre">'+RV.esc(v.content!=null&&v.content!==""?v.content:"(空日志)")+"</pre>";
  return '<div style="display:flex;gap:6px;margin-bottom:10px;flex-wrap:wrap">'
    +stages.map(function(st){return '<button class="btn small'+(st===cur?" primary":"")+'" type="button" data-mlog="'+st+'">'+st+"</button>"}).join("")
    +"</div>"+content;
}

function pane(t,n,o,which){
  if(which==="report")return fbRenderReport();
  if(which==="logs")return fbRenderLogs();
  if(which==="raw")return '<pre class="mono v-results-pre">'+RV.esc(JSON.stringify(t,null,2))+"</pre>";
  return o+V("编译验证",t.compilation)+V("评估",t.evaluation)+hwPanel(t.evaluation)
    +'<details class="v-results-json"><summary>请求与候选代码</summary><pre class="mono v-results-pre">'+RV.esc(JSON.stringify(n,null,2))+"</pre></details>";
}
function hwPanel(phase){if(RV.renderHwPanel)return RV.renderHwPanel(phase);var hw=phase&&phase.hardware,why=phase&&phase.details&&phase.details.hardware_reason;
if(!hw)return '<div class="v-results-phase"><h3>硬件指标 '+RV.badge("未采集","muted")+'</h3><div class="note">该 run 没有硬件指标'+(why?"："+RV.esc(why):"，本板未启用 perf 采集")+'</div><button class="small" type="button" data-job-act="recapture">重跑并采集</button></div>';
var per={};hwList(hw.per_cluster).forEach(function(c){per[c.cluster]=c.derived||{}});
var cells=hwList(hw.topology&&hw.topology.clusters).map(function(c){var d=per[c.id],n=hwList(c.cpus).length;
if(!d)return '<article class="v-hw-cell is-grey"><div class="v-hw-top"><span class="v-hw-name">'+RV.esc(c.id)+'</span><span class="v-hw-pct">—</span></div><div class="v-hw-sub">'+RV.esc(c.kind||"")+" · "+n+' 核</div><div class="v-hw-bar"><i style="width:0"></i></div><div class="v-hw-meta">本轮未采该簇</div></article>';
var busy=hwFin(d.core_busy)?Math.round(100*d.core_busy):null;
return '<article class="v-hw-cell"><div class="v-hw-top"><span class="v-hw-name">'+RV.esc(c.id)+'</span><span class="v-hw-pct" style="color:'+hwHeat(d.core_busy)+'">'+(null===busy?"—":busy+"%")+'</span></div><div class="v-hw-sub">'+RV.esc(c.kind||"")+" · "+n+' 核</div><div class="v-hw-bar"><i style="width:'+(busy||0)+"%;background:"+hwHeat(d.core_busy)+'"></i></div><div class="v-hw-meta">IPC '+RV.fmt(d.ipc,2)+" · L1D 缺失 "+hwPct(d.l1d_miss_rate)+'</div></article>'}).join("");
var d=hw.derived||{},side=[["IPC",RV.fmt(d.ipc,2)],["L1D 缺失",hwPct(d.l1d_miss_rate)],["分支失败",hwPct(d.branch_miss_rate)],["停顿占比",hwPct(d.stall_ratio)],["核占用",hwPct(d.core_busy)]].map(function(p){return '<div class="v-hw-kv"><span>'+p[0]+"</span><b>"+p[1]+"</b></div>"}).join("");
var absent=hwList(hw.counters).filter(function(c){return !c.supported&&!c.event}).map(function(c){return '<span class="v-hw-tag">'+RV.esc(c.name)+" — "+RV.esc(WHY[c.reason]||c.reason||"无计数器")+"</span>"}).join("");
var scope=hw.scope||{},badges=(hw.unstable?" "+RV.badge("抖动大","warn"):"")+" "+RV.badge(hw.perf_version?"perf "+hw.perf_version:"perf 未探到","muted");
return '<div class="v-results-phase"><h3>硬件指标'+badges+'</h3><div class="v-hw"><div class="v-hw-cells">'+cells+'</div><div class="v-hw-side">'+side+'</div></div>'+(absent?'<div class="v-hw-absent">'+absent+"</div>":"")+'<div class="v-hw-sub" style="margin-top:6px">'+RV.esc((scope.mode||"process")+" · 采样 "+(scope.samples||0)+" 轮 · 主簇 "+(scope.cluster||"—")+" · 内核 "+(hw.kernel||"—"))+"</div></div>"}
function S(t){const e=RV.$("rvJobBody");if(!e)return;k=String(t.job_id||"");fbReset(k);const n=t.request||{},a=t.phase_timings_seconds||{},s="queued"===t.state||"running"===t.state,r=Array.isArray(n.shape)?n.shape.join(" × "):"",i='<div class="row between v-results-jobhead">'+RV.stateBadge(t.state)+'<div class="row"><button class="small" type="button" data-job-act="reuse">复用参数</button><button class="small" type="button" data-job-act="export">↓ 结果 JSON</button>'+("queued"!==t.state||t.assignment_id?"":'<button class="small danger" type="button" data-job-act="cancel">取消排队</button>')+"</div></div>",o=RV.kv([["任务 ID",'<span class="mono">'+RV.esc(t.job_id)+"</span>"],["算子实现",RV.esc(l(n.backend,n.implementation))],["执行板",RV.esc(t.board_id||"待分配")],["Worker",'<span class="mono">'+RV.esc(t.worker_id||"待分配")+"</span>"],["形状与精度",'<span class="mono">'+RV.esc(r||"—")+" / "+RV.esc(n.dtype||"—")+"</span>"],["提交时间",RV.esc(RV.date(t.submitted_at))],["编译耗时",'<span class="mono">'+v(a.compiler)+"</span>"],["评估耗时",'<span class="mono">'+v(a.evaluator)+"</span>"]]);e.innerHTML='<div class="v-results-drawer">'+i+(s?'<div class="note">正在自动等待状态更新；关闭抽屉即停止轮询</div>':"")+(t.error?'<div class="note bad" role="status">'+RV.esc(t.error)+"</div>":"")+'<div class="vw-tabs" role="tablist">'+[["overview","概览 & 硬件"],["report","Report (L2)"],["logs","Logs (L3)"],["raw","原始 JSON"]].map(function(p){return '<button type="button" role="tab" aria-selected="'+(tab===p[0])+'" class="vw-tab'+(tab===p[0]?" active":"")+'" data-mtab="'+p[0]+'">'+p[1]+"</button>"}).join("")+'</div><div id="rvTabPane">'+pane(t,n,o,tab)+"</div></div>";const c=e.querySelector("[data-job-act=reuse]");c&&c.addEventListener("click",function(){try{sessionStorage.setItem("rvbench-reuse",JSON.stringify(n))}catch(t){return void RV.toast("浏览器不允许写入本地暂存")}w(),RV.go("/submit"),RV.toast("已填入上次参数","ok")});const d=e.querySelector("[data-job-act=export]");d&&d.addEventListener("click",function(){u(t,"rvbench-"+String(t.job_id||"job")+".json")});
// 标签页切换：Report / Logs 首次进入时才拉取，避免打开抽屉就打两次请求。
e.querySelectorAll("[data-mtab]").forEach(function(b){b.addEventListener("click",function(){
  tab=b.getAttribute("data-mtab");
  if(tab==="report")fbLoadReport(k);
  if(tab==="logs"){fbLogs._stage=fbLogs._stage||"build";fbLoadLog(k,fbLogs._stage)}
  S(t);
})});
var tabPane=e.querySelector("#rvTabPane");
tabPane&&fbBindLogs(tabPane,k);const p=e.querySelector("[data-job-act=cancel]");p&&p.addEventListener("click",async function(){p.disabled=!0;try{const e=await RV.api("/jobs/"+encodeURIComponent(t.job_id),{method:"DELETE"});e&&e.job_id&&S(e),RV.toast("已取消排队","ok"),RV.refresh()}catch(t){p.disabled=!1,RV.toast(t&&t.message?t.message:"取消失败","bad")}});const _hw=e.querySelector("[data-job-act=recapture]");_hw&&_hw.addEventListener("click",function(){try{sessionStorage.setItem("rvbench-reuse",JSON.stringify(n))}catch(t){return void RV.toast("浏览器不允许写入本地暂存")}w(),RV.go("/submit"),RV.toast("已填入上次参数；提交后该 run 会附带硬件指标","ok")})}async function M(){if(!y){y=!0;try{for(;h;){const t=g,e=h;if(!C||!C.isOpen()){h=null;break}const n=k!==e;let a;const s=Date.now();try{a=await RV.api("/jobs/"+encodeURIComponent(e)+(n?"":"?wait=25"))}catch(e){t===g&&(R(e),h=null);break}if(t===g){if(!C||!C.isOpen()){h=null;break}if(S(a),!["queued","running"].includes(a.state)){h=null;break}!n&&Date.now()-s<500&&await p(1e3)}}}finally{y=!1,h&&C&&C.isOpen()&&M()}}}RV.jobDrawer=function(t){if(!t)return;const e=String(t);h=e;const n=++g;k="";const a=C;if(C=null,a)try{a.close()}catch(t){}C=RV.drawer({title:"任务详情",sub:e,body:'<div id="rvJobBody">'+RV.skeleton(6)+"</div>"}),RV.api("/jobs/"+encodeURIComponent(e)).then(function(t){n===g&&(S(t),M())},function(t){n===g&&R(t)})},RV.register({key:"results",path:"/results",title:"任务记录",group:"工作台",perm:null,nav:!0,async render(s){const r=c();o=r.job?String(r.job):"",s.innerHTML=function(t){return'<div class="stack v-results"><div>'+function(t){const s='<input class="inp grow" type="search" name="search" maxlength="128" placeholder="搜索任务 ID、算子、worker 或代码摘要" aria-label="搜索任务" value="'+RV.esc(t.search||"")+'">';return RV.filterBar([s,RV.select({name:"backend",options:e,value:t.backend||""}),RV.select({name:"kind",options:n,value:t.kind||""}),RV.select({name:"state",options:a,value:t.state||""}),'<button class="primary" type="button" data-act="apply">筛选</button>','<button class="small quiet" type="button" data-act="export">↓ 导出本页 JSON</button>'])}(t)+'</div><div id="resultsBody"><div class="card"><div class="card-bd">'+RV.skeleton(7)+'</div></div></div><div id="resultsPagerSlot"></div></div>'}(r);const l=s.querySelector(".v-results");(function(e){RV.on(e,"[data-act=apply]","click",function(){f(e)}),RV.on(e,"[data-act=export]","click",function(){i?u(i,"rvbench-results-page-"+(Number(i.offset)||0)+".json"):RV.toast("当前页尚未加载完成","warn")}),RV.on(e,"[data-page]","click",function(n){!function(e,n){if(n.disabled)return;const a=n.getAttribute("data-page"),s=d(c()),r="prev"===a?Math.max(0,s-t):s+t;r!==s&&(RV.setQ({offset:r>0?String(r):""}),b(e))}(e,n)}),RV.on(e,"[data-go]","click",function(t){const e=t.getAttribute("data-go");e&&RV.go(e)}),RV.on(e,"tr[data-job]","click",function(t){const e=t.getAttribute("data-job");e&&RV.jobDrawer&&RV.jobDrawer(e)});const n=e.querySelector('[name="search"]');n&&n.addEventListener("keydown",function(t){"Enter"===t.key&&(t.preventDefault(),f(e))});const a={search:"搜索任务",backend:"后端",kind:"任务类型",state:"任务状态"};Object.keys(a).forEach(function(t){const n=e.querySelector('[name="'+t+'"]');n&&n.setAttribute("aria-label",a[t])})})(l),await b(l),o&&RV.jobDrawer&&RV.jobDrawer(o)}})}());
