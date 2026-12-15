import { strict as assert } from 'node:assert';
import { once } from 'node:events';
import { createRequire } from 'node:module';
import { spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import { request } from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseSTL } from '../stl.mjs';

const require=createRequire(import.meta.url);
const {chromium,firefox}=require('playwright');
const {PNG}=require('pngjs');
assert.ok(process.env.QUBITE_WEB_COMMAND,'Set QUBITE_WEB_COMMAND to the compiled worker.');
const worker=path.resolve(process.env.QUBITE_WEB_COMMAND);
const launcher=fileURLToPath(new URL('../local/serve.py',import.meta.url));
const server=spawn('python3',[launcher,'--worker',worker],{stdio:['ignore','pipe','inherit']});
let browser;
try {
  const started=await Promise.race([
    once(server.stdout,'data'),
    once(server,'exit').then(()=>{throw Error('Local launcher failed to start');}),
  ]);
  const url=started[0].toString().trim();
  const origin=new URL(url).origin;
  assert.equal(new URL(url).hostname,'127.0.0.1');
  const get=await fetch(url), html=await get.text();
  const token=html.match(/<meta name="qubite-local" content="([A-Za-z0-9_-]+)">/)?.[1];
  assert.ok(token?.length>=40);
  assert.match(get.headers.get('content-security-policy'),/frame-ancestors 'none'/);
  assert.equal(get.headers.get('cache-control'),'no-store');
  assert.equal((await fetch(new URL('/local/serve.py',url))).status,404);
  assert.equal((await fetch(new URL('/test/host.html',url))).status,404);
  const target=new URL('/api/local/command',url);
  const body=JSON.stringify({version:1,action:{id:'transport.describe'},document:null});
  const post=(headers,data=body)=>fetch(target,{method:'POST',
    headers:{'Content-Type':'application/json',...headers},body:data});
  assert.equal((await post({Origin:origin})).status,403);
  assert.equal((await post({Origin:'https://example.invalid','X-Qubite-Local':token})).status,403);
  assert.equal((await post({Origin:origin,'X-Qubite-Local':token},' '.repeat(96*1024+1))).status,413);
  assert.equal((await post({Origin:origin,'X-Qubite-Local':token},'{"version":1,"action":{"id":"not.supported"}}')).status,400);
  const wrongHost=await new Promise((resolve,reject)=>{
    const req=request(url,{headers:{Host:'example.invalid'}},res=>{res.resume();resolve(res.statusCode);});
    req.on('error',reject);req.end();
  });
  assert.equal(wrongHost,403);
  const useFirefox=process.env.QUBITE_TEST_BROWSER==='firefox';
  browser=await (useFirefox?firefox:chromium).launch({
    executablePath:process.env.QUBITE_TEST_BROWSER_PATH||undefined,
    args:useFirefox?[]:['--enable-unsafe-swiftshader','--use-angle=swiftshader'],
  });
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  const failures=[], outside=[], consoleErrors=[];
  page.on('pageerror',e=>failures.push(e.message));
  page.on('request',req=>{if(!req.url().startsWith(origin+'/')&&!req.url().startsWith('blob:'+origin+'/'))outside.push(req.url());});
  page.on('console',message=>{if(message.type()==='error')consoleErrors.push(message.text());});
  await page.goto(url);
  const draw=page.getByRole('button',{name:'Выдавить',exact:true});
  await draw.click();
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('.cad-draft-plane').isVisible(),false);
  assert.equal(await page.locator('.cad-timeline li').count(),0);
  await draw.click();
  const plane=page.locator('.cad-draft-plane');
  const [a,b]=await plane.evaluate(svg=>[[-25,-15],[25,15]].map(([x,y])=>{
    const point=new DOMPoint(x,y).matrixTransform(svg.getScreenCTM());
    return [point.x,point.y];
  }));
  await page.mouse.move(...a);await page.mouse.down();await page.mouse.move(...b,{steps:10});await page.mouse.up();
  const x=page.getByLabel('Ширина X, мм'), y=page.getByLabel('Глубина Y, мм');
  assert.equal(await x.inputValue(),'50');
  assert.equal(await y.inputValue(),'30');
  assert.equal(await page.locator('[data-field=draft-size]').textContent(),'50 × 30 мм');
  if(process.env.QUBITE_DRAFT_SCREENSHOT)await page.screenshot({path:process.env.QUBITE_DRAFT_SCREENSHOT});
  await page.getByLabel('Высота Z, мм').fill('12');
  await page.getByRole('button',{name:'Применить'}).click();
  await page.waitForFunction(()=>document.querySelector('canvas').dataset.rendered==='12');
  assert.equal(await plane.isVisible(),false);
  assert.equal(await page.locator('.cad-timeline li').count(),1);
  const rgba=PNG.sync.read(await page.locator('canvas').screenshot()).data;
  let colorful=0;
  for(let i=0;i<rgba.length;i+=4) if(rgba[i+2]>100&&rgba[i+1]>60&&rgba[i+2]>rgba[i])colorful++;
  assert.ok(colorful>1500,'native CAD result is drawn in the browser');
  async function download(label){
    const waiting=page.waitForEvent('download');await page.getByRole('button',{name:label}).click();
    return fs.readFile(await (await waiting).path());
  }
  const bytes=await download('Скачать STL');
  assert.deepEqual(parseSTL(bytes.buffer.slice(bytes.byteOffset,bytes.byteOffset+bytes.byteLength)).dimensions,[50,30,12]);
  const canonical=await download('Сохранить JSON');
  const part=JSON.parse(canonical.toString()).components[0].body.part;
  assert.deepEqual(part.features[0].profile.points,[[-25,-15],[25,-15],[25,15],[-25,15]]);
  assert.equal(part.features[0].height,12);
  await page.locator('input[type=file]').setInputFiles({name:'drawable.qcad.json',mimeType:'application/json',buffer:canonical});
  await page.getByText('Проект открыт.').waitFor();
  const send=async (action,doc=null,id=null)=>(await post({Origin:origin,'X-Qubite-Local':token},
    JSON.stringify({version:1,action,document:doc,feature_id:id}))).json();
  await draw.click();
  await page.getByRole('checkbox',{name:'Круглое сквозное отверстие'}).check();
  await page.getByLabel('Центр X, мм').fill('24');
  await page.getByLabel('Центр Y, мм').fill('-3');
  await page.getByLabel('Радиус, мм').fill('5');
  await page.getByText('Окружность должна помещаться', {exact:false}).waitFor();
  await page.getByRole('button',{name:'Применить'}).click();
  assert.equal(await plane.isVisible(),true,'invalid circle does not commit');
  await page.getByLabel('Центр X, мм').fill('7');
  assert.equal(await page.locator('.cad-draft-hole').getAttribute('cy'),'3');
  await page.getByRole('button',{name:'Применить'}).click();
  await page.getByText('Геометрия готова.',{exact:false}).waitFor();
  const exact=await download('Сохранить JSON');
  const qcad=JSON.parse(exact.toString());
  const exactPart=qcad.components[0].body.part;
  const {profile,id,height}=structuredClone(exactPart.features[0]);
  assert.equal(profile.type,'sketch_v1');
  assert.equal(height,12);
  assert.deepEqual(profile.sketch.holes,[{id:2,curves:[{type:'circle',id:5,center:5,radius:5}]}]);
  assert.deepEqual(profile.sketch.points[4],{id:5,xy:[7,-3]});
  const withHole=await download('Скачать STL');
  const view=new DataView(withHole.buffer,withHole.byteOffset,withHole.byteLength);
  let vol=0,onCylinder=0;
  for(let n=0;n<view.getUint32(80,true);n++){
    const vertices=[0,1,2].map(j=>[0,1,2].map(k=>view.getFloat32(96+n*50+j*12+k*4,true)));
    const [a,b,c]=vertices;
    vol+=(a[0]*(b[1]*c[2]-b[2]*c[1])+a[1]*(b[2]*c[0]-b[0]*c[2])+a[2]*(b[0]*c[1]-b[1]*c[0]))/6;
    onCylinder+=vertices.filter(([x,y])=>Math.abs(Math.hypot(x-7,y+3)-5)<.001).length;
  }
  assert.ok(onCylinder>100,'STL contains a tessellated analytic cylinder at 7,-3');
  assert.ok(Math.abs(vol-(50*30-Math.PI*25)*12)<15,'cutout removes the expected material');
  await page.locator('input[type=file]').setInputFiles({name:'exact.qcad.json',mimeType:'application/json',buffer:exact});
  await page.getByText('Проект открыт.').waitFor();
  await draw.click();
  assert.equal(await page.getByLabel('Центр X, мм').inputValue(),'7');
  assert.equal(await page.getByLabel('Радиус, мм').inputValue(),'5');
  await page.getByLabel('Радиус, мм').fill('6');
  await page.getByRole('button',{name:'Применить'}).click();
  await page.getByText('Геометрия готова.',{exact:false}).waitFor();
  const manual=JSON.parse((await download('Сохранить JSON')).toString()).components[0].body.part.features[0];
  assert.equal(manual.id,id);
  assert.deepEqual(manual.profile.sketch.holes,[{id:2,curves:[{type:'circle',id:5,center:5,radius:6}]}]);
  const invalid=structuredClone(profile);
  invalid.sketch.points[4].xy[0]=24;
  assert.match((await send({id:'solid.extrude',profile:invalid,height},exact.toString(),id)).error,/внутри/);
  invalid.sketch.points=Array(17).fill({id:1,xy:[0,0]});
  assert.match((await send({id:'solid.extrude',profile:invalid,height})).error,/вне допуска/);
  exactPart.features[0].profile.sketch.holes[0].curves[0].radius='2+3';
  const expr=JSON.stringify(qcad);
  const loaded=await send({id:'document.open'},expr);
  assert.equal(loaded.history[0].rectangle,null);
  assert.match(loaded.history[0].edit_blocked,/формулы/i);
  assert.equal(JSON.parse(loaded.document).components[0].body.part.features[0].profile.sketch.holes[0].curves[0].radius,'2+3');
  assert.match((await send({id:'solid.extrude',profile,height},expr,id)).error,/формулы/i);
  assert.ok(!page.url().includes(token));
  assert.equal(await page.locator('meta[name=qubite-local]').count(),0);
  assert.deepEqual(failures,[]);assert.deepEqual(outside,[]);assert.deepEqual(consoleErrors,[]);
  console.log(JSON.stringify({browser:useFirefox?'Firefox':'Chromium',drawingMm:[50,30],solidMm:[50,30,12],
    canonicalRoundTrip:true,exactHoleVolumeMm3:vol,formulaPreserved:true,visibleViewport:true,loopbackOnly:true,externalRequests:outside.length}));
}finally{
  await browser?.close();
  if(server.exitCode===null){server.kill();await once(server,'exit');}
}
