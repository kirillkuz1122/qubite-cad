import { createRenderer } from './render.mjs';
import { parseSTL } from './stl.mjs';

const ACCESS = Object.freeze({status:'locked',flags:Object.freeze({read:false,write:false})});
const ICONS = new URL('./assets/',import.meta.url);
const fileCap=86*1024;
const slotAngleLabels=new Map([
  ['horizontal','Угол паза (горизонтальный)'],
  ['driven','Заданный угол паза'],
  ['free','Сохранённый свободный угол паза'],
]);
const ico=(name)=>`<img width="16" height="16" src="${new URL(name+'.svg',ICONS)}" alt="">`;
const button=(key,label,name,cls='')=>`<button type="button" class="${cls}" data-action="${key}" aria-label="${label}" title="${label}">${ico(name)}<span>${label}</span></button>`;

export function mountCadWorkbench(host, { request, access=ACCESS, reserveEdge=true, onDirtyChange=()=>{}, project=null, allowLocalFiles=true }={}) {
  if(typeof request!=='function') throw new TypeError('CAD transport is required.');
  host.classList.add('cad-host');
  if(reserveEdge) host.classList.add('cad-back-edge');
  let alive=true, session=null, authority=access;
  function refresh() {
    if(!alive) return;
    if(authority?.status!=='available' || authority?.flags?.read!==true) {
      session?.destroy(); session=null;
      host.textContent=authority?.status==='preparing'?'Модуль CAD ещё готовится.':'У этой учётной записи нет доступа к CAD.';
      return;
    }
    if(!session) session=createWorkbench(host,request,()=>authority?.flags?.write===true,onDirtyChange,project,allowLocalFiles);
    else session.permissionChanged();
  }
  refresh();
  return {
    setAccess(next) { authority=next; refresh(); },
    destroy() {
      if(!alive) return;
      alive=false; session?.destroy(); session=null;
      host.replaceChildren(); host.classList.remove('cad-host','cad-back-edge');
    },
  };
}

function createWorkbench(host, request, canWrite, onDirtyChange, project, allowLocalFiles) {
  host.innerHTML=`
    <div class="cad-workbench">
      <header class="cad-bar">
        <strong class="cad-brand">● &nbsp;qubite / CAD</strong>
        <div class="cad-document">${ico('file')}<span data-field="name">Новый проект</span></div>
        <div class="cad-top-actions">
          ${allowLocalFiles?button('open','Открыть','upload','compact'):''}
          ${button('undo','Отменить','undo2','compact')}
          ${button('redo','Повторить','redo2','compact')}
          ${button('save',project?'Сохранить проект':'Сохранить JSON','save','compact')}
          ${button('palette','Команды','search')}
        </div>
      </header>
      <div class="cad-modes"><strong>Модель</strong><span>РАБОЧАЯ СРЕДА</span></div>
      <div class="cad-ribbon" aria-label="Инструменты CAD">
        <div class="cad-group">${button('extrude','Выдавить','arrow-up-from-line')}<small>СОЗДАТЬ</small></div>
        <div class="cad-group">${button('measure','Габариты','ruler')}<small>ПРОВЕРИТЬ</small></div>
        ${allowLocalFiles?`<div class="cad-group">${button('export','Скачать STL','upload')}<small>ДАННЫЕ</small></div>`:''}
      </div>
      <div class="cad-panes">
        <section class="cad-tree" aria-label="Дерево проекта">
          <small>ПРОЕКТ / ОБЪЕКТЫ</small>
          <strong data-field="tree-name">Новый проект</strong>
          <div class="cad-tree-items">
            <div class="cad-origin">${ico('axis3-d1')}Начало координат</div>
            <div class="cad-body" hidden>${ico('box')}Тело детали</div>
            <ol data-field="tree"></ol>
          </div>
        </section>
        <section class="cad-stage" aria-label="Вьюпорт модели">
          <canvas tabindex="0" aria-label="3D-модель. Стрелки вращают, F вписывает."></canvas>
          <div class="cad-view-label">${ico('box1')} ОРТОГРАФИЯ · ИЗОМЕТРИЯ · ММ</div>
          <div class="cad-view-tools" aria-label="Управление видом">
            ${button('orbit','Вращать','orbit','compact')}
            ${button('pan','Сдвинуть','hand','compact')}
            ${button('zoom','Приблизить','zoom-in','compact')}
            ${button('fit','Вписать','maximize','compact')}
          </div>
          <p data-field="empty">Сделайте первое прямоугольное выдавливание.</p>
          <div class="cad-draft" hidden>
            <svg class="cad-draft-plane" viewBox="-50 -50 100 100" aria-label="Профиль на плоскости XY" role="img">
              <path class="cad-draft-axis" d="M -500 0 H 500 M 0 -500 V 500"/>
              <rect class="cad-draft-rect" x="0" y="0" width="0" height="0"/>
              <circle class="cad-draft-hole" hidden/>
            </svg>
            <div class="cad-draft-hint">XY · Потяните от угла к углу, чтобы задать размер. Центр — в начале координат.</div>
            <span class="cad-draft-size" data-field="draft-size"></span>
          </div>
        </section>
        <section class="cad-inspector" aria-label="Инспектор" tabindex="-1">
          <small>ИНСПЕКТОР / ВЫБОР</small><h2 data-field="inspect-title">Ничего не выбрано</h2>
          <dl data-field="dims"></dl>
          <p data-field="edit-blocked" class="cad-inspector-note" hidden></p>
          <form hidden>
            <label>Ширина X, мм<input name="x_mm" type="number" step="any" min=".25" max="500" required></label>
            <label>Глубина Y, мм<input name="y_mm" type="number" step="any" min=".25" max="500" required></label>
            <label>Высота Z, мм<input name="height_mm" type="number" step="any" min=".25" max="500" required></label>
            <label class="cad-hole-toggle"><input name="use_hole" type="checkbox">Круглое сквозное отверстие</label>
            <p data-field="topology-note" class="cad-inspector-note" hidden>Контуры импортированного эскиза сохранены. Можно менять их размеры.</p>
            <fieldset class="cad-hole-fields" hidden disabled>
              <legend>Центр на XY и радиус</legend>
              <label>Центр X, мм<input name="center_x_mm" type="number" step="any" min="-500" max="500" required></label>
              <label>Центр Y, мм<input name="center_y_mm" type="number" step="any" min="-500" max="500" required></label>
              <label>Радиус, мм<input name="radius_mm" type="number" step="any" min=".25" max="500" required></label>
              <p data-field="hole-error" aria-live="polite" hidden></p>
            </fieldset>
            <button type="submit" class="cad-accent">Применить</button>
            <button type="button" data-action="cancel">Отмена</button>
          </form>
        </section>
      </div>
      <section class="cad-timeline" aria-label="История построения"><small>ИСТОРИЯ ПОСТРОЕНИЯ</small><ol data-field="history"></ol></section>
      <footer class="cad-status"><span role="status" data-field="status">Подключаю CAD-ядро…</span><span>мм · QUBITE CAD</span></footer>
      <div class="cad-palette" hidden>
        <label>Поиск команд<input type="search" placeholder="Например, выдавить"></label>
        <div>${button('launch-extrude','Выдавить','arrow-up-from-line')}${allowLocalFiles?button('launch-export','Скачать STL','upload'):''}</div>
        <button type="button" data-action="palette">Закрыть</button>
      </div>
      ${allowLocalFiles?'<input type="file" accept=".json,application/json" hidden>':''}
    </div>`;
  const $=s=>host.querySelector(s), field=k=>$('[data-field='+k+']'), action=k=>$('[data-action='+k+']');
  const canvas=$('canvas'), form=$('form'), palette=$('.cad-palette'), inspector=$('.cad-inspector');
  const life=new AbortController(), {signal}=life;
  let renderer;
  try {renderer=createRenderer(canvas);} catch {renderer=null;}
  let result=null, selected=null, commandReady=false, working=false, edit=null, saved=null, mode='orbit';
  let pending=null, pendingWrite=false, epoch=0, lastDirty=false, revision=null, projectReady=!project;
  function reportDirty(){
    const dirty=(result?.document??null)!==saved;
    if(dirty!==lastDirty){lastDirty=dirty;onDirtyChange(dirty);}
  }
  let undo=[], redo=[];
  const pointers=new Map(), draft=$('.cad-draft'), plane=$('.cad-draft-plane'), sketch=$('.cad-draft-rect');
  let drag=null;
  const holeKeys=['center_x_mm','center_y_mm','radius_mm'];
  const holeInputs=$('.cad-hole-fields'), holePreview=$('.cad-draft-hole'), holeError=field('hole-error');
  function circleValues(){return form.elements.use_hole.checked?holeKeys.map(k=>form.elements[k].valueAsNumber):null;}
  function exactProfile(points,circle){
    const sketch={points:points.map((xy,i)=>({id:i+1,xy})),outer:{id:1,
      curves:points.map((_,i)=>({type:'line',id:i+1,start:i+1,end:(i+1)%4+1}))}};
    if(circle){
      const [cx,cy,radius]=circle;
      sketch.points.push({id:5,xy:[cx,cy]});
      sketch.holes=[{id:2,curves:[{type:'circle',id:5,center:5,radius}]}];
    }
    return {type:'sketch_v1',sketch};
  }
  function refreshDraft(fit=false){
    const x=form.elements.x_mm.valueAsNumber, y=form.elements.y_mm.valueAsNumber;
    const valid=Number.isFinite(x)&&Number.isFinite(y)&&x>=.25&&y>=.25&&x<=500&&y<=500;
    if(fit&&valid){
      const half=Math.max(50,Math.ceil(Math.max(x,y)/80)*50);
      plane.setAttribute('viewBox',[-half,-half,2*half,2*half].join(' '));
    }
    sketch.toggleAttribute('hidden',!valid);
    if(valid){
      for(const [key,val] of Object.entries({x:-x/2,y:-y/2,width:x,height:y}))sketch.setAttribute(key,String(val));
    }
    const circle=circleValues();
    holeInputs.hidden=!circle;holeInputs.disabled=!circle;
    const [cx,cy,r]=circle??[];
    const showHole=Boolean(valid&&circle?.every(Number.isFinite)&&r>=.25);
    const fits=showHole&&Math.abs(cx)+r+.01<=x/2&&Math.abs(cy)+r+.01<=y/2;
    holePreview.toggleAttribute('hidden',!showHole);
    holePreview.classList.toggle('outside',!fits);
    if(showHole){
      holePreview.setAttribute('cx',String(cx));holePreview.setAttribute('cy',String(-cy));holePreview.setAttribute('r',String(r));
    }
    holeError.hidden=!showHole||fits;
    holeError.textContent=holeError.hidden?'':'Окружность должна помещаться внутри контура с зазором 0,01 мм.';
    form.elements.radius_mm.setCustomValidity(holeError.textContent);
    field('draft-size').textContent=valid?`${x} × ${y} мм`:'Введите размеры 0,25–500 мм.';
  }
  function planePoint(event){
    const matrix=plane.getScreenCTM();
    return matrix?new DOMPoint(event.clientX,event.clientY).matrixTransform(matrix.inverse()):null;
  }
  function stopDrag(restore=false){
    if(!drag)return;
    const {id,before}=drag;drag=null;
    if(plane.hasPointerCapture(id))plane.releasePointerCapture(id);
    if(restore){
      form.elements.x_mm.value=before[0];form.elements.y_mm.value=before[1];
    }
    refreshDraft(true);
  }
  function note(message,error=false){field('status').textContent=message;field('status').classList.toggle('error',error);}
  function controls(){
    const writable=canWrite();
    const feature=result?.history.find(f=>f.id===selected);
    const editable=!result || Boolean(feature?.rectangle&&!feature.edit_blocked);
    action('extrude').disabled=!(writable && commandReady && projectReady && !working && editable);
    action('launch-extrude').disabled=action('extrude').disabled;
    if(allowLocalFiles){
      action('export').disabled=!result||working;
      action('launch-export').disabled=action('export').disabled;
      action('open').disabled=working;
    }
    action('save').disabled=!result||working||Boolean(project&&(!writable||result.document===saved));
    action('undo').disabled=!writable||!undo.length||working;
    action('redo').disabled=!writable||!redo.length||working;
    action('measure').disabled=!result;
    for(const k of ['orbit','pan','zoom','fit'])action(k).disabled=!result||!renderer;
    action('orbit').setAttribute('aria-pressed',String(mode==='orbit'));
    action('pan').setAttribute('aria-pressed',String(mode==='pan'));
    form.querySelector('[type=submit]').disabled=working||!writable;
  }
  function item(value,iconName) {
    const li=document.createElement('li'), b=document.createElement('button');
    b.type='button'; b.dataset.select=String(value.id);
    b.setAttribute('aria-pressed',String(value.id===selected));
    if(iconName){
      const img=document.createElement('img');img.src=new URL(iconName+'.svg',ICONS);img.alt='';img.width=16;img.height=16;
      b.append(img);
    }
    b.append(document.createTextNode(value.name));li.append(b);return li;
  }
  function render(){
    field('name').textContent=result?.name??'Новый проект';
    field('tree-name').textContent=field('name').textContent;
    $('.cad-body').hidden=!result;field('empty').hidden=Boolean(result&&renderer);
    if(!renderer)field('empty').textContent='3D недоступно: WebGL выключен.';
    field('tree').replaceChildren(...(result?.history??[]).map(f=>item(f,'component')));
    field('history').replaceChildren(...(result?.history??[]).map(f=>item(f,'arrow-up-from-line')));
    const params=result?.history.find(f=>f.id===selected);
    field('inspect-title').textContent=edit?'Выдавливание':params?.name??(result?'Тело детали':'Ничего не выбрано');
    const reason=field('edit-blocked');
    reason.textContent=params?.edit_blocked??'';
    reason.hidden=!reason.textContent;
    const dl=field('dims');
    const readouts=(result?.shown.dimensions??[]).map((v,i)=>['Габарит '+['X','Y','Z'][i],v,' мм']);
    const slot=params?.slot, angleLabel=slotAngleLabels.get(slot?.orientation);
    if(angleLabel&&[slot.width_mm,slot.spacing_mm,slot.angle_degrees].every(Number.isFinite)){
      readouts.push(
        ['Ширина паза',slot.width_mm,' мм'],
        ['Между центрами',slot.spacing_mm,' мм'],
        ['Полная длина паза',slot.width_mm+slot.spacing_mm,' мм'],
        [angleLabel,slot.angle_degrees,'°'],
      );
    }
    const number=new Intl.NumberFormat('ru-RU',{maximumFractionDigits:3});
    dl.replaceChildren(...readouts.map(([name,v,units])=>{
      const row=document.createElement('div'), label=document.createElement('dt'), value=document.createElement('dd');
      label.textContent=name;value.textContent=number.format(v)+units;
      row.append(label,value);return row;
    }));
    form.hidden=!edit;
    draft.hidden=!edit;
    canvas.tabIndex=edit?-1:0;
    field('empty').hidden=Boolean(edit || (result&&renderer));
    if(!edit && drag)stopDrag();
    if(edit)refreshDraft(!drag);
    controls();reportDirty();
  }
  function decode(data) {
    if(data?.version!==1||typeof data.document!=='string'||typeof data.name!=='string'||!Array.isArray(data.history))
      throw Error('Несовместимый ответ CAD-ядра.');
    const {positions:p,indices:i}=data.mesh??{};
    if(!Array.isArray(i)||!Array.isArray(p)||!i.length||i.length%3||i.length>120_000||p.length>120_000)
      throw Error('Сетка вне допуска web viewport.');
    const bytes=new ArrayBuffer(84+i.length/3*50), w=new DataView(bytes);
    w.setUint32(80,i.length/3,true);
    for(let n=0;n<i.length;n+=3){
      const ids=[i[n],i[n+1],i[n+2]];
      const tri=ids.map(id=>p[id]);
      if(ids.some(id=>!Number.isInteger(id)||id<0||id>=p.length) ||
        tri.some(point=>!Array.isArray(point)||point.length!==3||!point.every(Number.isFinite)))
        throw Error('Сетка CAD повреждена.');
      const [a,b,c]=tri, u=b.map((v,j)=>v-a[j]), v=c.map((v,j)=>v-a[j]);
      const normal=[u[1]*v[2]-u[2]*v[1],u[2]*v[0]-u[0]*v[2],u[0]*v[1]-u[1]*v[0]];
      const length=Math.hypot(...normal);
      if(!length||!Number.isFinite(length))throw Error('Сетка CAD содержит вырожденную грань.');
      const offset=84+n/3*50;
      for(let j=0;j<3;j++){
        w.setFloat32(offset+j*4,normal[j]/length,true);
        for(let vertex=0;vertex<3;vertex++)w.setFloat32(offset+12+vertex*12+j*4,tri[vertex][j],true);
      }
    }
    return {...data,bytes,shown:parseSTL(bytes)};
  }
  function show(next){
    const was=result;result=next;edit=null;
    if(!next?.history.some(f=>f.id===selected))selected=next?.history.at(-1)?.id??null;
    renderer?.mesh(next?.shown??null);
    if(!was&&next)renderer?.preset('iso');
    render();
  }
  async function run({write=false,busy,onSuccess}, job) {
    if(working || (write&&!canWrite()) || signal.aborted) return;
    working=true;const generation=++epoch;
    pending=new AbortController();pendingWrite=write;
    controls();note(busy);
    try {
      const data=await job(pending.signal);
      if(signal.aborted||generation!==epoch||(write&&!canWrite()))return;
      onSuccess(data);
    } catch(e) {if(!signal.aborted&&generation===epoch)note(e.message||'Операция CAD не выполнена.',true);}
    finally {if(!signal.aborted&&generation===epoch){working=false;pending=null;pendingWrite=false;controls();}}
  }
  async function evaluate(command, doc, featureId, signal) {
    const data=await request({version:1,action:command,document:doc,feature_id:featureId},{signal});
    if(data.error)throw Error(data.error);
    return decode(data);
  }
  function send(command, doc, {write=false, featureId=null, onSuccess}={}) {
    return run({write,busy:'Пересчитываю геометрию…',onSuccess},
      signal=>evaluate(command,doc,featureId,signal));
  }
  const validRevision=value=>typeof value==='string'&&value.length>0&&value.length<=128;
  function loadHostProject(){
    return run({busy:'Открываю проект…',onSuccess(value){
      projectReady=true;
      if(value){revision=value.revision;saved=value.next.document;show(value.next);note('Проект открыт из Qubite.');}
      else note('Новый проект Qubite.');
    }},async signal=>{
      const state=await project.load({signal});
      if(state===null)return null;
      if(typeof state?.document!=='string'||!validRevision(state.revision))throw Error('Хост вернул неверную версию проекта.');
      signal.throwIfAborted();
      return {revision:state.revision,next:await evaluate({id:'document.open'},state.document,null,signal)};
    });
  }
  function saveHostProject(){
    const document=result.document;
    return run({write:true,busy:'Сохраняю проект…',onSuccess(next){
      if(!validRevision(next?.revision))throw Error('Хост не подтвердил версию проекта.');
      revision=next.revision;saved=document;reportDirty();note('Проект сохранён в Qubite.');
    }},signal=>project.save({document,expectedRevision:revision},{signal}));
  }
  function begin(){
    if(action('extrude').disabled)return;
    const value=result?.history.find(f=>f.id===selected);
    edit={id:value?.id??null,exact:value?.exact===true};const dimensions=value?.rectangle??[40,25,10];
    ['x_mm','y_mm','height_mm'].forEach((key,i)=>{form.elements[key].value=String(dimensions[i]);});
    form.elements.use_hole.checked=Boolean(value?.circle);
    form.elements.use_hole.disabled=value?.preserve_topology===true;
    field('topology-note').hidden=!form.elements.use_hole.disabled;
    holeKeys.forEach((key,i)=>{form.elements[key].value=String((value?.circle??[0,0,4])[i]);});
    render();form.elements.x_mm.focus();
  }
  function download(bytes,file,type){
    const href=URL.createObjectURL(new Blob([bytes],{type})),a=document.createElement('a');
    a.href=href;a.download=file;a.click();setTimeout(()=>URL.revokeObjectURL(href),3000);
  }
  function choose(id){
    if(working)return;
    selected=id;edit=null;render();
  }
  function browsePalette(){
    palette.hidden=!palette.hidden;
    if(!palette.hidden){const p=palette.querySelector('input');p.value='';filter('');p.focus();}
  }
  function filter(s){
    for(const e of palette.querySelectorAll('[data-action^=launch]')) e.hidden=!e.textContent.toLowerCase().includes(s.toLowerCase());
  }
  host.addEventListener('click',e=>{
    const b=e.target.closest('button');
    if(!b||b.disabled)return;
    if(b.dataset.select){choose(Number(b.dataset.select));return;}
    switch(b.dataset.action){
      case 'open':$('input[type=file]').click();break;
      case 'extrude':begin();break;
      case 'launch-extrude':palette.hidden=true;begin();break;
      case 'measure':inspector.focus();break;
      case 'palette':browsePalette();break;
      case 'cancel':edit=null;render();break;
      case 'undo':if(canWrite()&&undo.length){redo.push(result);show(undo.pop());note('Отмена.');}break;
      case 'redo':if(canWrite()&&redo.length){undo.push(result);show(redo.pop());note('Повтор.');}break;
      case 'save':if(result){if(project)void saveHostProject();else{download(result.document,'part.qcad.json','application/json');saved=result.document;reportDirty();note('Проект выгружен.');}}break;
      case 'launch-export':palette.hidden=true;action('export').click();break;
      case 'export':if(result)download(result.bytes,'part.stl','model/stl');break;
      case 'orbit':case 'pan':mode=b.dataset.action;controls();break;
      case 'zoom':renderer?.zoom(1.2);break;
      case 'fit':renderer?.preset('iso');break;
    }
  },{signal});
  form.addEventListener('input',()=>{if(edit&&!drag)refreshDraft(true);},{signal});
  plane.addEventListener('pointerdown',e=>{
    if(!edit||working||!canWrite()||drag||e.button!==0||(e.pointerType==='touch'&&e.clientX<=48))return;
    const start=planePoint(e);
    if(!start)return;
    plane.setPointerCapture(e.pointerId);
    drag={id:e.pointerId,start,before:[form.elements.x_mm.value,form.elements.y_mm.value]};
  },{signal});
  plane.addEventListener('pointermove',e=>{
    if(!drag||drag.id!==e.pointerId||working||!edit)return;
    const at=planePoint(e);
    if(!at)return;
    const rounded=v=>Math.max(.25,Math.min(500,Math.round(v*4)/4));
    form.elements.x_mm.value=String(rounded(Math.abs(at.x-drag.start.x)));
    form.elements.y_mm.value=String(rounded(Math.abs(at.y-drag.start.y)));
    refreshDraft();
  },{signal});
  plane.addEventListener('pointerup',e=>{if(drag?.id===e.pointerId)stopDrag();},{signal});
  plane.addEventListener('pointercancel',e=>{if(drag?.id===e.pointerId)stopDrag(true);},{signal});
  plane.addEventListener('lostpointercapture',e=>{if(drag?.id===e.pointerId)stopDrag(true);},{signal});
  form.addEventListener('submit',e=>{
    e.preventDefault();
    if(!edit||!form.reportValidity())return;
    stopDrag();
    const [x,y,height]=['x_mm','y_mm','height_mm'].map(k=>form.elements[k].valueAsNumber);
    const points=[[-x/2,-y/2],[x/2,-y/2],[x/2,y/2],[-x/2,y/2]], circle=circleValues();
    const profile=edit.exact||circle?exactProfile(points,circle):{type:'polygon',points};
    void send({id:'solid.extrude',profile,height},result?.document??null,{
      featureId:edit.id,write:true,onSuccess(next){
        undo.push(result);if(undo.length>24)undo.shift();
        redo=[];show(next);note('Геометрия готова. Есть несохранённые изменения.');
      },
    });
  },{signal});
  $('input[type=file]')?.addEventListener('change',async e=>{
    const input=e.target,file=input.files[0];input.value='';
    if(!file)return;
    if(file.size>fileCap){note('Проект больше допуска web worker.',true);return;}
    if(result?.document&&result.document!==saved&&!window.confirm('Открыть другой проект вместо несохранённого?'))return;
    try {
      await send({id:'document.open'},await file.text(),{onSuccess(next){undo=[];redo=[];saved=next.document;show(next);note('Проект открыт.');}});
    } catch{note('Файл не прочитан.',true);}
  },{signal});
  palette.querySelector('input').addEventListener('input',e=>filter(e.target.value),{signal});
  host.addEventListener('keydown',e=>{
    if(e.key==='Escape'&&!palette.hidden){palette.hidden=true;action('palette').focus();return;}
    if(e.key==='Escape'&&edit&&!working){e.preventDefault();edit=null;render();action('extrude').focus();return;}
    if(e.target.matches('input,textarea,select'))return;
    if(e.key.toLowerCase()==='s'&&!e.ctrlKey&&!e.metaKey){e.preventDefault();browsePalette();}
    if(e.target===canvas){
      if(e.key.toLowerCase()==='f'){e.preventDefault();renderer?.preset('iso');}
      const d={ArrowLeft:[-9,0],ArrowRight:[9,0],ArrowUp:[0,-9],ArrowDown:[0,9]}[e.key];
      if(d){e.preventDefault();renderer?.orbit(...d);}
    }
  },{signal});
  canvas.addEventListener('pointerdown',e=>{
    if(!result||!renderer||e.button!==0)return;
    // Qubite's Android browser/system edge starts left of the AppShell's
    // 24–48px Back strip. This surface never captures input there.
    if(e.pointerType==='touch'&&e.clientX <= 48)return;
    canvas.setPointerCapture(e.pointerId);pointers.set(e.pointerId,[e.clientX,e.clientY]);
  },{signal});
  canvas.addEventListener('pointermove',e=>{
    const prev=pointers.get(e.pointerId);
    if(!prev||!renderer)return;
    const [dx,dy]=[e.clientX-prev[0],e.clientY-prev[1]];
    if(pointers.size===2){
      const [,other]=[...pointers].find(([id])=>id!==e.pointerId);
      const old=Math.hypot(prev[0]-other[0],prev[1]-other[1]);
      const next=Math.hypot(e.clientX-other[0],e.clientY-other[1]);
      if(old>4&&next>4)renderer.zoom(next/old);
      renderer.pan(dx/2,dy/2);
    }else if(mode==='pan'||e.shiftKey)renderer.pan(dx,dy);
    else renderer.orbit(dx,dy);
    pointers.set(e.pointerId,[e.clientX,e.clientY]);
  },{signal});
  for(const name of ['pointerup','pointercancel','lostpointercapture'])canvas.addEventListener(name,e=>pointers.delete(e.pointerId),{signal});
  canvas.addEventListener('wheel',e=>{
    if(!result||!renderer)return;e.preventDefault();
    renderer.zoom(Math.exp(-Math.max(-120,Math.min(120,e.deltaY))*.003));
  },{signal,passive:false});
  render();
  (async()=>{
    try {
      const d=await request({version:1,action:{id:'transport.describe'},document:null},{signal});
      if(signal.aborted)return;
      commandReady=d?.version===1&&d.commands?.some(c=>c.id==='solid.extrude');
      note(commandReady?'Локальная рабочая область готова.':'Выдавливание недоступно в текущем ядре.',!commandReady);
    }catch{if(!signal.aborted)note('Не удалось подключиться к CAD-ядру.',true);}
    if(!signal.aborted){controls();if(project)await loadHostProject();}
  })();
  return {
    permissionChanged(){
      if(!canWrite()){
        edit=null;
        if(pendingWrite&&pending){++epoch;pending.abort();pending=null;pendingWrite=false;working=false;}
        note('Только просмотр.');
      }
      render();
    },
    destroy(){life.abort();pending?.abort();renderer?.destroy();if(lastDirty)onDirtyChange(false);},
  };
}
