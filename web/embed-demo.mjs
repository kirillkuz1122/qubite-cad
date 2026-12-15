import { mountCadViewer } from './embed.mjs';
let module=null;
const $=s=>document.querySelector(s), status=$('#embed-status');
function controls() {
  $('#mount').disabled=!!module; $('#close').disabled=!module; $('#upload').disabled=!module; $('#fit').disabled=!module;
}
$('#mount').addEventListener('click',async()=>{
  if (module) return;
  const mounted=mountCadViewer($('#mount-point'),{
    theme:document.documentElement.dataset.theme,
    onModel: ({name,triangles})=>{ status.textContent=`${name}: граней ${triangles}.`; },
  });
  module=mounted; controls(); status.textContent='Подключаю просмотрщик…';
  try { await mounted.ready; if(module===mounted) status.textContent='Модуль подключён.'; }
  catch(error) { if(module===mounted) status.textContent=error.message; }
});
$('#close').addEventListener('click',()=>{
  module?.destroy(); module=null; controls(); status.textContent='Модуль закрыт.'; $('#mount').focus();
});
$('#upload').addEventListener('click',()=>$('#host-file').click());
$('#host-file').addEventListener('change',async e=>{
  const file=e.target.files[0], loaded=module;
  e.target.value='';
  if (!file || !loaded) return;
  try { await loaded.openFile(file); }
  catch(error) { if(module===loaded) status.textContent=error.message; }
});
$('#fit').addEventListener('click',async()=>{
  const mounted=module;
  try { await mounted?.fit(); } catch(error) { if(module===mounted) status.textContent=error.message; }
});
