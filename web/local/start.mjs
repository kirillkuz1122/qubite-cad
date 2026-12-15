import { mountCadWorkbench } from '/workbench.mjs';

const startup=document.querySelector('meta[name=qubite-local]');
const token=startup.content;
startup.remove();

const theme=matchMedia('(prefers-color-scheme: light)');
function applyTheme(){document.documentElement.dataset.theme=theme.matches?'light':'dark';}
applyTheme();
theme.addEventListener('change',applyTheme);
function warnUnload(event){event.preventDefault();event.returnValue=true;}
const workbench=mountCadWorkbench(document.querySelector('#cad'),{
  access:{status:'available',flags:{read:true,write:true}},
  onDirtyChange(dirty){
    if(dirty)window.addEventListener('beforeunload',warnUnload);
    else window.removeEventListener('beforeunload',warnUnload);
  },
  async request(message,{signal}){
    const reply=await fetch('/api/local/command',{
      method:'POST',credentials:'omit',cache:'no-store',signal,
      headers:{'Content-Type':'application/json','X-Qubite-Local':token},
      body:JSON.stringify(message),
    });
    const data=await reply.json();
    if(!reply.ok)throw new Error(data.error||'Локальное ядро недоступно.');
    return data;
  },
});
window.addEventListener('pagehide',event=>{
  if(event.persisted)return;
  workbench.destroy();
  window.removeEventListener('beforeunload',warnUnload);
  theme.removeEventListener('change',applyTheme);
});
