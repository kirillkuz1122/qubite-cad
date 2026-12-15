const CHANNEL = 'qubite-cad-viewer:v1';
const DEFAULT_SRC = new URL('./index.html', import.meta.url);

// Qubite serves the viewer's static assets under any same-origin subdirectory.
// An iframe keeps the viewer's CSS, WebGL canvas and gesture handlers out of the parent UI.
export function mountCadViewer(container, { src = DEFAULT_SRC, title = 'Просмотр STL в Qubite CAD', theme = 'dark', tokensCss = null, onModel = null } = {}) {
  const url = new URL(src, document.baseURI);
  if (url.origin !== location.origin) throw new Error('Веб-просмотрщик должен быть на том же origin, что и Qubite.');
  url.searchParams.set('embed','1');
  url.searchParams.set('theme',theme==='light'?'light':'dark');
  if (tokensCss) {
    const stylesheet = new URL(tokensCss, document.baseURI);
    if (stylesheet.origin !== location.origin) throw new Error('CSS-токены должны быть на том же origin.');
    url.searchParams.set('tokens',stylesheet.href);
  }
  const iframe = document.createElement('iframe');
  iframe.title=title;
  iframe.src=url.href;
  iframe.referrerPolicy='no-referrer';
  iframe.className='qubite-cad-embed';
  iframe.style.cssText='display:block;width:100%;height:100%;border:0';
  let alive=true, connected=false, seq=0, handshake;
  let readyResolve, readyReject;
  const ready = new Promise((resolve,reject)=>{ readyResolve=resolve; readyReject=reject; });
  // Consumers may only use openFile; keep a rejected ready from becoming unhandled.
  ready.catch(()=>{});
  const pending = new Map();
  function outgoing(type, payload={}) {
    if (!alive || !iframe.contentWindow) throw new Error('Просмотрщик закрыт.');
    iframe.contentWindow.postMessage({channel:CHANNEL,type,...payload},url.origin);
  }
  function message(event) {
    if (!alive || event.source!==iframe.contentWindow || event.origin!==url.origin || event.data?.channel!==CHANNEL) return;
    const { type,id,model,error }=event.data;
    if (type==='ready') { connected=true; clearTimeout(handshake); readyResolve(); }
    else if (connected && type==='result' && pending.has(id)) {
      const job=pending.get(id); pending.delete(id); clearTimeout(job.timer);
      if (error) job.reject(new Error(error)); else job.resolve(model);
    } else if (connected && type==='model') onModel?.(model);
  }
  function loaded() {
    // Unexpected reload ends outstanding commands; a new handshake makes the frame usable again.
    if (connected) for (const [id,job] of pending) {
      clearTimeout(job.timer); job.reject(new Error('Просмотрщик был перезагружен.')); pending.delete(id);
    }
    connected=false;
    outgoing('ping');
  }
  window.addEventListener('message',message);
  iframe.addEventListener('load',loaded);
  handshake=setTimeout(()=>readyReject(new Error('Просмотрщик не ответил при открытии.')),10000);
  container.append(iframe);
  return {
    iframe, ready,
    async openFile(file) {
      if (!(file instanceof Blob)) throw new TypeError('Нужен файл STL.');
      await ready;
      if (!alive || !connected) throw new Error('Просмотрщик недоступен.');
      const id=++seq;
      return new Promise((resolve,reject)=>{
        const timer=setTimeout(()=>{ pending.delete(id); reject(new Error('Просмотрщик не успел прочитать файл.')); },20000);
        pending.set(id,{resolve,reject,timer});
        try { outgoing('open',{id,file}); }
        catch(error) { clearTimeout(timer); pending.delete(id); reject(error); }
      });
    },
    async fit() { await ready; if (connected) outgoing('fit'); },
    destroy() {
      if (!alive) return;
      alive=false; connected=false; clearTimeout(handshake);
      const error=new Error('Просмотрщик закрыт.');
      readyReject(error);
      for (const job of pending.values()) { clearTimeout(job.timer); job.reject(error); }
      pending.clear();
      window.removeEventListener('message',message);
      iframe.removeEventListener('load',loaded);
      iframe.remove();
    },
  };
}
