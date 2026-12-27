
const $=(s,r=document)=>r.querySelector(s),$$=(s,r=document)=>[...r.querySelectorAll(s)];

const {watch,unwatch,slider,toggle,palette}=RedfinKit;
$$('.slider').forEach(s=>slider(s));
$$('.switch').forEach(s=>toggle(s,on=>{if(s.id==='theme')document.documentElement.classList.toggle('light',on)}));

$$('[role=checkbox]').forEach(c=>c.onclick=()=>c.setAttribute('aria-checked',c.getAttribute('aria-checked')!=='true'));
$$('.radio').forEach(r=>r.onclick=()=>$$('.radio').forEach(x=>x.setAttribute('aria-checked',x===r)));
$$('.chip,.tile').forEach(c=>c.onclick=()=>{
  const on=c.getAttribute('aria-pressed')!=='true';c.setAttribute('aria-pressed',on);
  const small=$('small',c);if(small)small.textContent=on?'On':'Off';
});
$$('.seg').forEach(g=>$$('button',g).forEach((b,i,all)=>b.onclick=()=>{
  g.style.setProperty('--i',i);all.forEach(x=>x.classList.toggle('on',x===b));
}));

const root=document.documentElement.style;
palette.forEach(([name,c,on],i)=>{
  const b=document.createElement('button');
  b.className='swatch se'+(i?'':' on');b.style.background=c;b.setAttribute('aria-label',name);
  b.onclick=()=>{root.setProperty('--accent',c);root.setProperty('--on',on);$$('.swatch').forEach(x=>x.classList.toggle('on',x===b))};
  $('#swatches').append(b);
});


let timer,pct=40;
const toast=m=>{const t=$('#toast');t.textContent=m;t.classList.add('show');clearTimeout(timer);timer=setTimeout(()=>t.classList.remove('show'),1800)};
$('#toastBtn').onclick=()=>toast('Settings saved');
$('#advance').onclick=()=>{pct=pct>=100?20:pct+20;$('#progress i').style.width=pct+'%'};
$('#loader').onclick=e=>{
  const b=e.currentTarget;b.disabled=true;
  b.innerHTML='<span class="dots"><i class="se"></i><i class="se"></i><i class="se"></i></span>';watch(b);
  setTimeout(()=>{unwatch(b);b.disabled=false;b.textContent='Install module';toast('Module installed (demo)')},1800);
};
const close=()=>$$('.scrim').forEach(s=>s.classList.remove('open'));
$$('[data-open]').forEach(b=>b.onclick=()=>$('#'+b.dataset.open).classList.add('open'));
$$('.scrim').forEach(s=>s.onclick=e=>{if(e.target===s||e.target.closest('[data-close]'))close()});
addEventListener('keydown',e=>{if(e.key==='Escape')close()});

watch(document);
