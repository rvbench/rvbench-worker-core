/* ===== adapter-worker.js ===== */
(function(){
  RV.applyWorkerAdapter = function(){
    if (!RV.loaders) return;
    RV.loaders.bootstrap = async () => ({ value: null });
    RV.loaders.capabilities = async () => ({ value: await RV.api("/capabilities", { silent: true }) });
    RV.loaders.summary = async () => ({ value: await RV.api("/observability/summary", { silent: true }) });
    RV.loaders.jobs = async () => {
      const list = await RV.api("/jobs", { silent: true });
      return { value: Array.isArray(list) ? list : [] };
    };
    RV.loaders.flags = async () => ({ value: await RV.api("/flags", { silent: true }) });
    RV.loaders.flagsAudit = async () => ({ value: await RV.api("/flags/audit?limit=50", { silent: true }) });
    RV.loaders.caps = async () => {
      const c = await RV.load("capabilities");
      return { value: c ? [c] : [] };
    };
    RV.loaders.recent = async () => {
      const list = await RV.load("jobs");
      return { value: Array.isArray(list) ? list.slice(0, 20) : [] };
    };
    RV.loaders.kpi = async () => ({ value: await RV.load("summary") });
    RV.loaders.facilities = async () => ({ value: [] });
    RV.loaders.features = async () => ({ value: [] });
    RV.loaders.workers = async () => ({ value: [] });
    RV.loaders.records = async () => ({ value: [] });
    RV.loaders.instance = async () => ({ value: null });
    RV.loaders.sessions = async () => ({ value: [] });
    RV.loaders.tokens = async () => ({ value: [] });
    RV.loaders.users = async () => ({ value: [] });
    RV.loaders.audit = async () => ({ value: [] });
  };
})();
