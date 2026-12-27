window.RedfinKit=(()=>{

const $=(s,r=document)=>r.querySelector(s),$$=(s,r=document)=>[...r.querySelectorAll(s)];
const esc=t=>String(t==null?'':t).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const el=(tag,cls,html)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(html!=null)e.innerHTML=html;return e};

/* |x/a|^4 + |y/b|^4 = 1, with a = b so corners never stretch.
   Squares are one full superellipse; wider shapes get straight edges between true corners. */
function shape(el){shapeEl(el)}
function shapeEl(el){
  const w=el.offsetWidth,h=el.offsetHeight;
  if(!w||!h)return;
  const r=Math.min(+el.dataset.r||h/2,w/2,h/2);
  const q=Array.from({length:33},(_,i)=>{
    const t=i/32*Math.PI/2;
    return [r*Math.sqrt(Math.abs(Math.cos(t))),r*Math.sqrt(Math.abs(Math.sin(t)))];
  });
  const back=[...q].reverse();
  const p=[
    ...back.map(([x,y])=>[w-r+x,r-y]),
    ...q.map(([x,y])=>[w-r+x,h-r+y]),
    ...back.map(([x,y])=>[r-x,h-r+y]),
    ...q.map(([x,y])=>[r-x,r-y])
  ];
  el.style.clipPath=`path("M${p.map(([x,y])=>x.toFixed(2)+' '+y.toFixed(2)).join('L')}Z")`;
}
const ro=new ResizeObserver(list=>list.forEach(e=>shapeEl(e.target)));
const watch=root=>$$('.se',root).forEach(e=>ro.observe(e,{box:'border-box'}));
const unwatch=root=>$$('.se',root).forEach(e=>ro.unobserve(e));

function slider(s,change=()=>{}){
  s.innerHTML='<div class="track"></div><div class="fillbar"></div><div class="thumb"></div>';
  const inset=s.classList.contains('thick')?32:24;
  let v,down=false;
  const set=(x,notify=true)=>{
    v=Math.min(100,Math.max(0,Math.round(x)));
    s.style.setProperty('--p',v/100);s.setAttribute('aria-valuenow',v);if(notify)change(v);
  };
  s.tabIndex=0;s.setAttribute('role','slider');s.setAttribute('aria-valuemin',0);s.setAttribute('aria-valuemax',100);
  const from=e=>{const r=s.getBoundingClientRect();set((e.clientX-r.left-inset)/(r.width-inset*2)*100)};
  s.onpointerdown=e=>{down=true;s.setPointerCapture(e.pointerId);s.classList.add('drag');from(e)};
  s.onpointermove=e=>{if(down)from(e)};
  s.onpointerup=s.onpointercancel=()=>{down=false;s.classList.remove('drag')};
  s.onkeydown=e=>{const d={ArrowRight:1,ArrowUp:1,ArrowLeft:-1,ArrowDown:-1}[e.key];if(d){e.preventDefault();set(v+d*5)}};
  set(+s.dataset.value,false);
  return value=>{if(!down)set(value,false)};
}

function toggle(s,change){
  const t=$('i',s),isOn=()=>s.getAttribute('aria-checked')==='true';
  const set=on=>{s.setAttribute('aria-checked',on);change(on)};
  let start=null,was,moved;
  s.onpointerdown=e=>{start=e.clientX;was=isOn();moved=false;s.setPointerCapture(e.pointerId);s.classList.add('press')};
  s.onpointermove=e=>{
    if(start===null)return;
    const dx=e.clientX-start;if(Math.abs(dx)>4)moved=true;if(!moved)return;
    const x=Math.min(16,Math.max(0,(was?16:0)+dx));
    s.classList.add('drag');t.style.transform=`translateX(${x}px)`;
  };
  s.onpointerup=s.onpointercancel=e=>{
    if(start===null)return;
    const startX=start;start=null;s.classList.remove('press','drag');t.style.transform='';
    if(e.type==='pointerup')set(moved ? (was?16:0)+e.clientX-startX>8 : !was);
  };
  s.onclick=e=>{if(!e.detail)set(!isOn())};
}
const palette=[['Blue','#3E82F7','#fff'],['Green','#2FB866','#fff'],['Violet','#8B6CF6','#fff'],['Coral','#F0564A','#fff'],['Gray','#8E8E96','#fff']];

/* ---------- high-level app builders (used by the Store and community modules) ---------- */
function prep(node){node.classList.add('se');if(!node.dataset.r)node.dataset.r=24;return node;}
function button(label,opts={}){
  const b=el('button','btn se '+(opts.cls||''),(opts.icon?opts.icon+' ':'')+esc(label));
  b.type='button';b.dataset.r=opts.r||24;
  if(opts.wide)b.classList.add('wide');
  if(opts.ariaLabel)b.setAttribute('aria-label',opts.ariaLabel);
  if(opts.disabled)b.disabled=true;
  if(opts.onClick)b.onclick=opts.onClick;
  return b;
}
function card(...children){
  const c=el('div','card se');c.dataset.r=32;
  for(const x of children)if(x!=null)c.append(x);
  return c;
}
function list(...rows){
  const l=el('div','list se');l.dataset.r=32;
  for(const x of rows)if(x!=null)l.append(x);
  return l;
}
function row(title,opts={}){
  const r=el('div','item');r.style.gap='12px';
  r.innerHTML=(opts.icon||'')+`<span class="grow">${esc(title)}${opts.sub?`<small>${esc(opts.sub)}</small>`:''}</span>`;
  if(opts.value!=null&&opts.value!=='')r.append(el('span','muted',esc(opts.value)));
  if(opts.control)r.append(opts.control);
  if(opts.onClick)r.onclick=opts.onClick;
  return r;
}
function switchRow(title,opts={}){
  const sw=prep(el('button','switch','<i></i>'));
  sw.setAttribute('role','switch');sw.setAttribute('aria-label',opts.ariaLabel||title);
  sw.setAttribute('aria-checked',opts.checked?'true':'false');
  let checked=!!opts.checked;
  toggle(sw,on=>{checked=on;opts.onChange&&opts.onChange(on)});
  const r=row(title,{...opts,control:sw});
  r.onclick=e=>{if(e.target!==sw&&!sw.contains(e.target)){checked=!checked;sw.setAttribute('aria-checked',checked);opts.onChange&&opts.onChange(checked)}};
  return {el:r,get value(){return checked},set(on){checked=!!on;sw.setAttribute('aria-checked',checked)}};
}
function sliderRow(title,opts={}){
  const box=el('div','sbox');box.style.padding='10px 0';
  const head=el('div','head');head.style.cssText='display:flex;justify-content:space-between;margin-bottom:8px';
  head.innerHTML=`<span>${esc(title)}</span><span class="value"></span>`;
  const s=prep(el('div','slider'));s.dataset.r=26;
  s.dataset.value=String(opts.value==null?50:opts.value);
  box.append(head,s);
  const render=v=>{$('.value',head).textContent=(opts.format?opts.format(v):v+'%')};
  render(+s.dataset.value);
  const set=slider(s,v=>{render(v);opts.onChange&&opts.onChange(v)});
  return {el:box,set(v){set(v);render(v)}};
}
function chips(options,value,onChange){
  const wrap=el('div','row');wrap.style.cssText='gap:8px;flex-wrap:wrap';
  let current=value;
  const opts=options.map(o=>typeof o==='object'?o:{label:o,value:o});
  for(const o of opts){
    const b=prep(el('button','chip',esc(o.label)));b.type='button';b.dataset.r=20;
    b.setAttribute('aria-pressed',o.value===current?'true':'false');
    b.onclick=()=>{current=o.value;for(const x of wrap.children)x.setAttribute('aria-pressed',x===b?'true':'false');onChange&&onChange(current)};
    wrap.append(b);
  }
  return {el:wrap,get value(){return current}};
}
function segmented(options,value,onChange){
  const opts=options.map(o=>typeof o==='object'?o:{label:o,value:o});
  const s=el('div','seg se');s.dataset.r=24;s.style.setProperty('--n',opts.length);
  let idx=Math.max(0,opts.findIndex(o=>o.value===value));
  s.style.setProperty('--i',idx);
  const ind=el('span','ind se');ind.dataset.r=22;s.append(ind);
  opts.forEach((o,i)=>{const b=el('button',i===idx?'on':'',esc(o.label));b.type='button';b.onclick=()=>{idx=i;s.style.setProperty('--i',i);[...s.querySelectorAll('button')].forEach((x,j)=>x.classList.toggle('on',j===i));onChange&&onChange(o.value)};s.append(b)});
  return {el:s,get value(){return opts[idx].value}};
}
function input(opts={}){
  const i=prep(el('input','kit-input'));i.dataset.r=opts.r||24;
  i.type=opts.type||'text';i.placeholder=opts.placeholder||'';i.value=opts.value||'';
  if(opts.ariaLabel)i.setAttribute('aria-label',opts.ariaLabel);
  if(opts.autocomplete)i.setAttribute('autocomplete',opts.autocomplete);
  if(opts.onInput)i.oninput=e=>opts.onInput(e.target.value);
  return i;
}
let toastTimer;
function toast(message,ms=2000){
  let t=$('#toast');
  if(!t){t=prep(el('div','', ''));t.id='toast';t.dataset.r=23;t.setAttribute('role','status');document.body.append(t);watch(t)}
  t.textContent=message;t.classList.add('show');
  clearTimeout(toastTimer);toastTimer=setTimeout(()=>t.classList.remove('show'),ms);
}
function modal({title,body='',fields=[],ok='OK',cancel='Cancel',danger=false,sheet=false,onOk}){
  return new Promise(resolve=>{
    const scrim=el('div','scrim'+(sheet?' sheet':''));scrim.style.cssText='position:fixed;inset:0;z-index:50';
    const panel=el('div','panel se');panel.dataset.r=56;panel.setAttribute('role','dialog');panel.setAttribute('aria-modal','true');
    panel.innerHTML=`<p style="font-size:20px">${esc(title)}</p>${body?`<p class="sub">${esc(body)}</p>`:''}`;
    for(const f of fields){
      const i=input({type:f.type||'text',placeholder:f.hint||'',value:f.value||'',ariaLabel:f.hint||''});i.style.marginBottom='8px';panel.append(i);
    }
    const err=el('div','note');err.style.cssText='padding:0;min-height:0;color:#ff6b6b';panel.append(err);
    const actions=el('div','row');actions.style.cssText='justify-content:flex-end;gap:8px;margin-top:4px';
    const cancelBtn=button(cancel,{onClick:()=>close(false)});
    const okBtn=button(ok,{cls:danger?'inv':'pri',onClick:async()=>{
      try{const vals=[...panel.querySelectorAll('input')].map(x=>x.value);const res=await onOk?.(vals);if(res===false)return;close(res===undefined?true:res)}
      catch(e){err.textContent=e.message||String(e)}
    }});
    actions.append(cancelBtn,okBtn);panel.append(actions);scrim.append(panel);document.body.append(scrim);
    watch(panel);requestAnimationFrame(()=>{scrim.classList.add('open');panel.querySelector('input')?.focus()});
    function close(v){scrim.classList.remove('open');unwatch(panel);setTimeout(()=>scrim.remove(),220);resolve(v)}
    scrim.onclick=e=>{if(e.target===scrim)close(false)};
  });
}
function confirm(title,body,opts={}){return modal({title,body,ok:opts.ok||'OK',danger:opts.danger,onOk:()=>true})}
function app(title,start){
  let b=$('main.body');
  if(!b){b=el('main','body');document.body.append(b)}
  if(title)b.append(el('h2','',esc(title)));
  const cleanup=start(b);
  for(const c of $$('.pill,.field,.key',b)){c.classList.add('se');if(!c.dataset.r)c.dataset.r=24}
  watch(b);
  if(typeof cleanup==='function')addEventListener('pagehide',cleanup,{once:true});
  return cleanup;
}

const api={watch,unwatch,shape:shapeEl,slider,toggle,palette,el,$,$$,esc,button,card,list,row,switchRow,sliderRow,chips,segmented,input,toast,modal,confirm,app,sheet:opts=>modal({...opts,sheet:true})};
return api;
})();
window.RedfinUI=window.RedfinKit;
