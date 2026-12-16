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
  function cylinderEvidence(stl,cx,cy,r){
    const view=new DataView(stl.buffer,stl.byteOffset,stl.byteLength);
    let vol=0,onCylinder=0;
    for(let n=0;n<view.getUint32(80,true);n++){
      const vertices=[0,1,2].map(j=>[0,1,2].map(k=>view.getFloat32(96+n*50+j*12+k*4,true)));
      const [a,b,c]=vertices;
      vol+=(a[0]*(b[1]*c[2]-b[2]*c[1])+a[1]*(b[2]*c[0]-b[0]*c[2])+a[2]*(b[0]*c[1]-b[1]*c[0]))/6;
      onCylinder+=vertices.filter(([x,y])=>Math.abs(Math.hypot(x-cx,y-cy)-r)<.001).length;
    }
    return {vol,onCylinder};
  }
  const {vol,onCylinder}=cylinderEvidence(withHole,7,-3,5);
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
  const desktopPart = JSON.parse(await fs.readFile(new URL('./fixtures/desktop-circle-part.json',import.meta.url), 'utf8'));
  const desktopFeature = desktopPart.features[0];
  const nativeSketch = desktopFeature.profile.sketch;
  const nativeHole = nativeSketch.holes[0].curves[0];
  assert.deepEqual(nativeSketch.plane,{origin:[0,0,0],normal:[0,0,1],x_axis:[1,0,0]});
  assert.equal(nativeHole.id,1);
  assert.equal(nativeHole.center,1);
  async function openFixture(name, content){
    const opening=page.waitForResponse(r=>r.url()===target.href&&r.request().method()==='POST'&&
      r.request().postDataJSON()?.action?.id==='document.open');
    await page.locator('input[type=file]').setInputFiles({
      name,mimeType:'application/json',buffer:Buffer.from(JSON.stringify(content)),
    });
    const response=await (await opening).json();
    assert.equal(response.error,undefined);
    await page.getByText('Проект открыт.').waitFor();
  }
  await openFixture('desktop-circle-part.json',desktopPart);
  await draw.click();
  assert.ok(await page.getByRole('checkbox',{name:'Круглое сквозное отверстие'}).isDisabled());
  assert.equal(await page.getByLabel('Центр X, мм').inputValue(),'7');
  assert.equal(await page.getByLabel('Радиус, мм').inputValue(),'5');
  await page.getByLabel('Ширина X, мм').fill('56');
  await page.getByLabel('Центр Y, мм').fill('-2');
  await page.getByLabel('Радиус, мм').fill('6');
  await page.getByRole('button',{name:'Применить'}).click();
  await page.getByText('Геометрия готова.',{exact:false}).waitFor();
  const exchangeBytes=await download('Сохранить JSON');
  if(process.env.QUBITE_EXCHANGE_OUTPUT)await fs.writeFile(process.env.QUBITE_EXCHANGE_OUTPUT,exchangeBytes);
  const exchangeDoc=JSON.parse(exchangeBytes.toString());
  const exchangePart=exchangeDoc.components[0].body.part;
  const revised=exchangePart.features[0];
  assert.equal(revised.id,desktopFeature.id);
  assert.equal(exchangePart.next_feature_id,desktopPart.next_feature_id);
  const expected=structuredClone(nativeSketch);
  for(const anchor of expected.points){
    if(anchor.id===nativeHole.center)anchor.xy=[7,-2];
    else anchor.xy[0]=Math.sign(anchor.xy[0])*28;
  }
  expected.holes[0].curves[0].radius=6;
  assert.deepEqual(revised.profile.sketch,expected,'desktop identity plane, loop winding, stable IDs and coordinates preserved');
  const exchangeStl=await download('Скачать STL');
  assert.deepEqual(parseSTL(exchangeStl.buffer.slice(exchangeStl.byteOffset,exchangeStl.byteOffset+exchangeStl.byteLength)).dimensions,[56,30,desktopFeature.height]);
  const exchangedCylinder=cylinderEvidence(exchangeStl,7,-2,6);
  assert.ok(exchangedCylinder.onCylinder>100);
  assert.ok(Math.abs(exchangedCylinder.vol-(56*30-Math.PI*36)*desktopFeature.height)<15);
  const removeHole=structuredClone(profile);
  removeHole.sketch.points.pop();
  delete removeHole.sketch.holes;
  assert.match((await send({id:'solid.extrude',profile:removeHole,height},JSON.stringify(desktopPart),desktopFeature.id)).error,/нельзя добавлять или удалять/);
  await openFixture('desktop-edited.qcad.json',exchangeDoc);
  await draw.click();
  assert.equal(await page.getByLabel('Радиус, мм').inputValue(),'6');
  assert.equal(await page.getByLabel('Центр Y, мм').inputValue(),'-2');
  await page.keyboard.press('Escape');
  const parametric=structuredClone(desktopPart);
  parametric.parameters={hole_radius:5};
  parametric.features[0].profile.sketch.holes[0].curves[0].radius='hole_radius';
  await openFixture('desktop-expression.json',parametric);
  await page.getByText('Эта операция содержит формулы.',{exact:false}).waitFor();
  assert.ok(await draw.isDisabled());
  const formulaDoc=JSON.parse((await download('Сохранить JSON')).toString());
  const fromFormula=formulaDoc.components[0].body.part;
  assert.equal(fromFormula.features[0].profile.sketch.holes[0].curves[0].radius,'hole_radius');
  assert.equal(Number(fromFormula.parameters.hole_radius),5);
  assert.deepEqual(fromFormula.features[0].profile.sketch.plane,nativeSketch.plane);
  assert.match((await send({id:'solid.extrude',profile,height},JSON.stringify(parametric),desktopFeature.id)).error,/формулы/i);
  const otherPlane=structuredClone(desktopPart);
  otherPlane.features[0].profile.sketch.plane.normal=[0,-1,0];
  assert.match((await send({id:'document.open'},JSON.stringify(otherPlane))).error,/ограниченные/);
  const opaque={vendor:{revision:1,annotations:['keep',null]}};
  for(const [input,nested] of [[desktopPart,false],[exchangeDoc,true]]){
    const unknown=structuredClone(input);
    const part=nested?unknown.components[0].body.part:unknown;
    part.features[0].opaque_vendor_metadata=opaque;
    const source=JSON.stringify(unknown);
    const refused=await send({id:'document.open'},source);
    assert.match(refused.error,/без потерь/);
    assert.equal(refused.document,undefined);
    assert.match((await send({id:'solid.extrude',profile,height},source,desktopFeature.id)).error,/без потерь/);
  }
  const opaqueBare={...desktopPart,opaque_vendor_metadata:opaque};
  await page.locator('input[type=file]').setInputFiles({
    name:'opaque-part.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(opaqueBare)),
  });
  await page.getByText('Проект содержит данные, которые веб-редактор не может сохранить без потерь.').waitFor();
  assert.equal(JSON.parse((await download('Сохранить JSON')).toString()).components[0].body.part.features[0].profile.sketch.holes[0].curves[0].radius,'hole_radius','failed import leaves previous project unchanged');
  const curvedPart=JSON.parse(await fs.readFile(new URL('./fixtures/desktop-arc-part.json',import.meta.url),'utf8'));
  await openFixture('desktop-arc-part.json',curvedPart);
  await page.getByText('Эскиз с дугами доступен только для просмотра.',{exact:false}).waitFor();
  await page.waitForFunction(()=>Number(document.querySelector('canvas').dataset.rendered)>12);
  assert.ok(await draw.isDisabled());
  assert.equal(await plane.isVisible(),false);
  const curvedPng=PNG.sync.read(await page.locator('canvas').screenshot()).data;
  let curvedPixels=0;
  for(let i=0;i<curvedPng.length;i+=4)
    if(curvedPng[i+2]>100&&curvedPng[i+1]>60&&curvedPng[i+2]>curvedPng[i])curvedPixels++;
  assert.ok(curvedPixels>1500,'real WebGL draws the curved profile');
  const exportedArc=await download('Скачать STL');
  const arcCylinder=cylinderEvidence(exportedArc,20,-Math.sqrt(500),30);
  assert.ok(arcCylinder.onCylinder>10,'tessellation lies on the real cylindrical surface');
  assert.ok(Math.abs(arcCylinder.vol-5047.706475521559)<10,'curve volume remains within mesh tolerance');
  const curvedDoc=JSON.parse((await download('Сохранить JSON')).toString());
  const reopenedArc=curvedDoc.components[0].body.part;
  assert.deepEqual(reopenedArc.features[0].profile,curvedPart.features[0].profile);
  assert.equal(reopenedArc.features[0].height,'thickness');
  assert.deepEqual(reopenedArc.parameters,curvedPart.parameters);
  await openFixture('browser-curved.qcad.json',curvedDoc);
  await page.getByText('Эскиз с дугами доступен только для просмотра.',{exact:false}).waitFor();
  assert.ok(await draw.isDisabled());
  const staleArc=structuredClone(curvedDoc);
  staleArc.components[0].body.part.features[0].profile.sketch.relations.items[3].mm=29;
  const refusal=await send({id:'document.open'},JSON.stringify(staleArc));
  assert.ok(refusal.error);
  assert.equal(refusal.document,undefined);
  await page.locator('input[type=file]').setInputFiles({
    name:'stale-arc.qcad.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(staleArc)),
  });
  await page.getByRole('status').filter({hasText:'Проект CAD не читается.'}).waitFor();
  assert.deepEqual(JSON.parse((await download('Сохранить JSON')).toString()),curvedDoc);
  assert.ok(!page.url().includes(token));
  assert.equal(await page.locator('meta[name=qubite-local]').count(),0);
  assert.deepEqual(failures,[]);assert.deepEqual(outside,[]);assert.deepEqual(consoleErrors,[]);
  console.log(JSON.stringify({browser:useFirefox?'Firefox':'Chromium',drawingMm:[50,30],solidMm:[50,30,12],
    canonicalRoundTrip:true,exactHoleVolumeMm3:vol,formulaPreserved:true,desktopPartExchange:true,exchangedStlVolumeMm3:exchangedCylinder.vol,curvedProfileReadOnly:true,curvedMeshVolumeMm3:arcCylinder.vol,curvedPixels,visibleViewport:true,loopbackOnly:true,externalRequests:outside.length}));
}finally{
  await browser?.close();
  if(server.exitCode===null){server.kill();await once(server,'exit');}
}
