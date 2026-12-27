// Per-document input method. No keystrokes or field contents leave the document.
(() => {
  let target, host, keys, mode, shift, repeat, moved, previous, lastShift = 0;
  const observer = new MutationObserver(() => {
    if (target && (!target.isConnected || !host.isConnected)) hide();
  });
  const editable = e => e && !e.disabled && !e.readOnly && e.inputMode !== 'none' &&
    (e.isContentEditable || e.localName === 'textarea' ||
     (e.localName === 'input' && /^(text|search|password|url|tel|email|number)$/.test(e.type)));
  const stop = () => { clearTimeout(repeat); repeat = null; };
  function restore() {
    if (moved) moved.style.translate = previous;
    moved = null;
  }
  function hide() {
    stop(); restore(); observer.disconnect(); target = null;
    host?.remove(); host = null;
  }
  function position() {
    if (!target || !target.isConnected) return hide();
    restore();
    const box = target.getBoundingClientRect(), top = host.getBoundingClientRect().top;
    const overlap = Math.min(box.bottom, box.top + 56) - top + 10;
    if (overlap <= 0) return;
    target.scrollIntoView({block:'center', behavior:'instant'});
    const r = target.getBoundingClientRect();
    const dy = Math.min(r.bottom, r.top + 56) - top + 10;
    if (dy > 0) {
      moved = target.closest('form, [role=dialog]') || target;
      previous = moved.style.translate;
      moved.style.translate = `0 -${dy}px`;
    }
  }
  function layout() {
    const numeric = mode === 'digits';
    const rows = numeric ? ['123','456','789',['ABC','0','⌫'],['⌄','.','Enter']] :
      mode === 'symbols' ? ['1234567890', '@#$%&-+()', ['ABC',...`!?/:;"'`, '⌫']] :
      ['qwertyuiop','asdfghjkl',['⇧',...'zxcvbnm','⌫']];
    if (!numeric) rows.push([...(mode === 'symbols' ? [] : ['123']),'⌄',target.type==='email'?'@':',','Space','.','Enter']);
    keys.replaceChildren();
    for (const row of rows) {
      const line = document.createElement('div');
      for (const key of row) {
        const b = document.createElement('button');
        b.type = 'button'; b.tabIndex = -1; b.dataset.key = key;
        b.textContent = key === '⇧' && shift === 2 ? '⇪' : shift && key.length === 1 ? key.toUpperCase() : key;
        if (key === 'Space') b.className = 'space';
        else if (key === 'Enter' || (key === '⇧' && shift)) b.className = 'accent';
        else if (key.length > 1 || '⇧⌫⌄'.includes(key)) b.className = 'special';
        line.append(b);
      }
      keys.append(line);
    }
  }
  function press(key) {
    const field = target;
    if (!field || !field.isConnected) return hide();
    if (key === '⌄') { field.blur(); return hide(); }
    if (key === '⇧') {
      const now = Date.now();
      shift = shift === 1 && now-lastShift < 350 ? 2 : shift ? 0 : 1;
      lastShift = now; return layout();
    }
    if (key === '123' || key === 'ABC') { mode = key === '123' ? 'symbols' : 'letters'; return layout(); }
    const value = key === 'Space' ? ' ' : key === '⌫' ? 'Backspace' : shift && key.length === 1 ? key.toUpperCase() : key;
    const event = type => field.dispatchEvent(new KeyboardEvent(type,{key:value,bubbles:true,cancelable:true,composed:true}));
    if (event('keydown') && target === field) {
      if (key === 'Enter' && field.localName === 'input') {
        const form = field.form;
        const next = form && Array.from(form.elements).filter(editable);
        const i = next && next.indexOf(field);
        if (next?.[i+1]) next[i+1].focus();
        else if (form) form.requestSubmit();
        else field.blur();
      } else if (key === 'Enter') document.execCommand('insertLineBreak');
      else if (key === '⌫') document.execCommand('delete');
      else document.execCommand('insertText',false,value);
    }
    event('keyup');
    if (shift === 1 && key !== '⌫' && target === field) { shift = 0; layout(); }
  }
  function show(field) {
    if (!editable(field) || target === field) return;
    hide(); target = field; shift = 0;
    mode = /^(tel|number|numeric|decimal)$/.test(field.inputMode || field.type) ? 'digits' : 'letters';
    host = document.createElement('div'); host.id = 'redfin-input';
    host.style.cssText = 'all:initial!important;display:block!important;position:fixed!important;inset:auto 0 0!important;z-index:2147483647!important;touch-action:none!important';
    const root = host.attachShadow({mode:'closed'});
    root.innerHTML = `<style>
      section{background:var(--surface,#17171c);padding:7px 3px 9px;border-radius:18px 18px 0 0;box-shadow:0 -3px 12px #0003;touch-action:none;-webkit-user-select:none}
      div{display:flex;justify-content:center;gap:4px;margin:5px 0}
      button{border:0;border-radius:9px;background:var(--fill2,#383a42);color:var(--text,#fff);height:clamp(32px,7vh,49px);font:400 19px 'Medeo Sans',sans-serif;padding:0;min-width:0;flex:1;touch-action:none;-webkit-tap-highlight-color:transparent}
      div:nth-child(2) button:not(:last-child):nth-last-child(9):first-child{margin-left:4%}
      div:nth-child(2):has(button:nth-child(9)){padding-right:4%}
      .special,.accent{flex:1.55;font-size:16px;background:var(--fill,#292b32)}
      .accent{background:var(--accent,#397af1);color:white;font-size:14px;flex:1.9}
      .space{flex:4;font-size:14px}button:active{background:var(--accent,#397af1);color:white}
    </style><section aria-label="Keyboard"></section>`;
    keys = root.querySelector('section'); layout();
    keys.addEventListener('pointerdown', e => {
      e.preventDefault(); e.stopPropagation(); stop();
      const key = e.target.dataset.key;
      if (!key) return;
      keys.setPointerCapture(e.pointerId); press(key);
      if (key === '⌫') repeat = setTimeout(function erase(){
        if (target !== field) return;
        press(key); repeat = setTimeout(erase,65);
      },420);
    });
    for (const type of ['pointerup','pointercancel','lostpointercapture']) keys.addEventListener(type,stop);
    host.addEventListener('mousedown',e=>e.preventDefault());
    document.documentElement.append(host);
    observer.observe(document.documentElement,{subtree:true,childList:true});
    position();
  }
  document.addEventListener('focusin',e=>show(e.composedPath()[0]),true);
  document.addEventListener('focusout',e=>{if(e.composedPath()[0]===target)hide()},true);
  window.addEventListener('pagehide',hide);
  window.addEventListener('resize',()=>{if(target)position()});
})();
