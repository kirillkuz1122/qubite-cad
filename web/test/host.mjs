import { mountCadWorkbench } from '/workbench.mjs';

// Test fixture only. Authority originates in the fixture server, not from
// URL flags or a form. Actual Qubite supplies account/grants via its own API.
const route=document.querySelector('#route');
let view;
async function syncAccess(){
  const response=await fetch('/fixture-grant',{cache:'no-store'});
  view?.setAccess(response.ok?await response.json():null);
}
async function render(){
  view?.destroy();view=null;
  if(location.pathname==='/cad'){
    view=mountCadWorkbench(route,{
      onDirtyChange(dirty){route.dataset.dirty=String(dirty);},
      async request(job,{signal}){
        const r=await fetch('/fixture-kernel',{method:'POST',headers:{'Content-Type':'application/json'},
          body:JSON.stringify(job),signal});
        return await r.json();
      },
    });
    await syncAccess();return;
  }
  route.innerHTML='<div id="home"><h1>Оболочка Qubite · тест</h1><a href="/cad">Открыть CAD</a></div>';
}
document.addEventListener('click',e=>{
  if(e.target.closest('a[href="/cad"]')){e.preventDefault();history.pushState({fixture:true},'','/cad');void render();}
});
addEventListener('popstate',()=>void render());
window.fixtureRefreshAccess=syncAccess;
void render();
