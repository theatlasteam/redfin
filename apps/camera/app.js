const photos=load('redfin.photos',[]);

mount((b,w)=>{
  const view=el('canvas','');view.width=360;view.height=480;view.style.cssText='width:100%;flex:1;min-height:0;object-fit:cover;border-radius:28px;background:#111';
  const note=el('div','muted','Starting camera…');note.style.textAlign='center';
  const shot=el('button','');shot.style.cssText='width:72px;height:72px;border-radius:50%;background:#fff;border:5px solid #555;align-self:center;flex-shrink:0';shot.setAttribute('aria-label','Take photo');
  const g=view.getContext('2d'),video=document.createElement('video');video.muted=video.playsInline=true;
  let alive=true,stream,f=0,painted=false;
  const draw=t=>{
    f=0;
    if(!alive||shadeOpen||document.hidden)return;
    if(video.videoWidth){
      const k=Math.max(360/video.videoWidth,480/video.videoHeight),w=video.videoWidth*k,h=video.videoHeight*k;
      g.drawImage(video,(360-w)/2,(480-h)/2,w,h);
    }else{
      const s=g.createLinearGradient(0,0,0,480);s.addColorStop(0,'#2b2e6b');s.addColorStop(1,'#e11d48');g.fillStyle=s;g.fillRect(0,0,360,480);
      g.fillStyle='#ffd27a';g.beginPath();g.arc(180+Math.sin(t/1500)*90,190,50,0,7);g.fill();
      g.fillStyle='#160a20';g.beginPath();g.moveTo(0,480);for(let x=0;x<=360;x+=12)g.lineTo(x,350+Math.sin(x/50+t/900)*22);g.lineTo(360,480);g.fill();
    }
    painted=true;
    if(stream||!cfg.fast)f=requestAnimationFrame(draw);
  };
  w.resume=()=>{if(alive&&!f&&(!painted||stream||!cfg.fast))f=requestAnimationFrame(draw)};
  document.addEventListener('visibilitychange',w.resume);
  f=requestAnimationFrame(draw);
  Promise.resolve(navigator.mediaDevices?.getUserMedia({video:true})).then(s=>{
    if(!s)throw 0;if(!alive)return s.getTracks().forEach(t=>t.stop());
    stream=s;video.srcObject=s;video.play();w.resume();note.textContent='Live camera';
  }).catch(()=>note.textContent='No camera access, showing a demo scene');
  shot.onclick=()=>{photos.unshift(view.toDataURL('image/jpeg',.85));photos.length=Math.min(photos.length,18);save('redfin.photos',photos);view.animate([{filter:'brightness(3)',transform:'scale(.96)'},{filter:'none',transform:'none'}],{duration:350});note.textContent='Saved to Photos'};
  b.append(view,note,shot);
  return()=>{alive=false;document.removeEventListener('visibilitychange',w.resume);cancelAnimationFrame(f);stream?.getTracks().forEach(t=>t.stop())};
});
