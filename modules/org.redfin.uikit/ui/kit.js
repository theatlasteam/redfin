window.RedfinKit=(()=>{

const $=(s,r=document)=>r.querySelector(s),$$=(s,r=document)=>[...r.querySelectorAll(s)];
const esc=t=>String(t==null?'':t).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const el=(tag,cls,html)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(html!=null)e.innerHTML=html;return e};

/* |x/a|^4 + |y/b|^4 = 1, with a = b so corners never stretch.
   Squares are one full superellipse; wider shapes get straight edges between true corners. */
const SHAPE_STEPS=16;
const SHAPE_UNIT=Array.from({length:SHAPE_STEPS+1},(_,i)=>{
  const t=i/SHAPE_STEPS*Math.PI/2;
  return [Math.sqrt(Math.abs(Math.cos(t))),Math.sqrt(Math.abs(Math.sin(t)))];
});
const SHAPE_CACHE=new Map();
function shapePath(w,h,r){
  const key=w+'|'+h+'|'+r;
  let d=SHAPE_CACHE.get(key);
  if(d)return d;
  d=`M${(w-r).toFixed(1)} 0`;
  for(let i=1;i<=SHAPE_STEPS;i++){const [x,y]=SHAPE_UNIT[i];d+=`L${(w-r+r*x).toFixed(1)} ${(r-r*y).toFixed(1)}`}
  for(let i=SHAPE_STEPS-1;i>=0;i--){const [x,y]=SHAPE_UNIT[i];d+=`L${(w-r+r*x).toFixed(1)} ${(h-r+r*y).toFixed(1)}`}
  for(let i=1;i<=SHAPE_STEPS;i++){const [x,y]=SHAPE_UNIT[i];d+=`L${(r-r*x).toFixed(1)} ${(h-r+r*y).toFixed(1)}`}
  for(let i=SHAPE_STEPS-1;i>=0;i--){const [x,y]=SHAPE_UNIT[i];d+=`L${(r-r*x).toFixed(1)} ${(r-r*y).toFixed(1)}`}
  d+='Z';
  if(SHAPE_CACHE.size>512)SHAPE_CACHE.clear();
  SHAPE_CACHE.set(key,d);return d;
}
function shape(el){shapeEl(el)}
function shapeEl(el){
  const w=el.offsetWidth,h=el.offsetHeight;
  if(!w||!h)return;
  const r=Math.min(+el.dataset.r||h/2,w/2,h/2);
  el.style.clipPath=`path("${shapePath(w,h,r)}")`;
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


/* ---------- salted PIN/password hashing (matches api-daemon lock.secret format) ---------- */
function sha256Hex(input){
  const K=new Uint32Array([0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2]);
  const bytes=[];
  for(let i=0;i<input.length;i++){const c=input.charCodeAt(i);if(c<128)bytes.push(c);else if(c<2048){bytes.push(192|(c>>6),128|(c&63))}else{bytes.push(224|(c>>12),128|((c>>6)&63),128|(c&63))}}
  const bitLen=bytes.length*8;
  bytes.push(0x80);while(bytes.length%64!==56)bytes.push(0);
  const hi=Math.floor(bitLen/0x100000000),lo=bitLen>>>0;
  bytes.push((hi>>>24)&255,(hi>>>16)&255,(hi>>>8)&255,hi&255,(lo>>>24)&255,(lo>>>16)&255,(lo>>>8)&255,lo&255);
  let H=[0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
  const rotr=(x,n)=>(x>>>n)|(x<<(32-n));
  for(let off=0;off<bytes.length;off+=64){
    const W=new Uint32Array(64);
    for(let i=0;i<16;i++)W[i]=((bytes[off+i*4]<<24)|(bytes[off+i*4+1]<<16)|(bytes[off+i*4+2]<<8)|bytes[off+i*4+3])>>>0;
    for(let i=16;i<64;i++){
      const s0=rotr(W[i-15],7)^rotr(W[i-15],18)^(W[i-15]>>>3);
      const s1=rotr(W[i-2],17)^rotr(W[i-2],19)^(W[i-2]>>>10);
      W[i]=(W[i-16]+s0+W[i-7]+s1)>>>0;
    }
    let [a,b,c,d,e,f,g,h]=H;
    for(let i=0;i<64;i++){
      const S1=rotr(e,6)^rotr(e,11)^rotr(e,25);
      const ch=(e&f)^((~e)&g);
      const t1=(h+S1+ch+K[i]+W[i])>>>0;
      const S0=rotr(a,2)^rotr(a,13)^rotr(a,22);
      const maj=(a&b)^(a&c)^(b&c);
      const t2=(S0+maj)>>>0;
      h=g;g=f;f=e;e=(d+t1)>>>0;d=c;c=b;b=a;a=(t1+t2)>>>0;
    }
    H=[(H[0]+a)>>>0,(H[1]+b)>>>0,(H[2]+c)>>>0,(H[3]+d)>>>0,(H[4]+e)>>>0,(H[5]+f)>>>0,(H[6]+g)>>>0,(H[7]+h)>>>0];
  }
  return H.map(x=>x.toString(16).padStart(8,'0')).join('');
}
function randomSalt(){
  const b=new Uint8Array(16);
  if(globalThis.crypto&&crypto.getRandomValues)crypto.getRandomValues(b);
  else for(let i=0;i<b.length;i++)b[i]=Math.floor(Math.random()*256);
  return Array.from(b,x=>x.toString(16).padStart(2,'0')).join('');
}
function newSecret(secret){const salt=randomSalt();return 'sha256$'+salt+'$'+sha256Hex(salt+':'+secret)}
function isLegacySecret(stored){return typeof stored==='string'&&stored.length>0&&!stored.startsWith('sha256$')}
function verifySecret(secret,stored){
  if(typeof stored!=='string'||!stored)return false;
  if(stored.startsWith('sha256$')){
    const parts=stored.split('$');if(parts.length!==3)return false;
    const got='sha256$'+parts[1]+'$'+sha256Hex(parts[1]+':'+secret);
    let diff=got.length^stored.length;
    for(let i=0;i<Math.max(got.length,stored.length);i++)diff|=(got.charCodeAt(i)||0)^(stored.charCodeAt(i)||0);
    return diff===0;
  }
  return secret===stored;
}

const api={watch,unwatch,shape:shapeEl,slider,toggle,palette,el,$,$$,esc,button,card,list,row,switchRow,sliderRow,chips,segmented,input,toast,modal,confirm,app,sheet:opts=>modal({...opts,sheet:true}),sha256Hex,newSecret,verifySecret,isLegacySecret};
return api;
})();
window.RedfinUI=window.RedfinKit;
