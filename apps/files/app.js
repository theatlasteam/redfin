const photos=load('redfin.photos',[]);

mount((b,w)=>{
  title(b,'Files');
  const items=[['Notes.txt',new Blob([load('redfin.note','')]).size+' B','notes'],[`Pictures (${photos.length})`,'Folder','photos'],['Messages',load('redfin.msgs',[]).length+' saved','messages']];
  b.append(card(...items.map(([n,s,app])=>{const r=el('button','row',`<span>${n}</span><span class="muted">${s}</span>`);r.style.width='100%';r.onclick=e=>{e.stopPropagation();launch(app)};return r})));
});
