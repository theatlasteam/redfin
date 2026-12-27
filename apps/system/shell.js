
const $=(s,r=document)=>r.querySelector(s), $$=(s,r=document)=>[...r.querySelectorAll(s)];
const clamp=(v,a=0,b=1)=>Math.min(b,Math.max(a,v)), lerp=(a,b,t)=>a+(b-a)*t;
const el=(tag,cls,html)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(html!=null)e.innerHTML=html;return e};
const load=(k,d)=>{try{return JSON.parse(localStorage.getItem(k))??d}catch{return d}};
const save=(k,v)=>{try{localStorage.setItem(k,JSON.stringify(v))}catch{}};

/* ---------- config (picks up the setup wizard's state) ---------- */
async function boot() {
  const settings=window.redfin.settings;
  const params=new URLSearchParams(location.search);
  const done=await settings.get('setup.completed');
  let ftu={};
  if(done!==true && params.get('skip_setup')!=='1') {
    const frame=document.createElement('iframe');
    frame.id='setup';frame.src='/apps/setup/';frame.title='Redfin Setup';
    ftu=await new Promise(resolve=>{
      function receive(e){
        if(e.origin!==location.origin || e.source!==frame.contentWindow || e.data?.type!=='redfin:ftu-complete')return;
        removeEventListener('message',receive);resolve(e.data.payload||{});
      }
      addEventListener('message',receive);document.body.append(frame);
    });
    frame.remove();
  } else {
    [ftu.lockType,ftu.lockSecret]=await Promise.all(['lock.type','lock.secret'].map(k=>settings.get(k)));
  }
  const [installed,layout]=await Promise.all([redfin.apps.list(),fetch('layout.json').then(r=>r.json())]);
  startShell(ftu,settings,installed,layout);
}
function startShell(ftu,settings,installed,layout){
const cfg=Object.assign({fast:true,light:false,accent:'#3E82F7',wall:'ember',shape:'squircle',dock:'glass',speed:1,
  clock24:ftu.clock24??true, wifi:ftu.wifiConnected??true, dnd:false, torch:false, night:false,
  },load('redfin.cfg',{}));
cfg.lock=ftu.lockSecret ? {type:ftu.lockType.split(' ')[0].toLowerCase(),secret:ftu.lockSecret} : null;

/* ---------- spring engine ---------- */
const live=new Set();let raf=0,last=0;
function loop(t){
  const dt=Math.min((t-last)/1000,.1)*cfg.speed;last=t;
  live.forEach(s=>s.tick(dt));
  raf=live.size?requestAnimationFrame(loop):0;
}
class Spring{
  constructor(v,k,c,cb,eps=.5){this.v=[...v];this.t=[...v];this.d=v.map(()=>0);this.k=k;this.c=c;this.cb=cb;this.eps=eps}
  set(v){live.delete(this);this.rest=null;this.v=[...v];this.t=[...v];this.d.fill(0);this.cb(this.v)}
  to(t,vel,rest){
    this.t=[...t];if(vel)this.d=[...vel];this.rest=rest;live.add(this);
    if(!raf){last=performance.now();raf=requestAnimationFrame(loop)}
  }
  tick(dt){
    const n=Math.max(1,Math.ceil(dt*240)),h=dt/n;let moving=false;
    for(let i=0;i<this.v.length;i++){
      const k=Array.isArray(this.k)?this.k[i]:this.k,c=Array.isArray(this.c)?this.c[i]:this.c;
      for(let j=0;j<n;j++){this.d[i]+=(k*(this.t[i]-this.v[i])-c*this.d[i])*h;this.v[i]+=this.d[i]*h}
      if(Math.abs(this.t[i]-this.v[i])>this.eps||Math.abs(this.d[i])>this.eps*10)moving=true;
    }
    if(!moving){this.v=[...this.t];this.d.fill(0);live.delete(this)}
    this.cb(this.v);
    if(!moving&&this.rest){const r=this.rest;this.rest=null;r()}
  }
}
function drag(node,{start,move,end}){
  node.addEventListener('pointerdown',e=>{
    if(e.button||node.inert||node.closest('[inert]'))return;
    const generation=launchGeneration;
    const sx=e.clientX,sy=e.clientY;let on=false,lx=sx,ly=sy,lt=e.timeStamp,vx=0,vy=0;
    start&&start(e);
    const mv=ev=>{
      if(ev.pointerId!==e.pointerId||generation!==launchGeneration)return;
      const dx=ev.clientX-sx,dy=ev.clientY-sy;
      if(!on){if(Math.hypot(dx,dy)<8)return;on=true;try{node.setPointerCapture(e.pointerId)}catch{}}
      const dt=Math.max(8,ev.timeStamp-lt);
      vx=(ev.clientX-lx)/dt*1000;vy=(ev.clientY-ly)/dt*1000;lx=ev.clientX;ly=ev.clientY;lt=ev.timeStamp;
      move&&move(dx,dy,ev);
    };
    const up=ev=>{
      if(ev.pointerId!==e.pointerId)return;
      removeEventListener('pointermove',mv);removeEventListener('pointerup',up);removeEventListener('pointercancel',up);
      if(generation!==launchGeneration)return;
      if(ev.timeStamp-lt>90)vx=vy=0;
      end&&end(ev.clientX-sx,ev.clientY-sy,vx,vy,on,ev);
    };
    addEventListener('pointermove',mv);addEventListener('pointerup',up);addEventListener('pointercancel',up);
  });
}

// App implementations run in their own documents. The registry owns identity and entry points.
const registry=new Map(installed.filter(a=>/^[a-zA-Z0-9._-]+$/.test(a.id)&&a.category!=='input-method'&&!['setup','system','homescreen'].includes(a.id)).map(a=>[a.id,a]));
const NAMES=Object.fromEntries([...registry].map(([id,a])=>[id,a.short_name||a.name]));
const escapeText=t=>{const node=document.createElement('span');node.textContent=t;return node.innerHTML};
const ICONS=Object.fromEntries([...registry].map(([id,a])=>{
  const file=a.icons?.[0]?.src||'icon.svg';
  const url=`/apps/${id}/${file.split('/').map(encodeURIComponent).join('/')}`;
  const dynamic=file.endsWith('.live.svg');
  if(dynamic)loadIconTemplate(url);
  return [id,`<img alt="" src="${url}" ${dynamic?`data-template="${url}"`:''}>`];
}));
const device=$('#device'),home=$('#home'),pages=$('#pages'),dock=$('#dock');
const appBtn=id=>`<button class="app-btn" data-app="${id}"><span class="ic">${ICONS[id]}</span><span class="lbl">${escapeText(NAMES[id])}</span></button>`;
pages.innerHTML=`<div class="page">
 <button class="widget" data-app="clock"><small id="wDate"></small><b id="wTime"></b><small>Redfin OS</small></button>
 <button class="widget" data-app="weather"><small>Moscow (sample)</small><b>18°</b><small>Partly cloudy<br>H 21° L 12°</small></button>
 ${layout.pages[0].filter(id=>registry.has(id)).map(appBtn).join('')}</div>
 <div class="page">${layout.pages[1].filter(id=>registry.has(id)).map(appBtn).join('')}</div>`;
dock.innerHTML=layout.dock.filter(id=>registry.has(id)).map(appBtn).join('');
$('#drawerGrid').innerHTML=Object.keys(NAMES).sort((a,b)=>NAMES[a].localeCompare(NAMES[b])).map(appBtn).join('');
$('#dots').innerHTML='<i class="on"></i><i></i>';
$('#search').oninput=e=>$$('#drawerGrid .app-btn').forEach(b=>b.style.display=NAMES[b.dataset.app].toLowerCase().includes(e.target.value.toLowerCase())?'':'none');

let page=0;
const pageS=new Spring([0],260,25,([x])=>pages.style.transform=`translateX(${x}px)`);
function goPage(i,v=0){page=clamp(i,0,1);pageS.to([-page*device.clientWidth],[v]);$$('#dots i').forEach((d,n)=>d.classList.toggle('on',n===page))}

const drawer=$('#drawer');
const drawS=new Spring([1.05],280,29,([p])=>{drawer.style.transform=`translateY(${p*100}%)`;drawer.style.visibility=p>1.02?'hidden':''},.001);
drawS.set([1.05]);
let drawerOpen=false,launchGeneration=0;
function setDrawer(o,v=0){drawerOpen=o;drawS.to([o?0:1.05],[v]);if(!o)$('#search').blur()}

let axis,base;
drag(home,{
  start(){axis=null;base=pageS.v[0]},
  move(dx,dy){
    axis=axis||(Math.abs(dx)>Math.abs(dy)?'x':'y');
    if(axis==='x'){let x=base+dx;const min=-device.clientWidth;if(x>0)x*=.3;if(x<min)x=min+(x-min)*.3;pageS.set([x])}
    else if(dy<0)drawS.set([clamp(1+dy/(device.clientHeight*.6),0,1)]);
  },
  end(dx,dy,vx,vy,on){
    if(!on)return;
    if(axis==='x'){const go=Math.abs(vx)>350?(vx<0?1:-1):Math.abs(dx)>device.clientWidth*.35?(dx<0?1:-1):0;goPage(page+go,vx)}
    else if(dy<0)setDrawer(dy<-120||vy<-400);
    else if(dy>60)setShade(true);
  }
});
let dStart;
drag($('#drawerHead'),{move(dx,dy){drawS.set([clamp(dy/device.clientHeight,0,1)])},end(dx,dy,vx,vy,on){if(on)setDrawer(!(dy>130||vy>500))}});
$('#drawerHead .grab').onclick=()=>setDrawer(false);
addEventListener('wheel',e=>{if(!wins.size&&!drawerOpen&&Math.abs(e.deltaX)>30)goPage(page+Math.sign(e.deltaX))},{passive:true});

/* ---------- app windows: expand from icon ---------- */
let current=null,pendingApp=null;const wins=new Map();
const depth=new Spring([0],240,28,([p])=>{
  if(cfg.fast)return;
  home.style.transform=p?`scale(${1-.09*p})`:'';
  home.style.filter=p>.01?`brightness(${1-.45*clamp(p)})`:'';
  $('#wall').style.transform=`scale(${1+.12*p})`;
},.001);

function iconRect(id,where){
  const n=$(`#${where} [data-app="${id}"] .ic`);
  if(!n)return{n:null,r:[device.clientWidth/2-31,device.clientHeight/2-31,62,62]};
  const old=home.style.transform;home.style.transform='';
  const a=n.getBoundingClientRect(),d=device.getBoundingClientRect();
  home.style.transform=old;
  return{n,r:[a.left-d.left,a.top-d.top,a.width,a.height]};
}
function paint(w,[x,y,wd,ht]){
  const W=device.clientWidth,H=device.clientHeight;
  wd=Math.max(1,wd);ht=Math.max(1,ht);
  const p=clamp((wd-w.from[2])/(W-w.from[2]));
  const r0=cfg.shape==='circle'?.5:.22;
  if(cfg.fast){
    // Keep layout stable throughout the spring, including the live gesture.
    w.el.style.transform=`translate(${x}px,${y}px) scale(${wd/W},${ht/H})`;
    w.app.style.opacity=clamp((p-.04)/.35);
    w.art.style.opacity=w.loaded?1-clamp((p-.12)/.45):1;
    const iconScale=w.loaded?1:Math.min(1,86/wd);
    w.art.style.transform=`translateY(-50%) scale(${iconScale},${iconScale*wd*H/(W*ht)})`;
    return;
  }
  Object.assign(w.el.style,{transform:`translate(${x}px,${y}px)`,width:wd+'px',height:ht+'px',
    borderRadius:lerp(r0*wd,0,p)+'px'});
  w.app.style.transform=`scale(${wd/W})`;
  w.app.style.opacity=clamp((p-.04)/.35);
  w.art.style.opacity=1-clamp((p-.12)/.45);
}
function openApp(id,where='pages'){
  if(wins.size||!registry.has(id))return;
  ++launchGeneration;
  home.inert=drawer.inert=true;
  device.classList.add('app-active');
  pageS.set([-page*device.clientWidth]);drawS.set([drawerOpen?0:1.05]);
  const W=device.clientWidth,H=device.clientHeight;
  let w=wins.get(id);
  if(!w){
    const {n,r}=iconRect(id,where);
    const box=el('div','win'),app=el('div','app'),body=el('div','body'),art=el('div','art',ICONS[id]),bar=el('div','gesture');
    app.style.width=W+'px';app.style.height=H+'px';app.append(body);box.append(app,art);device.append(box,bar);
    w={id,where,el:box,app,art,bar,from:r,icon:n,loaded:false};
    w.s=new Spring(r,[300,340,300,270],[28,29,29,28],v=>paint(w,v));
    const frame=el('iframe','app-frame');
    frame.title=NAMES[id];
    const entry=registry.get(id).start_url.replace(/^\/+/, '');
    const root=new URL(`/apps/${id}/`,location.origin);
    const target=new URL(entry,root);
    w.mount=()=>{
      if(current!==w||w.frame)return;
      frame.onload=()=>{if(current===w){w.loaded=true;art.style.opacity='0'}};
      frame.src=target.href.startsWith(root.href)?target.href:root.href;
      body.replaceWith(frame);w.frame=frame;
    };
    wins.set(id,w);gesture(w,bar);tickIcons();
    w.s.set(r);
  }
  current=w;w.el.classList.remove('closing');w.el.style.zIndex=6;
  if(w.icon)w.icon.style.visibility='hidden';
  w.s.to([0,0,W,H],null,w.mount);if(!cfg.fast)depth.to([1]);
  // Let the spring cover most of the distance before parsing the app document.
  w.mountTimer=setTimeout(w.mount,Math.min(280,220/cfg.speed));
}
function closeApp(vel){
  const w=current;if(!w)return;current=null;
  ++launchGeneration;clearTimeout(w.mountTimer);w.bar.remove();
  if(w.id==='browser')webCommand({action:'close'});
  document.activeElement?.blur();
  const {n,r}=iconRect(w.id,w.where);
  w.icon=n;w.from=r;if(n)n.style.visibility='hidden';
  w.el.classList.add('closing');w.el.style.zIndex=5;
  w.s.to(r,vel,()=>{
    w.cleanup&&w.cleanup();RedfinKit.unwatch(w.el);w.el.remove();wins.delete(w.id);
    if(n)n.style.visibility='';
    home.inert=drawer.inert=false;device.classList.remove('app-active');
    if(pendingApp){const id=pendingApp;pendingApp=null;openApp(id)}
  });
  if(!cfg.fast)depth.to([0]);
}
addEventListener('redfin-home-swipe',()=>{if(current&&!shadeOpen)closeApp()});
function gesture(w,bar){
  drag(bar,{
    start(e){try{bar.setPointerCapture(e.pointerId)}catch{}w.s.set([0,0,device.clientWidth,device.clientHeight])},
    move(dx,dy){
      if(current!==w)return;
      const W=device.clientWidth,H=device.clientHeight,s=1-clamp(-dy/H*.9,0,.65);
      w.s.set([(W-W*s)/2+dx*.7,(H-H*s)/2+Math.min(0,dy)*.4,W*s,H*s]);
      depth.set([lerp(.35,1,s)]);
    },
    end(dx,dy,vx,vy,on,event){
      if(current!==w)return;
      if(event.type!=='pointercancel'&&(!on||(dy<-54||vy<-350)&&-dy>Math.abs(dx)*.5))closeApp(on?[vx,vy*.5,0,0]:null);
      else{w.s.to([0,0,device.clientWidth,device.clientHeight]);if(!cfg.fast)depth.to([1])}
    }
  });
}
device.addEventListener('click',e=>{
  const b=e.target.closest('[data-app]');if(!b)return;
  openApp(b.dataset.app,b.closest('#dock')?'dock':b.closest('#drawerGrid')?'drawerGrid':'pages');
});
addEventListener('keydown',e=>{
  if(e.key!=='Escape')return;
  if(shadeOpen)setShade(false);else if(current)closeApp();else if(drawerOpen)setDrawer(false);
});

const hhmm=(d=new Date())=>d.toLocaleTimeString('en-US',cfg.clock24?{hour:'2-digit',minute:'2-digit',hourCycle:'h23'}:{hour:'numeric',minute:'2-digit'});
function keypad(cols,keys,fn){
  const k=el('div','keys');k.style.gridTemplateColumns=`repeat(${cols},1fr)`;
  keys.forEach(([label,val,cls])=>{const b=el('button','key '+(cls||''),label);b.onclick=()=>fn(val,b);k.append(b)});
  return k;
}
let webSerial=0;
function webCommand({action,url}){
  document.title='redfin-view:'+JSON.stringify({action,url,serial:++webSerial});
}
window.redfinPageState=state=>{
  if(current?.id==='browser')current.frame.contentWindow.postMessage({type:'page-state',state},location.origin);
};
addEventListener('message',async e=>{
  if(e.origin!==location.origin||e.source!==current?.frame?.contentWindow)return;
  const msg=e.data||{};
  if(current?.id==='browser'&&msg.type==='web-view'&&(!shadeOpen||msg.action==='hide'))webCommand(msg);
  if(msg.type==='redfin:home')closeApp();
  if(msg.type==='redfin:launch'&&registry.has(msg.appId)){
    pendingApp=msg.appId;closeApp();
  }
  if(current?.id!=='settings')return;
  if(msg.type==='redfin:lock'){closeApp();showLock()}
  if(msg.type==='redfin:preferences'){
    const prefs=load('redfin.cfg',{});
    for(const k of Object.keys(cfg))if(k!=='lock'&&k in prefs)cfg[k]=prefs[k];
    apply();scheduleClock();
    if(current){current.art.style.transform='';current.s.set([0,0,device.clientWidth,device.clientHeight])}
  }
  if(msg.type==='redfin:lock-changed'){
    const secret=await settings.get('lock.secret');
    cfg.lock=secret?{type:'pin',secret}:null;
  }
});
/* ---------- quick settings shade ---------- */
const shade=$('#shade'),scrim=$('#scrim');let shadeOpen=false;
const shadeS=new Spring([0],300,27,([p])=>{
  shade.style.transform=`translateY(calc(${(p-1)*100}% + ${(p-1)*20}px)) scale(${1+Math.max(0,p-1)*.2})`;
  shade.style.visibility=p<.005?'hidden':'';scrim.style.opacity=clamp(p);scrim.style.pointerEvents=p>.5?'auto':'none';
},.001);
shadeS.set([0]);
function setShade(o){shadeOpen=o;if(o)syncHardware();renderTiles();shadeS.to([o?1:0]);current?.frame?.contentWindow.postMessage({type:'redfin:shade',open:o},location.origin)}
drag($('#status'),{start:renderTiles,move(dx,dy){shadeS.set([clamp(dy/300,0,1.1)])},end(dx,dy,vx,vy,on){setShade(on?dy>100||vy>400:!shadeOpen)}});
drag(shade,{move(dx,dy,e){if(e.target.id!=='bright'&&dy<0)shadeS.set([clamp(1+dy/300)])},end(dx,dy,vx,vy,on,e){if(on&&e.target.id!=='bright')setShade(!(dy<-70||vy<-400))}});
$('#bright').addEventListener('pointerdown',e=>e.stopPropagation());
let brightnessTimer;
const displayBrightness=RedfinKit.slider($('#bright'),v=>{
  clearTimeout(brightnessTimer);
  brightnessTimer=setTimeout(async()=>{
    try{if(await redfin.power.setBrightness(Math.max(13,Math.round(v*255/100))))return}catch{}
    $('#dim').style.opacity=(100-v)*.007;
  },100);
});
function syncHardware(){
  redfin.power.getBrightness().then(v=>displayBrightness(v*100/255)).catch(console.warn);
  redfin.wifi.getStatus().then(w=>{cfg.wifi=w.enabled;apply()}).catch(console.warn);
}
scrim.onclick=()=>setShade(false);
const tileIcons=[
  'M3 9a14 14 0 0118 0M6 13a9 9 0 0112 0M9.5 17a4 4 0 015 0',
  'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M7 12h10',
  'M8 3h8v4l-2 3v11h-4V10L8 7z',
  'M20 15A9 9 0 019 4a9 9 0 1011 11z'
];
const tiles=[['wifi','Wi-Fi'],['dnd','Do not disturb'],['torch','Flashlight'],['night','Night light']].map(([key,name],i)=>{
  const button=el('button','tile se',`<svg viewBox="0 0 24 24"><path d="${tileIcons[i]}"/></svg><span>${name}<small></small></span>`);
  button.onclick=async()=>{
    if(key==='wifi'){
      button.disabled=true;
      try{await redfin.wifi.setEnabled(!cfg.wifi);syncHardware()}
      catch(e){console.warn(e)}finally{button.disabled=false}
    }else{cfg[key]=!cfg[key];apply()}
  };
  $('#tiles').append(button);return {key,button};
});
RedfinKit.watch($('#tiles'));
function renderTiles(){
  for(const {key,button} of tiles){
    if(button.getAttribute('aria-pressed')===String(cfg[key]))continue;
    button.setAttribute('aria-pressed',cfg[key]);$('small',button).textContent=cfg[key]?'On':'Off';
  }
}

/* ---------- lock screen ---------- */
const lock=$('#lock'),auth=$('#auth');
const lockS=new Spring([0],240,27,([y])=>{lock.style.transform=`translateY(${y}px)`;lock.style.opacity=clamp(1+y/(device.clientHeight*.9))});
function unlock(v=0){
  lockS.to([-device.clientHeight],[v],()=>lock.style.display='none');
  if(!cfg.fast)home.animate([{scale:1.18,opacity:0},{scale:1,opacity:1}],{duration:700,easing:'cubic-bezier(.25,1.35,.5,1)'});
}
function showLock(){
  setShade(false);setDrawer(false);lock.style.display='';auth.className='';$('#hint').style.display='';
  lockS.set([-device.clientHeight]);lockS.to([0]);
}
function showAuth(){
  const {type,secret}=cfg.lock;let val='';
  auth.innerHTML='';auth.className='show';$('#hint').style.display='none';
  const label=el('div','',`Enter your ${type}`);auth.append(label);
  const check=v=>{
    if(v===secret)return unlock();
    val='';label.textContent='Try again';$$('.on',auth).forEach(x=>x.classList.remove('on'));
    auth.classList.remove('show','shake');auth.style.display='flex';void auth.offsetWidth;auth.classList.add('shake');
    setTimeout(()=>{auth.style.display='';auth.className='show'},420);
  };
  if(type==='password'){
    const f=el('form','','<input class="field" type="password" placeholder="Password, then Enter">');f.style.width='100%';
    f.onsubmit=e=>{e.preventDefault();check(f.firstChild.value.trim());f.reset()};auth.append(f);
  }else if(type==='pattern'){
    auth.append(keypad(3,[1,2,3,4,5,6,7,8,9].map(n=>['•',n]),(n,btn)=>{if(btn.classList.contains('on'))return;btn.classList.add('on');val+=(val?'-':'')+n}));
    const ok=el('button','pill pri','Unlock');ok.onclick=()=>check(val);auth.append(ok);
  }else{
    const dots=el('div','','');dots.style.cssText='font-size:28px;letter-spacing:8px;height:40px';auth.append(dots);
    auth.append(keypad(3,['1','2','3','4','5','6','7','8','9','⌫','0','OK'].map(k=>[k,k]),k=>{
      if(k==='⌫')val=val.slice(0,-1);else if(k==='OK'){check(val);dots.textContent='';return}else if(val.length<6)val+=k;
      dots.textContent='●'.repeat(val.length);
      if(val===secret)unlock();
    }));
  }
}
drag(lock,{
  move(dx,dy){if(!auth.classList.contains('show'))lockS.set([Math.min(0,dy)])},
  end(dx,dy,vx,vy,on){
    if(auth.classList.contains('show'))return;
    if(on&&(dy<-140||vy<-500))cfg.lock?(lockS.to([0]),showAuth()):unlock(vy);
    else lockS.to([0]);
  }
});
$('#hint').onclick=()=>cfg.lock?showAuth():unlock();

/* ---------- theme + clock ---------- */
const WALLS={ember:'linear-gradient(160deg,#FF7A4D,#C3154A 45%,#26092A)',abyss:'linear-gradient(160deg,#2F6BD8,#152A63 50%,#05070F)',kelp:'linear-gradient(160deg,#4FD1A5,#10655F 50%,#06181B)',dusk:'linear-gradient(160deg,#B68CFF,#4C2C8F 50%,#0C0820)'};
const SHAPES={squircle:'M50 0C10 0 0 10 0 50S10 100 50 100 100 90 100 50 90 0 50 0Z',circle:'M50 0A50 50 0 1 1 50 100A50 50 0 1 1 50 0Z',rounded:'M22 0H78Q100 0 100 22V78Q100 100 78 100H22Q0 100 0 78V22Q0 0 22 0Z'};
function apply(){
  const root=document.documentElement;
  root.classList.toggle('light',cfg.light);root.classList.toggle('fast',cfg.fast);
  root.style.setProperty('--accent',cfg.accent);device.classList.toggle('night',cfg.night);
  renderTiles();
  if(cfg.fast){live.delete(depth);home.style.filter=home.style.transform=$('#wall').style.transform=''}
  device.style.setProperty('--wallpaper',WALLS[cfg.wall]);
  $('#wall').style.background='var(--wallpaper)';
  device.dataset.shape=cfg.shape;
  const path=$('#sqPath');
  if(path.getAttribute('d')!==SHAPES[cfg.shape])path.setAttribute('d',SHAPES[cfg.shape]);
  dock.classList.toggle('flat',cfg.dock==='flat');
  $('#stWifi').style.opacity=cfg.wifi?1:.25;$('#stFlags').textContent=(cfg.dnd?'☾ ':'')+(cfg.torch?'🔦':'');
  device.style.filter=cfg.night&&!cfg.fast?'sepia(.35) saturate(1.15)':'';
  const {lock:privateLock,...preferences}=cfg;save('redfin.cfg',{...load('redfin.cfg',{}),...preferences});lastMinute=-1;tickIcons();
}
let lastMinute=-1;
function tickIcons(){
  const d=new Date();
  if(lastMinute===Math.floor(+d/60000))return;
  lastMinute=Math.floor(+d/60000);
  refreshIcons(d);
  const date=d.toLocaleDateString('en-US',{weekday:'long',month:'long',day:'numeric'});
  $('#stTime').textContent=$('#wTime').textContent=$('#lockTime').textContent=hhmm(d).replace(/ [AP]M/,'');
  $('#wDate').textContent=$('#lockDate').textContent=date;
}
addEventListener('resize',()=>{
  pageS.set([-page*device.clientWidth]);
  if(current){const W=device.clientWidth,H=device.clientHeight;current.app.style.width=W+'px';current.app.style.height=H+'px';current.s.set([0,0,W,H])}
});
let clockTimer;
apply();
function scheduleClock(){
  clearTimeout(clockTimer);
  const delay=60000;
  clockTimer=setTimeout(()=>{tickIcons();scheduleClock()},delay-Date.now()%delay+10);
}
scheduleClock();
syncHardware();
device.style.visibility='visible';
}
boot().catch(error=>{
  console.error(error);
  const retry=el('button','pill','Retry loading Redfin');
  retry.style.position='fixed';retry.onclick=()=>location.reload();document.body.append(retry);
});
