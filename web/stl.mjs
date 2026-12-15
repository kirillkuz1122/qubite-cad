export const MAX_TRIANGLES = 400_000;
export const MAX_BYTES = 24 * 1024 * 1024;
const MAX_ASCII_BYTES = 4 * 1024 * 1024;
const NUM = '[+-]?(?:\\d+(?:\\.\\d*)?|\\.\\d+)(?:[eE][+-]?\\d+)?';
const xyz = new RegExp('^vertex\\s+(' + NUM + ')\\s+(' + NUM + ')\\s+(' + NUM + ')$', 'i');
const normal = new RegExp('^facet\\s+normal\\s+' + NUM + '\\s+' + NUM + '\\s+' + NUM + '$', 'i');

function readAscii(bytes) {
  if (bytes.byteLength > MAX_ASCII_BYTES) throw new Error('Текстовый STL больше 4 МиБ. Экспортируйте бинарный STL.');
  let text;
  try { text = new TextDecoder('utf-8', { fatal: true }).decode(bytes); }
  catch { throw new Error('Файл не является читаемым STL.'); }
  const lines = text.split(/\r\n|\n|\r/);
  const count = lines.filter(line => /^facet\s+normal\b/i.test(line.trim())).length;
  if (!count || count > MAX_TRIANGLES) throw new Error('Нет граней STL или превышен лимит.');
  const raw = new Float32Array(count * 9);
  let state = 0, ix = 0, remaining = 0;
  for (let i = 0; i < lines.length; i++) {
    const s = lines[i].trim();
    if (!s) continue;
    if (state === 0 && /^solid(?:\s|$)/i.test(s)) state = 1;
    else if (state === 1 && normal.test(s)) state = 2;
    else if (state === 1 && /^endsolid(?:\s|$)/i.test(s)) state = 7;
    else if (state === 2 && /^outer\s+loop$/i.test(s)) { state = 3; remaining = 3; }
    else if (state === 3 && xyz.test(s)) {
      const match = xyz.exec(s);
      for (let j = 1; j <= 3; j++) raw[ix++] = Number(match[j]);
      if (--remaining === 0) state = 4;
    } else if (state === 4 && /^endloop$/i.test(s)) state = 5;
    else if (state === 5 && /^endfacet$/i.test(s)) state = 1;
    else throw new Error('Ошибка структуры STL, строка ' + (i + 1) + '.');
  }
  if (state !== 7 || ix !== raw.length) throw new Error('Текстовый STL обрезан.');
  return raw;
}

export function parseSTL(buffer) {
  if (buffer.byteLength > MAX_BYTES) throw new Error('Файл больше 24 МиБ.');
  const view = new DataView(buffer);
  let raw;
  const count = buffer.byteLength >= 84 ? view.getUint32(80, true) : 0;
  if (buffer.byteLength >= 84 && 84 + 50 * count === buffer.byteLength) {
    if (!count || count > MAX_TRIANGLES) throw new Error('Нет граней STL или превышен лимит.');
    raw = new Float32Array(count * 9);
    for (let i = 0; i < count; i++) for (let j = 0; j < 9; j++)
      raw[i * 9 + j] = view.getFloat32(96 + i * 50 + j * 4, true);
  } else raw = readAscii(buffer);

  const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity];
  const faceCount = raw.length / 9;
  const valid = new Uint8Array(faceCount);
  let triangles = 0;
  function cross(i) {
    // All coordinates are Float32; JS arithmetic uses doubles, so subtracting
    // and crossing even opposite largest Float32 points does not overflow.
    const ax = raw[i+3]-raw[i], ay = raw[i+4]-raw[i+1], az = raw[i+5]-raw[i+2];
    const bx = raw[i+6]-raw[i], by = raw[i+7]-raw[i+1], bz = raw[i+8]-raw[i+2];
    return [ay*bz-az*by, az*bx-ax*bz, ax*by-ay*bx];
  }
  for (let face = 0, i = 0; face < faceCount; face++, i += 9) {
    for (let j = 0; j < 9; j++)
      if (!Number.isFinite(raw[i+j])) throw new Error('STL содержит недопустимые координаты.');
    const [x,y,z] = cross(i);
    if (!(x || y || z)) continue;
    valid[face] = 1; triangles++;
    for (let j = 0; j < 9; j++) {
      const n = raw[i+j], axis = j % 3;
      min[axis] = Math.min(min[axis], n);
      max[axis] = Math.max(max[axis], n);
    }
  }
  if (!triangles) throw new Error('В STL нет треугольников ненулевой площади.');
  const dimensions = max.map((value, i) => value - min[i]);
  const center = max.map((value, i) => (value + min[i]) / 2);
  const scale = Math.max(...dimensions);
  const vertices = new Float32Array(triangles * 18);
  let used = 0;
  for (let face = 0, i = 0; face < faceCount; face++, i += 9) {
    if (!valid[face]) continue;
    const [x,y,z] = cross(i), d = Math.hypot(x, y, z);
    for (let j = 0; j < 9; j += 3) {
      vertices[used++] = (raw[i+j]-center[0])/scale;
      vertices[used++] = (raw[i+j+1]-center[1])/scale;
      vertices[used++] = (raw[i+j+2]-center[2])/scale;
      vertices[used++] = x/d; vertices[used++] = y/d; vertices[used++] = z/d;
    }
  }
  return { vertices, dimensions, triangles, skipped: faceCount - triangles };
}

export function demoSTL() {
  const points = [[0,0,0], [30,0,0], [30,24,0], [0,24,0], [0,0,8], [30,0,8], [30,24,18], [0,24,18]];
  const faces = [[0,2,1],[0,3,2],[4,5,6],[4,6,7],[0,1,5],[0,5,4],[1,2,6],[1,6,5],[2,3,7],[2,7,6],[3,0,4],[3,4,7]];
  const buffer = new ArrayBuffer(84 + faces.length * 50), view = new DataView(buffer);
  view.setUint32(80, faces.length, true);
  faces.forEach((face, i) => face.forEach((point, j) => points[point].forEach((value,k) => {
    view.setFloat32(96 + i*50 + (j*3+k)*4, value, true);
  })));
  return buffer;
}
