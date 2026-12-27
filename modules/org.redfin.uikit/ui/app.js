const $=(s,r=document)=>r.querySelector(s), $$=(s,r=document)=>[...r.querySelectorAll(s)];
const clamp=(v,a=0,b=1)=>Math.min(b,Math.max(a,v)), lerp=(a,b,t)=>a+(b-a)*t;
const el=(tag,cls,html)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(html!=null)e.innerHTML=html;return e};
const load=(k,d)=>{try{return JSON.parse(localStorage.getItem(k))??d}catch{return d}};
const save=(k,v)=>{try{localStorage.setItem(k,JSON.stringify(v))}catch{}};
const cfg={speed:1,clock24:true,fast:true,...load('redfin.cfg',{})};
let shadeOpen=false;
const w={};
addEventListener('message',e=>{
  if(e.source!==parent||e.origin!==location.origin||e.data?.type!=='redfin:shade')return;
  shadeOpen=e.data.open;if(!shadeOpen)w.resume?.();
});
function launch(appId){parent.postMessage({type:'redfin:launch',appId},location.origin)}
function mount(start){
  const b=document.querySelector('main');
  const cleanup=start(b,w);
  for(const c of $$('.pill,.field,.key',b)){c.classList.add('se');c.dataset.r=24}
  RedfinKit.watch(b);
  if(cleanup)addEventListener('pagehide',cleanup,{once:true});
}
const hhmm=(d=new Date())=>d.toLocaleTimeString('en-US',cfg.clock24?{hour:'2-digit',minute:'2-digit',hourCycle:'h23'}:{hour:'numeric',minute:'2-digit'});
const title=(b,t)=>b.append(el('h2','',t));
function keypad(cols,keys,fn){
  const k=el('div','keys');k.style.gridTemplateColumns=`repeat(${cols},1fr)`;
  keys.forEach(([label,val,cls])=>{const b=el('button','key '+(cls||''),label);b.onclick=()=>fn(val,b);k.append(b)});
  return k;
}
const card=(...c)=>{const d=el('div','card se');d.dataset.r=32;d.append(...c);return d};
