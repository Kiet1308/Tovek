// WebGL for the front page: a camera that matches the rendered pictures, and letters that fly through them.
export const QUAD = `#version 300 es
in vec2 p; out vec2 v; void main(){ v = p*.5 + .5; gl_Position = vec4(p, 0., 1.); }`;

export const context = (canvas, options = {}) => canvas.getContext('webgl2', { alpha: false, antialias: false, powerPreference: 'high-performance', ...options });

/** Pixels drawn for each pixel of the page. It goes down a step whenever 40 of the last 60 frames came late (under 45 a second). */
let most = 1.75, late = 0, frames = 0;
export const ratio = (dt) => { late += dt > .022; if (++frames === 60) { if (late > 40 && most > .8) most = Math.min(most, devicePixelRatio)*.8; late = frames = 0; } return Math.min(devicePixelRatio, most); };

export function program(g, vs, fs) {
  const p = g.createProgram(), u = {};
  for (const [k, s] of [[g.VERTEX_SHADER, vs], [g.FRAGMENT_SHADER, fs]]) { const x = g.createShader(k); g.shaderSource(x, s); g.compileShader(x); if (!g.getShaderParameter(x, g.COMPILE_STATUS)) throw new Error(g.getShaderInfoLog(x)); g.attachShader(p, x); }
  g.linkProgram(p); if (!g.getProgramParameter(p, g.LINK_STATUS)) throw new Error(g.getProgramInfoLog(p));
  for (let i = 0; i < g.getProgramParameter(p, g.ACTIVE_UNIFORMS); i++) { const n = g.getActiveUniform(p, i).name.replace('[0]', ''); u[n] = g.getUniformLocation(p, n); }
  return { p, u };
}

/** A picture, a size `{ w, h }`, or a typed array with its size. */
export function texture(g, src, { f = g.RGBA, i = f, t = g.UNSIGNED_BYTE, mip = false, data = null } = {}) {
  const x = g.createTexture(); g.bindTexture(g.TEXTURE_2D, x); g.pixelStorei(g.UNPACK_ALIGNMENT, 1);
  if (src.w) g.texImage2D(g.TEXTURE_2D, 0, i, src.w, src.h, 0, f, t, data); else g.texImage2D(g.TEXTURE_2D, 0, i, f, t, src);
  if (mip) g.generateMipmap(g.TEXTURE_2D);
  for (const [k, v] of [[g.TEXTURE_WRAP_S, g.CLAMP_TO_EDGE], [g.TEXTURE_WRAP_T, g.CLAMP_TO_EDGE], [g.TEXTURE_MIN_FILTER, mip ? g.LINEAR_MIPMAP_LINEAR : g.LINEAR], [g.TEXTURE_MAG_FILTER, g.LINEAR]]) g.texParameteri(g.TEXTURE_2D, k, v);
  return x;
}
export const picture = async (g, url, o) => texture(g, await createImageBitmap(await (await fetch(url)).blob(), { colorSpaceConversion: 'none' }), o);

/** Three corners that cover the screen. */
export function screen(g) { const b = g.createBuffer(), a = g.createVertexArray(); g.bindVertexArray(a); g.bindBuffer(g.ARRAY_BUFFER, b); g.bufferData(g.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), g.STATIC_DRAW); g.enableVertexAttribArray(0); g.vertexAttribPointer(0, 2, g.FLOAT, false, 0, 0); g.bindVertexArray(null); return () => { g.bindVertexArray(a); g.drawArrays(g.TRIANGLES, 0, 3); }; }

/** The camera of the scene that was rendered: x to the right, y away from the reader, z up. `lens` in mm on a 36 mm wide picture.
 *  `move` shifts it sideways and up; what it looks at stays where it is on the screen. */
export class Camera {
  constructor(pos, look, lens, aspect) { this.pos = pos; this.lens = lens; this.aspect = aspect; this.aim(look); this.move = [0, 0]; this.hold = Math.hypot(...look.map((q, i) => q - pos[i])); }
  aim(look) {
    const n = v => { const l = Math.hypot(...v); return v.map(x => x/l); }, x = (a, b) => [a[1]*b[2] - a[2]*b[1], a[2]*b[0] - a[0]*b[2], a[0]*b[1] - a[1]*b[0]];
    const f = n(look.map((q, i) => q - this.pos[i])), r = n(x(f, [0, 0, 1])), u = x(r, f); this.r = r; this.u = u; this.f = f; this.m = new Float32Array([r[0], u[0], f[0], r[1], u[1], f[1], r[2], u[2], f[2]]);
  }
  /** Cover a W by H screen with the picture, as object-fit does; `cov` is the part of the picture that is seen. */
  fit(W, H) { const a = W/H, A = this.aspect, half = 18*Math.min(1, A)/this.lens; this.cov = [a > A ? 1 : a/A, a > A ? A/a : 1]; this.s = [1/half/this.cov[0], A/half/this.cov[1]]; }
  /** Where a point of the scene lands: x and y from 0 to 1 (y down), and how far away it is. */
  see(x, y, z) { const d = [x - this.pos[0], y - this.pos[1], z - this.pos[2]], q = k => k[0]*d[0] + k[1]*d[1] + k[2]*d[2], D = q(this.f); return [q(this.r)*this.s[0]/D*.5 + .5, .5 - q(this.u)*this.s[1]/D*.5, D]; }
}

const COLS = 16, ROWS = 6, CW = 1.4, CH = 2;
/** The characters from space to tilde as one picture: the letters in red, their halo in green. */
function sheet(px, font) {
  const cw = Math.round(px*CW), ch = Math.round(px*CH), w = cw*COLS, h = ch*ROWS, c = document.createElement('canvas'); c.width = w; c.height = h; const x = c.getContext('2d', { willReadFrequently: true });
  x.fillStyle = '#fff'; x.font = `${font} ${px}px "Geist Mono", monospace`; x.textAlign = 'center'; for (let i = 0; i < 95; i++) x.fillText(String.fromCharCode(32 + i), (i % COLS + .5)*cw, (Math.floor(i/COLS) + .5)*ch + px*.35);
  const d = x.getImageData(0, 0, w, h).data, a = new Float32Array(w*h), b = new Float32Array(w*h), r = Math.round(px*.11), o = new Uint8Array(w*h*2); for (let i = 0; i < a.length; i++) a[i] = d[i*4 + 3];
  const blur = (s, t, n, m, dn, dm) => { for (let j = 0; j < m; j++) { let q = 0; const at = i => s[j*dm + Math.min(n - 1, Math.max(0, i))*dn]; for (let i = -r; i <= r; i++) q += at(i); for (let i = 0; i < n; i++) { t[j*dm + i*dn] = q/(2*r + 1); q += at(i + r + 1) - at(i - r); } } };
  const halo = Float32Array.from(a); for (let i = 0; i < 3; i++) { blur(halo, b, w, h, 1, w); blur(b, halo, h, w, w, 1); }
  for (let i = 0; i < a.length; i++) { o[i*2] = a[i]; o[i*2 + 1] = Math.min(255, halo[i]*1.5); } return { w, h, o };
}

const LETTER = `#version 300 es
layout(location=0) in vec2 q; layout(location=1) in vec4 a; layout(location=2) in vec4 b; layout(location=3) in vec4 c; uniform mat3 R; uniform vec3 C; uniform vec2 S, off; uniform float mir; out vec2 uv; flat out vec4 col; flat out vec2 k; out float d;
void main(){ vec3 w = a.xyz; vec2 o = (q - .5)*vec2(${CW}, ${CH.toFixed(1)})*a.w; o.x *= c.z; w.x += o.x; w.z += o.y; if (mir > 0.) w.z = -w.z; vec3 v = R*(w - C); gl_Position = vec4(v.xy*S + off*v.z, 0., v.z); d = v.z; col = vec4(b.rgb, c.x); k = vec2(c.y, c.w); float i = floor(b.w + .5); uv = (vec2(mod(i, ${COLS}.), floor(i/${COLS}.)) + vec2(q.x, 1. - q.y))/vec2(${COLS}., ${ROWS}.); }`;
const INK = `#version 300 es
precision highp float; in vec2 uv; flat in vec4 col; flat in vec2 k; in float d; out vec4 o; uniform sampler2D atl, dep; uniform vec2 px, cov; uniform float mir, t, hz, deep;
void main(){ vec2 s = gl_FragCoord.xy*px, u = uv; float A = col.a, l = 0.; if (mir > 0.) { u.x += sin(s.y*310. + t*2.1)*.0034 + sin(s.y*137. - t*1.3)*.0030; l = 2.3; A *= mir*(1. - smoothstep(hz - .05, hz, s.y))*smoothstep(-.02, hz*.75, s.y); }
 if (deep > .5) { float D = 4.*pow(300., texture(dep, (vec2(s.x, 1. - s.y) - .5)*cov + .5).r); A *= 1. - smoothstep(D - .2, D + .8, d); }
 vec2 c = texture(atl, u, l).rg; o = vec4(col.rgb*(c.r + k.x*c.g)*A, c.r*A*k.y); }`;

export class Glyphs {
  constructor(g, max, px = 64, font = 500) {
    this.g = g; this.max = max; this.d = new Float32Array(max*12); this.n = 0; const s = sheet(px, font); this.atl = texture(g, s, { f: g.RG, i: g.RG8, mip: true, data: s.o }); this.P = program(g, LETTER, INK);
    this.vao = g.createVertexArray(); g.bindVertexArray(this.vao); g.bindBuffer(g.ARRAY_BUFFER, g.createBuffer()); g.bufferData(g.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), g.STATIC_DRAW); g.enableVertexAttribArray(0); g.vertexAttribPointer(0, 2, g.FLOAT, false, 0, 0);
    this.buf = g.createBuffer(); g.bindBuffer(g.ARRAY_BUFFER, this.buf); g.bufferData(g.ARRAY_BUFFER, this.d.byteLength, g.DYNAMIC_DRAW); for (let i = 0; i < 3; i++) { g.enableVertexAttribArray(i + 1); g.vertexAttribPointer(i + 1, 4, g.FLOAT, false, 48, i*16); g.vertexAttribDivisor(i + 1, 1); } g.bindVertexArray(null);
  }
  /** One character: its place, its height, its code, its colour (0 to 1, more shines), how solid it is, its halo, how far speed smears it. */
  put(x, y, z, size, code, r, g, b, alpha, glow = 0, smear = 1, solid = 1) {
    if (this.n >= this.max || alpha < .004) return; const i = this.n++*12, d = this.d; d[i] = x; d[i + 1] = y; d[i + 2] = z; d[i + 3] = size; d[i + 4] = r; d[i + 5] = g; d[i + 6] = b; d[i + 7] = code - 32; d[i + 8] = alpha; d[i + 9] = glow; d[i + 10] = smear; d[i + 11] = solid;
  }
  send() { const g = this.g; g.bindBuffer(g.ARRAY_BUFFER, this.buf); g.bufferSubData(g.ARRAY_BUFFER, 0, this.d, 0, this.n*12); }
  draw(cam, { mirror = 0, depth = null, t = 0, hz = 0, W, H }) {
    const g = this.g, u = this.P.u; g.useProgram(this.P.p); g.bindVertexArray(this.vao); g.activeTexture(g.TEXTURE0); g.bindTexture(g.TEXTURE_2D, this.atl); g.uniform1i(u.atl, 0); g.activeTexture(g.TEXTURE1); g.bindTexture(g.TEXTURE_2D, depth || this.atl); g.uniform1i(u.dep, 1); g.uniform1f(u.deep, depth ? 1 : 0);
    g.uniformMatrix3fv(u.R, false, cam.m); g.uniform3f(u.C, cam.pos[0] + cam.move[0]*cam.r[0], cam.pos[1] + cam.move[0]*cam.r[1], cam.pos[2] + cam.move[1]); g.uniform2f(u.S, ...cam.s); g.uniform2f(u.off, cam.move[0]*cam.s[0]/cam.hold, cam.move[1]*cam.s[1]/cam.hold); g.uniform2f(u.px, 1/W, 1/H); g.uniform2f(u.cov, ...cam.cov); g.uniform1f(u.mir, mirror); g.uniform1f(u.t, t); g.uniform1f(u.hz, hz);
    g.enable(g.BLEND); g.blendFunc(g.ONE, g.ONE_MINUS_SRC_ALPHA); g.drawArraysInstanced(g.TRIANGLE_STRIP, 0, 4, this.n); g.disable(g.BLEND);
  }
}
