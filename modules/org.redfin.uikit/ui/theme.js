// All packaged apps share the local API origin. Avoid a network round trip at startup.
(() => {
  function sync() {
    try {
      const cfg = JSON.parse(localStorage.getItem('redfin.cfg') || '{}');
      const root = document.documentElement;
      root.classList.toggle('light', !!cfg.light);
      if (/^#[0-9a-f]{6}$/i.test(cfg.accent)) root.style.setProperty('--accent', cfg.accent);
    } catch { /* Storage may be disabled in standalone previews. */ }
  }
  sync();
  addEventListener('storage', e => { if (e.key === 'redfin.cfg') sync(); });
})();
