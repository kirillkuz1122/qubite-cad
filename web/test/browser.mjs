// Optional dev-only smoke test. Run with NODE_PATH pointing to playwright and pngjs.
import { strict as assert } from 'node:assert';
import { createRequire } from 'node:module';
import { createServer } from 'node:http';
import fs from 'node:fs/promises';
const require = createRequire(import.meta.url);
const { chromium } = require('playwright');
const { PNG } = require('pngjs');
const files = { '/':'index.html','/styles.css':'styles.css','/icon.svg':'icon.svg','/app.mjs':'app.mjs','/render.mjs':'render.mjs','/loader.mjs':'loader.mjs','/stl.mjs':'stl.mjs' };
const mime = { '.html':'text/html; charset=utf-8','.css':'text/css','.mjs':'text/javascript','.svg':'image/svg+xml' };
const server = createServer(async (req,res)=>{
  const file=files[req.url];
  if (!file) { res.writeHead(404).end(); return; }
  res.writeHead(200,{'Content-Type':mime[file.slice(file.lastIndexOf('.'))]});
  res.end(await fs.readFile(new URL('../'+file,import.meta.url)));
});
await new Promise(r=>server.listen(0,'127.0.0.1',r));
let browser;
try {
  browser = await chromium.launch({executablePath:process.env.CHROMIUM || '/usr/bin/chromium',
    args:['--no-sandbox','--enable-unsafe-swiftshader','--use-angle=swiftshader']});
  const base='http://127.0.0.1:'+server.address().port;
  const page=await browser.newPage({viewport:{width:1100,height:740}});
  const error=[], external=[];
  page.on('pageerror', e=>error.push(String(e)));
  page.on('request',req=>{ if (!req.url().startsWith(base+'/')) external.push(req.url()); });
  await page.goto(base);
  await page.getByRole('button',{name:'Открыть пример'}).click();
  const canvas=page.locator('canvas');
  await page.waitForFunction(()=>document.querySelector('canvas').dataset.rendered==='12');
  assert.equal(await page.locator('#x').textContent(),'30');
  assert.equal(await page.locator('#y').textContent(),'24');
  assert.equal(await page.locator('#z').textContent(),'18');
  function colored(bytes) {
    const { data }=PNG.sync.read(bytes);
    let count=0;
    for(let i=0;i<data.length;i+=4) if (data[i+2]>100 && data[i+1]>60 && data[i+2]>data[i]) count++;
    return count;
  }
  const first=await canvas.screenshot();
  assert.ok(colored(first)>1500,'a visible rendered mesh');
  await page.getByRole('button',{name:'Сверху'}).click();
  const top=await canvas.screenshot();
  assert.notDeepEqual(first,top);
  await canvas.focus();
  await page.keyboard.press('ArrowRight');
  assert.notDeepEqual(top,await canvas.screenshot());
  await page.locator('input[type=file]').setInputFiles({name:'invalid.stl',mimeType:'model/stl',buffer:Buffer.from('bad')});
  await page.locator('#status.error').waitFor();
  assert.equal(await page.locator('#filename').textContent(),'Пример: клин');
  assert.ok(colored(await canvas.screenshot())>1500,'last good model stays visible');
  let sample;
  if (process.env.QUBITE_STL) {
    await page.locator('input[type=file]').setInputFiles(process.env.QUBITE_STL);
    await page.waitForFunction(()=>document.querySelector('#filename').textContent!=='Пример: клин');
    const faces = parseInt((await page.locator('#triangles').textContent()).replace(/\D/g,''));
    assert.ok(faces>12);
    assert.ok(colored(await canvas.screenshot())>1500, 'real Qubite export rendered');
    sample=faces;
  }
  // 100k triangles, see README for scope of timing. Browser JS is CPU-throttled 4×.
  const cdp=await page.context().newCDPSession(page);
  await cdp.send('Emulation.setCPUThrottlingRate',{rate:4});
  const large=Buffer.alloc(84+50*100_000);
  large.writeUInt32LE(100_000,80);
  for(let i=0;i<100_000;i++) {
    const p=96+i*50, x=i%400, y=Math.floor(i/400);
    [x,y,0.5,x+0.9,y,0.5,x,y+0.9,1].forEach((v,j)=>large.writeFloatLE(v,p+j*4));
  }
  const t=performance.now();
  await page.locator('input[type=file]').setInputFiles({name:'load100k.stl',mimeType:'model/stl',buffer:large});
  await page.waitForFunction(()=>document.querySelector('canvas').dataset.rendered==='100000');
  const duration=Math.round(performance.now()-t);
  assert.ok(duration<6000,'100k file should load under 6s end-to-end, got '+duration+'ms');
  const mobile=await browser.newPage({viewport:{width:360,height:720},hasTouch:true,deviceScaleFactor:3});
  await mobile.goto(base);
  await mobile.getByRole('button',{name:'Открыть пример'}).click();
  await mobile.waitForFunction(()=>document.querySelector('canvas').dataset.rendered==='12');
  assert.ok(await mobile.evaluate(()=>document.documentElement.scrollWidth===innerWidth));
  assert.ok(await mobile.locator('canvas').evaluate(el=>el.width<=el.clientWidth*1.25));
  assert.deepEqual(error,[]);
  assert.deepEqual(external,[]);
  console.log(JSON.stringify({demo:12,qubiteExportFaces:sample,throttled100kLoadMs:duration,mobileWidth:360,externalRequests:external.length}));
} finally {
  await browser?.close();
  await new Promise(r=>server.close(r));
}
