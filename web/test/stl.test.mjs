import { test } from 'node:test';
import { strict as assert } from 'node:assert';
import { parseSTL, demoSTL, MAX_TRIANGLES, MAX_BYTES } from '../stl.mjs';

const encode = text => new TextEncoder().encode(text).buffer;
const ascii = `solid one
 facet normal 0 0 1
 outer loop
 vertex 0 0 0
 vertex 5e0 0 0
 vertex 0 +2.5 0
 endloop
 endfacet
endsolid one
`;
test('reads ASCII STL with exponents and fixed AABB', () => {
  const mesh = parseSTL(encode(ascii));
  assert.deepEqual(mesh.dimensions, [5,2.5,0]);
  assert.equal(mesh.triangles, 1);
  assert.deepEqual([...mesh.vertices.slice(3,6)], [0,0,1]);
});
test('binary STL with a solid-prefixed header is not mistaken for ASCII', () => {
  const model = demoSTL();
  new Uint8Array(model).set(new TextEncoder().encode('solid binary'));
  const mesh = parseSTL(model);
  assert.deepEqual(mesh.dimensions, [30,24,18]);
  assert.equal(mesh.triangles, 12);
  assert.equal(mesh.vertices.length, 216);
});
test('rejects broken ASCII, truncated binary, and nonfinite coordinates', () => {
  assert.throws(() => parseSTL(encode(ascii.replace('endloop','endfacet'))), /структуры/);
  assert.throws(() => parseSTL(demoSTL().slice(0,-1)), /STL/);
  const model = demoSTL();
  new DataView(model).setFloat32(96,Infinity,true);
  assert.throws(() => parseSTL(model), /координаты/);
});
test('rejects a wholly degenerate mesh', () => {
  assert.throws(() => parseSTL(encode(ascii.replace('+2.5','0'))), /ненулевой площади/);
});
test('triangle and bytes limits are checked', () => {
  const model = new ArrayBuffer(84 + 50 * (MAX_TRIANGLES + 1));
  new DataView(model).setUint32(80,MAX_TRIANGLES+1,true);
  assert.throws(() => parseSTL(model), /лимит/);
  assert.throws(() => parseSTL(new ArrayBuffer(MAX_BYTES+1)), /24 МиБ/);
});
test('normalizes opposite large coordinates without accumulating infinity', () => {
  const buf = encode(ascii.replace('5e0','3e38').replace('+2.5','3e38').replace('0 0 0','-3e38 -3e38 0'));
  assert.ok(parseSTL(buf).vertices.every(Number.isFinite));
});
test('a remote degenerate face does not enlarge displayed bounds', () => {
  const withDegenerate = ascii.replace('endsolid one', `facet normal 0 0 1
 outer loop
 vertex 100 100 100
 vertex 100 100 100
 vertex 100 100 100
 endloop
 endfacet
endsolid one`);
  const mesh = parseSTL(encode(withDegenerate));
  assert.deepEqual(mesh.dimensions, [5,2.5,0]);
  assert.equal(mesh.triangles,1);
  assert.equal(mesh.skipped,1);
});
