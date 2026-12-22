// The page is a film: three scenes play as you scroll, everything else reacts to being looked at.
import { $, $$, moving, clamp, lerp, smooth, ramp, bump, show, walk, dots, playScenes, seen } from './reel.js';

// ---- the opening picture, alive: depth when the pointer moves, drifting mist, lightning, windows, ripples
class Live {
  constructor(canvas) {
    const g = this.g = canvas.getContext('webgl2', { alpha: false, antialias: false, powerPreference: 'low-power' }); this.c = canvas; if (!g) return;
    const vs = `#version 300 es
in vec2 p; out vec2 v; void main(){ v = p*.5 + .5; gl_Position = vec4(p, 0., 1.); }`;
    const fs = `#version 300 es
precision highp float; in vec2 v; out vec4 o; uniform sampler2D img, dep; uniform vec2 cov, m; uniform float t, fl, fx, go;
float h(vec2 p){ p = fract(p*vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x*p.y); }
float n(vec2 p){ vec2 i = floor(p), f = fract(p); f = f*f*(3. - 2.*f); return mix(mix(h(i), h(i + vec2(1, 0)), f.x), mix(h(i + vec2(0, 1)), h(i + 1.), f.x), f.y); }
float fb(vec2 p){ float a = .5, s = 0.; for(int i = 0; i < 5; i++){ s += a*n(p); p = mat2(1.6, 1.2, -1.2, 1.6)*p; a *= .5; } return s; }
float D(vec2 q){ return 4.*pow(300., texture(dep, q).r); }
void main(){
  vec2 u = vec2(v.x - .5, .5 - v.y)*cov + .5, q = u; for(int i = 0; i < 5; i++) q = u + m*(6./D(q) - .10);
  float d = D(q), hz = .685, road = smoothstep(hz + .012, hz + .08, q.y)*step(d, 300.); q.x += (n(vec2(q.x*46., q.y*170. - t*1.1)) - .5)*.0034*road;
  vec3 c = texture(img, q).rgb; c = pow(c, vec3(2.2)); float b = max(c.r, max(c.g, c.b));
  float s = t*.34, k = floor(s), w = mix(n(q*vec2(52., 74.) + k*7.3), n(q*vec2(52., 74.) + k*7.3 + 7.3), smoothstep(.72, 1., s - k)); c *= mix(1., .24, smoothstep(.70, .78, w)*smoothstep(.22, .42, b)*step(18., d)*step(d, 900.)*step(q.y, .645)*step(.12, q.y)*step(.165, abs(q.x - .475)));   // lines of code go dark and come back: not on the road, not on the machine
  float x = (q.x - .5)*1.44*d, y = 1.1 + (hz - q.y)*.81*d; float mist = fb(vec2(x*.018 + t*.05, d*.013 - t*.035) + y*.012); mist = smoothstep(.32, .86, mist); c += vec3(.018, .125, .066)*mist*smoothstep(12., 190., d)*exp(-max(y, 0.)/34.)*step(d, 1000.)*1.25;
  float sky = smoothstep(800., 1050., d); c += c*sky*fl*3.2*exp(-abs(q.x - fx)*3.2); c += vec3(.02, .10, .055)*sky*fl*exp(-abs(q.x - fx)*4.)*fb(q*7. + 3.); c *= 1. + fl*.30*(1. - sky);
  o = vec4(pow(c, vec3(1./2.2)), 1.); o.rgb += (h(v*917. + t) - .5)/200.; }`;
    const sh = (k, s) => { const x = g.createShader(k); g.shaderSource(x, s); g.compileShader(x); if (!g.getShaderParameter(x, g.COMPILE_STATUS)) throw g.getShaderInfoLog(x); return x; };
    const P = this.P = g.createProgram(); g.attachShader(P, sh(g.VERTEX_SHADER, vs)); g.attachShader(P, sh(g.FRAGMENT_SHADER, fs)); g.linkProgram(P); g.useProgram(P); g.bindBuffer(g.ARRAY_BUFFER, g.createBuffer()); g.bufferData(g.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), g.STATIC_DRAW); g.enableVertexAttribArray(0); g.bindAttribLocation(P, 0, 'p'); g.vertexAttribPointer(g.getAttribLocation(P, 'p'), 2, g.FLOAT, false, 0, 0);
    this.u = {}; for (const k of ['cov', 'm', 't', 'fl', 'fx', 'img', 'dep']) this.u[k] = g.getUniformLocation(P, k); this.mx = this.my = this.tx = this.ty = 0; this.fl = 0; this.next = 2.6; this.fx = .8;
    addEventListener('pointermove', e => { this.tx = (e.clientX/innerWidth - .5)*2; this.ty = (e.clientY/innerHeight - .5)*2; }, { passive: true });
    Promise.all([this.tex(0, 'art/hero.webp', g.RGB), this.tex(1, 'art/hero-z.webp', g.RGB)]).then(() => { this.ready = true; }).catch(() => {});
  }
  async tex(i, url, f) { const g = this.g, b = await createImageBitmap(await (await fetch(url)).blob(), { colorSpaceConversion: 'none' }); g.activeTexture(g.TEXTURE0 + i); g.bindTexture(g.TEXTURE_2D, g.createTexture()); g.texImage2D(g.TEXTURE_2D, 0, f, f, g.UNSIGNED_BYTE, b); for (const [k, v] of [[g.TEXTURE_WRAP_S, g.CLAMP_TO_EDGE], [g.TEXTURE_WRAP_T, g.CLAMP_TO_EDGE], [g.TEXTURE_MIN_FILTER, g.LINEAR], [g.TEXTURE_MAG_FILTER, g.LINEAR]]) g.texParameteri(g.TEXTURE_2D, k, v); }
  draw(t, dt, calm) {
    const g = this.g; if (!this.ready) return; const r = Math.min(devicePixelRatio, 1.5), W = Math.round(this.c.clientWidth*r), H = Math.round(this.c.clientHeight*r); if (this.c.width !== W || this.c.height !== H) { this.c.width = W; this.c.height = H; g.viewport(0, 0, W, H); }
    const k = 1 - Math.exp(-dt*3.2); this.mx += (this.tx*calm - this.mx)*k; this.my += (this.ty*calm - this.my)*k;
    if (t > this.next) { this.fl = .7 + Math.random()*.5; this.fx = .12 + Math.random()*.8; this.again = Math.random() < .6 ? t + .09 + Math.random()*.08 : 0; this.next = t + 5 + Math.random()*8; } if (this.again && t > this.again) { this.fl += .8; this.again = 0; } this.fl *= Math.exp(-dt*7.5);
    const a = W/H, A = 16/9; g.uniform2f(this.u.cov, a > A ? 1 : a/A, a > A ? A/a : 1); g.uniform2f(this.u.m, this.mx*.011, this.my*.007); g.uniform1f(this.u.t, t); g.uniform1f(this.u.fl, this.fl*calm); g.uniform1f(this.u.fx, this.fx); g.uniform1i(this.u.img, 0); g.uniform1i(this.u.dep, 1); g.drawArrays(g.TRIANGLES, 0, 3); this.c.classList.add('ok');
  }
}

const E8 = 60/141/2, bar = (b, e = 0) => b*8*E8 + e*E8;

const plays = {
  flight(S) {                                           // behind the car, over the road, up to the glass
    const hero = $('.hero', S.el), says = $$('.say', S.el), live = $('.live', S.el); let L; try { if (!matchMedia('(max-aspect-ratio: 4/5)').matches) L = new Live(live); } catch { L = null; }
    return (p, t, dt) => {
      const rest = 1 - smooth(ramp(p, .012, .05)); if (L && L.ready) { live.style.opacity = rest; if (rest > 0) L.draw(t, dt, rest); }
      const k = 1 - smooth(ramp(p, .03, .12)); hero.style.opacity = k; hero.style.visibility = k > .01 ? 'visible' : 'hidden'; hero.style.transform = `translateY(${-(1 - k)*46}px)`;
      for (const s of says) show(s, bump(p, +s.dataset.in, +s.dataset.out)); $('.bar').classList.toggle('on', p > .05); $('.bar').classList.toggle('over', p < .999); return ramp(p, .03, .97)*149;
    };
  },
  chairs(S) {                                           // the camera walks along the backs and stops at each
    const li = $$('.roles li', S.el), title = $('.title', S.el), n = li.length, W = { n, IN: 34, STEP: 16, last: 165 }, at = dots(S, li, i => .10 + .85/n*(i + .72));
    return p => { const { q, f } = walk(p, W); li.forEach((x, j) => show(x, bump(q, j + .34, j + (j === n - 1 ? 1.35 : 1.10), .16))); title.style.opacity = 1 - smooth(ramp(p, .92, .98)); at(q > .3 ? Math.round(clamp(q - .5, 0, n - 1)) : -1); return f; };
  },
  story(S) {                                            // the film's own shot of the core; each act rests on one part
    const li = $$('.acts li', S.el), intro = $('.intro', S.el), fine = $('.fine', S.el), hold = [bar(41, 4), bar(42, 4), bar(43, 4), bar(44, 4), bar(46), bar(47), bar(48)], A = bar(40, 2), B = bar(48), P = [0, .13, .275, .42, .565, .71, .82, 1];
    return p => {
      let i = P.findIndex((x, j) => p < P[j + 1]); if (i < 0) i = 6; const f = clamp((p - P[i])/(P[i + 1] - P[i])), t0 = i ? hold[i - 1] : A, t1 = hold[i]; const mv = Math.min(3.2*E8, (t1 - t0)*.6), t = !i ? lerp(t0, t1, f) : i === 6 ? lerp(t0, t1 - .1, f*.55) : f < .42 ? t0 + mv*(f/.42) : lerp(t0 + mv, t1, (f - .42)/.58);
      show(intro, 1 - smooth(ramp(p, .085, .125)), -20); li.forEach((x, j) => show(x, bump(p, P[j + 1] + .035, P[j + 2] + .012, .028))); show(fine, smooth(ramp(p, .865, .90))); return (t - A)/(B - A)*151;
    };
  },
  after(S) { const c = $$('.card', S.el), n = c.length; return p => { const q = ramp(p, .07, .985)*n; c.forEach((x, i) => { const k = i === n - 1 ? smooth(ramp(q, i + .12, i + .42)) : bump(q, i + .10, i + .98, .26); show(x, k, 0); x.style.transform = `scale(${1 + .05*(q - i - .5)})`; }); }; }
};

if (moving) { $$('.hero .kick, .hero h1, .hero .tag').forEach(x => x.classList.add('lit')); playScenes(plays); }

// ---- the film
const reel = $('#reel'), start = $('.start'); reel.controls = false; start.onclick = () => { $('.screen').classList.add('playing'); reel.controls = true; reel.play().catch(() => {}); };
reel.addEventListener('ended', () => { $('.screen').classList.remove('playing'); reel.controls = false; reel.load(); });
// a browser that says it plays AV1 and then cannot goes on with the H.264 file at the same second
reel.addEventListener('error', () => { if (reel.src) return; const at = reel.currentTime; reel.src = 'film-h264.mp4'; reel.currentTime = at; reel.play().catch(() => {}); });
$$('a[href="#film"].play').forEach(a => a.addEventListener('click', () => start.click()));

// ---- the blade
const blade = $('.blade'), bi = $('input', blade); let touched = false; const cut = v => blade.style.setProperty('--x', v + '%'); bi.oninput = () => { touched = true; cut(bi.value); };
blade.addEventListener('pointermove', e => { if (e.pointerType === 'mouse' && !e.buttons) { touched = true; const r = blade.getBoundingClientRect(); bi.value = (e.clientX - r.left)/r.width*100; cut(bi.value); } });
if (moving) { cut(4); seen(blade, () => { const t0 = performance.now(), go = n => { if (touched) return; const u = clamp((n - t0)/2600), v = 4 + 66*(1 - (1 - u)**3); bi.value = v; cut(v); if (u < 1) requestAnimationFrame(go); }; requestAnimationFrame(go); }); }

// ---- the race, in real time: a bar is as long as the time spent so far
const race = $('#race'), [a2, a3] = $$('.lane', race); let run = 0;
const lap = () => { const id = ++run, t0 = performance.now(); a3.classList.remove('done'); const go = n => { if (id !== run) return; const e = (n - t0)/1000 - .5; for (const [l, T, d] of [[a2, 3.69, 2], [a3, .073, 3]]) { const x = clamp(e, 0, T); $('i', l).style.setProperty('--k', x/3.69); $('output', l).textContent = x.toFixed(d) + ' s'; if (x === T) l.classList.add('done'); } if (e < 3.7) requestAnimationFrame(go); }; requestAnimationFrame(go); };
$('button', race).onclick = lap; if (moving) seen(race, lap, .6);
seen($('.bars'), () => $('.bars').classList.add('in'), .3);

// ---- two releases side by side
const panes = $('.panes'), notes = $$('.notes button'); const mark = n => { if (n) panes.dataset.on = n; else delete panes.dataset.on; notes.forEach(b => b.setAttribute('aria-pressed', b.dataset.n === n)); if (n) $$('.pane pre').forEach(p => { const l = $(`[data-m="${n}"]`, p); if (l && p.scrollHeight > p.clientHeight + 4) p.scrollTo({ top: l.offsetTop - p.offsetTop - 60, behavior: 'smooth' }); }); };
notes.forEach(b => { b.setAttribute('aria-pressed', false); b.onclick = () => mark(panes.dataset.on === b.dataset.n ? '' : b.dataset.n); b.onpointerenter = e => { if (e.pointerType === 'mouse') mark(b.dataset.n); }; }); $('.notes').addEventListener('pointerleave', () => mark(''));

// ---- roll the credits: the page scrolls by itself until somebody touches it
const roll = $('#roll'); let rolling = 0; const halt = () => { rolling = 0; roll.textContent = 'Roll the credits'; };
roll.onclick = () => { if (rolling) return halt(); rolling = 1; roll.textContent = 'Stop'; let y = scrollY, l = performance.now(); const go = n => { if (!rolling) return; y += (n - l)*.085; l = n; scrollTo({ top: y, behavior: 'instant' }); if (y < document.documentElement.scrollHeight - innerHeight - 2) requestAnimationFrame(go); else halt(); }; requestAnimationFrame(go); };
for (const e of ['wheel', 'touchstart', 'keydown']) addEventListener(e, () => rolling && halt(), { passive: true });
