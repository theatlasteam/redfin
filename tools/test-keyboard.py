"""Run the input module against real browser editing and form behavior."""
from pathlib import Path
import subprocess
import tempfile

source = Path('apps/keyboard/input.js').read_text()
# Expose keys in the fixture only. Synthetic pointers have no native capture.
source = source.replace("mode:'closed'", "mode:'open'").replace('keys.setPointerCapture(e.pointerId);', '')
fixture = '''<!doctype html><meta charset="utf-8"><title>running</title>
<form><input type="password"><input inputmode="numeric"></form>
<textarea></textarea><div contenteditable="true"></div><input readonly>
<script>onerror=m=>document.title=m;</script><script>''' + source + '''</script>
<script>
const keyboard=()=>document.querySelector('#redfin-input');
const check=(ok,why)=>{if(!ok)throw Error(why)};
function type(...keys){
  for(const key of keys){
    check(keyboard(),"Missing keyboard on "+key+" "+document.activeElement.outerHTML.slice(0,48));
    const panel=keyboard().shadowRoot;
    const b=[...panel.querySelectorAll('button')].find(k=>k.dataset.key===key);
    check(b,'Missing key '+key);
    for(const name of ['pointerdown','pointerup'])b.dispatchEvent(new PointerEvent(name,{bubbles:true,cancelable:true}));
  }
}
const form=document.querySelector('form'), [pw,pin]=form.elements;
let sent=false;
form.onsubmit=e=>{e.preventDefault();sent=true};
function run(){
pw.focus();type('⇧','a','b','123','1','!','⌫','Enter');
check(pw.value==='Ab1'&&document.activeElement===pin,'Password or next field');
type('1','2','3','4','Enter');check(sent&&pin.value==='1234','PIN or submit');
const t=document.querySelector('textarea');let count=0;t.oninput=()=>count++;
t.focus();type('a','Enter','b');check(t.value==='a\\nb'&&count===3,'Textarea input');
t.setSelectionRange(0,1);type('s','⌄');check(t.value==='s\\nb'&&!keyboard(),'Selection or dismiss');
const rich=document.querySelector('[contenteditable]');rich.focus();type('o','k');
check(rich.textContent==='ok','Editable text');document.querySelector('[readonly]').focus();
check(!keyboard(),'Read-only field');document.title='passed';
}
if(document.hasFocus())run();else window.addEventListener('focus',run,{once:true});
</script>'''
with tempfile.TemporaryDirectory() as tmp:
    test = Path(tmp) / 'keyboard.html'
    test.write_text(fixture)
    result = subprocess.run(['chromium', '--headless', '--disable-gpu', '--user-data-dir='+tmp,
                             '--virtual-time-budget=1000','--dump-dom', test.as_uri()], check=True, capture_output=True, text=True)
    title = result.stdout.split('<title>')[1].split('</title>')[0]
    print('Keyboard:', title)
    if title != 'passed':
        raise SystemExit(1)
