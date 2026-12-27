// Render package SVGs as images, never as executable content in the shell.
// The optional date and hand classes are set by the package's icon designer.
const liveIcons=new Map();
async function loadIconTemplate(url){
  if(liveIcons.has(url))return;
  liveIcons.set(url,null);
  try{
    const response=await fetch(url);
    if(!response.ok)return;
    const svg=await response.text();
    if(!/class="(hh|cal-d)"/.test(svg))return;
    liveIcons.set(url,svg);refreshIcons(new Date());
  }catch(e){console.warn(e)}
}
function refreshIcons(date){
  const m=date.getMinutes(),h=date.getHours()%12+m/60;
  for(const [url,source] of liveIcons){
    if(!source)continue;
    const svg=source.replace(/class="(hh|mm|ss)"/g,(_,hand)=>
      `transform="rotate(${hand==='hh'?h*30:hand==='mm'?m*6:0} 50 50)"`)
      .replace(/(class="cal-d"[^>]*>)[^<]*/,(_,start)=>start+date.getDate())
      .replace(/(class="cal-w"[^>]*>)[^<]*/,(_,start)=>start+date.toLocaleDateString('en-US',{weekday:'short'}).toUpperCase());
    const src='data:image/svg+xml,'+encodeURIComponent(svg);
    for(const img of document.querySelectorAll('img[data-template]')){
      if(img.dataset.template===url&&img.src!==src)img.src=src;
    }
  }
}
