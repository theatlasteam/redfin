
mount((b,w)=>{
  title(b,'Clock');
  const face=el('div','','<img src="icon.live.svg" data-template="icon.live.svg" style="width:100%">');face.style.cssText='width:230px;height:230px;align-self:center;flex-shrink:0';
  const now=el('div','');now.style.cssText='text-align:center;font-size:42px';
  const sws=load('redfin.stopwatch',{start:0,acc:0,on:false});
  const out=el('div','','00:00.0');out.style.cssText='font-size:36px;text-align:center';
  const go=el('button','pill pri'),reset=el('button','pill','Reset'),row=el('div','row');row.append(reset,go);
  const val=()=>sws.acc+(sws.on?Date.now()-sws.start:0);
  const show=()=>{const v=val();out.textContent=`${String(v/60000|0).padStart(2,'0')}:${String((v/1000|0)%60).padStart(2,'0')}.${(v/100|0)%10}`;go.textContent=sws.on?'Stop':'Start';now.textContent=hhmm()};
  go.onclick=()=>{if(sws.on)sws.acc=val();else sws.start=Date.now();sws.on=!sws.on;show()};
  reset.onclick=()=>{sws.acc=0;sws.on=false;show()};
  b.append(face,now,card(el('div','muted','Stopwatch'),out,row));
  loadIconTemplate('icon.live.svg');
  show();let last=Date.now();
  const t=setInterval(()=>{
    if(shadeOpen||document.hidden)return;
    if(Date.now()-last>=1000){last=Date.now();show();refreshIcons(new Date())}
    else if(sws.on)show();
  },100);return()=>{clearInterval(t);save('redfin.stopwatch',sws)};
});
