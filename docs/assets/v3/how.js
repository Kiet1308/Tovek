// What the compiler takes away: one small script, letter by letter, on its way into bytes and back. The reader's scrolling is the clock.
import { QUAD, context, program, picture, ratio, screen, Camera, Glyphs } from './gl.js';
import { INK, marks } from './luau.js';

const SEA = `#version 300 es
precision highp float; in vec2 v; out vec4 o; uniform sampler2D img; uniform vec2 cov, m; uniform float t, fl, fx, lum, bx, bk, hz, ar, top, side;
float h(vec2 p){ p = fract(p*vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x*p.y); }
void main(){
  bool up = v.y > hz; vec2 u = (vec2(v.x, 1. - v.y) - .5)*cov*vec2(.96, 1.) + .5 + m; float w = 0.;
  if (up) u.x += .014*sin(t*.05); else { w = (sin(v.y*430. + t*1.9) + sin(v.y*171. - t*1.2))*.5; u.x += w*.0022; }
  vec3 c = texture(img, u).rgb; c *= up ? lum : lum*.42; c *= 1. - .50*smoothstep(side - .16, side + .06, v.x);
  float far = exp(-abs(v.x - fx)*3.6); c += c*fl*(up ? 3.2 : 1.6)*far + vec3(.02, .13, .07)*fl*far*(up ? 1. : .35);
  if (up) { float d = abs(v.x - bx)*ar, y = 1. - smoothstep(top - .06, top + .16, v.y); c += bk*y*(vec3(.86, 1., .93)*exp(-d*d*420000.) + vec3(.10, .95, .46)*(exp(-d*150.)*.85 + exp(-d*22.)*.28) + vec3(.02, .24, .11)*exp(-d*4.5)); }
  else { float n = 0., q = hz - v.y; for (int i = 0; i < 4; i++) { float f = float(i), row = floor(v.y*(260. - f*50.) + t*(1.1 + f*.4)); float x = (h(vec2(row, f + 3.)) - .5)*(.006 + q*.16), l = .004 + q*.10*h(vec2(row, f + 9.)); n += smoothstep(l, l*.2, abs(v.x - bx + x)*ar)*(.25 + .75*h(vec2(row, f + 17.))); }
    float d = abs(v.x - bx)*ar; c += bk*smoothstep(-.10, hz, v.y)*(vec3(.16, .95, .50)*n*.30 + vec3(.04, .34, .16)*exp(-d*9.)); }
  o = vec4(c + (h(v*917. + t) - .5)/210., 1.); }`;

const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)), mix = (a, b, k) => a + (b - a)*k, smooth = (x) => { x = clamp(x); return x*x*(3 - 2*x); }, ramp = (x, a, b) => clamp((x - a)/(b - a)), ease = (x) => { x = clamp(x); return x*x*x*(x*(6*x - 15) + 10); };
const HEX = [...'0123456789ABCDEF'].map((c) => c.charCodeAt(0)), TONE = [1.05, .86, .74, .66, 1, 1.16], HALO = [.36, .24, .18, .14, .34, .46], SKY = [.62, .50, .42, .36, .30, .86], OWN = { r: [.40, .60, .51], h: [.13, .60, .34] };
const ASH = 0, GROW = 1, SLIDE = 2, ARC = 3, BURST = 4, READ = 5;

export class How {
  constructor(canvas, tall) {
    this.c = canvas; this.tall = tall; this.near = [0, 0]; this.fl = 0; this.fx = .6; this.next = 5; this.was = 0; this.per = tall ? 18 : 28; this.LH = tall ? 1.42 : 1.5;
    this.cam = tall ? new Camera([0, -58, 2.5], [0, 0, 4.1], 43, 9/16) : new Camera([0, -58, 2.5], [0, 0, 14], 36, 16/9);
    let seed = 11; this.rnd = () => (seed = seed*16807 % 2147483647)/2147483647; this.dust = Array.from({ length: tall ? 90 : 170 }, () => Array.from({ length: 6 }, this.rnd));
  }
  async load() {
    const g = this.g = context(this.c); if (!g) throw new Error('no WebGL'); const at = (f) => new URL(f, import.meta.url); await document.fonts.load('500 64px "Geist Mono"');
    const [data, img] = await Promise.all([fetch(at('how.json')).then((r) => r.json()), picture(g, at(this.tall ? 'storm-tall.webp' : 'storm.webp'))]); this.img = img; this.P = program(g, QUAD, SEA); this.fill = screen(g); this.ink = new Glyphs(g, 3600);
    this.state = data.text.map((s, k) => k === 4 ? this.dump(s) : this.cells(s, k)); this.step = data.step.map((p, k) => this.plan(p, k)); this.c.classList.add('ok'); return this;
  }
  cells(s, k) {
    const L = s.split('\n'), m = marks(s), r = { x: [], y: [], c: [], ink: [], row: [], rows: L.length }; let at = 0;
    L.forEach((l, y) => { for (let x = 0; x < l.length; x++) if (l[x] !== ' ') { r.x.push(x*.6); r.row.push(y); r.y.push((L.length - 1 - y)*this.LH); r.c.push(Math.min(126, l.charCodeAt(x))); const name = k && k < 4 && /\w/.test(l[x]) && /\br\d$/.test(l.slice(0, x + (/\d/.test(l[x + 1] || '') && l[x] === 'r' ? 2 : 1))); r.ink.push(name ? OWN.r : INK[m[at + x]]); } at += l.length + 1; });
    return r;
  }
  dump(s) { const n = s.length, rows = Math.ceil(n/2/this.per), lh = this.tall ? 1 : this.LH, r = { x: [], y: [], c: [], ink: [], row: [], rows }; for (let i = 0; i < n; i++) { const p = i >> 1, y = Math.floor(p/this.per); r.x.push(((p % this.per)*3 + (i & 1))*.6); r.row.push(y); r.y.push((rows - 1 - y)*lh); r.c.push(s.charCodeAt(i)); r.ink.push(OWN.h); } return r; }
  /** When every letter leaves, how long it takes, and in what way. */
  plan(p, k) {
    const A = this.state[k], B = this.state[k + 1], n = p.length/2, S = { n, a: [], b: [], s: [], d: [], f: [], r: [], q: [], one: [], sole: [] }, from = new Set(), to = new Set(), wide = (this.tall ? 54 : 83)*.6;
    for (let e = 0; e < n; e++) {
      const i = p[e*2], j = p[e*2 + 1], r = this.rnd(), q = this.rnd(); let s = .4, d = .36, f = SLIDE;
      if (k === 0) { if (j < 0) { f = ASH; s = .02 + .30*A.x[i]/32 + .05*r + A.row[i]*.004; d = .34; } else if (i < 0) { f = GROW; s = .50 + .14*r; d = .2; } else if (A.row[i] === 2) { f = ARC; s = .16 + .16*r; d = .42; } else { s = .46 + .10*B.row[j]/B.rows; } }
      else if (k < 3) { const [y0, y1] = k === 1 ? [15, 23] : [25, 27], in_ = j >= 0 && B.row[j] >= y0 && B.row[j] <= y1; if (i < 0) { f = GROW; s = .66 + .1*r; d = .2; } else if (j < 0) { f = ASH; s = .10 + .2*r; d = .3; } else if (in_) { f = ARC; s = .22 + .26*B.x[j]/wide + .055*(B.row[j] - y0) + .05*r; d = .36; } else { s = .04; d = .34; } }
      else if (k === 3) { f = BURST; s = .10 + .30*r*r + .10*(1 - B.row[j]/B.rows); d = .42; }
      else if (i < 0) { f = GROW; s = .86 + .10*(B.x[j]/wide); d = .05; } else { f = READ; d = .17; s = .05 + .70*(mix(A.x[i], B.x[j], .55) + 1)/(wide + 2); }
      S.a.push(i); S.b.push(j); S.s.push(s); S.d.push(d); S.f.push(f); S.r.push(r); S.q.push(q); S.one.push(i < 0 || !from.has(i)); S.sole.push(j < 0 || !to.has(j)); from.add(i); to.add(j);
    }
    return S;
  }
  /** Where the text stands: on the water, to the right of the words (above them on a phone). */
  size(W, H) {
    const cam = this.cam; cam.fit(W, H); const z = (y) => { let a = -30, b = 60; for (let i = 0; i < 40; i++) { const m = (a + b)/2; if (cam.see(0, 0, m)[1] > y) a = m; else b = m; } return a; }, bot = Math.max(1, z(this.tall ? .60 : .955)), hi = z((this.tall ? 74 : 92)/this.c.clientHeight), mid = (bot + hi)/2, unit = cam.see(1, 0, mid)[0] - .5;
    const [l, r, cols] = this.tall ? [.055, .985, 54] : [.415, .965, 83]; this.em = Math.min((hi - bot)/(29*this.LH), (r - l)/unit/(cols*.6)); this.x0 = (l - .5)/unit; this.z0 = bot + this.em*.4; this.xc = cols*.3; this.wide = cols*.6; this.high = bot + 29*this.LH*this.em;
  }
  /** u: which text, 0 to 5, and how far on the way to the next one. */
  draw(u, t, dt) {
    const g = this.g, R = ratio(dt), W = Math.round(this.c.clientWidth*R), H = Math.round(this.c.clientHeight*R); if (!W) return; if (this.c.width !== W || this.c.height !== H) { this.c.width = W; this.c.height = H; } g.viewport(0, 0, W, H); this.size(W, H); const cam = this.cam, ink = this.ink; ink.n = 0;
    const k = Math.min(4, Math.floor(u)), q = clamp(u - k), S = this.step[k], A = this.state[k], B = this.state[k + 1], sl = 1 - Math.exp(-dt*2.6); cam.move[0] += (this.near[0]*1.5 - cam.move[0])*sl; cam.move[1] += (-this.near[1]*.6 - cam.move[1])*sl;
    const yaw = mix(.17, -.13, u/5) + .012*Math.sin(t*.31), co = Math.cos(yaw), si = Math.sin(yaw), em = this.em, lift = .10*Math.sin(t*.7), xc = this.xc, blade = k === 4 ? mix(-1.5, this.wide + 1.5, ramp(q, .03, .84)) : -99, lit = k === 4 ? smooth(ramp(q, 0, .07))*(1 - smooth(ramp(q, .80, .92))) : 0;
    const put = (x, z, y, size, code, c, br, a, glow) => { const X = (x - xc)*co; ink.put(this.x0 + (X + xc)*em, (x - xc)*si*em + y, this.z0 + z*em + lift, size*em, code, c[0]*br, c[1]*br, c[2]*br, a, glow); };
    const tone = mix(TONE[k], TONE[k + 1], ease(q)), mixc = [0, 0, 0], blend = (a, b, e) => { for (let i = 0; i < 3; i++) mixc[i] = mix(a[i], b[i], e); return mixc; }, AM = [1.6, .72, .22], HOT = [.80, 1.75, 1.15], halo = mix(HALO[k], HALO[k + 1], ease(q));
    for (let n = 0; n < S.n; n++) {
      const i = S.a[n], j = S.b[n], r = S.r[n], w = S.q[n], e0 = clamp((q - S.s[n])/S.d[n]), f = S.f[n];
      if (f === ASH) { if (e0 >= 1) continue; const b = Math.min(1, e0*5), fade = 1 - smooth(e0*1.1 - .1), go = e0*e0; put(A.x[i] + go*(9 + 26*r), A.y[i] + go*(2 + 9*w) + Math.sin(e0*5 + r*9)*.5*e0, -go*16*r, 1 - .45*e0, A.c[i], blend(blend(A.ink[i], AM, b).slice(), OWN.r, smooth(e0*1.7 - .5)), tone, fade, halo + 1.6*Math.exp(-(((e0 - .16)/.12)**2))); continue; }
      if (f === GROW) { if (e0 <= 0) continue; const e = ease(e0); put(B.x[j], B.y[j], -(1 - e)*3, mix(1.7, 1, e), B.c[j], B.ink[j], tone*mix(1.8, 1, e), smooth(e0*1.8), halo + 1.4*(1 - e)); continue; }
      const e = f === READ ? smooth(e0) : ease(e0); if (e >= 1 && !S.sole[n]) continue; let a = 1; if (!S.one[n]) { if (e <= 0) continue; a *= ramp(e, 0, .06); } if (!S.sole[n]) a *= 1 - ramp(e, .86, 1);
      let x = mix(A.x[i], B.x[j], e), z = mix(A.y[i], B.y[j], e), y = 0, sz = 1, c = A.c[i], br = tone, gl = halo; const up = Math.sin(Math.PI*e);
      if (f === SLIDE) { c = e > .5 ? B.c[j] : c; blend(A.ink[i], B.ink[j], e); }
      else if (f === ARC) { y = -up*(7 + 7*r); z += up*(1.2 + 2.2*w); x += up*(w - .5)*1.4; c = e > .55 ? B.c[j] : c; blend(blend(A.ink[i], HOT, up*.75).slice(), B.ink[j], e); gl += up*1.1; }
      else if (f === BURST) {
        const sh = (1 - e)*smooth(q/.09)*.16*(1 - smooth((q - .5)/.3)); x += sh*Math.sin(t*61 + n*1.7) + up*(r - .5)*15; z += sh*Math.cos(t*53 + n*2.3) + up*(w - .5)*13; y = -up*(4 + 24*((r*7 + w*3) % 1)); c = e < .30 ? c : e > .82 ? B.c[j] : HEX[(Math.floor(e*13) + n*7) & 15];
        blend(blend(A.ink[i], HOT, up*.55).slice(), B.ink[j], smooth(e*1.3 - .3)); gl += up*.8; if (e >= 1) { const tw = Math.sin(t*(.7 + r*1.7) + w*40); br *= .72 + .28*tw + (tw > .985 ? 1.6 : 0); }
      } else {                                              // the light passes, and what it touches turns back into source
        const bx = mix(A.x[i], B.x[j], .55), near = lit*Math.exp(-(((bx - blade)/3.2)**2)); y = -up*(3 + 9*r); z += up*(w - .5)*5; x += up*1.6; c = e > .5 ? B.c[j] : c; const heat = Math.max(up*.9, e0 > 0 ? Math.exp(-ramp(q - S.s[n] - S.d[n]*.6, 0, .11)*4)*(q < .985 ? 1 : 1 - ramp(q, .985, 1)) : near); blend(A.ink[i], B.ink[j], smooth(e*1.4 - .4)); for (let v = 0; v < 3; v++) mixc[v] += HOT[v]*heat*.42; gl += heat*.55;
        if (e <= 0) { const tw = Math.sin(t*(.7 + r*1.7) + w*40); br *= .72 + .28*tw + near*.6; }
      }
      put(x, z, y, sz, c, mixc, br, a, gl);
    }
    const wind = t*1.4 + u*30; for (const [a, b, c, d, e, f] of this.dust) { const y = mix(-26, 95, b*b), far = 58 + y, X = (((a*2.4 + wind*(.010 + .012*c)) % 1.0) - .5)*far*1.25, z = 1 + d*far*.55 + Math.sin(t*.5 + e*9)*.5; ink.put(X, y, z, .16 + .24*f, 46 + (f > .55 ? 2 + (e*9 | 0) : 0), .30, .95, .60, (.10 + .34*c)*smooth(far/26), .5); }
    if (k === 3 && this.was < 3.06 && u >= 3.06) { this.fl = 1.7; this.fx = this.tall ? .5 : .68; } this.was = u; if (t > this.next) { this.fl = Math.max(this.fl, .35 + Math.random()*.35); this.fx = Math.random(); this.next = t + 7 + Math.random()*10; } this.fl *= Math.exp(-dt*5.2);
    ink.send(); const P = this.P.u, hz = 1 - cam.see(0, 4000, 2.5)[1], see = cam.see(this.x0 + ((blade - xc)*co + xc)*em, (blade - xc)*si*em, this.z0 + 12*em); g.useProgram(this.P.p); g.activeTexture(g.TEXTURE0); g.bindTexture(g.TEXTURE_2D, this.img); g.uniform1i(P.img, 0);
    g.uniform2f(P.cov, ...cam.cov); g.uniform2f(P.m, cam.move[0]*.0009, 0); g.uniform1f(P.t, t % 251); g.uniform1f(P.fl, this.fl); g.uniform1f(P.fx, this.fx); g.uniform1f(P.lum, mix(SKY[k], SKY[k + 1], ease(q)) + lit*.10); g.uniform1f(P.bx, see[0]); g.uniform1f(P.bk, lit); g.uniform1f(P.hz, hz); g.uniform1f(P.ar, W/H); g.uniform1f(P.top, 1 - cam.see(0, 0, this.high)[1]); g.uniform1f(P.side, this.tall ? -.5 : .40); this.fill();
    ink.draw(cam, { mirror: this.tall ? .30 : .95, t, hz, W, H }); ink.draw(cam, { t, hz, W, H });
  }
}

// ---- the clock: rest, move, rest, move ...
const REST = [.50, .42, .40, .40, .52, 1.05], MOVE = [1, 1, .85, 1.05, 1.35], ALL = [...REST, ...MOVE].reduce((a, b) => a + b);
/** From 0 to 1 down the section -> which text, and how far to the next one. */
export function clock(p) { let x = p*ALL; for (let k = 0; k < 5; k++) { if (x < REST[k]) return k; x -= REST[k]; if (x < MOVE[k]) return k + x/MOVE[k]; x -= MOVE[k]; } return 5; }
