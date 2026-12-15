import { mountCadViewer } from '/embed.mjs';

const $ = s=>document.querySelector(s);
const width=$('#width'), hole=$('#hole'), form=$('#parameters'), status=$('#edit-status');
const viewer=mountCadViewer($('#preview'),{
  src:'/index.html?controlled=1',
  theme:document.documentElement.dataset.theme,
  title:'Предпросмотр кронштейна',
});
const revision = ()=>[width.value, hole.value].join('|');
let current=null, pending=null, running=false, debounce=null;

function notice(message,error=false) {
  status.textContent=message;
  status.classList.toggle('error',error);
}
function controls() {
  const valid=width.validity.valid && hole.validity.valid;
  $('#generate').disabled=!valid;
  const fresh=current && current.key===revision() && !running && pending===null;
  $('#export-stl').disabled=!fresh;
  $('#export-part').disabled=!fresh;
  return valid;
}
function enqueue() {
  clearTimeout(debounce);
  const valid=width.validity.valid && hole.validity.valid;
  if (!valid) {
    pending=null; controls();
    notice('Введите ширину 24–120 мм и диаметр 4–14 мм.',true);
    return;
  }
  pending={key:revision(),width:width.valueAsNumber,hole:hole.valueAsNumber};
  controls(); void drain();
}
async function drain() {
  if (running) return;
  running=true; controls();
  try {
    await viewer.ready;
    while(pending) {
      const job=pending; pending=null;
      if(job.key===current?.key) {
        notice('Деталь готова.'); continue;
      }
      notice('Пересчитываю геометрию…');
      try {
        const response=await fetch('/api/bracket',{
          method:'POST', headers:{'Content-Type':'application/json'},
          body:JSON.stringify({width:job.width,hole:job.hole}),
        });
        const result=await response.json();
        if (!response.ok) throw new Error(result.error || 'Пересчёт не удался.');
        if (job.key!==revision()) continue;
        const mesh=Uint8Array.fromBase64
          ? Uint8Array.fromBase64(result.stl)
          : Uint8Array.from(atob(result.stl),c=>c.charCodeAt(0));
        const stl=new File([mesh],'bracket.stl',{type:'model/stl'});
        const model=await viewer.openFile(stl);
        // Keep exports disabled when the input has advanced. Still cache the
        // actual shown mesh, so reversing an edit can reuse it without a race.
        current={key:job.key,stl,part:result.part,model};
        if (current.key===revision()) notice('Деталь готова. Оба отверстия обновлены.');
      } catch(error) {
        if (job.key===revision()) notice(error.message,true);
      }
    }
  } catch(error) {
    pending=null; notice(error.message,true);
  } finally { running=false; controls(); }
}

function download(blob,name) {
  const url=URL.createObjectURL(blob), a=document.createElement('a');
  a.href=url; a.download=name; document.body.append(a); a.click(); a.remove();
  setTimeout(()=>URL.revokeObjectURL(url),4000);
}
form.addEventListener('submit',event=>{ event.preventDefault(); enqueue(); });
form.addEventListener('input',()=>{
  clearTimeout(debounce);
  if (!controls()) { pending=null; notice('Введите ширину 24–120 мм и диаметр 4–14 мм.',true); return; }
  notice('Параметры изменены, обновляю деталь…');
  debounce=setTimeout(enqueue,220);
});
$('#export-stl').addEventListener('click',()=>{ if (current?.key===revision() && !running) download(current.stl,'bracket.stl'); });
$('#export-part').addEventListener('click',()=>{
  if (current?.key!==revision() || running) return;
  download(new Blob([JSON.stringify(current.part,null,2)+'\n'],{type:'application/json'}),'bracket.json');
});
// Leaving the editor is an ordinary navigation; the frame/worker are disposed
// with the page, while BFCache restoration keeps the existing preview.
enqueue();
