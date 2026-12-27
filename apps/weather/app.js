
mount((b,w)=>{
  title(b,'Moscow');
  const hero=el('div','','<img src="icon.svg" style="width:100%">');hero.style.cssText='width:150px;height:150px;align-self:center;flex-shrink:0';
  const temp=el('div','','18°');temp.style.cssText='font-size:80px;text-align:center;line-height:1';
  const week=card(...[['Today','⛅',12,21],['Tomorrow','🌧',10,16],['Day 3','☀️',11,23],['Day 4','☀️',13,25],['Day 5','⛅',14,22]].map(([d,i,l,h])=>el('div','row',`<span style="width:90px">${d}</span><span>${i}</span><span class="muted">${l}°</span><span>${h}°</span>`)));
  b.append(hero,temp,el('div','muted','Sample forecast, not live data'),week);
});
