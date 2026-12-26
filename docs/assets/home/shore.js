// The shore of the home page: a sea that moves, and words of light pressed into its wet sand. A wave can take them and leave others.
//   const s = new Shore(box, { live, scene, before }); await s.ready; s.write(lines); await s.wash(lines); await s.clear(); s.wait(true); s.dark(k); s.box, s.person, s.sun; s.above(y); s.fit(); s.remove()
// lines: arrays of [text, kind]; kind: 'k' word of the language, 's' string, 'n' number, 'c' comment, 'f' function, '' the rest
// scene: '' this shore, 'dawn-' the same place in the morning, a picture without a clip (home/art/dawn.py). before: gives a promise; the clip is asked for when it is kept
// How it is made: a picture; over it, from the head of the person down, a canvas. A clip (home/art/clip.py) holds the calm sea and, behind it, the wave; each of its pictures has under the sea four small grey ones
// that say for every place: how much light of the sand comes through the water, how much foam lies there, and by how much the water bends the view, in columns and in rows.
const HERE = new URL('./shore/', import.meta.url).href, FONT = new URL('../../changelog/v3/fonts/geistmono.woff2', import.meta.url).href;
const FACE = '"Geist Mono", ui-monospace, Menlo, Consolas, monospace', EM = 40, LINE = 52, CH = 24, BASE = 40.2, PAD = [84, 130];      // the page of words in px: one em, a line, a letter, the base line
const INK = { k: '#1ff08e', s: '#ff7430', n: '#ff8f38', c: '#a98cf0', f: '#ffcf7a', '': '#ffb443' };
/* places in the picture are shares of its width and height, 0 0 is the upper left corner
   at: the point every crop keeps; quad: corners of the page of words (upper left, upper right, lower right, lower left); person with his mirror image: x y w h; sun: x y r (r of the width); horizon: y of it
   clip: loop: seconds of the calm sea, after them the wave begins; big: name and width of a larger one for large and dense screens; w h the whole frame in px (all places are shares of it), pic the lines of the sea (it begins at top), mat: x y w h of the place the four grey pictures show, tiles: where they lie in the frame (light, foam, columns, rows)
   front: seconds after the wave began, line behind which everything is foam; read: when the new words can be read; wade: where the water ends (y) and the person stands (x) */
export const FORMS = {
  wide: { w: 1920, h: 1080, files: [1280, 1920, 2560], at: [.20, .64], rows: 8, cols: 42, quad: [[.152, .697], [.462, .691], [.486, .912], [.082, .928]], person: [.616, .415, .052, .385], sun: [.5, .3459, .0071], horizon: .461, top: 1 - 688 / 1080, wade: [.665, .641],
    clip: { loop: 12, big: 2400, w: 1920, h: 1008, pic: 688, mat: [.065, .630, .435, .315], tiles: [[0, 688, 864, 320], [864, 688, 432, 160], [864, 848, 432, 160], [1296, 688, 432, 160]], front: [[.18, -.2], [.28, .5], [.38, 1], [.48, 1.7], [.58, 2.9], [.68, 4.4], [.78, 6.6], [.88, 9.4]], read: 1.6 } },
  tall: { w: 1080, h: 1920, files: [720, 1080, 1440], at: [.5, .72], rows: 7, cols: 32, quad: [[.140, .612], [.860, .612], [.905, .790], [.095, .790]], person: [.652, .408, .108, .272], sun: [.37, .3684, .0117], horizon: .44, top: 1 - 960 / 1536, wade: [.590, .705],
    clip: { loop: 12, w: 864, h: 1312, pic: 960, mat: [.070, .545, .860, .265], tiles: [[0, 960, 864, 256], [0, 1216, 288, 96], [288, 1216, 288, 96], [576, 1216, 288, 96]], front: [[.2, -.4], [.3, .2], [.4, .7], [.5, 1.5], [.6, 2.8], [.7, 4.8], [.8, 8.2]], read: 1.6 } },
  'dawn-wide': { w: 1920, h: 1080, files: [1280, 1920, 2560], at: [.47, .34], rows: 8, cols: 42, quad: [[.200, .560], [.467, .555], [.488, .745], [.140, .759]], person: [.616, .305, .062, .40], sun: [.80, .200, .0071], horizon: .356, top: .5, wade: [.56, .641] },
  'dawn-tall': { w: 1080, h: 1920, files: [720, 1080, 1440], at: [.5, .30], rows: 7, cols: 32, quad: [[.140, .500], [.828, .500], [.868, .656], [.100, .656]], person: [.652, .308, .124, .272], sun: [.82, .250, .0117], horizon: .34, top: .45, wade: [.49, .705] }
};
const css = (e, s) => (Object.assign(e.style, s), e), make = (n, s, p) => { const e = css(document.createElement(n), s); p?.append(e); return e; };
const ALL = { position: 'absolute', left: '0', top: '0', width: '100%', height: '100%' }, clamp = x => Math.min(1, Math.max(0, x)), ease = x => (x = clamp(x), x * x * (3 - 2 * x));
let face;

// the unit square -> four corners, as nine numbers
function plane([[ax, ay], [bx, by], [cx, cy], [dx, dy]]) {
  const p = ax - bx + cx - dx, q = ay - by + cy - dy, r = bx - cx, s = dx - cx, t = by - cy, u = dy - cy, k = r * u - s * t, g = (p * u - s * q) / k, h = (r * q - p * t) / k;
  return [bx - ax + g * bx, dx - ax + h * dx, ax, by - ay + g * by, dy - ay + h * dy, ay, g, h, 1];
}
const invert = ([a, b, c, d, e, f, g, h, i]) => { const A = e * i - f * h, B = f * g - d * i, C = d * h - e * g, k = 1 / (a * A + b * B + c * C); return [A, c * h - b * i, b * f - c * e, B, a * i - c * g, c * d - a * f, C, b * g - a * h, a * e - b * d].map(v => v * k); };

export class Shore {
  constructor(el, { live = false, scene = '', before = async () => {} } = {}) {
    Object.assign(this, { el, scene, before, lines: [] });
    if (getComputedStyle(el).position === 'static') el.style.position = 'relative';
    this.root = make('div', { ...ALL, overflow: 'hidden', background: '#0a0612', contain: 'strict' }, el); this.root.setAttribute('aria-hidden', 'true');
    this.img = make('img', { ...ALL, objectFit: 'cover' }, this.root); this.img.alt = ''; this.img.decoding = 'async';
    this.words = make('div', { position: 'absolute', left: '0', top: '0', transformOrigin: '0 0', font: `600 ${EM}px/${LINE}px ${FACE}`, fontVariantLigatures: 'none', whiteSpace: 'pre', direction: 'ltr', textAlign: 'left', opacity: '0', transition: 'opacity .3s' }, this.root);
    this.veil = make('div', { ...ALL, background: '#050304', opacity: '0', pointerEvents: 'none' }, this.root);
    face ||= new FontFace('Geist Mono', `url(${FONT}) format("woff2")`, { weight: '100 900' }).load().then(f => document.fonts.add(f), () => 0);
    this.stood = new Promise(r => { this.stands = r; }); this.sea = Sea.make(this, live);                                                       // not live: one picture of it, without clips
    this.ready = Promise.all([this.stood, face]).then(() => { this.write(this.lines); this.sea?.begin(); });
    this.fit(); this.see = new ResizeObserver(() => this.fit()); this.see.observe(el);
  }
  get rows() { return this.form.rows; }
  get cols() { return this.form.cols; }
  fit() {
    const w = this.el.clientWidth || 1, h = this.el.clientHeight || 1, name = this.scene + (w < h ? 'tall' : 'wide'), f = FORMS[name], k = Math.max(w / f.w, h / f.h), turned = this.form !== f;
    Object.assign(this, { form: f, name, w, h, scale: k, ox: (w - f.w * k) * f.at[0], oy: (h - f.h * k) * f.at[1] });
    this.img.style.objectPosition = `${f.at[0] * 100}% ${f.at[1] * 100}%`; this.load(turned);
    // where a crop would cut the words, their page is drawn into what can be seen
    const x0 = -this.ox / (f.w * k), x1 = x0 + w / (f.w * k), y1 = (h - this.oy) / (f.h * k), X = f.quad.map(p => p[0]), Y = f.quad.map(p => p[1]), r = Math.max(...X), t = Math.min(...Y), kx = Math.min(1, (r - x0 - .025 * (x1 - x0)) / (r - Math.min(...X))), ky = Math.min(1, (y1 - .026 - t) / (Math.max(...Y) - t));
    this.quad = f.quad.map(([x, y]) => [r - (r - x) * kx, t + (y - t) * ky]); const W = f.cols * CH, H = f.rows * LINE, m = plane(this.quad.map(([x, y]) => this.at(x, y)));
    this.words.style.width = W + 'px'; this.words.style.transform = `matrix3d(${[m[0] / W, m[3] / W, 0, m[6] / W, m[1] / H, m[4] / H, 0, m[7] / H, 0, 0, 1, 0, m[2], m[5], 0, 1].map(v => v.toFixed(9)).join()})`;
    this.sea?.fit(turned); if (turned && this.lines.length) this.write(this.lines);
  }
  at(x, y) { const f = this.form; return [this.ox + x * f.w * this.scale, this.oy + y * f.h * this.scale]; }
  /** the picture in the size the box needs; when the box grows a larger one takes its place as soon as it is there */
  load(turned) {
    const f = this.form, img = this.img, need = f.w * this.scale * Math.min(window.devicePixelRatio || 1, 2) * .88, n = f.files.find(v => v >= need) || f.files.at(-1), src = x => `${HERE}${this.name}-${n}.${x}`;
    if (!turned) { if (n > this.size && this.kind) { this.size = n; const next = new Image(), url = src(this.kind); next.src = url; next.decode().then(() => { if (this.size === n && this.form === f) img.src = url; }, () => 0); } return; }
    this.size = n; img.onload = () => { this.kind = img.src.split('.').pop(); this.stands(); }; img.onerror = () => { if (img.src.endsWith('.avif')) img.src = src('webp'); else this.stands(); }; img.src = src('avif');
  }
  /** the lines as they fit into the sand: pieces of at most cols letters, and whether the end is cut */
  cut(lines) {
    const { rows, cols } = this.form;
    return lines.slice(0, rows).map(l => { let left = cols, more = false; const L = []; for (const [t, kind] of l) { const c = [...String(t).replace(/\t/g, '    ')]; if (!c.length) continue; if (c.length > left) more = true; if (left > 0) L.push([c.slice(0, left).join(''), kind]); left -= c.length; } return { L, more }; });
  }
  /** the words in the sand, at once */
  write(lines) {
    this.lines = lines; if (this.sea?.write(this.cut(lines))) return void (this.words.style.opacity = '0', this.show());
    this.words.replaceChildren(...this.cut(lines).map(({ L, more }) => {
      const row = make('div', { height: LINE + 'px', maskImage: more ? 'linear-gradient(90deg, #000 80%, transparent)' : '' });
      for (const [t, kind] of L) { const c = INK[kind] || INK['']; make('bdi', { color: c, textShadow: `0 0 5px ${c}88, 0 0 22px ${c}70, 0 14px 26px ${c}38` }, row).textContent = t; }
      return row;
    }));
    this.show();
  }
  /** how bright the words are when no wave and no clip does it */
  show() { const e = this.sea && !this.sea.lost ? this.sea.canvas : this.words; css(e, { transition: 'opacity .3s', opacity: this.held && !this.sea?.live ? '.35' : '1' }); return e; }
  /** a wave takes the old words and leaves these; done as soon as they can be read */
  async wash(lines) {
    const n = this.n = (this.n || 0) + 1; if (this.sea?.can()) return this.sea.wash(this.cut(this.lines = lines));
    this.show().style.opacity = '0'; await new Promise(r => setTimeout(r, 230)); if (n === this.n) this.write(lines);
  }
  /** after wash(): done when the words can really be read. On a slow machine the clip comes later than the clock wash() goes by; this waits for it, at most 2 s more */
  async clear() {
    const c = this.form.clip, end = performance.now() + 2000, late = () => { const s = this.sea, r = [s?.next, s?.now].find(r => r?.kind === 'wash'); return r && s.v && s.on() && s.v.currentTime < c.loop + c.read && performance.now() < end; };
    while (late()) await new Promise(r => setTimeout(r, 40));
  }
  /** somebody holds a file over the page: the sea draws back, the light in the sand waits */
  wait(on) { this.held = !!on; this.show(); this.sea?.go(); }
  /** 0..1: the page scrolls away */
  dark(k) { this.gone = k >= 1; this.veil.style.opacity = String(clamp(k)); this.sea?.look(); }
  get box() { const P = this.quad.map(p => this.at(...p)), X = P.map(p => p[0]), Y = P.map(p => p[1]), x = Math.min(...X), y = Math.min(...Y); return { x, y, w: Math.max(...X) - x, h: Math.max(...Y) - y }; }
  get person() { const [a, b, c, d] = this.form.person, [x, y] = this.at(a, b), k = this.scale, f = this.form; return { x, y, w: c * f.w * k, h: d * f.h * k }; }
  get sun() { const [a, b, r] = this.form.sun, [x, y] = this.at(a, b); return { x, y, r: r * this.form.w * this.scale, h: this.at(0, this.form.horizon)[1] }; }        // h: the horizon
  /** how many lines end above y (px of the element): the sand is seen at an angle, so the far ones are lower than the near */
  above(y) { const q = this.quad.map(p => this.at(...p)), m = plane(q), end = k => Math.max(...[0, 1].map(u => (m[3] * u + m[4] * k / this.rows + m[5]) / (m[6] * u + m[7] * k / this.rows + 1))); let k = 0; while (k < this.rows && end(k + 1) <= y) k++; return k; }
  /** takes everything away again */
  remove() { this.see.disconnect(); this.sea?.remove(); this.root.remove(); }
}

/* ---------------------------------------------------------------- the canvas: clips, water over the words, light */
const VS = `#version 300 es
in vec2 p; void main(){ gl_Position = vec4(p, 0., 1.); }`;
const FS = `#version 300 es
precision highp float; precision highp sampler2DArray;
uniform sampler2D uA, uB; uniform sampler2DArray uInk, uNear, uFar;                    // two clips; the words (layer 0 those of now, 1 those of before), their light close by and far around
uniform vec4 uMap, uMat, uTile[4]; uniform vec2 uHas, uClip, uPage, uSize; uniform mat3 uInv; uniform float uMix, uTop, uSwap, uLight, uWait, uT, uThin, uNew, uCalm, uLace; uniform vec2 uWade; out vec4 o;
float h1(vec2 p){ p = fract(p*vec2(.1031, .1030)); p += dot(p, p.yx + 33.33); return fract((p.x + p.y)*p.x); }
float vn(vec2 p){ vec2 i = floor(p), f = p - i; f = f*f*(3. - 2.*f); return mix(mix(h1(i), h1(i + vec2(1, 0)), f.x), mix(h1(i + vec2(0, 1)), h1(i + 1.), f.x), f.y); }
// the sea of a clip: the upper part of its frame. The four small pictures: x light through the water, y foam, zw columns and rows by which the view is bent
// a clip is softer than the still picture, the more so the larger the window: the fine ripples are sharpened again, less where the contrast is high already, so that nothing gets a rim
vec3 sea(sampler2D s, vec2 u){
 float y = clamp((u.y - uTop)/(1. - uTop)*uClip.x, 2., uClip.x - 3.); vec2 p = vec2(u.x, y/uClip.y), e = 1./vec2(textureSize(s, 0));
 vec3 c = texture(s, p).rgb, a = texture(s, p - vec2(e.x, 0.)).rgb, b = texture(s, p + vec2(e.x, 0.)).rgb, d = texture(s, p - vec2(0., e.y)).rgb, f = texture(s, p + vec2(0., e.y)).rgb;
 vec3 hi = max(c, max(max(a, b), max(d, f))), w = .08*sqrt(clamp(min(min(c, min(min(a, b), min(d, f))), 1. - hi)/max(hi, .004), 0., 1.)); return clamp((c - (a + b + d + f)*w)/(1. - 4.*w), 0., 1.); }
// the foam of the wave: its gaps darker and its edges crisper than the clip has them
vec3 lace(sampler2D s, vec2 u, vec3 c){ float k = uLace*smoothstep(uWade.x - .05, uWade.x + .05, u.y); if(k < .01) return c; vec2 p = vec2(u.x, clamp((u.y - uTop)/(1. - uTop)*uClip.x, 14., uClip.x - 15.)/uClip.y), e = vec2(11., 7.)/vec2(1920., 1008.); vec3 b = vec3(0), L = vec3(.4, .5, .1); for(int i = 0; i < 8; i++){ float a = float(i)*.7854 + .4; b += texture(s, p + vec2(cos(a), sin(a))*e*(i % 2 == 0 ? 1. : .55)).rgb; } float m = dot(b, L)*.125; return clamp(c*(1. + k*clamp((dot(c, L) - m)/max(m, .05), -.5, .6)), 0., 1.); }
float tile(sampler2D s, vec4 r, vec2 q){ return texture(s, r.xy + r.zw*q).r; }
vec4 matte(sampler2D s, vec2 u){ vec2 q = clamp((u - uMat.xy)/uMat.zw, .006, .994); vec4 m = vec4(tile(s, uTile[0], q), tile(s, uTile[1], q), tile(s, uTile[2], q), tile(s, uTile[3], q)); return vec4(smoothstep(.03, .97, m.x), m.y, (m.zw - .5)*vec2(12., 8.)); }
void main(){
 vec2 u = gl_FragCoord.xy*uMap.zw + uMap.xy; vec4 base = vec4(0);
 // somebody holds a file: the sea is drawn back from the sand, a little and over a wide stretch, and the sand it leaves grows dark
 vec2 v = u; if(uWait > 0.) v.y += uWait*.011*smoothstep(uWade.x - .15, uWade.x + .01, u.y)*(1. - smoothstep(uWade.x + .01, uWade.x + .27, u.y));
 // one clip melts into the next: first the sand and the place where the wave rises (nothing may shine through its foam, so what is lighter lies there at once), then the sea behind
 float far = 1. - smoothstep(uWade.x - .165, uWade.x - .085, u.y), m = smoothstep(0., 1., uMix*2.6 - 1.6*far); vec4 W = vec4(1., 0., 0., 0.);
 vec3 h = uInv*vec3(u, 1.); vec2 g0 = h.xy/h.z, e0 = min(g0 + vec2(3., 2.4), uPage + vec2(3., 3.4) - g0); bool page = min(e0.x, e0.y) > 0.;
 if(uHas.x > 0.){ base = vec4(lace(uA, v, sea(uA, v)), 1.)*uHas.x; if(page) W = mix(W, matte(uA, u), uHas.x); }
 if(m > 0. && uHas.y > 0.){ vec4 b = vec4(lace(uB, v, sea(uB, v)), 1.); base = mix(mix(base, max(base, b), smoothstep(0., .10, uMix)*(1. - far)), b, m); if(page) W = mix(W, matte(uB, u), m); }
 base.rgb *= 1. - uWait*.42*smoothstep(uWade.x - .02, uWade.x + .20, u.y); base *= smoothstep(uTop + .003, uTop + .045, u.y);
 // ---- the words
 if(page){ W.x = max(W.x, uCalm*.62); W.y *= 1. - .6*uCalm; vec2 g = g0 + W.zw*(.22 - .10*uCalm); float rim = smoothstep(0., 1.6, min(e0.x, e0.y));
  vec2 k = vec2(${CH}., ${LINE}.)/uSize, off = vec2(${PAD}.)/uSize, t = g*k + off, dx = dFdx(g0)*k, dy = dFdy(g0)*k; float grain = vn(g0*vec2(26., 40.)), wob = vn(g0*vec2(7., 11.));
  t += (vec2(vn(g0*vec2(19., 27.)), wob) - .5)*vec2(.05, .035)*k;                                               // letters pressed by hand have no straight edge
  float z = g.y < uSwap ? 0. : 1.; const float E = .030; vec4 a = textureGrad(uInk, vec3(t, z), dx, dy); float up = textureGrad(uInk, vec3(t - vec2(0., E*k.y), z), dx, dy).a;
  vec4 n = texture(uNear, vec3(t, z)), f = texture(uFar, vec3(t, z));
  // the wet sand is a mirror: the light runs down it towards us, broken by the small ripples
  vec2 r = vec2((vn(vec2(g0.x*1.4, g0.y*6. - uT*.7)) - .5)*.30, 0.); vec4 mir = texture(uNear, vec3(t + (r - vec2(0., .42))*k, z))*.6 + texture(uFar, vec3(t + (r*1.6 - vec2(0., .95))*k, z))*.6;
  float live = .92 + .08*sin(uT*.9 + g0.x*.35 + wob*3.) + .07*(vn(g0*.6 + uT*.35) - .5), T = (1. - pow(1. - W.x, 3.2))*mix(uNew, 1., z), foam = W.y;
  float wall = a.a*(1. - up), lip = (1. - a.a)*up;                                                                 // the far wall of a groove looks at us and is brightest; the near edge hides its foot
  vec3 hue = a.rgb/max(a.a, .004); float core = smoothstep(.46, .92, n.a)*a.a, sand = .5 + .5*vn(g0*vec2(61., 88.));                     // the middle of every stroke is hottest; grains of sand stand in the light
  vec3 ink = a.rgb*(.60 + .54*sand*(.6 + .4*grain) + .34*wall) + (hue*.50 + vec3(.34, .31, .24))*core*(.70 + .30*sand);
  // the words of before shine through the foam at the front of the wave and stand up in it; thin foam that lies on a letter lets its light through
  float lift = foam*(z*smoothstep(0., 1.5, g.y - uSwap)*.62 + (1. - z)*uThin*.60), lum = dot(base.rgb, vec3(.4, .5, .1)), back = uSwap + 1.2 - g0.y; vec3 carry = vec3(0);
  base.rgb *= mix(vec3(1), vec3(.16, .065, .04), min(1., T*1.2)*smoothstep(.06, .52, lum)*smoothstep(.02, .30, f.a));               // around a pressed letter the sand is rough and mirrors no sun: words on its path stay readable
  // the wave takes them with it: their light is torn up into its dark front (back: lines behind its foot) and goes out where the sun lights the foam
  if(back > -.6 && back < 4.2){
   vec2 q = vec2(g0.x + (vn(vec2(g0.x*1.1, g0.y*1.7 - uT*3.)) - .5)*2.2 - back*.25, uSwap + 1.05 - max(back, 0.)*.42)*k + off; vec4 c = texture(uFar, vec3(q, 1.))*.6 + texture(uNear, vec3(q, 1.))*.55;
   float s = c.a*smoothstep(-.5, .5, back)*smoothstep(4., .5, back)*(1. - smoothstep(.13, .28, lum))*(.30 + 1.25*vn(vec2(g0.x*2.3 + back*.6, g0.y*.9 + uT*2.)))*foam*rim;
   vec3 e = c.rgb/max(max(c.r, max(c.g, c.b)), .004); carry = s*mix(e*e, e, .35)*1.15; base.rgb *= 1. - min(.88, s*1.5); }
  vec3 L = ink*(T + lift) + ((n.rgb*.42 + f.rgb*.17)*(.70 + .60*grain) + mir.rgb*.19*(.5 + wob))*(1. - .8*a.a)*(.30 + .70*T)*(1. - .8*foam)*rim + carry;
  L *= uLight*live*mix(1., .30 + .10*sin(uT*2.1), uWait);
  float seen = min(1., T + lift), dark = clamp((a.a*.80 + lip*.70 + n.a*.30)*(1. - pow(1. - seen, 2.6))*min(1., uLight*1.4), 0., 1.);                // half seen, a letter is a dark groove first and fills with light then: green light on red foam would be grey
  L /= max(1., max(L.r, max(L.g, L.b))); base = vec4(base.rgb*(1. - dark)*(1. - .35*L) + L, max(base.a, dark)); }        // L: light that is too bright keeps its hue; cut off channel by channel green would turn to turquoise
 o = base + (h1(gl_FragCoord.xy + fract(uT)*61.) - h1(gl_FragCoord.yx + fract(uT)*47. + 9.))*1.2/255.*base.a;                    // a breath of grain, so that eight bits make no steps
}`;
const BLUR = `#version 300 es
precision highp float; precision highp sampler2DArray; uniform sampler2DArray s; uniform vec2 d; uniform float z, lod, gain; uniform vec2 px; out vec4 o; void main(){ vec4 c = vec4(0); float w = 0.; for(int i = -9; i <= 9; i++){ float k = exp(-float(i*i)/27.); c += textureLod(s, vec3(gl_FragCoord.xy*px + d*float(i), z), lod)*k; w += k; } o = c/w*gain; }`;

class Sea {
  static make(shore, live) { try { const s = new Sea(shore, live); return s.build() ? s : null; } catch (e) { console.warn('the shore stays a picture:', e); return null; } }
  constructor(shore, live) { this.shore = shore; this.live = live; this.canvas = make('canvas', { position: 'absolute', pointerEvents: 'none' }); this.mix = 0; this.held = 0; this.swap = 99; this.thin = this.fresh = 1; this.flash = 0; this.sheet = document.createElement('canvas'); this.now = null; this.seen = true; }
  build() {
    const g = this.gl = this.canvas.getContext('webgl2', { alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false, powerPreference: 'low-power' }); if (!g) return false;
    const prog = f => { const p = g.createProgram(); for (const [t, s] of [[g.VERTEX_SHADER, VS], [g.FRAGMENT_SHADER, f]]) { const h = g.createShader(t); g.shaderSource(h, s); g.compileShader(h); g.attachShader(p, h); if (!g.getShaderParameter(h, g.COMPILE_STATUS) && !g.isContextLost()) throw Error(g.getShaderInfoLog(h)); } g.bindAttribLocation(p, 0, 'p'); g.linkProgram(p); const u = {}; for (let i = g.getProgramParameter(p, g.ACTIVE_UNIFORMS); i--;) { const n = g.getActiveUniform(p, i).name; u[n] = g.getUniformLocation(p, n); } return { p, u }; };
    this.main = prog(FS); this.blur = prog(BLUR); g.bindBuffer(g.ARRAY_BUFFER, g.createBuffer()); g.bufferData(g.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), g.STATIC_DRAW); g.enableVertexAttribArray(0); g.vertexAttribPointer(0, 2, g.FLOAT, false, 0, 0);
    this.fbo = g.createFramebuffer(); this.aniso = g.getExtension('EXT_texture_filter_anisotropic'); this.pages = null; this.lost = false;
    if (!this.canvas.isConnected) {
      this.shore.root.insertBefore(this.canvas, this.shore.veil);
      this.canvas.addEventListener('webglcontextlost', e => { e.preventDefault(); this.lost = true; this.stop(); this.settle(); this.canvas.style.display = 'none'; this.shore.write(this.shore.lines); });
      this.canvas.addEventListener('webglcontextrestored', () => { try { this.build(); } catch { return; } this.canvas.style.display = ''; this.none = null; for (const r of [this.now, this.next]) if (r) { r.tex = null; r.up = false; } this.fit(false); this.shore.write(this.shore.lines); this.look(); });
      this.io = new IntersectionObserver(([e]) => { this.seen = e.isIntersecting; this.look(); }); this.io.observe(this.shore.el); this.vis = () => this.look(); document.addEventListener('visibilitychange', this.vis);
    }
    return true;
  }
  fit(turned) {
    const s = this.shore, f = s.form, top = f.top, y0 = Math.max(0, Math.floor(s.oy + top * f.h * s.scale)), h = Math.max(1, s.h - y0), dpr = Math.min(window.devicePixelRatio || 1, 2), k = Math.min(dpr, Math.sqrt(2.4e6 / (s.w * h)), Math.max(1, f.w * 1.25 / (f.w * s.scale)));
    css(this.canvas, { left: '0', top: y0 + 'px', width: s.w + 'px', height: h + 'px' }); const W = Math.max(1, Math.round(s.w * k)), H = Math.max(1, Math.round(h * k)); if (this.canvas.width !== W || this.canvas.height !== H) { this.canvas.width = W; this.canvas.height = H; }
    const sx = 1 / (f.w * s.scale), sy = 1 / (f.h * s.scale), a = s.w / W, b = h / H; this.map = [-s.ox * sx, (y0 + h - s.oy) * sy, a * sx, -b * sy];
    const m = plane(s.quad), M = invert([m[0] / f.cols, m[1] / f.rows, m[2], m[3] / f.cols, m[4] / f.rows, m[5], m[6] / f.cols, m[7] / f.rows, 1]); this.inv = new Float32Array([M[0], M[3], M[6], M[1], M[4], M[7], M[2], M[5], M[8]]);
    if (turned && this.begun) { this.drop(); this.fetch(); } this.draw = true; if (!this.raf) this.paint();
  }
  /** the page of words as a picture, and its light; layer 0: now, layer 1: before */
  write(rows, keep = false) {
    if (this.lost) return false; const g = this.gl, f = this.shore.form, k = 1.7, W = Math.round((f.cols * CH + 2 * PAD[0]) * k), H = Math.round((f.rows * LINE + 2 * PAD[1]) * k), c = this.sheet, q = c.getContext('2d', { willReadFrequently: true }); this.size = [W / k, H / k];
    if (!this.pages || this.pages.W !== W || this.pages.H !== H) {
      const tex = (w, h, mips) => { const t = g.createTexture(); g.bindTexture(g.TEXTURE_2D_ARRAY, t); g.texStorage3D(g.TEXTURE_2D_ARRAY, mips ? 5 : 1, g.RGBA8, w, h, 2); g.texParameteri(g.TEXTURE_2D_ARRAY, g.TEXTURE_MIN_FILTER, mips ? g.LINEAR_MIPMAP_LINEAR : g.LINEAR); for (const a of [g.TEXTURE_WRAP_S, g.TEXTURE_WRAP_T]) g.texParameteri(g.TEXTURE_2D_ARRAY, a, g.CLAMP_TO_EDGE); if (mips && this.aniso) g.texParameterf(g.TEXTURE_2D_ARRAY, this.aniso.TEXTURE_MAX_ANISOTROPY_EXT, 8);
        g.bindFramebuffer(g.FRAMEBUFFER, this.fbo); g.clearColor(0, 0, 0, 0); for (const z of [0, 1]) { g.framebufferTextureLayer(g.FRAMEBUFFER, g.COLOR_ATTACHMENT0, t, 0, z); g.clear(g.COLOR_BUFFER_BIT); } g.bindFramebuffer(g.FRAMEBUFFER, null); return { t, w, h }; };
      if (this.pages) for (const a of ['ink', 'near', 'far', 'tmp']) g.deleteTexture(this.pages[a].t); const w = W >> 2, h = H >> 2; this.pages = { W, H, ink: tex(W, H, true), near: tex(w, h), far: tex(w, h), tmp: tex(w, h) }; keep = false;
    }
    const P = this.pages, page = rows => {
      c.width = W; c.height = H; q.scale(k, k); q.translate(...PAD); q.font = `600 ${EM}px ${FACE}`; q.textBaseline = 'alphabetic'; q.direction = 'ltr'; if ('fontVariantLigatures' in q) q.fontVariantLigatures = 'none';
      rows.forEach(({ L, more }, i) => { let x = 0; for (const [t, kind] of L) { q.fillStyle = INK[kind] || INK['']; q.fillText(t, x, i * LINE + BASE); x += q.measureText(t).width; } if (more || x > f.cols * CH + 1) { const e = f.cols * CH, G = q.createLinearGradient(e - 6 * CH, 0, e, 0); G.addColorStop(0, 'rgba(0,0,0,0)'); G.addColorStop(1, '#000'); q.globalCompositeOperation = 'destination-out'; q.fillStyle = G; q.fillRect(e - 6 * CH, i * LINE, 6 * CH + PAD[0], LINE); q.globalCompositeOperation = 'source-over'; } });
    };
    const lay = (rows, z) => {
      page(rows); g.pixelStorei(g.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true); g.bindTexture(g.TEXTURE_2D_ARRAY, P.ink.t); g.texSubImage3D(g.TEXTURE_2D_ARRAY, 0, 0, 0, z, W, H, 1, g.RGBA, g.UNSIGNED_BYTE, c); g.generateMipmap(g.TEXTURE_2D_ARRAY); g.pixelStorei(g.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
      const { p, u } = this.blur, B = (s, d, x, y, lod, gain) => { g.bindFramebuffer(g.FRAMEBUFFER, this.fbo); g.framebufferTextureLayer(g.FRAMEBUFFER, g.COLOR_ATTACHMENT0, d.t, 0, z); g.viewport(0, 0, d.w, d.h); g.activeTexture(g.TEXTURE0); g.bindTexture(g.TEXTURE_2D_ARRAY, s.t); g.uniform1i(u.s, 0); g.uniform2f(u.d, x, y); g.uniform1f(u.z, z); g.uniform1f(u.lod, lod); g.uniform1f(u.gain, gain); g.uniform2f(u.px, 1 / d.w, 1 / d.h); g.drawArrays(g.TRIANGLES, 0, 3); };
      g.useProgram(p); g.disable(g.BLEND); const e = EM * k; B(P.ink, P.tmp, .045 * e / W, 0, 2, 1.25); B(P.tmp, P.near, 0, .045 * e / H, 0, 1); B(P.near, P.tmp, .20 * e / W, 0, 0, 1.5); B(P.tmp, P.far, 0, .20 * e / H, 0, 1.2); g.bindFramebuffer(g.FRAMEBUFFER, null);
    };
    if (keep && this.rowsNow) lay(this.rowsNow, 1); lay(this.rowsNow = rows, 0); this.draw = true; if (!this.raf) this.paint(); return true;
  }
  /** after the picture stands: the clip comes */
  begin() { this.begun = true; if (!this.live) return this.paint(); this.look(); if (!navigator.connection?.saveData) this.shore.before().then(() => (window.requestIdleCallback || setTimeout)(() => this.fetch(), { timeout: 1500 })); }
  /** ONE video that never rests: a video that waits loses its decoder, and making another holds up the whole browser for up to half a second. So the wave lies in the same file, behind the calm sea.
      It stands in the page, two pixels large under the canvas: of a video that is nowhere the browser gives no picture for the first quarter of a second */
  async fetch() {
    if (this.off || !this.live) return; const f = this.shore.form, n = this.batch = (this.batch || 0) + 1, v = document.createElement('video');
    const big = f.clip.big && this.shore.size === f.files.at(-1) && !/[23]g/.test(navigator.connection?.effectiveType) ? '-' + f.clip.big : '', type = await best(f.clip, big);
    v.muted = v.playsInline = v.loop = true; v.setAttribute('muted', ''); v.setAttribute('playsinline', ''); v.disableRemotePlayback = true; v.preload = 'auto'; css(v, { position: 'absolute', left: '0', bottom: '0', width: '2px', height: '2px', opacity: '.01', pointerEvents: 'none' });
    try {
      const r = await fetch(`${HERE}${this.shore.name}${big}.${type}`); if (!r.ok) throw Error(r.status); const b = await r.arrayBuffer(); if (n !== this.batch) return;
      this.v = v; this.shore.root.insertBefore(v, this.canvas); await new Promise((ok, no) => { v.onloadedmetadata = ok; v.onerror = () => no(v.error); v.src = URL.createObjectURL(new Blob([b], { type: 'video/mp4' })); v.load(); }); if (n !== this.batch) return;                    // phones load no more than this before play()
      const tick = (_, m) => { this.come = m.mediaTime; if (this.v === v) v.requestVideoFrameCallback(tick); }; if (v.requestVideoFrameCallback) v.requestVideoFrameCallback(tick); v.onerror = () => this.drop(); this.turn('loop', 900);
    } catch (e) { if (n === this.batch) { this.why = e; this.drop(); } }
  }
  /** whether a wave can be played */
  get wave() { return !!(this.v && this.now); }
  /** the clip goes on elsewhere: 'loop' the beginning of the calm sea, 'wash' the wave. The picture of before stands until the new one is there and melts into it in ms */
  turn(kind, ms) {
    const from = kind === 'wash' ? this.shore.form.clip.loop : 0, n = this.next; if (n?.up) { this.gl.deleteTexture(this.now?.tex); this.now = n; }
    this.next = { kind, from, ms, up: false, tex: null }; this.mix = 0; this.come = null; if (Math.abs(this.v.currentTime - from) > .001) this.v.currentTime = from; this.play(); this.go();
  }
  play() { const v = this.v; if (v?.paused && this.on()) v.play().catch(e => { if (e.name === 'NotAllowedError') { this.off = true; this.drop(); } }); }
  drop() {
    const v = this.v; this.settle(); this.batch = (this.batch || 0) + 1; for (const r of [this.now, this.next]) if (r?.tex) this.gl.deleteTexture(r.tex); this.now = this.next = this.v = null; this.draw = true;
    if (v) { v.onerror = null; v.pause(); v.remove(); URL.revokeObjectURL(v.src); v.removeAttribute('src'); v.load(); }
  }
  on() { return this.live && this.seen && !document.hidden && !this.shore.gone && !this.lost; }
  /** draws only while somebody can see it. The clip goes on a moment later: to wake it may hold up the page, and that must not happen while somebody scrolls */
  look() { if (!this.begun) return; clearTimeout(this.later); if (this.on()) { this.go(); this.later = setTimeout(() => this.play(), 250); } else { this.stop(); this.v?.pause(); this.settle(); } }
  go() { if (!this.raf && this.on()) { this.last = performance.now(); const f = t => { this.raf = requestAnimationFrame(f); this.step(t); }; this.raf = requestAnimationFrame(f); } }
  stop() { cancelAnimationFrame(this.raf); this.raf = 0; }
  step(t) {
    const dt = Math.min(.1, (t - this.last) / 1000); if (dt < .012) return; this.last = t; this.time = ((this.time || 0) + dt) % 3600; let move = false, news = false; const g = this.gl;
    const v = this.v, L = this.shore.form.clip.loop; let at = null; if (v?.requestVideoFrameCallback) { if (v.readyState > 1) { at = this.come; this.come = null; } } else if (v && !v.seeking && v.readyState > 1 && v.currentTime !== this.shown) at = this.shown = v.currentTime;
    if (at != null) {                                                                                                        // a new picture; those from the place before a turn are not wanted any more
      const q = this.next, r = q ? (at > q.from - .02 && at < q.from + 1.5 ? q : null) : this.now && (this.now.kind === 'wash') === (at > L - .01) ? this.now : null;
      if (r) {
        if (!r.tex) { r.tex = g.createTexture(); g.bindTexture(g.TEXTURE_2D, r.tex); for (const [a, b] of [[g.TEXTURE_MIN_FILTER, g.LINEAR], [g.TEXTURE_MAG_FILTER, g.LINEAR], [g.TEXTURE_WRAP_S, g.CLAMP_TO_EDGE], [g.TEXTURE_WRAP_T, g.CLAMP_TO_EDGE]]) g.texParameteri(g.TEXTURE_2D, a, b); }
        g.activeTexture(g.TEXTURE0); g.bindTexture(g.TEXTURE_2D, r.tex); g.texImage2D(g.TEXTURE_2D, 0, g.RGBA, g.RGBA, g.UNSIGNED_BYTE, v); if (!r.up) { r.up = true; r.t0 = t; } news = true;
      }
    }
    const n = this.next; if (n?.up) { this.mix = clamp((t - n.t0) / n.ms); move = true; if (this.mix >= 1) { if (this.now?.tex) g.deleteTexture(this.now.tex); this.now = n; this.next = null; this.mix = 0; } }
    if (v && this.now && !this.next) { const s = v.currentTime; if (this.now.kind === 'loop' ? s > L - .05 : s < L - .1 || s > v.duration - .05) this.turn('loop', 130); }
    if (this.job) this.flow(t); else if (this.flash > .004) { this.flash *= Math.exp(-dt / 1.1); move = true; } const w = this.shore.held ? 1 : 0; if (Math.abs(w - this.held) > .001) { this.held += (w - this.held) * (1 - Math.exp(-dt * 3.4)); move = true; } else this.held = w;
    this.still = (this.still || 0) + dt; if (news || this.still > (move || this.draw ? .030 : .045)) { this.still = 0; this.paint(); }                    // 30 pictures a second are what the clips have
  }
  /** a wave: with the clip, or without it as light that goes out line by line and comes back. While the new words are shown (calm) no water dims them any more */
  can() { return !this.lost && this.on() && this.begun; }
  wash(rows) {
    const j = this.job; if (j && (!j.swapped || this.swap < this.shore.form.rows - 1)) { j.rows = rows; if (j.swapped) this.write(rows); return j.done; }                    // the wave is still running over the lines: it brings the newer words
    this.finish(); this.thin = 0; const job = this.job = { rows, wave: this.wave, t0: 0 }; job.done = new Promise(r => { job.end = r; }); const f = this.shore.form;
    job.front = job.wave ? f.clip.front : [[.47, 0], [.50, f.rows]]; job.read = job.wave ? f.clip.read : .95; job.timer = setTimeout(() => this.settle(), job.read * 1000 + 300); if (job.wave) this.turn('wash', 420); this.go(); return job.done;
  }
  flow(t) {
    const j = this.job; if (j.wave && ![this.next, this.now].find(r => r?.kind === 'wash')?.up) return; j.t0 ||= t; const s = j.wave ? this.v.currentTime - this.shore.form.clip.loop : (t - j.t0) / 1000, F = j.front; let a = F[0], b = F.at(-1);
    if (!j.swapped && s >= F[0][0]) { j.swapped = true; this.write(j.rows, true); } for (let i = 1; i < F.length; i++) if (s >= F[i - 1][0] && s < F[i][0]) { a = F[i - 1]; b = F[i]; break; }
    this.swap = !j.swapped || s >= F.at(-1)[0] ? 99 : s < F[0][0] ? -9 : a[1] + (b[1] - a[1]) * (s - a[0]) / (b[0] - a[0]); this.fade = j.wave ? null : s; if (j.wave) { this.flash = smooth(j.read - .9, j.read, s); this.thin = smooth(j.read - .7, j.read, s); this.fresh = j.swapped ? smooth(j.read - .95, j.read - .7, s) : 1; this.calm = smooth(j.read - .55, j.read + .05, s); } this.draw = true; if (s >= j.read) this.finish();
  }
  finish() { const j = this.job; if (!j) return; this.thin = this.fresh = 1; if (!j.swapped) this.write(j.rows); this.job = null; clearTimeout(j.timer); this.swap = 99; this.fade = null; this.calm = 1; j.end(); }
  settle() { if (this.job) this.finish(); }
  paint() {
    const g = this.gl; if (this.lost || !this.pages || !this.map) return; this.draw = false; const { p, u } = this.main, f = this.shore.form, C = f.clip || FORMS.wide.clip, P = this.pages, a = this.now?.up ? this.now : null, b = this.next?.up ? this.next : null;
    g.bindFramebuffer(g.FRAMEBUFFER, null); g.viewport(0, 0, this.canvas.width, this.canvas.height); g.useProgram(p); g.disable(g.BLEND); const tex = (i, k, t, n) => { g.activeTexture(g.TEXTURE0 + i); g.bindTexture(k, t); g.uniform1i(u[n], i); };
    this.none ||= (() => { const t = g.createTexture(); g.bindTexture(g.TEXTURE_2D, t); g.texImage2D(g.TEXTURE_2D, 0, g.RGBA, 1, 1, 0, g.RGBA, g.UNSIGNED_BYTE, new Uint8Array(4)); g.texParameteri(g.TEXTURE_2D, g.TEXTURE_MIN_FILTER, g.LINEAR); return t; })();
    tex(0, g.TEXTURE_2D, a?.tex || this.none, 'uA'); tex(1, g.TEXTURE_2D, b?.tex || this.none, 'uB'); tex(2, g.TEXTURE_2D_ARRAY, P.ink.t, 'uInk'); tex(3, g.TEXTURE_2D_ARRAY, P.near.t, 'uNear'); tex(4, g.TEXTURE_2D_ARRAY, P.far.t, 'uFar');
    g.uniform4fv(u.uMap, this.map); g.uniform4fv(u.uMat, C.mat); g.uniform4fv(u['uTile[0]'], C.tiles.flatMap(([x, y, w, h]) => [x / C.w, y / C.h, w / C.w, h / C.h])); g.uniform2f(u.uHas, a ? 1 : 0, b ? 1 : 0); g.uniform2f(u.uClip, C.pic, C.h); g.uniform2f(u.uPage, f.cols, f.rows); g.uniform2f(u.uSize, ...this.size); g.uniformMatrix3fv(u.uInv, false, this.inv); g.uniform1f(u.uMix, b ? this.mix : 0); g.uniform1f(u.uTop, f.top); g.uniform1f(u.uSwap, this.swap);
    const s = this.fade, wave = (this.next ?? this.now)?.kind === 'wash' ? this.v.currentTime - C.loop : 0; g.uniform1f(u.uLight, (1 + .55 * (this.flash || 0)) * (s == null ? 1 : Math.max(0, s < .5 ? 1 - smooth(0, .45, s) : smooth(.5, .95, s)))); g.uniform1f(u.uWait, this.held); g.uniform1f(u.uT, this.time || 0); g.uniform1f(u.uThin, this.job && !this.job.swapped ? 0 : this.thin); g.uniform1f(u.uNew, this.fresh); g.uniform1f(u.uCalm, this.calm ?? 1); g.uniform1f(u.uLace, 1.15 * smooth(.55, .8, wave) * (1 - smooth(1.3, 2, wave))); g.uniform2f(u.uWade, ...f.wade); g.drawArrays(g.TRIANGLES, 0, 3);
  }
  remove() { this.off = true; this.stop(); clearTimeout(this.later); this.drop(); this.io.disconnect(); document.removeEventListener('visibilitychange', this.vis); this.gl.getExtension('WEBGL_lose_context')?.loseContext(); }
}
const smooth = (a, b, x) => ease((x - a) / (b - a));
/** AV1 where the machine decodes it with ease, H.264 for everybody else */
async function best(clip, big) {
  const type = `video/mp4; codecs="av01.0.${big ? 12 : '08'}M.10"`, k = big ? clip.big / clip.w : 1; try { if (document.createElement('video').canPlayType(type) === 'probably') { const r = await navigator.mediaCapabilities.decodingInfo({ type: 'file', video: { contentType: type, width: clip.w * k, height: clip.h * k, bitrate: 2.4e6 * k, framerate: 30 } }); if (r.supported && r.smooth && r.powerEfficient) return 'av1.mp4'; } } catch { } return 'mp4';
}
