function shader(gl, type, src) {
  const s = gl.createShader(type);
  gl.shaderSource(s, src);
  gl.compileShader(s);
  if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(s));
  return s;
}

export function createRenderer(canvas) {
  const gl = canvas.getContext('webgl', { alpha: true, antialias: false, powerPreference: 'low-power' });
  if (!gl) return null;
  let state = null, mesh = null, frame = 0, lost = false, disposed = false;
  const view = { yaw: -0.75, pitch: 0.94, zoom: 1, tx: 0, ty: 0 };
  const presets = { iso: [-0.75,0.94], front: [0,Math.PI/2], top: [0,0], side: [-Math.PI/2,Math.PI/2] };
  function initialize() {
    const p = gl.createProgram();
    const vs = shader(gl, gl.VERTEX_SHADER, `
        attribute vec3 pos; attribute vec3 norm;
        uniform mat3 rotation; uniform vec2 projection; uniform vec2 pan;
        varying vec3 normal;
        void main() {
          vec3 q = rotation * pos;
          normal = rotation * norm;
          gl_Position = vec4(q.xy * projection + pan, -q.z * .55, 1.);
        }`);
    const fs = shader(gl, gl.FRAGMENT_SHADER, `
        precision mediump float;
        varying vec3 normal;
        void main() {
          vec3 n = normalize(normal);
          if (!gl_FrontFacing) n = -n;
          float d = max(dot(n, normalize(vec3(-.4,.65,1.))),0.);
          float rim = pow(1.-abs(n.z),2.);
          gl_FragColor = vec4(vec3(.26,.64,.91)*(.39+.61*d)+rim*vec3(.11,.14,.18),1.);
        }`);
    gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
    gl.deleteShader(vs); gl.deleteShader(fs);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(p));
    gl.useProgram(p);
    state = { program: p, buffer: gl.createBuffer(), pos: gl.getAttribLocation(p, 'pos'), norm: gl.getAttribLocation(p, 'norm'),
      rotation: gl.getUniformLocation(p,'rotation'), projection: gl.getUniformLocation(p,'projection'), pan: gl.getUniformLocation(p,'pan') };
    gl.bindBuffer(gl.ARRAY_BUFFER, state.buffer);
    for (const [loc, off] of [[state.pos,0],[state.norm,12]]) {
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc,3,gl.FLOAT,false,24,off);
    }
    gl.enable(gl.DEPTH_TEST);
    gl.clearColor(0,0,0,0);
    if (mesh) gl.bufferData(gl.ARRAY_BUFFER, mesh.vertices, gl.STATIC_DRAW);
  }
  function draw() {
    frame = 0;
    if (lost || !state) return;
    const { clientWidth:w, clientHeight:h } = canvas;
    if (!w || !h) return;
    const dpr = Math.min(devicePixelRatio || 1,1.25, 1440/w, 1080/h);
    const width = Math.max(1,Math.floor(w*dpr)), height = Math.max(1,Math.floor(h*dpr));
    if (canvas.width !== width || canvas.height !== height) { canvas.width=width; canvas.height=height; }
    gl.viewport(0,0,width,height);
    gl.clear(gl.COLOR_BUFFER_BIT|gl.DEPTH_BUFFER_BIT);
    if (!mesh) return;
    const c = Math.cos(view.yaw), s = Math.sin(view.yaw), a = Math.cos(view.pitch), b = Math.sin(view.pitch);
    gl.uniformMatrix3fv(state.rotation,false,[c,a*s,-b*s,-s,a*c,-b*c,0,b,a]);
    const v = 1.14*view.zoom, aspect = width/height;
    gl.uniform2f(state.projection,v/Math.max(1,aspect),v*Math.min(1,aspect));
    gl.uniform2f(state.pan,view.tx,view.ty);
    gl.drawArrays(gl.TRIANGLES,0,mesh.vertices.length/6);
    canvas.dataset.rendered = String(mesh.triangles);
  }
  function schedule() { if (!disposed && !frame) frame = requestAnimationFrame(draw); }
  function preset(name) {
    [view.yaw,view.pitch] = presets[name] ?? presets.iso;
    view.zoom=1; view.tx=0; view.ty=0; schedule();
  }
  function zoom(factor) { view.zoom=Math.max(.15,Math.min(15,view.zoom*factor)); schedule(); }
  const observer = new ResizeObserver(schedule);
  observer.observe(canvas);
  function contextLost(event) { event.preventDefault(); lost=true; delete canvas.dataset.rendered; }
  function contextRestored(){ lost=false; initialize(); schedule(); }
  canvas.addEventListener('webglcontextlost',contextLost);
  canvas.addEventListener('webglcontextrestored',contextRestored);
  initialize(); schedule();
  return {
    preset, zoom,
    destroy() {
      disposed=true; if(frame) cancelAnimationFrame(frame);
      observer.disconnect();
      canvas.removeEventListener('webglcontextlost',contextLost);
      canvas.removeEventListener('webglcontextrestored',contextRestored);
      if (!lost && state) { gl.deleteBuffer(state.buffer); gl.deleteProgram(state.program); }
      mesh=null; state=null; delete canvas.dataset.rendered;
    },
    mesh(value) {
      mesh=value; delete canvas.dataset.rendered;
      if (!lost) gl.bufferData(gl.ARRAY_BUFFER,mesh?.vertices ?? 0,gl.STATIC_DRAW);
      schedule();
    },
    orbit(dx,dy) { view.yaw += dx * .012; view.pitch = Math.max(-Math.PI, Math.min(Math.PI,view.pitch+dy*.012)); schedule(); },
    pan(dx,dy) { view.tx+=2*dx/canvas.clientWidth; view.ty-=2*dy/canvas.clientHeight; schedule(); },
  };
}
