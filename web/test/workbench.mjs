import { strict as assert } from 'node:assert';
import { createRequire } from 'node:module';
import { createServer } from 'node:http';
import fs from 'node:fs/promises';
import { spawn, execFileSync } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';
import { parseSTL } from '../stl.mjs';

const require=createRequire(import.meta.url);
const { chromium }=require('playwright');
const { PNG }=require('pngjs');
const worker=process.env.QUBITE_WEB_COMMAND && path.resolve(process.env.QUBITE_WEB_COMMAND);
assert.ok(worker,'QUBITE_WEB_COMMAND must point to compiled web_command.');
const temp=await fs.mkdtemp(path.join(os.tmpdir(),'qubite-web-kernel-'));
const docsRoot=new URL('../',import.meta.url);
const staticFiles=new Set(['workbench.mjs','workbench.css','render.mjs','stl.mjs','test/host.html','test/host.mjs']);
for(const asset of await fs.readdir(new URL('assets/',docsRoot)))staticFiles.add('assets/'+asset);
let authority={status:'available',flags:{read:true,write:true}}, active=false, calls=0;
function json(res,code,body){res.writeHead(code,{'Content-Type':'application/json','Cache-Control':'no-store'});res.end(JSON.stringify(body));}
const server=createServer(async(req,res)=>{
  const rawPage=req.url.split('?')[0], file=['/','/cad'].includes(rawPage)?'test/host.html':rawPage.slice(1);
  const local='127.0.0.1:'+server.address().port;
  if(req.headers.host!==local){json(res,403,{error:'Host not allowed'});return;}
  if(req.method==='GET'&&rawPage==='/fixture-grant'){json(res,200,authority);return;}
  if(req.method==='POST'&&rawPage==='/fixture-kernel'){
    if(req.headers.origin!=='http://'+local || !req.headers['content-type']?.startsWith('application/json')){
      json(res,403,{error:'Request outside fixture.'});return;
    }
    const chunks=[];let total=0;
    for await(const chunk of req){total+=chunk.length;if(total<=96*1024)chunks.push(chunk);}
    if(total>96*1024){json(res,413,{error:'Request too large.'});return;}
    let job;
    try{job=JSON.parse(Buffer.concat(chunks).toString('utf8'));}catch{json(res,400,{error:'Invalid JSON.'});return;}
    const write=job?.action?.id==='solid.extrude';
    if(authority.status!=='available'||!authority.flags.read||(write&&!authority.flags.write)){
      json(res,403,{error:'Not granted by fixture host.'});return;
    }
    if(!['transport.describe','document.open','solid.extrude'].includes(job?.action?.id)){
      json(res,400,{error:'Unknown command.'});return;
    }
    if(active){json(res,503,{error:'Worker busy.'});return;}
    active=true;calls++;
    // Test harness only: bounded worker invocation, no caller-controlled argv
    // or cwd. A production backend must enforce OS isolation/quotas separately.
    const child=spawn(worker,[],{cwd:temp,stdio:['pipe','pipe','ignore'],timeout:10000});
    const result=[];let count=0;
    child.stdin.on('error',()=>{});
    child.stdin.end(JSON.stringify(job));
    child.stdout.on('data',x=>{count+=x.length;if(count<=4*1024*1024) result.push(x);else child.kill();});
    child.on('error',()=>{active=false; if(!res.headersSent)json(res,503,{error:'Worker failed.'});});
    child.on('close',code=>{
      active=false;if(res.headersSent)return;
      if(code!==0||count>4*1024*1024){json(res,503,{error:'Worker failed.'});return;}
      try{json(res,200,JSON.parse(Buffer.concat(result).toString('utf8')));}
      catch{json(res,503,{error:'Worker response invalid.'});}
    });
    return;
  }
  if(req.method!=='GET'||!staticFiles.has(file)){res.writeHead(404).end();return;}
  const mime={'.html':'text/html; charset=utf-8','.css':'text/css','.mjs':'text/javascript','.svg':'image/svg+xml'};
  res.writeHead(200,{'Content-Type':mime[path.extname(file)]??'text/plain'});
  res.end(await fs.readFile(new URL(file,docsRoot)));
});
await new Promise(r=>server.listen(0,'127.0.0.1',r));
const base='http://127.0.0.1:'+server.address().port;
function direct(job){
  return JSON.parse(execFileSync(worker,{input:JSON.stringify(job),timeout:10000,encoding:'utf8'}));
}
let browser;
try {
  const profile={type:'polygon',points:[[-30,-15],[30,-15],[30,15],[-30,15]]};
  assert.match(direct({version:1,action:{id:'solid.extrude',profile,height:7,path:'/tmp/sample'}}).error,/не распознана/);
  assert.match(direct({version:1,action:{id:'solid.extrude',profile:{...profile,points:[[-15,0],[30,-15],[30,15],[-30,15]]},height:7}}).error,/контур XY/);
  assert.match(direct({version:1,action:{id:'solid.extrude',profile,height:0}}).error,/Размеры/);
  const outsideProject=JSON.stringify({schema_version:1,name:'external',units:'mm',
    features:[{type:'step',path:'/tmp/test.step'}]});
  assert.match(direct({version:1,action:{id:'document.open'},document:outsideProject}).error,/внешних ресурсов/);
  browser=await chromium.launch({executablePath:process.env.CHROMIUM||undefined,args:['--enable-unsafe-swiftshader','--use-angle=swiftshader']});
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  const failures=[],external=[];
  page.on('pageerror',e=>failures.push(String(e)));
  page.on('request',req=>{if(!req.url().startsWith(base+'/'))external.push(req.url());});
  await page.goto(base);
  await page.getByText('Открыть CAD').click();
  const extrude=page.getByRole('button',{name:'Выдавить',exact:true});
  await extrude.click();
  const x=page.getByLabel('Ширина X, мм'), y=page.getByLabel('Глубина Y, мм'), h=page.getByLabel('Высота Z, мм');
  await x.fill('60');await y.fill('35');await h.fill('8');
  const start=performance.now();
  await page.getByRole('button',{name:'Применить'}).click();
  await page.waitForFunction(()=>document.querySelector('canvas').dataset.rendered==='12');
  const updateMs=Math.round(performance.now()-start);
  assert.match(await page.getByRole('region',{name:'Инспектор'}).textContent(),/60 мм/);
  assert.equal(await page.locator('.cad-timeline li').count(),1);
  assert.equal(await page.locator('#route').getAttribute('data-dirty'),'true');
  async function download(label){
    const wait=page.waitForEvent('download');
    await page.getByRole('button',{name:label}).click();
    const item=await wait;
    return fs.readFile(await item.path());
  }
  const doc0=JSON.parse((await download('Сохранить JSON')).toString());
  assert.equal(await page.locator('#route').getAttribute('data-dirty'),'false');
  assert.equal(doc0.format,'qubite-cad-document');
  assert.equal(doc0.components[0].body.part.features[0].id,1);
  const pixels=PNG.sync.read(await page.locator('canvas').screenshot()).data;
  let colored=0;
  for(let i=0;i<pixels.length;i+=4) if (pixels[i+2]>100&&pixels[i+1]>60&&pixels[i+2]>pixels[i])colored++;
  assert.ok(colored>1500,'native CAD mesh appears as visible pixels');
  await page.keyboard.press('s');
  await page.getByRole('searchbox').fill('выда');
  await page.getByRole('button',{name:'Выдавить',exact:true}).last().click();
  await h.fill('14');await page.getByRole('button',{name:'Применить'}).click();
  await page.getByText('14 мм',{exact:true}).waitFor();
  await page.getByRole('button',{name:'Отменить'}).click();await page.getByText('8 мм',{exact:true}).waitFor();
  await page.getByRole('button',{name:'Повторить'}).click();await page.getByText('14 мм',{exact:true}).waitFor();
  const stl=await download('Скачать STL');
  assert.deepEqual(parseSTL(stl.buffer.slice(stl.byteOffset,stl.byteOffset+stl.byteLength)).dimensions,[60,35,14]);
  let volumeMm3=0;
  for(let n=0;n<stl.readUInt32LE(80);n++){
    const p=96+n*50;
    assert.ok(Math.abs(Math.hypot(...[0,4,8].map(x=>stl.readFloatLE(p-12+x)))-1)<1e-6);
    const [ax,ay,az,bx,by,bz,cx,cy,cz]=Array.from({length:9},(_,j)=>stl.readFloatLE(p+j*4));
    volumeMm3+=(ax*(by*cz-bz*cy)+ay*(bz*cx-bx*cz)+az*(bx*cy-by*cx))/6;
  }
  assert.ok(Math.abs(volumeMm3-29_400)<1e-6);
  const opened=await download('Сохранить JSON');
  await page.locator('input[type=file]').setInputFiles({name:'part.qcad.json',mimeType:'application/json',buffer:opened});
  await page.getByText('Проект открыт.').waitFor();
  const doc=JSON.parse(opened.toString());
  assert.equal(doc.components[0].body.part.features[0].id,1);
  assert.equal(doc.components[0].body.part.features[0].height,14);
  if(process.env.QUBITE_WEB_SCREENSHOT)await page.screenshot({path:process.env.QUBITE_WEB_SCREENSHOT});

  const formulaDoc=structuredClone(doc);
  formulaDoc.components[0].body.part.features[0].height='2+6';
  const formulaJson=JSON.stringify(formulaDoc);
  const formulaOpened=direct({version:1,action:{id:'document.open'},document:formulaJson});
  const height=Math.max(...formulaOpened.mesh.positions.map(p=>p[2]))-Math.min(...formulaOpened.mesh.positions.map(p=>p[2]));
  assert.equal(height,8);
  assert.equal(JSON.parse(formulaOpened.document).components[0].body.part.features[0].height,'2+6');
  assert.equal(formulaOpened.history[0].rectangle,null);
  assert.match(formulaOpened.history[0].edit_blocked,/содержит формулы/);
  const replacement=direct({version:1,action:{id:'solid.extrude',profile,height:14},document:formulaOpened.document,feature_id:1});
  assert.match(replacement.error,/содержит формулы/);
  assert.ok(!('document' in replacement),'reject without returning a replacement document');
  await page.locator('input[type=file]').setInputFiles({name:'formula.qcad.json',mimeType:'application/json',buffer:Buffer.from(formulaJson)});
  await page.getByText('8 мм',{exact:true}).waitFor();
  assert.equal(await extrude.isDisabled(),true);
  assert.match(await page.locator('[data-field=edit-blocked]').textContent(),/содержит формулы/);
  const formulaSaved=JSON.parse((await download('Сохранить JSON')).toString());
  assert.equal(formulaSaved.components[0].body.part.features[0].height,'2+6');

  // Independent host authority: injecting a request cannot bypass read-only.
  authority={status:'available',flags:{read:true,write:false}};
  await page.evaluate(()=>window.fixtureRefreshAccess());
  assert.equal(await extrude.isDisabled(),true);
  const beforeDenied=calls;
  const deny=await page.evaluate(()=>fetch('/fixture-kernel',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({version:1,action:{id:'solid.extrude',profile:{type:'polygon',points:[[-2.5,-2.5],[2.5,-2.5],[2.5,2.5],[-2.5,2.5]]},height:5}})}).then(x=>x.status));
  assert.equal(deny,403);assert.equal(calls,beforeDenied);
  authority={status:'locked',flags:{read:false,write:false}};
  await page.evaluate(()=>window.fixtureRefreshAccess());
  assert.equal(await page.locator('canvas').count(),0);
  assert.equal(await page.locator('.cad-status').count(),0);
  assert.deepEqual(failures,[]);assert.deepEqual(external,[]);

  authority={status:'available',flags:{read:true,write:true}};
  const mobile=await browser.newPage({viewport:{width:360,height:780},hasTouch:true,deviceScaleFactor:2,isMobile:true});
  await mobile.goto(base);
  await mobile.getByText('Открыть CAD').click();
  await mobile.getByRole('button',{name:'Выдавить',exact:true}).click();
  await mobile.getByRole('button',{name:'Применить'}).click();
  await mobile.waitForFunction(()=>document.querySelector('canvas').dataset.rendered==='12');
  assert.ok(await mobile.evaluate(()=>document.documentElement.scrollWidth===innerWidth));
  assert.ok(await mobile.locator('canvas').evaluate(el=>el.getBoundingClientRect().left>48));
  await mobile.locator('canvas').scrollIntoViewIfNeeded();
  const cage=await mobile.locator('canvas').boundingBox();
  assert.ok(await mobile.evaluate(({y})=>document.elementFromPoint(36,y)?.tagName!=='CANVAS',
    {y:Math.min(779,cage.y+8)}));
  if(process.env.QUBITE_WEB_MOBILE_SCREENSHOT)await mobile.screenshot({path:process.env.QUBITE_WEB_MOBILE_SCREENSHOT});
  await mobile.goBack();await mobile.getByText('Оболочка Qubite · тест').waitFor();
  assert.equal(await mobile.locator('.cad-workbench').count(),0);
  console.log(JSON.stringify({volumeMm3,dimensions:[60,35,14],updateMs,realKernelCalls:calls,mobileWidth:360,hostBack:'pass',policy:'fixture checks deny without spawning worker',externalRequests:external.length}));
}finally{
  await browser?.close();
  await new Promise(r=>server.close(r));
  await fs.rm(temp,{recursive:true,force:true});
}
