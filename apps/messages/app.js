
mount((b,w)=>{
  title(b,'Messages');
  const msgs=load('redfin.msgs',[['them','Welcome to Redfin! Send me anything.']]);
  const list=el('div','');list.style.cssText='flex:1;overflow-y:auto;display:flex;flex-direction:column;gap:8px';
  const add=(who,text)=>{const m=el('div','rise');m.textContent=text;m.style.cssText=`padding:10px 15px;border-radius:20px;max-width:80%;align-self:${who==='me'?'flex-end':'flex-start'};background:${who==='me'?'var(--accent);color:white':'var(--fill)'}`;list.append(m);list.scrollTop=1e6};
  msgs.forEach(m=>add(...m));
  const form=el('form','','<input class="field" placeholder="Message" autocomplete="off">');
  form.onsubmit=e=>{
    e.preventDefault();const i=form.firstChild,v=i.value.trim();if(!v)return;i.value='';
    msgs.push(['me',v]);add('me',v);save('redfin.msgs',msgs.slice(-30));
    setTimeout(()=>{const r=['Nice. Modules are swappable in Settings.','Got it 🐟','Sounds good!','Try swiping up from the bar to go home.'][msgs.length%4];msgs.push(['them',r]);add('them',r);save('redfin.msgs',msgs.slice(-30))},800);
  };
  b.append(list,form);
});
