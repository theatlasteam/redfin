const TRACKS=[['Undertow','Fin Collective',[220,262,330,392,330,262],.28],['Coral Drive','Module 7',[196,247,294,370,440,370],.2],['Low Tide','Hairline',[175,220,262,330,262,220],.45]];
const music={i:0,on:false,n:0,timer:0,ctx:null,
  play(){
    this.ctx=this.ctx||new (window.AudioContext||window.webkitAudioContext)();this.ctx.resume();
    clearInterval(this.timer);this.on=true;
    const [, ,notes,gap]=TRACKS[this.i];
    this.timer=setInterval(()=>{
      const c=this.ctx,o=c.createOscillator(),g=c.createGain(),t=c.currentTime;
      o.type='triangle';o.frequency.value=notes[this.n++%notes.length];
      g.gain.setValueAtTime(.0001,t);g.gain.exponentialRampToValueAtTime(.09,t+.02);g.gain.exponentialRampToValueAtTime(.0001,t+gap*2);
      o.connect(g).connect(c.destination);o.start(t);o.stop(t+gap*2);
    },gap*1000);
  },
  pause(){clearInterval(this.timer);this.on=false},
  skip(d){this.i=(this.i+d+TRACKS.length)%TRACKS.length;this.n=0;if(this.on)this.play()}
};


mount((b,w)=>{
  title(b,'Music');
  const art=el('div','','<img src="icon.svg" style="width:100%">');art.style.cssText='width:240px;height:240px;align-self:center;margin:14px 0;flex-shrink:0;transition:transform .6s var(--ov)';
  const name=el('div',''),by=el('div','muted'),row=el('div','row');name.style.fontSize='24px';
  const mk=(t,f,c='')=>{const x=el('button','pill '+c,t);x.onclick=()=>{f();show()};row.append(x);return x};
  mk('⏮',()=>music.skip(-1));const play=mk('Play',()=>music.on?music.pause():music.play(),'pri');mk('⏭',()=>music.skip(1));
  const show=()=>{[name.textContent,by.textContent]=TRACKS[music.i];play.textContent=music.on?'Pause':'Play';art.style.transform=`scale(${music.on?1:.82})`};
  b.append(art,name,by,row);show();
});
