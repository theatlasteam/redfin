const $=(s,r=document)=>r.querySelector(s),$$=(s,r=document)=>[...r.querySelectorAll(s)];
const h=(tag,cls='',html='')=>{const e=document.createElement(tag);e.className=cls;e.innerHTML=html;if(tag==='button')e.type='button';return e};
const esc=s=>String(s).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const load=k=>{try{return JSON.parse(localStorage.getItem(k))||{}}catch{return{}}};

/* ===== shape: |x/a|^4 + |y/b|^4 = 1, a = b ===== */
const SHAPE_UNIT=Array.from({length:17},(_,i)=>{const t=i/16*Math.PI/2;return[Math.sqrt(Math.abs(Math.cos(t))),Math.sqrt(Math.abs(Math.sin(t)))]});
const SHAPE_CACHE=new Map();
function shapePath(w,ht,r){
  const key=w+'|'+ht+'|'+r;let d=SHAPE_CACHE.get(key);if(d)return d;
  d=`M${(w-r).toFixed(1)} 0`;
  for(let i=16;i>=0;i--){const [x,y]=SHAPE_UNIT[i];d+=`L${(w-r+r*x).toFixed(1)} ${(r-r*y).toFixed(1)}`}
  for(let i=0;i<17;i++){const [x,y]=SHAPE_UNIT[i];d+=`L${(w-r+r*x).toFixed(1)} ${(ht-r+r*y).toFixed(1)}`}
  for(let i=16;i>=0;i--){const [x,y]=SHAPE_UNIT[i];d+=`L${(r-r*x).toFixed(1)} ${(ht-r+r*y).toFixed(1)}`}
  for(let i=0;i<17;i++){const [x,y]=SHAPE_UNIT[i];d+=`L${(r-r*x).toFixed(1)} ${(r-r*y).toFixed(1)}`}
  d+='Z';if(SHAPE_CACHE.size>512)SHAPE_CACHE.clear();SHAPE_CACHE.set(key,d);return d;
}
function shape(el){
  const w=el.offsetWidth,ht=el.offsetHeight;if(!w||!ht)return;
  const r=Math.min(el.dataset.r!==undefined?+el.dataset.r:ht/2,w/2,ht/2);
  if(!r){el.style.clipPath='';return}
  el.style.clipPath=`path("${shapePath(w,ht,r)}")`;
}
const ro=new ResizeObserver(a=>a.forEach(e=>shape(e.target)));
const watch=root=>$$('.se',root).forEach(e=>{ro.observe(e,{box:'border-box'})});
const unwatch=root=>$$('.se',root).forEach(e=>ro.unobserve(e));
const icon=(c,back,front)=>`<span class="ico se" data-r="20"><svg viewBox="0 0 48 48"><rect width="48" height="48" fill="${c}"/><path d="M0 0h48v16Q24 28 0 22Z" fill="#fff" opacity=".12"/><g fill="#fff" opacity=".45">${back}</g><g class="f" fill="#fff">${front}</g></svg></span>`;
const I={
  wifi:icon('#3E82F7','<path d="M6 19q18-17 36 0l-5 5q-13-12-26 0z"/>','<path d="M13 27q11-10 22 0l-5 5q-6-5-12 0z"/><circle cx="24" cy="37" r="4"/>'),
  cell:icon('#4867E8','<circle cx="24" cy="24" r="17" opacity=".5"/>','<path d="M10 31h5v6h-5zM18 24h5v13h-5zM26 18h5v19h-5zM34 11h5v26h-5z"/>'),
  sound:icon('#E45792','<path d="M32 13q14 11 0 22l-3-4q8-7 0-14z"/>','<path d="M9 18h7l11-9v30l-11-9H9z"/>'),
  bell:icon('#F0833A','<circle cx="33" cy="15" r="10"/>','<path d="M11 33q4-3 4-12 1-10 9-10t9 10q0 9 4 12z"/><path d="M19 36h10q-5 8-10 0z"/>'),
  display:icon('#2FA66A','<path d="M24 5l5 8 9-2-2 9 8 4-8 5 2 9-9-2-5 7-5-7-9 2 2-9-8-5 8-4-2-9 9 2z"/>','<circle cx="24" cy="24" r="9"/>'),
  look:icon('#8B6CF6','<rect x="8" y="9" width="23" height="23" rx="8" transform="rotate(-12 20 20)"/>','<circle cx="29" cy="29" r="12"/>'),
  modules:icon('#22A0B5','<path d="M10 10h13v13H10zM25 25h13v13H25zM10 25h13v13H10z"/>','<path d="M28 7h13v13H28z"/>'),
  security:icon('#5A67D8','<path d="M24 5l16 7v11q-2 15-16 21Q10 38 8 23V12z"/>','<circle cx="24" cy="20" r="6"/><path d="M21 23h6l3 12H18z"/>'),
  battery:icon('#35A853','<rect x="10" y="13" width="28" height="28" rx="7"/><rect x="19" y="7" width="10" height="7" rx="2"/>','<path d="M27 16l-10 14h7l-3 9 11-14h-7z"/>'),
  storage:icon('#6E7687','<ellipse cx="24" cy="34" rx="16" ry="7"/><ellipse cx="24" cy="24" rx="16" ry="7"/>','<ellipse cx="24" cy="14" rx="16" ry="7"/>'),
  general:icon('#777C89','<path d="M20 6h8l1 7 6-3 5 8-6 4v4l6 4-5 8-6-3-1 7h-8l-1-7-6 3-5-8 6-4v-4l-6-4 5-8 6 3z"/>','<circle cx="24" cy="24" r="7"/>'),
  about:icon('#3E82F7','<circle cx="24" cy="24" r="18"/>','<circle cx="24" cy="15" r="4"/><rect x="20.5" y="22" width="7" height="16" rx="3.500"/>')
};

/* ===== components ===== */
const group=(...rows)=>{const g=h('div','group se');g.dataset.r=44;g.append(...rows);return g};
const label=t=>h('div','label',t);
const note=t=>h('div','note',t);
const text=(t,sub)=>`<span class="grow">${esc(t)}${sub?`<small>${esc(sub)}</small>`:''}</span>`;
function row(t,{sub,ico='',value='',go,arg,tap}={}){
  const r=h('button','item',ico+text(t,sub)+(value!==''?`<span class="value">${esc(value)}</span>`:'')+(go?'<span class="chev">›</span>':''));
  r.onclick=go?()=>push(go,arg):tap||null;
  if(!go&&!tap)r.style.cursor='default';
  return r;
}
function makeSwitch(name,on,change){
  const s=h('button','switch','<i></i>'),t=s.firstChild;
  s.setAttribute('role','switch');s.setAttribute('aria-label',name);s.setAttribute('aria-checked',on);
  const isOn=()=>s.getAttribute('aria-checked')==='true';
  const put=v=>s.setAttribute('aria-checked',v);
  let x0=null,was,moved;
  s.onpointerdown=e=>{e.stopPropagation();x0=e.clientX;was=isOn();moved=false;s.setPointerCapture(e.pointerId);s.classList.add('press')};
  s.onpointermove=e=>{
    if(x0===null)return;const dx=e.clientX-x0;if(Math.abs(dx)>4)moved=true;if(!moved)return;
    const x=Math.min(16,Math.max(0,(was?16:0)+dx));s.classList.add('drag');t.style.transform=`translateX(${x}px)`;put(x>8);
  };
  s.onpointerup=s.onpointercancel=e=>{
    if(x0===null)return;x0=null;s.classList.remove('press','drag');t.style.transform='';
    if(!moved&&e.type==='pointerup')put(!was);
    if(isOn()!==was)change(isOn());
  };
  s.onclick=e=>{e.stopPropagation();if(!e.detail){put(!isOn());change(isOn())}};
  return s;
}
function toggle(t,key,{sub,ico='',after}={}){
  const r=h('div','item tap',ico+text(t,sub));
  const change=v=>{set(key,v);after&&setTimeout(after,300)};
  const s=makeSwitch(t,S[key],change);r.append(s);
  r.onclick=()=>{const v=!S[key];s.setAttribute('aria-checked',v);change(v)};
  return r;
}
function slider(t,key,min=0){
  const box=h('div','sbox',`<div class="head"><span>${t}</span><span class="value"></span></div>`);
  const s=h('div','slider','<i class="track"></i><i class="fillbar"></i><i class="thumb"></i>');
  s.tabIndex=0;s.setAttribute('role','slider');s.setAttribute('aria-label',t);s.setAttribute('aria-valuemin',min);s.setAttribute('aria-valuemax',100);
  const show=()=>{s.style.setProperty('--p',(S[key]-min)/(100-min));s.setAttribute('aria-valuenow',S[key]);$('.value',box).textContent=S[key]+'%'};
  const put=v=>{set(key,Math.round(Math.min(100,Math.max(min,v))));show()};
  const from=e=>{const r=s.getBoundingClientRect();put(min+(e.clientX-r.left-24)/(r.width-48)*(100-min))};
  let down=false;
  s.onpointerdown=e=>{down=true;s.setPointerCapture(e.pointerId);s.classList.add('drag');from(e)};
  s.onpointermove=e=>down&&from(e);
  s.onpointerup=s.onpointercancel=()=>{down=false;s.classList.remove('drag')};
  s.onkeydown=e=>{const d={ArrowRight:5,ArrowUp:5,ArrowLeft:-5,ArrowDown:-5}[e.key];if(d){e.preventDefault();put(S[key]+d)}};
  box.append(s);show();return box;
}
function radios(key,opts){
  const g=group(...opts.map(o=>{
    const r=h('button','item',text(o)+'<span class="check se"></span>');
    r.setAttribute('role','radio');r.setAttribute('aria-checked',S[key]===o);
    r.onclick=()=>{set(key,o);$$('[role=radio]',g).forEach(x=>x.setAttribute('aria-checked',x===r))};
    return r;
  }));
  g.setAttribute('role','radiogroup');return g;
}
function segment(key,opts){
  const s=h('div','seg se','<span class="ind se" data-r="28"></span>');s.dataset.r=32;
  s.style.setProperty('--n',opts.length);
  s.style.setProperty('--i',Math.max(0,opts.findIndex(o=>o[1]===S[key])));
  opts.forEach(([t,v],i)=>{const b=h('button','',t);b.onclick=()=>{s.style.setProperty('--i',i);set(key,v)};s.append(b)});
  return s;
}
const button=(t,cls,tap)=>{const b=h('button','btn se '+cls,t);b.onclick=tap;return b};
const hero=html=>{const d=h('div','hero se',html);d.dataset.r=52;return d};

/* ===== dialog ===== */
const scrim=$('#scrim'),dlg=$('#dialog');let onOk,opener;
function dialog({title,body='',fields=[],ok='OK',danger,done}){
  unwatch(dlg);opener=document.activeElement;
  dlg.innerHTML=`<h2>${esc(title)}</h2>${body?`<p class="note" style="padding:0">${esc(body)}</p>`:''}${fields.map(f=>`<input class="se" data-r="26" type="${f.type||'text'}" placeholder="${f.hint}" aria-label="${f.hint}" value="${esc(f.value||'')}" ${f.type==='password'?'inputmode="'+(f.mode||'text')+'"':''} autocomplete="off">`).join('')}<div id="err" role="alert"></div><div class="acts"><button type="button" class="btn se" id="cancel">Cancel</button><button type="submit" class="btn se ${danger?'red':'pri'}">${ok}</button></div>`;
  onOk=done;$('#cancel').onclick=closeDialog;scrim.classList.add('open');watch(dlg);
  setTimeout(()=>($('input',dlg)||$('#cancel')).focus(),80);
}
function closeDialog(){scrim.classList.remove('open');document.activeElement?.blur();opener?.focus?.()}
dlg.onsubmit=async e=>{
  e.preventDefault();
  let error;try{error=await onOk($$('input',dlg).map(i=>i.value))}catch(e){error=e.message}
  if(error)$('#err').textContent=error;else closeDialog();
};
scrim.onclick=e=>{if(e.target===scrim)closeDialog()};

/* ===== pages ===== */
const rf=window.redfin,dev=$('#device'),D={};
const defaults={light:false,night:false,fast:true,accent:'#3E82F7',speed:1,clock24:true,dnd:false,textSize:1,wall:'ember',shape:'squircle',dock:'glass'};
const S={...defaults,...load('redfin.cfg'),wifi:null,name:'Redfin'};
const tell=type=>{if(parent!==window)parent.postMessage({type},location.origin)};
const batteryText=()=>D.battery?.level==null?'—':D.battery.level+'%';
const info=(name,value)=>row(name,{value:String(value??'—')});
const unavailable=()=>note('Service unavailable on this device.');
const timed=p=>Promise.race([p,new Promise((_,reject)=>setTimeout(()=>reject(Error('Service timeout')),5000))]);
function apply(){
  dev.classList.toggle('embedded',parent!==window);
  dev.classList.toggle('light',S.light);dev.classList.toggle('fast',S.fast);
  dev.style.setProperty('--accent',S.accent);dev.style.setProperty('--fs',S.textSize);
  dev.style.setProperty('--slow',1/S.speed);
  $('#time').textContent=new Date().toLocaleTimeString([],{hour:'2-digit',minute:'2-digit',hour12:!S.clock24});
  $('#stat').textContent=[S.dnd?'DND':'',S.wifi?'Wi-Fi':'',batteryText()].join(' ');
}
async function refresh(){
  const reads={health:()=>fetch('/api/health',{cache:'no-store'}).then(r=>r.json()),wifi:()=>rf.wifi.getStatus(),modem:()=>rf.modem.getStatus(),audio:()=>rf.audio.getStatus(),battery:()=>rf.power.getBattery(),brightness:()=>rf.power.getBrightness(),modules:()=>rf.modules.list(),apps:()=>rf.apps.list(),lockType:()=>rf.settings.get('lock.type')};
  await Promise.all(Object.entries(reads).map(async ([k,get])=>{try{D[k]=await timed(get())}catch{D[k]=null}}));
  S.name=D.health?.board||'Redfin';S.wifi=D.wifi?.enabled;S.ssid=D.wifi?.ssid;
  S.cell=D.modem?.enabled;S.muted=D.audio?.muted;S.volume=D.audio?.volume;
  S.bright=Math.round(D.brightness*100/255);apply();
}
async function run(action){
  try{
    if(await action()===false)throw Error('The service declined this change.');
  }catch(e){dialog({title:'Could not complete request',body:e.message,done:()=>{}})}
  await refresh();render(stack.at(-1));
}
const writes={wifi:v=>rf.wifi.setEnabled(v),cell:v=>rf.modem.setRadioEnabled(v),muted:v=>rf.audio.setMuted(v),volume:v=>rf.audio.setVolume(v),bright:v=>rf.power.setBrightness(Math.round(v*255/100))};
const timers={};
function set(k,v){
  S[k]=v;
  if(k in writes){
    clearTimeout(timers[k]);
    timers[k]=setTimeout(()=>run(()=>writes[k](v)),typeof v==='number'?180:0);return;
  }
  if(!(k in defaults))return;
  localStorage.setItem('redfin.cfg',JSON.stringify({...load('redfin.cfg'),[k]:v}));
  if(k==='accent')rf.settings.set('theme.accent',v).catch(console.warn);
  apply();tell('redfin:preferences');
}
const bytes=n=>n>=1073741824?(n/1073741824).toFixed(2)+' GiB':(n/1048576).toFixed(1)+' MiB';
const retry=()=>button('Refresh','wide',()=>run(async()=>true));
const PAGES={
root(c){
  const search=h('input','se');search.placeholder='Search settings';search.setAttribute('aria-label','Search settings');
  const main=h('div','content'),results=h('div','content');
  const profile=row(S.name,{ico:I.about,sub:'About this device',go:'about'});
  const net=(t,i,go,value)=>row(t,{ico:I[i],go,value});
  main.append(group(profile),
    group(net('Wi-Fi','wifi','wifi',S.wifi==null?'Unavailable':S.wifi?S.ssid||'On':'Off'),net('Cellular','cell','cell',D.modem?.operator_name||D.modem?.registration||'—')),
    group(net('Sound','sound','sound',D.audio?D.audio.muted?'Muted':D.audio.volume+'%':'—'),net('Notifications','bell','notifications',S.dnd?'Silenced':''),net('Display','display','display',''),net('Appearance','look','appearance','')),
    group(net('Modules','modules','modules',''),net('Security and privacy','security','security',''),net('Battery','battery','battery',batteryText()),net('Storage','storage','storage',''),net('General','general','general','')));
  search.oninput=()=>{
    const q=search.value.trim().toLowerCase();
    unwatch(results);results.innerHTML='';main.style.display=q?'none':'';if(!q)return;
    const hits=INDEX.filter(([t])=>t.toLowerCase().includes(q));
    results.append(hits.length?group(...hits.map(([t,go])=>row(t,{sub:TITLES[go],go}))):note('No matching settings'));
    watch(results);
  };
  c.append(search,main,results);
},
wifi(c){
  const w=D.wifi;if(!w)return c.append(unavailable(),retry());
  c.append(group(toggle('Wi-Fi','wifi',{sub:w.state,ico:I.wifi}),info('Interface',w.interface)));
  if(!w.enabled)return;
  if(w.ssid)c.append(group(info('Network',w.ssid),info('IP address',w.ip_address),info('Signal',w.signal_dbm==null?null:w.signal_dbm+' dBm')),button('Disconnect','wide',()=>run(()=>rf.wifi.disconnect())));
  const results=h('div','content');
  clearInterval(PAGES._wifiTimer);
  PAGES._wifiTimer=setInterval(async()=>{
    if(!c.isConnected){clearInterval(PAGES._wifiTimer);return}
    if(scrim.classList.contains('open')||stack.at(-1)?.id!=='wifi')return;
    try{
      const next=await rf.wifi.getStatus();
      const prev=D.wifi||{};
      if(next.state!==prev.state||next.ssid!==prev.ssid||next.ip_address!==prev.ip_address||next.enabled!==prev.enabled){
        D.wifi=next;S.wifi=next.enabled;S.ssid=next.ssid;apply();
        if(stack.at(-1)?.id==='wifi')render(stack.at(-1));
      }
    }catch(_){}
  },1500);
  const scan=button('Scan networks','pri wide',async()=>{
    scan.disabled=true;unwatch(results);results.replaceChildren(note('Scanning…'));
    try{
      const list=await rf.wifi.scan();
      results.replaceChildren(list.length?group(...list.map(n=>row(n.ssid||'Hidden network',{sub:[n.security,n.signal_dbm+' dBm'].join(' · '),tap:()=>{
        const fields=[];if(!n.ssid)fields.push({hint:'Network name'});
        if(n.security&&!/^open$/i.test(n.security))fields.push({hint:'Password',type:'password'});
        dialog({title:n.ssid||'Hidden network',fields,ok:'Join',done:async values=>{
          const ssid=n.ssid||values.shift();if(!ssid)return 'Enter a network name';
          if(await rf.wifi.connect(ssid,values[0]||'')===false)return 'Connection failed';
          await refresh();render(stack.at(-1));
        }});
      }}))):note('No networks found'));watch(results);
    }catch(e){results.replaceChildren(note(esc(e.message)))}finally{scan.disabled=false}
  });c.append(scan,results);
},
cell(c){
  const m=D.modem;if(!m)return c.append(unavailable(),retry());
  c.append(group(toggle('Cellular radio','cell'),info('Operator',m.operator_name),info('Registration',m.registration),info('SIM',m.sim_state),info('Network',m.network_type),info('Signal',m.signal_bars==null?null:m.signal_bars+' / 4'),info('Driver',m.driver)),retry());
},
sound(c){
  if(!D.audio)return c.append(unavailable(),retry());
  c.append(group(slider('Volume','volume'),toggle('Mute','muted'),info('Audio route',D.audio.route)),button('Test vibration','wide',()=>run(()=>rf.power.vibrate(150))),button('Play test tone','wide',()=>run(()=>rf.audio.playTone(440,400))));
},
notifications(c){c.append(group(toggle('Do not disturb','dnd',{sub:'Shell preference'})),note('Per-app notification permissions are unavailable.'))},
display(c){
  if(D.brightness!=null)c.append(group(slider('Brightness','bright',5)));
  c.append(group(toggle('Light mode','light'),toggle('Night light','night'),toggle('Reduce effects','fast')),label('Settings text size'),segment('textSize',[['Small',.9],['Default',1],['Large',1.12]]));
},
appearance(c){
  const sw=h('div','swatches');
  for(const [name,color] of RedfinKit.palette){
    const b=h('button','swatch se');b.style.background=color;b.setAttribute('aria-label',name);b.setAttribute('aria-pressed',S.accent===color);
    b.onclick=()=>{set('accent',color);for(const child of sw.children)child.setAttribute('aria-pressed',child===b)};sw.append(b);
  }
  c.append(label('Accent color'),group(sw),label('Animation speed'),segment('speed',[['Slow',.25],['Normal',1],['Fast',1.5]]),label('Wallpaper'),segment('wall',[['Ember','ember'],['Abyss','abyss'],['Kelp','kelp'],['Dusk','dusk']]),label('Icon shape'),segment('shape',[['Squircle','squircle'],['Circle','circle'],['Rounded','rounded']]),label('Dock'),segment('dock',[['Glass','glass'],['Flat','flat']]),row('Explore UI kit',{go:'kit'}));
},
kit(c){const frame=h('iframe');frame.title='Redfin UI kit';frame.src='/modules/org.redfin.uikit/ui/preview.html';frame.style.cssText='border:none;width:100%;height:68vh;flex:none';c.append(frame)},
modules(c){
  const openStore=()=>parent.postMessage({type:'redfin:launch',appId:'store'},location.origin);
  c.append(group(row('Module store',{ico:I.modules,sub:'Browse and install community modules',tap:openStore})));
  for(const [title,list] of [['System services',D.modules],['Applications',D.apps]]){
    c.append(label(title));if(!list?.length){c.append(unavailable());continue}
    c.append(group(...list.map(m=>row(m.name,{sub:m.id,value:m.kind||m.category||'App',go:'module',arg:m}))));
  }
},
module(c,m){
  c.append(group(info('ID',m.id),info('Type',m.kind||m.category||'Application'),info('Version',m.version),info('Capabilities',m.capabilities?.join(', ')||'None')));
  if(m.kind)c.append(group(info('Enabled',m.enabled?'Yes':'No'),info('Provides',m.provides?.join(', ')),info('Requires',m.requires?.join(', ')||'None')));
  else c.append(info('Entry point',m.origin+m.start_url.replace(/^\//,'')));
},
security(c){
  c.append(group(row('Screen lock',{value:D.lockType||'Swipe',go:'lock'})),button('Lock now','wide',()=>tell('redfin:lock')));
},
lock(c){
  const secured=D.lockType&&!/^none/i.test(D.lockType);
  const edit=remove=>dialog({title:remove?'Remove screen lock':'Set PIN',ok:remove?'Remove':'Save',danger:remove,
    fields:[...(secured?[{type:'password',hint:'Current lock'}]:[]),...(remove?[]:[{type:'password',mode:'numeric',hint:'New PIN'},{type:'password',mode:'numeric',hint:'Repeat PIN'}])],
    done:async values=>{
      const old=await rf.settings.get('lock.secret');
      if(old){const current=values.shift();if(!RedfinUI.verifySecret(current,old))return 'Current lock is incorrect'}
      if(!remove&&(!/^\d{4,6}$/.test(values[0])||values[0]!==values[1]))return 'Enter matching 4–6 digit PINs';
      await rf.settings.set('lock.secret',remove?'':values[0]);
      try{await rf.settings.set('lock.type',remove?'None (swipe)':'PIN')}catch(e){await rf.settings.set('lock.secret',old||'');throw e}
      tell('redfin:lock-changed');await refresh();render(stack.at(-1));
    }});
  c.append(group(row(secured?'Change PIN':'Set a PIN',{sub:'4 to 6 digits',tap:()=>edit(false)})));
  if(secured)c.append(button('Remove screen lock','red wide',()=>edit(true)));
},
battery(c){
  const b=D.battery;if(!b)return c.append(unavailable(),retry());
  c.append(hero(`<div class="big">${esc(batteryText())}</div><div class="bar"><i style="width:${Number(b.level)}%;background:#35A853"></i></div>${esc(b.status||'')}`),group(info('Voltage',b.voltage_mv==null?null:b.voltage_mv+' mV'),info('Temperature',b.temp_c==null?null:b.temp_c+' °C'),info('Technology',b.technology)),retry());
},
storage(c){
  for(const [k,name] of [['data','User data'],['system','System']]){
    const v=D.health?.storage?.[k];c.append(label(name));if(!v?.total){c.append(unavailable());continue}
    c.append(hero(`<div>${bytes(v.used)} used of ${bytes(v.total)}</div><div class="bar"><i style="width:${100*v.used/v.total}%;background:var(--accent)"></i></div>${bytes(v.available)} available`));
  }c.append(retry());
},
general(c){c.append(group(row('About this device',{go:'about'}),toggle('24-hour time','clock24'),info('Time zone',Intl.DateTimeFormat().resolvedOptions().timeZone),info('Language',navigator.language)),button('Advanced controls','wide',()=>location.href='advanced.html'),retry())},
about(c){
  const a=D.health||{},d=a.display;
  c.append(hero(`<img class="about-logo" src="/modules/org.redfin.uikit/ui/logo.svg" alt="Redfin"><div class="big">Redfin</div>${esc(S.name)}`),group(info('Codename',a.codename),info('Processor',a.soc),info('Architecture',a.arch),info('Kernel',a.kernel),info('Redfin API',a.api_version),info('Display',d?`${d.width} × ${d.height} · ${d.density} dpi`:null),info('Backend',a.mock==null?null:a.mock?'Mock':'Device'),row('Storage',{go:'storage'})));
}
};
const TITLES={root:'Settings',wifi:'Wi-Fi',cell:'Cellular',sound:'Sound',notifications:'Notifications',display:'Display',appearance:'Appearance',modules:'Modules',security:'Security and privacy',lock:'Screen lock',battery:'Battery',storage:'Storage',general:'General',about:'About',kit:'UI kit'};
const INDEX=Object.entries(TITLES).slice(1).map(([k,v])=>[v,k]).concat([['Volume','sound'],['Brightness','display'],['PIN','lock'],['Wallpaper','appearance'],['Accent color','appearance'],['Do not disturb','notifications'],['Reduce effects','display']]);
const stack=[];let lockedUntil=0;
function render(p){
  const scroll=$('.scroll',p.el),y=scroll.scrollTop,c=$('.content',p.el);
  const title=p.id==='module'?p.arg.name:TITLES[p.id];
  $('h1',p.el).textContent=$('.mini',p.el).textContent=title;
  unwatch(c);c.innerHTML='';
  PAGES[p.id](c,p.arg,()=>stack.includes(p)&&render(p));
  watch(p.el);scroll.scrollTop=y;
}
function push(id,arg){
  if(Date.now()<lockedUntil)return;lockedUntil=Date.now()+300;
  const el=h('section','page',`<div class="top"><button class="back se" aria-label="Back">‹</button><span class="mini"></span></div><div class="scroll"><h1></h1><div class="content"></div></div>`);
  const p={id,arg,el},prev=stack[stack.length-1];
  $('.back',el).onclick=pop;
  if(!prev)$('.back',el).style.display='none';
  $('.scroll',el).onscroll=e=>el.classList.toggle('scrolled',e.target.scrollTop>50);
  if(prev)el.classList.add('off');
  $('#stack').append(el);stack.push(p);render(p);
  if(prev){el.offsetWidth;el.classList.remove('off');prev.el.classList.add('under');prev.el.inert=true}
}
function pop(){
  if(stack.length<2)return;
  const top=stack.pop(),prev=stack[stack.length-1];
  render(prev);prev.el.inert=false;prev.el.classList.remove('under');
  top.el.classList.remove('drag');top.el.style.transform='';top.el.classList.add('off');top.el.inert=true;
  setTimeout(()=>{unwatch(top.el);top.el.remove()},600/S.speed);
}
/* swipe from the left edge to go back */
let edge=null;
dev.addEventListener('pointerdown',e=>{
  if(stack.length>1&&e.clientX-dev.getBoundingClientRect().left<24)edge={x:e.clientX,el:stack[stack.length-1].el};
});
addEventListener('pointermove',e=>{if(edge){edge.el.classList.add('drag');edge.el.style.transform=`translateX(${Math.max(0,e.clientX-edge.x)}px)`}});
const endEdge=e=>{
  if(!edge)return;
  const {el,x}=edge;edge=null;el.classList.remove('drag');
  if(e.clientX-x>100)pop();else el.style.transform='';
};
addEventListener('pointerup',endEdge);addEventListener('pointercancel',endEdge);
addEventListener('keydown',e=>{if(e.key==='Escape')scrim.classList.contains('open')?closeDialog():pop()});
apply();
push('root');
refresh().then(()=>{
  const page=stack.at(-1);
  if(page.id==='root'&&$('input',page.el)?.value)return;
  if(!scrim.classList.contains('open'))render(page);
});
addEventListener('storage',e=>{if(e.key==='redfin.cfg'){Object.assign(S,load(e.key));apply()}});
setInterval(()=>{if(!document.hidden&&stack.at(-1)?.id==='battery')refresh().then(()=>{if(stack.at(-1)?.id==='battery')render(stack.at(-1))})},15000);
