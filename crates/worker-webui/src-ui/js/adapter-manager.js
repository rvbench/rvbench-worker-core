/* ===== adapter-manager.js ===== */
(function(){
  const ORIG = Object.assign({}, RV.loaders || {});
  RV.applyManagerAdapter = function(){
    if (!RV.loaders) return;
    Object.keys(ORIG).forEach(k => { RV.loaders[k] = ORIG[k]; });
  };
})();
