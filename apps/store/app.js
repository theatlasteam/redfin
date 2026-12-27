mount((b) => {
  const escapeText = (t) => String(t == null ? '' : t).replace(/[&<>\"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const store = window.redfin && window.redfin.modules;
  const icon = (n) => (n ? '<img alt="" src="' + n.replace(/"/g, '&quot;') + '" loading="lazy">' : '');
  const glyph = (m) => (/shell/i.test(m.category || '') ? '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><path d="M5 6h14M12 6v12M8 14l4 4 4-4"/></svg>'
    : /app/i.test(m.kind || '') ? '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><rect x="4" y="4" width="7" height="7" rx="2"/><rect x="13" y="4" width="7" height="7" rx="2"/><rect x="4" y="13" width="7" height="7" rx="2"/><rect x="13" y="13" width="7" height="7" rx="2"/></svg>'
    : '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><path d="M12 3v4M12 17v4M3 12h4M17 12h4M5.6 5.6l2.8 2.8M15.6 15.6l2.8 2.8M18.4 5.6l-2.8 2.8M8.4 15.6l-2.8 2.8"/><circle cx="12" cy="12" r="3"/></svg>');

  const head = el('div', 'store-head');
  head.innerHTML = '<div class="store-brand"><img class="store-logo" src="/modules/org.redfin.uikit/ui/logo.svg" alt="Redfin"><div><h1>Store</h1><p>Community modules for Redfin</p></div></div>';
  const refreshBtn = el('button', 'btn sq', '<svg viewBox="0 0 24 24"><path d="M20 11a8 8 0 1 0-2.3 5.7"/><path d="M20 4v7h-7"/></svg>');
  refreshBtn.type = 'button';
  refreshBtn.setAttribute('aria-label', 'Refresh catalog');
  head.append(refreshBtn);

  const filters = el('div', 'filters');
  const cats = ['All', 'Shell', 'Apps', 'Demo', 'System'];
  let active = 'All';
  cats.forEach((c) => {
    const btn = el('button', 'chip-btn', c);
    btn.type = 'button';
    btn.setAttribute('aria-pressed', c === active);
    btn.onclick = () => { active = c; $$('.chip-btn', filters).forEach((x) => x.setAttribute('aria-pressed', x === btn)); paint(); };
    filters.append(btn);
  });

  const list = el('div', 'store-list');
  list.style.cssText = 'display:flex;flex-direction:column;gap:12px';
  const toast = el('div', 'store-toast');
  toast.setAttribute('role', 'status');
  const scrim = el('div', 'store-scrim');
  scrim.innerHTML = '<div class="store-panel" role="dialog" aria-modal="true"><h2></h2><p></p><div class="row"><button type="button" class="btn" data-cancel>Cancel</button><button type="button" class="btn inv" data-ok>Remove</button></div></div>';
  const panel = scrim.firstChild, panelTitle = $('h2', panel), panelText = $('p', panel);
  let confirm = null, busy = null, catalog = [], loadError = null;

  const showToast = (msg) => {
    toast.textContent = msg; toast.classList.add('show');
    clearTimeout(showToast.t); showToast.t = setTimeout(() => toast.classList.remove('show'), 2200);
  };
  const spinner = () => '<span class="spinner"><i></i><i></i><i></i></span>';
  const closeConfirm = () => { scrim.classList.remove('open'); confirm = null; };
  scrim.onclick = (e) => { if (e.target === scrim || e.target.closest('[data-cancel]')) closeConfirm(); };
  $('[data-ok]', panel).onclick = () => { const fn = confirm; closeConfirm(); fn && fn(); };

  const category = (m) => {
    const c = (m.category || '').toLowerCase();
    if (c === 'shell') return 'Shell';
    if (c === 'demo') return 'Demo';
    if (m.apps && m.apps.length) return 'Apps';
    return 'System';
  };
  const matches = (m) => active === 'All' || category(m) === active;

  function paint() {
    if (busy) return;
    list.replaceChildren();
    if (loadError) {
      const e = el('div', 'store-empty store-error');
      e.innerHTML = '<div>Could not load the module store.</div><p>' + escapeText(loadError) + '</p>';
      const retry = el('button', 'btn pri', 'Try again');
      retry.type = 'button'; retry.onclick = load;
      e.append(retry); list.append(e); return;
    }
    if (!catalog.length) { list.append(el('div', 'store-empty', 'No modules are available in the catalog.')); return; }
    const shown = catalog.filter(matches);
    if (!shown.length) { list.append(el('div', 'store-empty', 'Nothing in this category yet.')); return; }
    for (const m of shown) {
      const card = el('article', 'store-card');
      const h = el('div', 'mod-head');
      const ic = el('div', 'mod-icon');
      ic.innerHTML = m.icon ? icon(m.icon) : glyph(m);
      if (m.icon) { const img = $('img', ic); img && (img.onerror = () => { ic.innerHTML = glyph(m); }); }
      const title = el('div', 'mod-title');
      title.innerHTML = '<b>' + escapeText(m.name) + '</b>';
      const meta = el('div', 'mod-meta');
      const tags = ['v' + m.version, m.author || 'community', category(m)];
      if (m.installed) tags.push(m.update_available ? 'update available' : 'installed');
      for (const t of tags) { const tag = el('span', 'tag' + (t.includes('installed') || t === 'update available' ? ' installed' : ''), escapeText(t)); meta.append(tag); }
      title.append(meta);
      h.append(ic, title);
      card.append(h, el('p', 'mod-desc', escapeText(m.description || 'No description provided.')));
      const actions = el('div', 'mod-actions');
      if (!m.installed || m.update_available) {
        const btn = el('button', 'btn pri', m.installed ? 'Update' : 'Install');
        btn.type = 'button';
        btn.onclick = () => install(m, btn);
        actions.append(btn);
      }
      if (m.installed) {
        const btn = el('button', 'btn', 'Remove');
        btn.type = 'button';
        btn.onclick = () => askRemove(m);
        actions.append(btn);
      }
      card.append(actions);
      list.append(card);
    }
  }

  function setBusy(value) {
    busy = value;
    $$('button', b).forEach((x) => { x.disabled = !!value; });
    refreshBtn.disabled = !!value;
  }

  async function load() {
    if (!store || typeof store.storeCatalog !== 'function') {
      loadError = 'Module service unavailable on this device.';
      paint(); return;
    }
    loadError = null;
    if (!catalog.length) list.replaceChildren(el('div', 'store-empty', '<span class="spinner"><i></i><i></i><i></i></span>'));
    try { catalog = await store.storeCatalog() || []; loadError = null; }
    catch (e) { loadError = e && e.message ? e.message : String(e); }
    paint();
  }

  async function install(m, btn) {
    if (busy) return;
    const old = btn.innerHTML;
    btn.innerHTML = spinner();
    setBusy('install');
    try {
      await store.storeInstall(m.id);
      setBusy(null);
      showToast(m.name + ' installed');
      await load();
    } catch (e) {
      showToast('Install failed');
      btn.innerHTML = old;
      setBusy(null); paint();
      const err = el('div', 'store-empty store-error');
      err.innerHTML = '<div>Could not install ' + escapeText(m.name) + '.</div><p>' + escapeText(e && e.message ? e.message : String(e)) + '</p>';
      const ok = el('button', 'btn pri', 'OK'); ok.type = 'button'; ok.onclick = () => { err.remove(); paint(); };
      err.append(ok); list.prepend(err);
    }
  }

  function askRemove(m) {
    panelTitle.textContent = 'Remove ' + m.name + '?';
    panelText.textContent = m.apps && m.apps.length ? 'Its apps will be removed too. Installed data may be lost.' : 'This module will be removed from Redfin.';
    confirm = () => remove(m);
    scrim.classList.add('open');
  }

  async function remove(m) {
    if (busy) return;
    setBusy('remove');
    try {
      await store.storeRemove(m.id);
      setBusy(null);
      showToast(m.name + ' removed');
      await load();
    } catch (e) {
      setBusy(null);
      showToast(e && e.message ? e.message : 'Remove failed');
      paint();
    }
  }

  refreshBtn.onclick = () => { if (!busy) load(); };
  b.append(head, filters, list, toast, scrim);

  if (store && typeof store.on === 'function') {
    try {
      store.on('store_changed', () => { if (!busy && !scrim.classList.contains('open')) load(); });
    } catch (_) {}
  }
  load();
  return () => { clearTimeout(showToast.t); };
});
