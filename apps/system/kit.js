window.RedfinKit=(()=>{

const $=(s,r=document)=>r.querySelector(s),$$=(s,r=document)=>[...r.querySelectorAll(s)];

/* |x/a|^4 + |y/b|^4 = 1, with a = b so corners never stretch.
   Squares are one full superellipse; wider shapes get straight edges between true corners. */
function shape(el){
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
const ro=new ResizeObserver(list=>list.forEach(e=>shape(e.target)));
const watch=root=>$$('.se',root).forEach(e=>ro.observe(e,{box:'border-box'}));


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
function unwatch(root){$$('.se',root).forEach(e=>ro.unobserve(e))}
return {watch,unwatch,slider,toggle,palette};
})();
