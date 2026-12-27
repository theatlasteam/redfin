
mount((b,w)=>{
  const today=new Date();let m=new Date(today.getFullYear(),today.getMonth(),1);
  const head=el('h2'),grid=el('div',''),nav=el('div','row'),pick=el('div','muted','Tap a day');
  grid.style.cssText='display:grid;grid-template-columns:repeat(7,1fr);gap:6px;text-align:center';
  const draw=dir=>{
    head.textContent=m.toLocaleDateString('en-US',{month:'long',year:'numeric'});grid.innerHTML='';
    'MTWTFSS'.split('').forEach(d=>grid.append(el('div','muted',d)));
    for(let i=0;i<(m.getDay()+6)%7;i++)grid.append(el('i'));
    for(let d=1;d<=new Date(m.getFullYear(),m.getMonth()+1,0).getDate();d++){
      const date=new Date(m.getFullYear(),m.getMonth(),d),c=el('button','pill',d);c.style.cssText='padding:0;height:40px';
      if(date.toDateString()===today.toDateString())c.classList.add('on');
      c.onclick=()=>pick.textContent=date.toDateString();grid.append(c);
    }
    if(dir)grid.animate([{transform:`translateX(${dir*60}px)`,opacity:0},{transform:'none',opacity:1}],{duration:400,easing:'cubic-bezier(.34,1.56,.64,1)'});
  };
  [['‹ Prev',-1],['Next ›',1]].forEach(([t,d])=>{const x=el('button','pill',t);x.onclick=()=>{m=new Date(m.getFullYear(),m.getMonth()+d,1);draw(d)};nav.append(x)});
  b.append(head,grid,pick,nav);draw();
});
