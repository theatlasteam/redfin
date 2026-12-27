
mount((b,w)=>{
  let cur='0',acc=null,op=null,fresh=true;
  const out=el('div','','0');out.style.cssText='font-size:60px;text-align:right;margin-top:auto;overflow:hidden';
  const run=(a,c,o)=>o==='+'?a+c:o==='−'?a-c:o==='×'?a*c:a/c;
  const fmt=n=>Number.isFinite(n)?String(parseFloat(n.toPrecision(10))):'Error';
  const press=v=>{
    if(cur==='Error'&&v!=='C'){cur='0';acc=op=null;fresh=true}
    if(/^\d$/.test(v)){cur=fresh||cur==='0'?v:(cur+v).slice(0,12);fresh=false}
    else if(v==='.'){if(fresh){cur='0.';fresh=false}else if(!cur.includes('.'))cur+='.'}
    else if(v==='C'){cur='0';acc=op=null;fresh=true}
    else if(v==='±')cur=fmt(-cur);
    else if(v==='%'){cur=fmt(cur/100)}
    else{
      if(op&&(!fresh||v==='='))cur=fmt(run(acc,+cur,op));
      acc=+cur;op=v==='='?null:v;fresh=true;
    }
    out.textContent=cur;
  };
  const keys=['C','±','%','÷','7','8','9','×','4','5','6','−','1','2','3','+','0','.','='].map(k=>[k,k,'÷×−+='.includes(k)?'op':'C±%'.includes(k)?'fn':'']);
  const pad=keypad(4,keys,press);pad.style.marginTop=0;pad.children[16].style.gridColumn='span 2';
  b.append(out,pad);
});
