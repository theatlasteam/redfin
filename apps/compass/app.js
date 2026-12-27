const live=new Set();let raf=0,last=0;
function loop(t){
  const dt=Math.min((t-last)/1000,.1)*cfg.speed;last=t;
  live.forEach(s=>s.tick(dt));
  raf=live.size?requestAnimationFrame(loop):0;
}
class Spring{
  constructor(v,k,c,cb,eps=.5){this.v=[...v];this.t=[...v];this.d=v.map(()=>0);this.k=k;this.c=c;this.cb=cb;this.eps=eps}
  set(v){live.delete(this);this.rest=null;this.v=[...v];this.t=[...v];this.d.fill(0);this.cb(this.v)}
  to(t,vel,rest){
    this.t=[...t];if(vel)this.d=[...vel];this.rest=rest;live.add(this);
    if(!raf){last=performance.now();raf=requestAnimationFrame(loop)}
  }
  tick(dt){
    const n=Math.max(1,Math.ceil(dt*240)),h=dt/n;let moving=false;
    for(let i=0;i<this.v.length;i++){
      const k=Array.isArray(this.k)?this.k[i]:this.k,c=Array.isArray(this.c)?this.c[i]:this.c;
      for(let j=0;j<n;j++){this.d[i]+=(k*(this.t[i]-this.v[i])-c*this.d[i])*h;this.v[i]+=this.d[i]*h}
      if(Math.abs(this.t[i]-this.v[i])>this.eps||Math.abs(this.d[i])>this.eps*10)moving=true;
    }
    if(!moving){this.v=[...this.t];this.d.fill(0);live.delete(this)}
    this.cb(this.v);
    if(!moving&&this.rest){const r=this.rest;this.rest=null;r()}
  }
}
function drag(node,{start,move,end}){
  node.addEventListener('pointerdown',e=>{
    if(e.button)return;
    const sx=e.clientX,sy=e.clientY;let on=false,lx=sx,ly=sy,lt=e.timeStamp,vx=0,vy=0;
    start&&start(e);
    const mv=ev=>{
      if(ev.pointerId!==e.pointerId)return;
      const dx=ev.clientX-sx,dy=ev.clientY-sy;
      if(!on){if(Math.hypot(dx,dy)<8)return;on=true;try{node.setPointerCapture(e.pointerId)}catch{}}
      const dt=Math.max(8,ev.timeStamp-lt);
      vx=(ev.clientX-lx)/dt*1000;vy=(ev.clientY-ly)/dt*1000;lx=ev.clientX;ly=ev.clientY;lt=ev.timeStamp;
      move&&move(dx,dy,ev);
    };
    const up=ev=>{
      if(ev.pointerId!==e.pointerId)return;
      removeEventListener('pointermove',mv);removeEventListener('pointerup',up);removeEventListener('pointercancel',up);
      if(ev.timeStamp-lt>90)vx=vy=0;
      end&&end(ev.clientX-sx,ev.clientY-sy,vx,vy,on,ev);
    };
    addEventListener('pointermove',mv);addEventListener('pointerup',up);addEventListener('pointercancel',up);
  });
}

mount((b,w)=>{
  title(b,'Compass');
  const dial=el('div','','<img src="icon.svg" style="width:100%">');dial.style.cssText='width:100%;aspect-ratio:1;flex-shrink:0;touch-action:none;cursor:grab';
  const out=el('div','','0° N');out.style.cssText='font-size:44px;text-align:center';
  let h=0,base=0;
  const s=new Spring([0],120,11,([a])=>{dial.style.transform=`rotate(${a}deg)`;const d=((Math.round(-a)%360)+360)%360;out.textContent=`${d}° ${['N','NE','E','SE','S','SW','W','NW'][Math.round(d/45)%8]}`});
  drag(dial,{start(){base=s.v[0]},move(dx){s.set([base+dx])},end(){s.to([Math.round(s.v[0]/360)*360])}});
  const orient=e=>{const v=e.webkitCompassHeading??(e.absolute&&e.alpha!=null?360-e.alpha:null);if(v==null)return;h+=((v-h)%360+540)%360-180;s.to([-h])};
  addEventListener('deviceorientationabsolute',orient);addEventListener('deviceorientation',orient);
  b.append(dial,out,el('div','muted','Drag the dial and release. Uses the sensor where available.'));
  return()=>{live.delete(s);removeEventListener('deviceorientationabsolute',orient);removeEventListener('deviceorientation',orient)};
});
