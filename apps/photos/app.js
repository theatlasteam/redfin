const photos=load('redfin.photos',[]);

mount((b,w)=>{
  title(b,'Photos');if(!photos.length)b.append(el('div','muted','No photos yet'));
  const grid=el('div','');grid.style.cssText='display:grid;grid-template-columns:repeat(3,1fr);gap:4px';
  photos.forEach(src=>{
    const i=el('img','');i.src=src;i.draggable=false;i.style.cssText='width:100%;aspect-ratio:1;object-fit:cover;border-radius:12px;cursor:pointer';
    i.onclick=()=>{
      const v=el('div','fill');v.style.cssText='background:#000;z-index:8;display:flex;align-items:center';
      const big=el('img','');big.src=src;big.style.width='100%';v.append(big);b.parentNode.append(v);
      const a=i.getBoundingClientRect(),z=big.getBoundingClientRect();
      const from=`translate(${a.left+a.width/2-z.left-z.width/2}px,${a.top+a.height/2-z.top-z.height/2}px) scale(${a.width/z.width})`;
      big.animate([{transform:from},{transform:'none'}],{duration:450,easing:'cubic-bezier(.3,1.3,.5,1)'});
      v.onclick=()=>big.animate([{transform:'none'},{transform:from,opacity:0}],{duration:260,easing:'ease-in',fill:'forwards'}).onfinish=()=>v.remove();
    };
    grid.append(i);
  });
  b.append(grid);
});
