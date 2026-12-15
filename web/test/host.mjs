import { mountCadWorkbench } from '/workbench.mjs';
import { mountQubiteCadRoute } from '/qubite-host.mjs';

// Fixture only: the production app supplies its own account client, route
// lifecycle, server-side grants, persistence and navigation.
const route=document.querySelector('#route');
let view, grantRequest;
async function syncAccess(){
  const target=view;
  grantRequest?.abort();
  const controller=grantRequest=new AbortController();
  try {
    const response=await fetch('/fixture-grant',{cache:'no-store',signal:controller.signal});
    const access=response.ok?await response.json():null;
    if(target===view&&!controller.signal.aborted)view?.setAccess(access);
  } catch(e) {
    if(target===view&&!controller.signal.aborted)view?.setAccess(null);
  }
}
async function hostJson(path,options){
  const r=await fetch(path,{cache:'no-store',...options});
  const data=await r.json();
  if(!r.ok)throw Error(data.error||'Запрос хоста не выполнен.');
  return data;
}
async function render(){
  grantRequest?.abort();
  view?.destroy();view=null;
  route.dataset.dirty='false';
  const moduleRoute=location.pathname==='/module';
  if(moduleRoute||location.pathname==='/cad'){
    const options={
      onDirtyChange(dirty){route.dataset.dirty=String(dirty);},
      request(job,{signal}){
        return hostJson('/fixture-kernel',{method:'POST',headers:{'Content-Type':'application/json'},
          body:JSON.stringify(job),signal});
      },
    };
    view=moduleRoute?mountQubiteCadRoute(route,{
      ...options,
      loadProject({signal}){return hostJson('/fixture-project',{signal});},
      saveProject(snapshot,{signal}){
        return hostJson('/fixture-project',{method:'PUT',headers:{'Content-Type':'application/json'},
          body:JSON.stringify(snapshot),signal});
      },
    }):mountCadWorkbench(route,options);
    await syncAccess();return;
  }
  route.innerHTML='<div id="home"><h1>Оболочка Qubite · тест</h1><a href="/cad">Открыть CAD</a> · <a href="/module">Открыть модуль Qubite CAD</a></div>';
}
document.addEventListener('click',e=>{
  const target=e.target.closest('a[href="/cad"],a[href="/module"]');
  if(target){e.preventDefault();history.pushState({fixture:true},'',target.href);void render();}
});
addEventListener('popstate',()=>void render());
window.fixtureRefreshAccess=syncAccess;
void render();
