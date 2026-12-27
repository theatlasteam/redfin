(() => {
  'use strict';
  const $=s=>document.querySelector(s),main=$('main');
  const icons={back:'M15 5l-7 7 7 7',forward:'M9 5l7 7-7 7',more:'M5 12h.2M12 12h.2M19 12h.2',search:'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0M15 15l6 6',go:'M5 12h14m-6-6 6 6-6 6',plus:'M5 12h14M12 5v14',close:'M6 6l12 12M6 18 18 6',star:'M12 3l3 6 7 1-5 5 1 7-6-3-6 3 1-7-5-5 7-1Z',clock:'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0M12 7v5l4 2',reload:'M20 10a8 8 0 1 0 0 5M20 4v6h-6',home:'M3 11l9-8 9 8v10h-7v-7h-4v7H3Z'};
  const svg=k=>`<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${icons[k]}"/></svg>`;
  for(const id of ['back','forward','more'])$('#'+id).innerHTML=svg(id);
  const element=(tag,cls='',text='')=>{const e=document.createElement(tag);e.className=cls;e.textContent=text;return e};
  function button(name,icon,fn){const b=element('button');b.type='button';b.setAttribute('aria-label',name);if(icon)b.innerHTML=svg(icon);b.onclick=fn;return b}
  function read(key,fallback){try{return JSON.parse(localStorage.getItem('browser.'+key))??fallback}catch{return fallback}}
  const tabs=read('tabs',[{}]), bookmarks=read('bookmarks',[]),recent=read('history',[]);
  let index=Math.min(read('index',0),tabs.length-1),screen='home',state={},timer,loaded=false;
  const tab=()=>tabs[index];
  function save(){for(const [k,v] of Object.entries({tabs,index,bookmarks,history:recent}))localStorage.setItem('browser.'+k,JSON.stringify(v))}
  function send(action,url){parent.postMessage({type:'web-view',action,url},location.origin)}
  function resolve(input){
    const q=input.trim();if(!q)return;
    if(/^[a-z][\w+.-]*:/i.test(q)&&!/^https?:\/\//i.test(q)&&!/^[-.\w]+:\d+/.test(q))return;
    try{
      const u=new URL(/^https?:\/\//i.test(q)?q:/^[^\s/]+\.[^\s/]+|^localhost[:/]/i.test(q)?'https://'+q:'https://duckduckgo.com/?q='+encodeURIComponent(q));
      if(!u.username&&!u.password&&['http:','https:'].includes(u.protocol))return u.href;
    }catch{}
  }
  function nav(){
    $('#tabs span').textContent=tabs.length;
    $('#address').textContent=tab().url?new URL(tab().url).host:'Search or enter URL';
    $('#back').disabled=screen==='home'&&!tab().url;
    $('#forward').disabled=screen!=='page'||!state.forward;
    document.body.classList.toggle('loading',screen==='page'&&!!state.loading);
  }
  function panel(name){
    clearTimeout(timer);screen=name;main.replaceChildren();nav();
    if(name!=='page')send('hide');
  }
  function page(action='show',url){
    if(!tab().url)return home();
    if(!loaded&&action==='show'){action='load';url=tab().url}
    if(action==='load'){loaded=true;state={loading:true}}
    panel('page');send(action,url);
    if(action==='load'){
      main.append(element('p','empty','Opening '+new URL(url).host+'…'));
      timer=setTimeout(()=>error('The page took too long to respond.'),30000);
    }
  }
  function open(input){const url=resolve(input);if(!url)return error('Enter an HTTP or HTTPS address.');tabs[index]={url};save();page('load',url)}
  function error(message){panel('error');heading('Couldn’t open page');main.append(element('p','',message),element('p','',tab().url||''));if(tab().url)row(card(),'Try again','reload',()=>open(tab().url))}
  function heading(title,action,fn){const h=element('div','heading');h.append(element('h1','',title));if(action){const b=button(action,'',fn);b.textContent=action;h.append(b)}main.append(h)}
  function card(){const e=element('div','card');main.append(e);return e}
  function row(box,name,icon,fn,sub,remove){
    const r=element('div','row'),b=button(name,icon,fn),label=element('span','',name);
    if(sub)label.append(element('small','',sub));b.append(label);r.append(b);
    if(remove)r.append(button('Remove '+name,'close',remove));box.append(r);return r;
  }
  function search(edit=false){
    const form=element('form');form.innerHTML=svg('search')+'<input aria-label="Address or search" type="text" inputmode="url" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="Search or enter address"><button aria-label="Go">'+svg('go')+'</button>';
    const input=form.querySelector('input');form.onsubmit=e=>{e.preventDefault();input.blur();open(input.value)};
    main.append(form);if(edit){input.value=tab().url||'';input.focus();input.select()}
  }
  function home(edit=false){
    panel('home');heading('Browser');search(edit);main.append(element('h2','','Shortcuts'));
    const grid=element('div','grid');main.append(grid);
    for(const [name,site] of [['Wikipedia','wikipedia.org'],['DuckDuckGo','duckduckgo.com'],['GitHub','github.com'],['MDN','developer.mozilla.org']]){
      const b=button(name,'',()=>open(site));b.append(element('b','',name[0]),document.createTextNode(name));grid.append(b);
    }
    const links=card();row(links,'Bookmarks','star',()=>list(bookmarks));row(links,'History','clock',()=>list(recent));
    if(recent.length){main.append(element('h2','','Recently visited'));const c=card();for(const item of recent.slice(0,4))row(c,item.title||item.url,'go',()=>open(item.url),item.url)}
  }
  function list(items){
    panel('list');heading(items===recent?'History':'Bookmarks',items===recent&&items.length?'Clear':'',()=>{items.length=0;save();list(items)});
    const c=card();if(!items.length)c.append(element('p','empty',items===recent?'No pages visited yet':'No bookmarks yet'));
    items.forEach((t,i)=>row(c,t.title||t.url,items===recent?'clock':'star',()=>open(t.url),t.url,()=>{items.splice(i,1);save();list(items)}));
  }
  function select(i){if(i!==index){send('close');loaded=false}index=i;save();page()}
  function add(){tabs.push({});select(tabs.length-1)}
  function overview(){
    panel('tabs');heading('Tabs','New tab',add);const c=card();
    tabs.forEach((t,i)=>{
      const r=row(c,t.title||t.url||'New tab','go',()=>select(i),t.url,()=>{
        if(i===index){send('close');loaded=false}tabs.splice(i,1);if(!tabs.length)tabs.push({});
        index=Math.min(tabs.length-1,index-(i<index?1:0));save();overview();
      });r.classList.toggle('active',i===index);
    });
  }
  function menu(){
    panel('menu');heading('Browser');const c=card();row(c,'New tab','plus',add);row(c,'Start page','home',()=>home());
    if(tab().url){const i=bookmarks.findIndex(t=>t.url===tab().url);
      row(c,i<0?'Add bookmark':'Remove bookmark','star',()=>{if(i<0)bookmarks.unshift({...tab()});else bookmarks.splice(i,1);save();page()});
      row(c,state.loading?'Stop':'Reload',state.loading?'close':'reload',()=>page(state.loading?'stop':'reload'));
    }
    row(c,'Bookmarks','star',()=>list(bookmarks));row(c,'History','clock',()=>list(recent));
  }
  $('#back').onclick=()=>{if(screen!=='page')page();else if(state.back)page('back');else home()};
  $('#forward').onclick=()=>page('forward');$('#address').onclick=()=>home(true);$('#tabs').onclick=overview;$('#more').onclick=menu;
  addEventListener('message',e=>{
    if(e.source!==parent||e.origin!==location.origin)return;
    if(e.data.type==='redfin:shade'&&screen==='page'){send(e.data.open?'hide':'show');return}
    if(e.data.type!=='page-state'||screen!=='page')return;
    state=e.data.state;if(state.error)return error(state.error);
    if(state.url==='about:blank'&&!state.loading){home();return}
    if(!/^https?:\/\//i.test(state.url))return;
    if(!state.loading){clearTimeout(timer);main.replaceChildren();tabs[index]={url:state.url,title:state.title};
      const i=recent.findIndex(t=>t.url===state.url);if(i>=0)recent.splice(i,1);recent.unshift({...tab()});recent.length=Math.min(100,recent.length);save();}
    nav();
  });
  home();
})();
