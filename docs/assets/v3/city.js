// A city of 46,504 windows, one for every script of the speed test, that light up in the order and at the pace of the real run.
import { QUAD, context, program, texture, picture, ratio, screen, Camera } from './gl.js';

export const RATE = 46504/14.905, TIME = 14.905;            // scripts per second and seconds, as measured
const NEAR = 20, FAR = 900, CLIP = `float z(float d){ return d*${((FAR + NEAR)/(FAR - NEAR)).toFixed(6)} - ${(2*FAR*NEAR/(FAR - NEAR)).toFixed(6)}; }`;
const HAZE = 'vec3 haze(vec3 c, float d, float h){ float k = 1. - exp(-max(0., d - 165.)*.0050); return mix(c, vec3(.010, .058, .034)*(1. + 1.5*exp(-h*.05)), k*.86); }';
const BOX = [`#version 300 es
layout(location=0) in vec3 q; layout(location=1) in vec3 n; layout(location=2) in vec3 a; layout(location=3) in vec3 s; uniform mat3 R; uniform vec3 C; uniform vec2 S; uniform float mir; out vec3 w, N, l; flat out vec3 sz; ${CLIP}
void main(){ w = a + q*s; N = n; l = q; sz = s; vec3 p = w; p.z *= mir; vec3 v = R*(p - C); gl_Position = vec4(v.xy*S, z(v.z), v.z); }`, `#version 300 es
precision highp float; in vec3 w, N, l; flat in vec3 sz; out vec4 o; uniform vec3 C; uniform float power; ${HAZE}
void main(){ float d = distance(w, C), up = N.z; vec3 c = vec3(.0035, .0068, .0052) + vec3(.006, .022, .014)*max(0., abs(N.x))*(.5 + .5*l.z); c += vec3(.012, .05, .03)*up;
 vec2 e = abs(N.x) > .5 ? vec2(l.y*sz.y, (1. - l.y)*sz.y) : vec2(l.x*sz.x, (1. - l.x)*sz.x); float line = max(smoothstep(.20, .04, (1. - l.z)*sz.z), smoothstep(.13, .03, min(e.x, e.y))*l.z*.6)*(1. - up); c += vec3(.045, .20, .125)*line*(.35 + power);
 o = vec4(haze(c, d, w.z), 1.); }`];
const WINDOW = [`#version 300 es
layout(location=0) in vec2 q; layout(location=1) in vec4 a; layout(location=2) in vec2 b; uniform mat3 R; uniform vec3 C; uniform vec2 S; uniform float now, mir, t; out vec3 c; out vec2 u; flat out float len; ${CLIP} ${HAZE}
void main(){ float age = now - float(gl_InstanceID)/${RATE.toFixed(3)}, kind = floor(b.x), side = step(.5, fract(b.x)); vec3 w = a.xyz; vec2 h = (q - .5)*2.*vec2(a.w + .05, .155); if (side > .5) w.y += h.x; else w.x += h.x; w.z += h.y; u = (q - .5)*2.; len = (a.w + .05)/.155;
 vec3 ink = kind < 1. ? vec3(.10, .92, .46) : kind < 2. ? vec3(.62, .98, .80) : vec3(1., .50, .16); float lit = step(0., age), burst = lit*exp(-age*3.4), tw = .80 + .20*sin(t*(.4 + b.y*1.3) + b.y*77.);
 c = mix(vec3(.012, .026, .020), ink*(.40 + .95*b.y*b.y)*tw, lit) + vec3(.75, 1.25, .95)*burst*1.15; c = haze(c, distance(w, C)*(1. - .35*lit), w.z); w.z *= mir; vec3 v = R*(w - C); gl_Position = vec4(v.xy*S, z(v.z), v.z); }`, `#version 300 es
precision highp float; in vec3 c; in vec2 u; flat in float len; out vec4 o; void main(){ o = vec4(c, 1.); }`];
const SPARK = [`#version 300 es
layout(location=0) in vec2 q; layout(location=1) in vec4 a; layout(location=2) in vec2 b; uniform mat3 R; uniform vec3 C, M; uniform vec2 S; uniform float now, step_, px; out vec2 u; out vec3 c; ${CLIP}
vec3 at(float k){ float e = k*k*(3. - 2.*k); return mix(a.xyz, M, e) + vec3(sin(b.y*40.)*9., cos(b.y*31.)*7., 5. + 9.*b.y)*sin(3.14159*k)*(1. - .4*k); }
void main(){ float age = (now - float(gl_InstanceID)*step_/${RATE.toFixed(3)})/(1.15 + .9*b.y); if (age <= 0. || age >= 1.) { gl_Position = vec4(2., 2., 2., 1.); return; }
 vec3 A = R*(at(max(0., age - .055)) - C), B = R*(at(age) - C); vec2 pa = A.xy*S/A.z, pb = B.xy*S/B.z, d = (pb - pa)*vec2(px, 1.); float l = max(length(d), 1e-4); d /= l; vec2 n = vec2(-d.y, d.x), p = mix(pa, pb, q.x)*vec2(px, 1.) + n*(q.y - .5)*.0105 + d*(q.x - .5)*.008;
 gl_Position = vec4(p/vec2(px, 1.), .0, 1.); u = vec2(q.x, (q.y - .5)*2.); c = mix(vec3(.25, 1.15, .60), vec3(1.1, 1.3, 1.15), step(.7, b.y))*smoothstep(0., .1, age)*(1. - smoothstep(.86, 1., age)); }`, `#version 300 es
precision highp float; in vec2 u; in vec3 c; out vec4 o; void main(){ o = vec4(c*u.x*u.x*(1. - u.y*u.y), 0.); }`];
const BACK = `#version 300 es
precision highp float; in vec2 v; out vec4 o; uniform sampler2D img; uniform float hz, t, fl, fx, sc, power, sx; uniform vec2 cov;
void main(){ vec2 u = vec2((v.x - .5)*cov.x*sc + sx + .012*sin(t*.05), .846 - (v.y - hz)*cov.y*sc); vec3 c = texture(img, u).rgb*(.44 + .10*power); c += c*fl*3.*exp(-abs(v.x - fx)*3.4) + vec3(.02, .12, .06)*fl*exp(-abs(v.x - fx)*4.5); o = vec4(c, 1.); }`;
const CARD = [`#version 300 es
layout(location=0) in vec2 q; uniform mat3 R; uniform vec3 C, M; uniform vec2 S, size; out vec2 u; void main(){ vec3 v = R*(M - C); u = vec2(q.x, 1. - q.y); gl_Position = vec4(v.xy*S + (q - .5)*size*S, 0., v.z); }`, `#version 300 es
precision highp float; in vec2 u; out vec4 o; uniform sampler2D img; uniform float power, fade; void main(){ vec4 c = texture(img, u); o = vec4(c.rgb*c.a*(.80 + .75*power), c.a)*fade; }`];
const BLUR = `#version 300 es
precision highp float; in vec2 v; out vec4 o; uniform sampler2D img; uniform vec2 d; uniform float cut; void main(){ vec3 c = vec3(0.); for (int i = -4; i <= 4; i++) { float w = exp(-float(i*i)*.16); vec3 s = texture(img, v + d*float(i)).rgb; float l = max(s.g, max(s.r, s.b)); c += s*max(0., l - cut)/max(l, .01)*w; } o = vec4(c*.236*(1. + cut*1.6), 1.); }`;
const LAST = `#version 300 es
precision highp float; in vec2 v; out vec4 o; uniform sampler2D sky, sea, b1, b2; uniform float shore, t, hz; float h(vec2 p){ p = fract(p*vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x*p.y); }
void main(){ vec3 c; if (v.y >= shore) c = texture(sky, v).rgb; else {
  float q = shore - v.y, r = sin(v.y*610. + t*1.7)*.35 + sin(v.y*243. - t*1.1)*.65 + sin(v.y*97. + v.x*31. + t*.7)*.5; c = vec3(0.); float n = h(floor(v*vec2(420., 700.)));
  for (int i = 0; i < 7; i++) { float k = (float(i) + n)/7.; vec2 u = v + vec2(r*(.0009 + q*.014)*(.4 + k), -q*.22*k + (k - .3)*q*.05); c += texture(sea, u).rgb*(1.15 - .6*k); } c = c/7.*1.18; vec3 far = vec3(0.); for (int i = 0; i < 8; i++) far += texture(b2, vec2(v.x + (float(i) + n - 4.)*.030, min(.99, 2.*hz - v.y*(.86 + .02*float(i))))).rgb; c += far*.034 + vec3(.004, .020, .012); c *= 1. - .55*smoothstep(.0, .30, q); }
 c += texture(b1, v).rgb*.70 + texture(b2, v).rgb*.62; c *= 1.12; c /= pow(1. + c*c*c*c, vec3(.25)); o = vec4(c + (h(v*917. + t) - .5)/210., 1.); }`;

const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)), mix = (a, b, k) => a + (b - a)*k, smooth = (x) => { x = clamp(x); return x*x*(3 - 2*x); };

/** Thirteen districts, as wide as the games are big. Every tower fills from the ground up. */
export function build(games, sizes, tall) {
  let seed = 5; const r = () => (seed = seed*16807 % 2147483647)/2147483647, N = games.length, count = new Array(13).fill(0); for (const g of games) count[g]++;
  const ORDER = [12, 5, 3, 10, 1, 7, 0, 9, 8, 4, 6, 2, 11], half = tall ? .315 : .575, GAP = .010, ROWS = tall ? 13 : 10, share = ORDER.map((g, i) => (count[g] + 500)*mix(1.6, .9, smooth(i/5))), all = share.reduce((a, b) => a + b); let s = -half; const span = 2*half - GAP*12, zone = [];
  ORDER.forEach((g, i) => { const w = span*share[i]/all; zone[g] = { a: s, b: s + w, t: [] }; s += w + GAP; });
  const width = Float32Array.from(sizes, (v) => clamp(.15 + .105*(v/2048 - 5), .15, 1.45)), room = Array.from({ length: 13 }, () => 0); for (let i = 0; i < N; i++) room[games[i]] += 2*width[i] + .30;
  for (let y = 0; y < ROWS; y++) { const D = 170 + y*13.5; let x = -half*D; while (x < half*D) { const w = (5 + r()*4.4)*(tall ? .66 : 1), d = 5.5 + r()*3.5, m = (x + w/2)/D; for (const z of zone) if (m > z.a + .002 && m < z.b - .002) { const c = (z.a + z.b)/2, k = (m - c)/(z.b - z.a); z.t.push({ x, y: y*13.5 + r()*3, w, d, want: (.16 + .84*((y + .6)/ROWS)**1.15)*(.42 + .75*Math.exp(-((k/.30)**2)))*(.55 + r()*.8) }); } x += w + (1.3 + r()*2.2)*(tall ? .7 : 1); } }
  const FLOOR = .62, win = new Float32Array(N*6), towers = [];
  zone.forEach((z, g) => {                                  // as high as it takes to give every script of the game its window
    if (!z.t.length) z.t.push({ x: (z.a + z.b)/2*200, y: 30, w: 7, d: 7, want: 1 }); let cap = tall ? 64 : 57; const see = (t) => (Math.abs(t.x) > 12 ? t.d*.8 : 0), tier = (t, h) => Math.max(4, Math.floor(Math.min(cap*(.80 + .2*t.want), t.want*h)/FLOOR)), fit = (h) => z.t.reduce((q, t) => q + tier(t, h)*(t.w*.86 + see(t)*.8), 0); while (fit(400) < room[g]*1.10) cap *= 1.12; let a = 1, b = 400; for (let i = 0; i < 40; i++) { const m = (a + b)/2; if (fit(m) < room[g]*1.10) a = m; else b = m; }
    for (const t of z.t) { t.floors = tier(t, b); t.h = t.floors*FLOOR + .5; t.f = 0; t.sideY = see(t); t.at = -1; t.start = r()*.35*t.w; towers.push(t); }
    z.open = z.t.map((t) => [r()*.7 + t.want*.2, t]).sort((p, q) => p[0] - q[0]).map((p) => p[1]); z.now = z.open.splice(0, Math.max(3, Math.ceil(z.t.length*.34)));
  });
  for (let i = 0; i < N; i++) {
    const z = zone[games[i]], w = width[i]; let t, tries = 0;
    for (;;) {
      if (!z.now.length) { t = z.t[(r()*z.t.length) | 0]; t.over = true; } else { const k = (r()*z.now.length) | 0; t = z.now[k]; if (t.f >= t.floors) { z.now.splice(k, 1); if (z.open.length) z.now.push(z.open.shift()); continue; } }
      if (t.over) { const q = i*6; win[q] = t.x + 1 + r()*(t.w - 2); win[q + 1] = t.y - .06; win[q + 2] = (Math.floor(r()*t.floors) + .5)*FLOOR; win[q + 3] = w; win[q + 4] = r() < .36 ? 0 : 1; win[q + 5] = r(); break; }
      if (t.at < 0) { t.at = t.start; t.face = 0; }
      const len = t.face ? t.d - .5 : t.w - .5; if (t.at + 2*w > len) { if (!t.face && t.sideY) { t.face = 1; t.at = .4 + r()*.8; } else { t.f++; t.at = -1; t.start = (r() < .6 ? 0 : r()*.42*t.w) + .3; } if (++tries < 9) continue; }
      const q = i*6, c = t.at + w, kind = (r() < .36 ? 0 : r() < .90 ? 1 : 2); if (t.face) { win[q] = t.x < 0 ? t.x + t.w + .06 : t.x - .06; win[q + 1] = t.y + c; } else { win[q] = t.x + c; win[q + 1] = t.y - .06; } win[q + 2] = (t.f + .75)*FLOOR; win[q + 3] = w; win[q + 4] = kind + (t.face ? .6 : 0); win[q + 5] = r(); t.at += 2*w + .30; break;
    }
  }
  for (const t of towers) if (!t.over) t.h = Math.max(3, Math.min(t.floors, t.f + (t.at < 0 ? 0 : 1)))*FLOOR + .55;
  return { win, box: Float32Array.from(towers.flatMap((t) => [t.x, t.y, 0, t.w, t.d, t.h])), towers: towers.length };
}

export class City {
  constructor(canvas, tall) { this.c = canvas; this.tall = tall; this.near = [0, 0]; this.fl = 0; this.fx = .3; this.next = 6; this.cam = tall ? new Camera([0, -178, 17], [0, 0, 41], 33, 9/16) : new Camera([0, -178, 17], [0, 0, 26.5], 36, 16/9); this.busy = 0; }
  async load() {
    const g = this.g = context(this.c); if (!g) throw new Error('no WebGL'); const at = (f) => new URL(f, import.meta.url), [bin, img, card] = await Promise.all([fetch(at('city.bin')).then((r) => r.arrayBuffer()), picture(g, at('storm.webp')), picture(g, at('machine.webp'), { mip: true })]), N = this.n = bin.byteLength/3; this.img = img; this.card = card;
    this.games = new Uint8Array(bin, 0, N); this.sizes = new Uint16Array(bin, N, N); const B = build(this.games, this.sizes, this.tall); this.win = B.win; this.boxes = B.towers; const P = (v, f) => program(g, v, f);
    this.P = { box: P(...BOX), win: P(...WINDOW), spark: P(...SPARK), card: P(...CARD), back: P(QUAD, BACK), blur: P(QUAD, BLUR), last: P(QUAD, LAST) }; this.fill = screen(g);
    const buf = (d) => { const b = g.createBuffer(); g.bindBuffer(g.ARRAY_BUFFER, b); g.bufferData(g.ARRAY_BUFFER, d, g.STATIC_DRAW); return b; }, vao = (list) => { const a = g.createVertexArray(); g.bindVertexArray(a); for (const [b, loc, n, stride, off, div] of list) { g.bindBuffer(g.ARRAY_BUFFER, b); g.enableVertexAttribArray(loc); g.vertexAttribPointer(loc, n, g.FLOAT, false, stride, off); g.vertexAttribDivisor(loc, div); } return a; };
    const f = [], face = (p, n) => { for (const i of [0, 1, 2, 0, 2, 3]) f.push(...p[i], ...n); }; face([[0, 0, 0], [1, 0, 0], [1, 0, 1], [0, 0, 1]], [0, -1, 0]); face([[1, 0, 0], [1, 1, 0], [1, 1, 1], [1, 0, 1]], [1, 0, 0]); face([[0, 1, 0], [0, 0, 0], [0, 0, 1], [0, 1, 1]], [-1, 0, 0]); face([[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]], [0, 0, 1]);
    const cube = buf(new Float32Array(f)), box = buf(B.box), quad = buf(new Float32Array([0, 0, 1, 0, 0, 1, 1, 1])), win = buf(B.win), EV = this.every = 11, few = new Float32Array(Math.floor(N/EV)*6); for (let i = 0; i < few.length/6; i++) few.set(B.win.subarray(i*EV*6, i*EV*6 + 6), i*6); const spark = buf(few); this.va = { box: vao([[cube, 0, 3, 24, 0, 0], [cube, 1, 3, 24, 12, 0], [box, 2, 3, 24, 0, 1], [box, 3, 3, 24, 12, 1]]), win: vao([[quad, 0, 2, 0, 0, 0], [win, 1, 4, 24, 0, 1], [win, 2, 2, 24, 16, 1]]), spark: vao([[quad, 0, 2, 0, 0, 0], [spark, 1, 4, 24, 0, 1], [spark, 2, 2, 24, 16, 1]]), quad: vao([[quad, 0, 2, 0, 0, 0]]) }; g.bindVertexArray(null);
    this.c.classList.add('ok'); return this;
  }
  /** Pictures to draw into: one with four samples per point, the rest plain. */
  rooms(W, H) {
    const g = this.g; if (this.W === W && this.H === H) return; this.W = W; this.H = H; const old = this.fb; if (old) for (const f of Object.values(old)) { g.deleteFramebuffer(f.f); if (f.t) g.deleteTexture(f.t); if (f.r) f.r.forEach((x) => g.deleteRenderbuffer(x)); }
    const flat = (w, h, deep) => { const f = g.createFramebuffer(), t = texture(g, { w, h }); g.bindFramebuffer(g.FRAMEBUFFER, f); g.framebufferTexture2D(g.FRAMEBUFFER, g.COLOR_ATTACHMENT0, g.TEXTURE_2D, t, 0); const r = []; if (deep) { const d = g.createRenderbuffer(); g.bindRenderbuffer(g.RENDERBUFFER, d); g.renderbufferStorage(g.RENDERBUFFER, g.DEPTH_COMPONENT24, w, h); g.framebufferRenderbuffer(g.FRAMEBUFFER, g.DEPTH_ATTACHMENT, g.RENDERBUFFER, d); r.push(d); } return { f, t, w, h, r }; };
    const f = g.createFramebuffer(), r = [g.createRenderbuffer(), g.createRenderbuffer()], n = Math.min(4, g.getParameter(g.MAX_SAMPLES)); g.bindFramebuffer(g.FRAMEBUFFER, f); [[g.RGBA8, g.COLOR_ATTACHMENT0], [g.DEPTH_COMPONENT24, g.DEPTH_ATTACHMENT]].forEach(([k, a], i) => { g.bindRenderbuffer(g.RENDERBUFFER, r[i]); g.renderbufferStorageMultisample(g.RENDERBUFFER, n, k, W, H); g.framebufferRenderbuffer(g.FRAMEBUFFER, a, g.RENDERBUFFER, r[i]); });
    const q = (k) => [Math.max(2, Math.round(W/k)), Math.max(2, Math.round(H/k))]; this.fb = { fine: { f, r, w: W, h: H }, sky: flat(W, H), sea: flat(...q(2), true), a1: flat(...q(4)), b1: flat(...q(4)), a2: flat(...q(14)), b2: flat(...q(14)) };
  }
  use(P, all = {}) { const g = this.g; g.useProgram(P.p); for (const [k, v] of Object.entries(all)) { const u = P.u[k]; if (u === undefined) continue; if (typeof v === 'number') g.uniform1f(u, v); else if (v.length === 9) g.uniformMatrix3fv(u, false, v); else g[`uniform${v.length}f`](u, ...v); } return P.u; }
  bind(u, map) { const g = this.g; Object.entries(map).forEach(([k, t], i) => { g.activeTexture(g.TEXTURE0 + i); g.bindTexture(g.TEXTURE_2D, t); g.uniform1i(u[k], i); }); }
  into(f) { const g = this.g; g.bindFramebuffer(g.FRAMEBUFFER, f ? f.f : null); g.viewport(0, 0, f ? f.w : this.W, f ? f.h : this.H); }
  /** now: seconds since the run began (below 0: nothing read yet). */
  draw(now, t, dt) {
    const g = this.g, r = Math.min(1.6, ratio(dt)), W = Math.round(this.c.clientWidth*r), H = Math.round(this.c.clientHeight*r); if (!W) return; if (this.c.width !== W || this.c.height !== H) { this.c.width = W; this.c.height = H; } this.rooms(W, H); const cam = this.cam, k = 1 - Math.exp(-dt*2.2), on = now > 0 && now < TIME + .3 ? 1 : 0; this.busy += (on - this.busy)*(1 - Math.exp(-dt*(on ? 5 : 1.4))); cam.fit(W, H);
    this.pan = this.pan || [0, 0]; this.pan[0] += (this.near[0]*9 - this.pan[0])*k; this.pan[1] += (-this.near[1]*4 - this.pan[1])*k; const go = smooth(clamp(now/TIME)); cam.pos = [this.pan[0] + 7*Math.sin(t*.07), -186 + 12*go, 17 + this.pan[1]*.6 + 1.2*Math.sin(t*.11)]; cam.aim(this.tall ? [this.pan[0]*.25, 0, 41] : [this.pan[0]*.25, 0, 26.5 + this.pan[1]*.1]);
    if (t > this.next) { this.fl = .5 + Math.random()*.4; this.fx = Math.random(); this.next = t + 7 + Math.random()*9; } this.fl *= Math.exp(-dt*6); const lit = clamp(now/TIME), hz = 1 - cam.see(cam.pos[0], 8000, 0)[1], shore = 1 - cam.see(cam.pos[0], -1.5, 0)[1], view = { R: cam.m, C: cam.pos, S: cam.s, t: t % 6000, now, power: lit }, M = this.tall ? [0, 150, 111] : [58, 150, 82 + .8*Math.sin(t*.5)], size = this.tall ? [76, 64.6] : [66, 56.1];
    const city = (mir) => { g.enable(g.DEPTH_TEST); this.use(this.P.box, { ...view, mir }); g.bindVertexArray(this.va.box); g.drawArraysInstanced(g.TRIANGLES, 0, 24, this.boxes); this.use(this.P.win, { ...view, mir }); g.bindVertexArray(this.va.win); g.drawArraysInstanced(g.TRIANGLE_STRIP, 0, 4, this.n); g.disable(g.DEPTH_TEST); };
    this.into(this.fb.fine); g.clearColor(0, 0, 0, 1); g.clear(g.COLOR_BUFFER_BIT | g.DEPTH_BUFFER_BIT); let u = this.use(this.P.back, { hz, t: t % 6000, fl: this.fl, fx: this.fx, sc: this.tall ? .92 : 1, sx: this.tall ? .64 : .5, power: lit*.6, cov: cam.cov }); this.bind(u, { img: this.img }); this.fill();
    g.enable(g.BLEND); g.blendFunc(g.ONE, g.ONE_MINUS_SRC_ALPHA); u = this.use(this.P.card, { ...view, M, size, power: this.busy*(.75 + .25*Math.sin(t*31)*Math.sin(t*17)), fade: 1 }); this.bind(u, { img: this.card }); g.bindVertexArray(this.va.quad); g.drawArrays(g.TRIANGLE_STRIP, 0, 4); g.disable(g.BLEND); city(1);
    if (now > 0 && now < TIME + 3) { g.enable(g.BLEND); g.blendFunc(g.ONE, g.ONE); this.use(this.P.spark, { ...view, M: [M[0], M[1] - 2, M[2] - size[1]*.36], step_: this.every, px: W/H }); g.bindVertexArray(this.va.spark); g.drawArraysInstanced(g.TRIANGLE_STRIP, 0, 4, Math.floor(this.n/this.every)); g.disable(g.BLEND); }
    g.bindFramebuffer(g.READ_FRAMEBUFFER, this.fb.fine.f); g.bindFramebuffer(g.DRAW_FRAMEBUFFER, this.fb.sky.f); g.blitFramebuffer(0, 0, W, H, 0, 0, W, H, g.COLOR_BUFFER_BIT, g.NEAREST);
    this.into(this.fb.sea); g.clearColor(0, 0, 0, 1); g.clear(g.COLOR_BUFFER_BIT | g.DEPTH_BUFFER_BIT); city(-1);
    const blur = (from, a, b, cut, s) => { this.into(a); let q = this.use(this.P.blur, { d: [s/a.w, 0], cut }); this.bind(q, { img: from }); this.fill(); this.into(b); q = this.use(this.P.blur, { d: [0, s/b.h], cut: 0 }); this.bind(q, { img: a.t }); this.fill(); }; blur(this.fb.sky.t, this.fb.a1, this.fb.b1, .40, 1.2); blur(this.fb.b1.t, this.fb.a2, this.fb.b2, 0, 1.5);
    this.into(null); u = this.use(this.P.last, { shore, t: t % 6000, hz }); this.bind(u, { sky: this.fb.sky.t, sea: this.fb.sea.t, b1: this.fb.b1.t, b2: this.fb.b2.t }); this.fill();
  }
  /** The window nearest to a point of the screen (0 to 1), or -1. */
  pick(x, y, W, H, reach = 9) { const c = this.cam, w = this.win; let best = -1, far = 1e9; for (let i = 0; i < this.n; i++) { const q = i*6, [a, b, d] = c.see(w[q], w[q + 1], w[q + 2]), e = Math.hypot((a - x)*W, (b - y)*H); if (e < reach && d + e*3 < far) { far = d + e*3; best = i; } } return best; }
  about(i) { return { size: 2**(this.sizes[i]/2048), at: i/RATE }; }
}
