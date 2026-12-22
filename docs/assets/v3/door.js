// The opening: the rendered machine, with the real bytes of a file flying into it and the real source coming out.
import { QUAD, context, program, texture, picture, ratio, screen, Camera, Glyphs } from './gl.js';
import { INK, marks } from './luau.js';

const PICTURE = `#version 300 es
precision highp float; in vec2 v; out vec4 o; uniform sampler2D img, dep, hot, past; uniform vec2 cov, m; uniform float t, k, fl, fx, hold, w;
float D(vec2 q){ return 4.*pow(300., texture(dep, q).r); }
float h(vec2 p){ p = fract(p*vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x*p.y); }
void main(){
  vec2 u = vec2(v.x - .5, .5 - v.y)*cov + .5, q = u; for (int i = 0; i < 4; i++) q = u + m*(1./D(q) - 1./hold);
  float d = D(q), sky = smoothstep(700., 1100., d); vec3 c = mix(texture(img, q).rgb, texture(past, q).rgb, w) + texture(hot, q).rgb*k;
  c += c*sky*fl*2.4*exp(-abs(q.x - fx)*3.4) + vec3(.02, .12, .06)*sky*fl*exp(-abs(q.x - fx)*4.5); c *= 1. + (fl*.22 + k*.06)*(1. - sky);
  o = vec4(c + (h(v*917. + t) - .5)/220., 1.); }`;

const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)), smooth = (x) => { x = clamp(x); return x*x*(3 - 2*x); }, mix = (a, b, k) => a + (b - a)*k;
const PORT = 10.3, MID = 20, PAIRS = 540, LANES = 7, HEX = [...'0123456789ABCDEF'].map((c) => c.charCodeAt(0));
/** Letters grow as they leave the machine: how far from it the a-th letter stands. */
const size = (s) => mix(.26, 1.02, smooth(s/10)), WAY = [0]; for (let i = 1; i < 640; i++) WAY[i] = WAY[i - 1] + .61*size(WAY[i - 1])/4;
const way = (a) => { const i = a*4 | 0, f = a*4 - i; return i > 636 ? 99 : mix(WAY[i], WAY[i + 1], f); };

export class Door {
  constructor(canvas, video, tall) {
    this.c = canvas; this.v = video; this.tall = tall; this.cam = tall ? new Camera([0, -58, 2.5], [0, 0, 4.1], 43, 9/16) : new Camera([0, -58, 2.5], [0, 0, 9.35], 36, 16/9);
    this.near = [0, 0]; this.flow = 0; this.rush = 0; this.charge = 0; this.want = 0; this.fl = 0; this.fx = .3; this.next = 4;
    let seed = 7; const r = () => (seed = seed*16807 % 2147483647)/2147483647; this.p = Array.from({ length: PAIRS }, () => ({ u: r(), v: .042 + r()*.026, r: .35 + r()*1.9, a: r()*6.283, i: r()*1e6 | 0 }));
    this.lanes = Array.from({ length: LANES }, (_, j) => ({ j: j - (LANES - 1)/2, v: 7.4 + ((j*5) % 4)*.55, list: [], wait: ((j*3) % LANES)*3.2 })); this.turn = 0;
  }
  async load(bytes, source) {
    const g = this.g = context(this.c); if (!g) throw new Error('no WebGL'); this.feed(bytes); this.speak(source); await document.fonts.load('500 64px "Geist Mono"'); const n = this.tall ? 'door-tall' : 'door', at = (f) => new URL(f, import.meta.url);
    this.P = program(g, QUAD, PICTURE); this.fill = screen(g); this.ink = new Glyphs(g, 3000); this.film = [0, 1].map(() => texture(g, { w: 1, h: 1 })); this.w = 0; [this.img, this.dep, this.hot] = await Promise.all([picture(g, at(`${n}.webp`)), picture(g, at(`${n}-z.webp`)), this.tall ? texture(g, { w: 1, h: 1 }) : picture(g, at('door-hot.webp'))]);
    for (let i = 0; i < 260; i++) this.step(.12); this.c.classList.add('ok'); return this;
  }
  feed(bytes) { this.bytes = bytes; }
  /** The lines that come out from now on. What is already in the air flies on. */
  speak(source) { const L = source.replace(/\t/g, '    ').split('\n'), M = marks(source.replace(/\t/g, '    ')); let at = 0; this.lines = []; for (const l of L) { const a = l.search(/\S/); if (a >= 0 && l.trim() !== 'end' && l.trim() !== 'end)') this.lines.push({ s: l.slice(a, a + 64), m: M.slice(at + a, at + a + 64) }); at += l.length + 1; } if (!this.lines.length) this.lines = [{ s: '-- nothing in it', m: 'c'.repeat(16) }]; this.turn = 0; }
  /** Swallow a file: everything runs faster for a moment. */
  gulp() { this.rush = 1; this.charge = 1; this.fl = 1.2; this.fx = .5; }
  step(dt) {
    this.flow += dt*(1 + 9*this.rush); const go = dt*(1 + 5*this.rush);
    for (const l of this.lanes) { l.wait -= go*l.v; for (const x of l.list) x.at += go*l.v; if (l.wait <= 0) { const q = this.lines[this.turn++ % this.lines.length]; l.list.push({ q, at: 0 }); l.wait = q.s.length + 5; } while (l.list.length && l.list[0].at - l.list[0].q.s.length > 70) l.list.shift(); }
  }
  letters() {
    const k = this.ink, B = this.bytes; k.n = 0; const far = this.tall ? -19 : -41, hurry = 1 + this.rush*2.4;
    for (const p of this.p) {
      if (this.tall && p.i % 5 > 1) continue;                // the way in is short on a phone
      const u = (p.u + this.flow*p.v) % 1, e = u**1.55, open = 1 - e, a = smooth(u/.07)*(1 - smooth((u - .985)/.015)); if (a < .01) continue;
      const x = mix(far, -PORT, e), rad = Math.min(.25 + p.r*4.7*open**.62, .75 + open*24), th = p.a - 4.4*e**3, y = rad*Math.cos(th)*1.15, z = MID + rad*Math.sin(th)*.94, s = .50 + .78*open, heat = e**6, b = B[(p.i + (this.flow*p.v + p.u | 0)*7) % B.length];
      const r = mix(.30, .30, heat), g = mix(.72, 2.6, heat), c = mix(.52, .95, heat), A = a*mix(.62, 1, heat); k.put(x - .31*s, y, z, s, HEX[b >> 4], r, g, c, A, .55 + heat*2, hurry); k.put(x + .31*s, y, z, s, HEX[b & 15], r, g, c, A, .55 + heat*2, hurry);
    }
    for (const l of this.lanes) for (const { q, at } of l.list) for (let i = 0; i < q.s.length; i++) {
      const a = at - (q.s.length - 1 - i); if (a <= 0 || q.s[i] === ' ') continue; const s = way(a); if (s > 27) continue;
      const e = smooth(s/10), heat = Math.exp(-s*.42), [r, g, b] = INK[q.m[i]]; k.put(PORT + s, -Math.abs(l.j)*e*1.5, MID + l.j*(.20 + e*1.62), size(s), Math.min(126, q.s.charCodeAt(i)), mix(r, .3, heat), mix(g, 3, heat), mix(b, 1.1, heat), smooth(a/1.2)*.95, .35 + heat*2.2);
    }
    k.send();
  }
  draw(t, dt) {
    const g = this.g, r = ratio(dt), W = Math.round(this.c.clientWidth*r), H = Math.round(this.c.clientHeight*r); if (!W) return; if (this.c.width !== W || this.c.height !== H) { this.c.width = W; this.c.height = H; } g.viewport(0, 0, W, H); const cam = this.cam; cam.fit(W, H);
    this.rush *= Math.exp(-dt*1.5); this.charge += (this.want - this.charge)*(1 - Math.exp(-dt*(this.charge > this.want ? 1.6 : 7))); const q = 1 - Math.exp(-dt*2.6); cam.move[0] += (this.near[0]*1.7 - cam.move[0])*q; cam.move[1] += (-this.near[1]*.75 - cam.move[1])*q;
    if (t > this.next) { this.fl = .55 + Math.random()*.4; this.fx = Math.random(); this.next = t + 6 + Math.random()*9; } this.fl *= Math.exp(-dt*6.5); this.step(dt); this.letters();
    const u = this.P.u, on = this.v && this.v.readyState > 1 && !this.v.paused;
    // the still picture hands over to the film, and the last frame of the film to the first one, in half a second
    if (on) { const at = this.v.currentTime; if (!(at > this.at - 1)) { this.past = this.at ? this.film[0] : this.img; this.film.reverse(); this.w = 1; } this.at = at; } this.w = Math.max(0, this.w - dt*2);
    g.useProgram(this.P.p); g.activeTexture(g.TEXTURE3); g.bindTexture(g.TEXTURE_2D, this.past || this.img); g.activeTexture(g.TEXTURE0); if (on) { g.bindTexture(g.TEXTURE_2D, this.film[0]); g.texImage2D(g.TEXTURE_2D, 0, g.RGB, g.RGB, g.UNSIGNED_BYTE, this.v); } else g.bindTexture(g.TEXTURE_2D, this.img);
    g.activeTexture(g.TEXTURE1); g.bindTexture(g.TEXTURE_2D, this.dep); g.activeTexture(g.TEXTURE2); g.bindTexture(g.TEXTURE_2D, this.hot); g.uniform1i(u.img, 0); g.uniform1i(u.dep, 1); g.uniform1i(u.hot, 2); g.uniform1i(u.past, 3); g.uniform1f(u.w, smooth(this.w));
    g.uniform2f(u.cov, ...cam.cov); g.uniform2f(u.m, cam.move[0], -cam.move[1]*cam.aspect); g.uniform1f(u.hold, cam.hold); g.uniform1f(u.t, t % 97); g.uniform1f(u.k, this.charge); g.uniform1f(u.fl, this.fl); g.uniform1f(u.fx, this.fx); this.fill();
    const hz = 1 - cam.see(0, 4000, 2.5)[1], o = { depth: this.dep, t, hz, W, H }; this.ink.draw(cam, { ...o, mirror: .34 }); this.ink.draw(cam, o);
  }
}
