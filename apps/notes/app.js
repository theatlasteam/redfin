
mount((b,w)=>{
  title(b,'Notes');
  const t=el('textarea','card');t.style.cssText='flex:1;resize:none;user-select:text;-webkit-user-select:text';t.placeholder='Start typing…';
  t.value=load('redfin.note','');t.oninput=()=>save('redfin.note',t.value);
  b.append(t,el('div','muted','Saved automatically on this device'));
});
