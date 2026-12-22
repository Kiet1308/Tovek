// What the V3 Beta page and the DIX page share: small helpers, a scene that plays while you scroll, the motion switch.
export const $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)];
export const moving = document.documentElement.classList.contains('js');
export const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)), lerp = (a, b, k) => a + (b - a)*k;
export const smooth = x => { x = clamp(x); return x*x*(3 - 2*x); }, ramp = (x, a, b) => clamp((x - a)/(b - a));
export const bump = (x, a, b, w = .03) => smooth(ramp(x, a, a + w))*(1 - smooth(ramp(x, b - w, b)));


// ---- a scene: pictures in one file, coarse ones first, decoded a few ahead of the reader
export class Reel {
  constructor(canvas, name) {
    this.c = canvas; this.x = canvas.getContext('2d', { alpha: false }); this.blob = []; this.bmp = new Map(); this.busy = new Set(); this.want = 0; this.shown = -1; this.dir = 1;
    this.url = `seq/${name}-${innerWidth < innerHeight*.8 ? 'tall' : Math.max(innerWidth, innerHeight*16/9)*devicePixelRatio > 1100 ? 1600 : 960}.pack`; this.size();
  }
  size() { const r = Math.min(devicePixelRatio, 2), w = Math.round(this.c.clientWidth*r), h = Math.round(this.c.clientHeight*r); if (w && (this.c.width !== w || this.c.height !== h)) { this.c.width = w; this.c.height = h; this.shown = -1; } }
  async load() {
    if (this.started) return; this.started = true;
    const r = await fetch(this.url).catch(() => 0); if (!r || !r.ok) return;
    const rd = r.body.getReader(); let buf = new Uint8Array(6 << 20), n = 0, at = 0, k = 0;
    for (;;) {
      const { done, value } = await rd.read(); if (done) break;
      if (n + value.length > buf.length) { const b = new Uint8Array(Math.max(buf.length*2, n + value.length)); b.set(buf.subarray(0, n)); buf = b; }
      buf.set(value, n); n += value.length;
      if (!this.head) { if (n < 8) continue; const len = new DataView(buf.buffer).getUint32(4, true); if (n < 8 + len) continue; this.head = JSON.parse(new TextDecoder().decode(buf.subarray(8, 8 + len))); at = 8 + len; this.n = this.head.n; }
      for (const { order, len } = this.head; k < order.length && at + len[k] <= n; at += len[k++]) this.blob[order[k]] = new Blob([buf.slice(at, at + len[k])], { type: 'image/webp' });
      this.decode();
    }
  }
  near(i, has) { for (let d = 0; d < this.n; d++) { if (has(i - d*this.dir)) return i - d*this.dir; if (has(i + d*this.dir)) return i + d*this.dir; } return -1; }
  decode() {                                            // the pictures around the wanted one, more of them in the direction of travel
    if (!this.head) return; const i = Math.round(this.want), list = [];
    const first = this.near(i, j => this.blob[j]); if (first >= 0) list.push(first);
    for (let d = 1; d <= 14; d++) { list.push(i + d*this.dir); if (d < 5) list.push(i - d*this.dir); }
    for (const j of list) if (this.blob[j] && !this.bmp.has(j) && !this.busy.has(j) && this.busy.size < 6) {
      this.busy.add(j); createImageBitmap(this.blob[j]).then(b => { this.bmp.set(j, b); this.trim(); }).catch(() => { delete this.blob[j]; }).finally(() => { this.busy.delete(j); this.dirty = true; });
    }
  }
  trim() { if (this.bmp.size <= 34) return; const far = [...this.bmp.keys()].sort((a, b) => Math.abs(b - this.want) - Math.abs(a - this.want)); for (const j of far.slice(0, this.bmp.size - 34)) { this.bmp.get(j).close(); this.bmp.delete(j); } }
  draw(f) {
    if (!this.head) return; f = clamp(f, 0, this.n - 1); if (Math.abs(f - this.want) > .01) this.dir = f > this.want ? 1 : -1; this.want = f; this.decode();
    const i = this.near(Math.round(f), j => this.bmp.has(j)); if (i < 0 || (i === this.shown && !this.dirty)) return; this.dirty = false; if (i === this.shown) return;
    const b = this.bmp.get(i), W = this.c.width, H = this.c.height, tall = W < H*.8, h = tall ? H*.80 : H, s = Math.max(W/b.width, h/b.height); this.x.imageSmoothingQuality = 'high'; if (tall) { this.x.fillStyle = '#020504'; this.x.fillRect(0, 0, W, H); } this.x.drawImage(b, (W - b.width*s)/2, (h - b.height*s)/2, b.width*s, b.height*s); this.shown = i; this.c.classList.add('ok');
  }
}

export const show = (el, k, dy = 26) => { const on = k > .002; el.style.visibility = on ? 'visible' : 'hidden'; el.style.opacity = k; el.style.transform = on && k < 1 ? `translateY(${(1 - k)*dy}px)` : 'none'; };

// a camera that visits n places: IN frames to the first one, STEP between them, then on to the last frame
export const walk = (p, { n, IN, STEP, last, a = .10, b = .95 }) => {
  const w = (b - a)/n, q = (p - a)/w, i = Math.floor(clamp(q, 0, n - 1e-4)), f = q - i, r = IN*.38, from = i ? IN + STEP*(i - 1) + 1.6 : r, to = IN + STEP*i;
  return { q, f: p < a ? lerp(0, r, smooth(p/a)) : q >= n ? lerp(IN + STEP*(n - 1) + 1.6, last, smooth(ramp(p, b, 1))) : f < .5 ? lerp(from, to, smooth(f/.5)) : lerp(to, to + 1.6, (f - .5)/.5) };
};
export const dots = (S, items, place) => {
  const d = $('.dots', S.el); items.forEach((x, i) => { const b = document.createElement('button'); b.type = 'button'; b.setAttribute('aria-label', $('h3', x).textContent); b.onclick = () => scrollTo({ top: S.top() + place(i)*S.span(), behavior: 'smooth' }); d.append(b); });
  return j => [...d.children].forEach((b, k) => b.setAttribute('aria-current', k === j));
};
export const playScenes = plays => {
  const scenes = $$('.pin').map(el => {
    const S = { el, p: 0, top: () => el.offsetTop, span: () => el.offsetHeight - innerHeight }, name = el.dataset.seq; S.play = plays[name || el.id](S); if (name) S.reel = new Reel($('.seq', el), name); return S;
  });
  const io = new IntersectionObserver(es => es.forEach(e => { const s = scenes.find(x => x.el === e.target); s.on = e.isIntersecting; if (s.on && s.reel) s.reel.load(); }), { rootMargin: '130% 0px' }); scenes.forEach(s => io.observe(s.el));
  addEventListener('resize', () => scenes.forEach(s => s.reel && s.reel.size()));
  let last = performance.now(), first = true;
  const tick = now => {
    const dt = Math.min(.1, (now - last)/1000), t = now/1000; last = now;
    for (const s of scenes) { if (!s.on && !first) continue; const want = clamp((scrollY - s.top())/s.span()); s.p = first || Math.abs(want - s.p) > .5 ? want : s.p + (want - s.p)*(1 - Math.exp(-dt*10)); if (Math.abs(want - s.p) < 1e-5) s.p = want; const f = s.play(s.p, t, dt); if (s.reel && f != null) s.reel.draw(f); }
    first = false; requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
};
export const seen = (el, fn, th = .35) => { const o = new IntersectionObserver(es => es.forEach(e => { if (e.isIntersecting) { o.disconnect(); fn(); } }), { threshold: th }); o.observe(el); };
$$('.motion').forEach(b => b.onclick = () => { try { localStorage.motion = b.dataset.to; } catch {} scrollTo(0, 0); location.reload(); });
if (!moving) $('.bar').classList.add('on');
