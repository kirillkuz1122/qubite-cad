import { MAX_BYTES } from './stl.mjs';
import { createRenderer } from './render.mjs';

const settings=new URLSearchParams(location.search);
const embedded=settings.get('embed')==='1' && window.parent!==window;
const controlled=embedded && settings.get('controlled')==='1';
const origin=location.origin;
const CHANNEL='qubite-cad-viewer:v1';
if (embedded) document.documentElement.classList.add('embedded');
const theme=settings.get('theme')==='light'?'light':'dark';
document.documentElement.dataset.theme=theme;
if (embedded && settings.get('tokens')) {
  try {
    const url=new URL(settings.get('tokens'),location.href);
    if (url.origin===origin && /\.css$/i.test(url.pathname)) {
      const link=document.createElement('link');
      link.rel='stylesheet'; link.href=url.href;
      document.head.append(link);
    }
  } catch { /* Invalid stylesheet is ignored. Built-in tokens still apply. */ }
}
function notifyParent(type,details={}) {
  if (embedded) window.parent.postMessage({channel:CHANNEL,type,...details},origin);
}
const $ = selector => document.querySelector(selector);
if (controlled) {
  $('.intro h1').textContent='Предпросмотр детали';
  $('.intro .actions').hidden=true;
  $('#empty h2').textContent='Подготовка детали';
  $('#empty p').textContent='Геометрия появится после пересчёта.';
}
const canvas = $('canvas'), stage = $('#stage'), open = $('#open'), demo = $('#demo'), input = $('#file'), status = $('#status');
const buttons = [...document.querySelectorAll('[data-view],[data-zoom]')];
function selection(view) {
  for (const button of buttons) if (button.dataset.view) button.setAttribute('aria-pressed',String(button.dataset.view===view));
}
let renderer = null, worker = null, pending = 0, hasMesh = false, finishCurrent = null;
function notice(message, error = false) { status.textContent = message; status.classList.toggle('error', error); }
try { renderer = createRenderer(canvas,{isoYaw: controlled ? .75 : -.75}); } catch { /* Handled with readable fallback below. */ }
const noRenderer='3D недоступно: разрешите WebGL в настройках браузера.';
if (!renderer) { notice(noRenderer,true); open.disabled=true; demo.disabled=true; }
function controls() { for (const b of buttons) b.disabled = !hasMesh; }
controls(); selection('iso');
const number = new Intl.NumberFormat('ru-RU', { maximumSignificantDigits: 6 });
const dim = n => n && (Math.abs(n)<.00001 || Math.abs(n)>=1e9) ? n.toExponential(3) : number.format(n);
function stop() { if (worker) { worker.terminate(); worker=null; } }
async function load(file, requestId) {
  function reply(error,model) {
    if (requestId !== undefined) notifyParent('result',{id:requestId,error,model});
  }
  if (!renderer) { reply(noRenderer); return; }
  const id = ++pending;
  stop();
  if (finishCurrent) finishCurrent('Загрузку заменил другой файл.');
  finishCurrent=reply;
  function failed(error) { finishCurrent=null; notice(error,true); reply(error); }
  if (file && file.size > MAX_BYTES) { failed('Файл больше 24 МиБ. Экспортируйте деталь с более грубой сеткой.'); return; }
  notice('Читаю модель…');
  try {
    const buffer = file ? await file.arrayBuffer() : null;
    if (id !== pending) return;
    worker = new Worker(new URL('./loader.mjs',import.meta.url),{type:'module'});
    worker.onmessage = ({ data }) => {
      if (id !== pending) return;
      stop();
      if (data.error) { failed(data.error); return; }
      const preserveView=controlled && hasMesh;
      renderer.mesh(data,{preserveView});
      if(!preserveView) selection('iso');
      hasMesh=true;
      $('#empty').hidden=true;
      const name=file?(file.name || 'Модель STL'):'Пример: клин';
      $('#filename').textContent=name;
      data.dimensions.forEach((v,i)=>{ $('#'+['x','y','z'][i]).textContent=dim(v); });
      $('#triangles').textContent=number.format(data.triangles);
      notice(data.skipped ? 'Открыто. Вырожденных граней пропущено: '+number.format(data.skipped)+'.' : 'Модель открыта.');
      controls();
      const model={name,dimensions:data.dimensions,triangles:data.triangles,skipped:data.skipped};
      finishCurrent=null;
      reply(null,model);
      notifyParent('model',{model});
    };
    worker.onerror = () => { if (id === pending) { stop(); failed('Не удалось запустить чтение STL.'); } };
    worker.postMessage({buffer},buffer?[buffer]:[]);
  } catch { if (id === pending) { stop(); failed('Не удалось прочитать файл STL.'); } }
}
if (embedded) window.addEventListener('message',event=>{
  if (event.source!==window.parent || event.origin!==origin || event.data?.channel!==CHANNEL) return;
  const {type,id,file}=event.data;
  if (type==='ping') notifyParent('ready');
  else if (type==='fit') { renderer?.preset('iso'); selection('iso'); }
  else if (type==='open' && Number.isSafeInteger(id) && file instanceof Blob) load(file,id);
});
open.addEventListener('click',()=>input.click());
demo.addEventListener('click',()=>load(null));
input.addEventListener('change',()=>{ if (input.files[0]) load(input.files[0]); input.value=''; });
let entered=0;
function isFile(event) { return [...event.dataTransfer.types].includes('Files'); }
stage.addEventListener('dragenter',e=>{ if (!controlled && isFile(e)) { e.preventDefault(); entered++; stage.classList.add('drag'); } });
stage.addEventListener('dragover',e=>{ if (!controlled && isFile(e)) { e.preventDefault(); e.dataTransfer.dropEffect='copy'; } });
stage.addEventListener('dragleave',()=>{ if (--entered <= 0) { entered=0; stage.classList.remove('drag'); } });
stage.addEventListener('drop',e=>{
  if (!isFile(e)) return;
  e.preventDefault(); entered=0; stage.classList.remove('drag');
  if (!controlled && e.dataTransfer.files[0]) load(e.dataTransfer.files[0]);
});
// Prevent the browser navigating away on an accidental drop outside the viewer.
document.addEventListener('dragover',e=>{ if (isFile(e)) e.preventDefault(); });
document.addEventListener('drop',e=>{ if (isFile(e)) e.preventDefault(); });

for (const b of buttons) b.addEventListener('click',()=>{
  if (!hasMesh) return;
  if (b.dataset.view) { renderer.preset(b.dataset.view); selection(b.dataset.view); } else renderer.zoom(b.dataset.zoom==='in'?1.2:1/1.2);
});
const pointers = new Map();
canvas.addEventListener('pointerdown',e=>{
  if (!hasMesh || ![0,1,2].includes(e.button)) return;
  canvas.setPointerCapture(e.pointerId); pointers.set(e.pointerId,{x:e.clientX,y:e.clientY,pan:e.shiftKey||e.button!==0});
});
canvas.addEventListener('pointermove',e=>{
  const before = pointers.get(e.pointerId);
  if (!hasMesh || !before) return;
  const dx=e.clientX-before.x,dy=e.clientY-before.y;
  if (pointers.size===2) {
    const other=[...pointers.entries()].find(([id])=>id!==e.pointerId)[1];
    const old=Math.hypot(before.x-other.x,before.y-other.y), next=Math.hypot(e.clientX-other.x,e.clientY-other.y);
    if (old>4&&next>4) renderer.zoom(next/old);
    renderer.pan(dx/2,dy/2);
  } else if (pointers.size===1) {
    if (before.pan || e.shiftKey) renderer.pan(dx,dy); else { renderer.orbit(dx,dy); selection(null); }
  }
  pointers.set(e.pointerId,{x:e.clientX,y:e.clientY,pan:before.pan});
});
for (const event of ['pointerup','pointercancel','lostpointercapture']) canvas.addEventListener(event,e=>pointers.delete(e.pointerId));
canvas.addEventListener('contextmenu',e=>{ if (hasMesh) e.preventDefault(); });
canvas.addEventListener('wheel',e=>{
  if (!hasMesh) return;
  e.preventDefault();
  const dy=e.deltaY*(e.deltaMode===1?16:e.deltaMode===2?160:1);
  renderer.zoom(Math.exp(-Math.max(-120,Math.min(120,dy))*.003));
},{passive:false});
canvas.addEventListener('keydown',e=>{
  if (!hasMesh) return;
  const actions={ ArrowLeft:()=>renderer.orbit(-9,0), ArrowRight:()=>renderer.orbit(9,0), ArrowUp:()=>renderer.orbit(0,-9), ArrowDown:()=>renderer.orbit(0,9), '+':()=>renderer.zoom(1.2), '=':()=>renderer.zoom(1.2), '-':()=>renderer.zoom(1/1.2), f:()=>renderer.preset('iso'), Home:()=>renderer.preset('iso') };
  if (Object.hasOwn(actions,e.key)) {
    e.preventDefault(); actions[e.key]();
    if (e.key.startsWith('Arrow')) selection(null);
    if (e.key==='f' || e.key==='Home') selection('iso');
  }
});
canvas.addEventListener('webglcontextlost',()=>notice('Соединение с WebGL потеряно. Браузер пытается восстановить 3D.',true));
canvas.addEventListener('webglcontextrestored',()=>notice(hasMesh?'3D восстановлено.':'3D готово.'));
