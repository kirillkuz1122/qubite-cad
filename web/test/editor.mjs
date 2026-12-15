import { strict as assert } from 'node:assert';
import { once } from 'node:events';
import fs from 'node:fs/promises';
import { request } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { spawn, execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { parseSTL } from '../stl.mjs';

const require=createRequire(import.meta.url);
const { chromium }=require('playwright');
const { PNG }=require('pngjs');
assert.ok(process.env.QUBITE_CAD,'Set QUBITE_CAD to the native qubite-cad executable.');
const qc=path.resolve(process.env.QUBITE_CAD);
const tmp=await fs.mkdtemp(path.join(os.tmpdir(),'qubite-editor-test-'));
const server=spawn('python3',[fileURLToPath(new URL('../editor/serve.py',import.meta.url)),'--qc',qc,'--port','0'],{stdio:['ignore','pipe','inherit']});
let browser;
try {
  const started=await Promise.race([
    once(server.stdout,'data'),
    once(server,'exit').then(()=>{throw Error('Local bridge did not start');}),
  ]);
  const editorUrl=started[0].toString().trim();
  const origin=new URL(editorUrl).origin;
  const post=(body,requestOrigin=origin)=>fetch(origin+'/api/bracket',{method:'POST',
    headers:{Origin:requestOrigin,'Content-Type':'application/json'},body});
  assert.equal((await post('{"width":70,"hole":12}','https://example.com')).status,403);
  assert.equal((await post('{"width":70,"hole":12,"path":"/tmp/anything"}')).status,400);
  assert.equal((await post('{"width":70,"hole":12,"hole":8}')).status,400);
  assert.equal((await post('{"width":false,"hole":12}')).status,400);
  assert.equal((await post('{"width":200,"hole":12}')).status,400);
  assert.equal((await post(' '.repeat(300))).status,413);
  assert.equal((await fetch(origin+'/examples/parts/bracket.json')).status,404);
  const forcedHost=await new Promise((resolve,reject)=>{
    const req=request(editorUrl,{headers:{Host:'example.com'}},res=>{res.resume();resolve(res.statusCode);});
    req.on('error',reject);req.end();
  });
  assert.equal(forcedHost,403);
  browser=await chromium.launch({executablePath:process.env.CHROMIUM || undefined,
    args:['--enable-unsafe-swiftshader','--use-angle=swiftshader']});
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  const failures=[], outside=[];
  page.on('pageerror',err=>failures.push(String(err)));
  page.on('request',req=>{ if (!req.url().startsWith(origin+'/') && !req.url().startsWith('blob:'+origin+'/')) outside.push(req.url()); });
  await page.goto(editorUrl);
  const iframe=page.frameLocator('iframe'), canvas=iframe.locator('canvas');
  const stl=page.getByRole('button',{name:'Скачать STL'});
  async function available(button) {
    await page.waitForFunction(id=>!document.querySelector(id).disabled, '#' + await button.getAttribute('id'));
  }
  async function download(button,name) {
    const waiting=page.waitForEvent('download');
    await button.click();
    const item=await waiting;
    assert.equal(item.suggestedFilename(),name.endsWith('.stl')?'bracket.stl':'bracket.json');
    const file=path.join(tmp,name); await item.saveAs(file); return file;
  }
  function geometry(buf,holeCenter) {
    const n=buf.readUInt32LE(80), radius=[];
    for (let i=0;i<n;i++) for(let j=0;j<3;j++) {
      const o=96+i*50+j*12;
      const x=buf.readFloatLE(o), y=buf.readFloatLE(o+4), z=buf.readFloatLE(o+8);
      const r=Math.hypot(x-holeCenter,y);
      if (Math.abs(z)<0.0001 && r<8) radius.push(r);
    }
    const mesh=parseSTL(buf.buffer.slice(buf.byteOffset,buf.byteOffset+buf.byteLength));
    return { dims:mesh.dimensions, holeRadius:Math.min(...radius), triangles:mesh.triangles };
  }
  function pixels(bytes) {
    const data=PNG.sync.read(bytes).data;
    let count=0;
    for(let i=0;i<data.length;i+=4) if (data[i+2]>100 && data[i+1]>60 && data[i+2]>data[i]) count++;
    return count;
  }
  await available(stl);
  await canvas.evaluate(el=>new Promise(resolve=>requestAnimationFrame(resolve)));
  assert.ok(pixels(await canvas.screenshot())>1500,'default native CAD mesh is visibly rendered');
  assert.equal(await iframe.locator('#y').textContent(),'40');
  assert.equal(await iframe.getByRole('button',{name:'Открыть STL'}).count(),0);
  const base=await fs.readFile(await download(stl,'base.stl'));
  const before=geometry(base,-16);
  assert.deepEqual(before.dims,[60,40,57]);
  assert.ok(Math.abs(before.holeRadius-4)<.001);

  await iframe.getByRole('button',{name:'Сверху'}).click();
  await page.getByLabel('Ширина (Y), мм').fill('76');
  await page.getByLabel('Диаметр двух отверстий, мм').fill('12');
  assert.equal(await stl.isDisabled(),true);
  const t=performance.now();
  await available(stl);
  const updateMs=Math.round(performance.now()-t);
  assert.equal(await iframe.locator('#y').textContent(),'76');
  assert.equal(await iframe.locator('[data-view=top]').getAttribute('aria-pressed'),'true');
  assert.ok(pixels(await canvas.screenshot())>1500,'edited native CAD mesh is visibly rendered');
  const updated=await fs.readFile(await download(stl,'edited.stl'));
  const after=geometry(updated,-16), right=geometry(updated,16);
  assert.deepEqual(after.dims,[60,76,57]);
  assert.ok(Math.abs(after.holeRadius-6)<.001);
  assert.ok(Math.abs(right.holeRadius-6)<.001);
  const json=await download(page.getByRole('button',{name:'Скачать проект JSON'}),'edited.json');
  const part=JSON.parse(await fs.readFile(json,'utf8'));
  assert.equal(part.schema_version,1);
  assert.deepEqual(part.features.map(f=>f.size?.[1]??f.radius),[76,76,6,6]);
  const check=JSON.parse(execFileSync(qc,['check-print',json,'--json'],{encoding:'utf8'}));
  assert.equal(check.ok,true);
  assert.equal(check.checks.mesh.open_edges,0);
  assert.equal(check.checks.mesh.non_manifold_edges,0);
  assert.deepEqual(check.checks.size.size_mm,[60,76,57]);

  const capture=process.env.QUBITE_EDITOR_SCREENSHOT;
  if (capture) { await iframe.getByRole('button',{name:'Изометрия'}).click(); await page.screenshot({path:capture}); }
  await page.getByLabel('Ширина (Y), мм').fill('121');
  await page.getByRole('status').getByText(/24–120/).waitFor();
  assert.equal(await stl.isDisabled(),true);
  assert.equal(await iframe.locator('#y').textContent(),'76');
  assert.equal(await iframe.locator(`[data-view=${capture?'iso':'top'}]`).getAttribute('aria-pressed'),'true');
  assert.deepEqual(failures,[]);
  assert.deepEqual(outside,[]);
  const mobile=await browser.newPage({viewport:{width:360,height:780},hasTouch:true,deviceScaleFactor:2});
  await mobile.goto(editorUrl);
  await mobile.waitForFunction(()=>!document.querySelector('#export-stl').disabled);
  assert.ok(await mobile.evaluate(()=>document.documentElement.scrollWidth===innerWidth));
  console.log(JSON.stringify({before,after,backend:'native Qubite CAD/OCCT',updateMs,closedManifold:true,externalRequests:0,mobileWidth:360}));
} finally {
  await browser?.close();
  if (server.exitCode===null) {server.kill();await once(server,'exit');}
  await fs.rm(tmp,{recursive:true,force:true});
}
