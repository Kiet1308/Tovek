// The page has two forms. Still (what everybody sees first): pictures and text, one after the other. Live (when a reader sets the world in motion, remembered):
// one world seen from many places; scrolling moves the camera from place to place, a link jumps there and the camera flies after it.
const root = document.documentElement, $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)];
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)), lerp = (a, b, k) => a + (b - a)*k, ramp = (x, a, b) => clamp((x - a)/(b - a)), sm = x => { x = clamp(x); return x*x*(3 - 2*x); }, TAU = Math.PI*2, DEG = 180/Math.PI;
const screen = $('#world'), FOV = 28, tanF = Math.tan(FOV/2/DEG); let live = root.classList.contains('live'), World, ll; root.classList.add('js'); if (live) await import('./world.js').then(m => { ({ World, ll } = m); }, () => { live = false; root.classList.replace('live', 'flat'); }); let W = null, vw = innerWidth, vh = innerHeight, cw = vw, ch = vh, tall = false;

// ---- where the camera is on the way through the page: [section, how far through it 0..1, pose]
const ball = (id, k = 1) => { const r = $(id).getBoundingClientRect(); return disc(r.left + r.width/2, r.top + r.height/2, r.width/2*k); };
const disc = (x, y, r) => { const t = r/(ch/2)*tanF; return { alt: 1/Math.sin(Math.atan(t)) - 1, sx: x/cw*2 - 1, sy: 1 - y/ch*2 }; };
const from = (side, up, r) => tall ? disc(cw*.5, ch*.34, cw*r*.95) : disc(cw*side, ch*up, ch*r);          // a whole globe: on phones above the text
const near = (lat, lon, o) => ({ lat, lon, ...o, ...(tall ? { sx: (o.tx ?? 0), sy: o.ty ?? .30, alt: o.alt*(o.tz ?? 1.45) } : {}) });
const rise = () => { const o = ball('#orb-end'); return Math.asin(1/(o.alt + 1))*DEG*1.035; };                        // the sun stands just above the edge of the last world
const spin = { lon: 0, lat: 0, vx: 0, vy: 0, idle: 0 };
const START = { lat: 13, lon: 18, brg: -15, az: 74, el: 13 };
const TRACK = [
  ['#top', 0, () => ({ ...START, ...ball('#orb-top'), free: 1 })], ['#top', 1, () => ({ ...START, lon: 26, ...lens(1), free: .6, air: .8 })],
  ['#what', .10, () => ({ ...START, lon: 40, ...lens(1) })], ['#what', .52, () => ({ ...START, lat: 6, lon: 214, ...lens(1) })], ['#what', 1, () => ({ ...START, lat: 8, lon: 300, ...lens(1), free: .5 })],
  ['#new', .02, () => ({ ...START, lat: 8, lon: 330, ...ball('#orb-new'), free: 1, pick: 1 })], ['#new', 1, () => ({ ...START, lat: 6, lon: 352, ...ball('#orb-new'), free: 1, pick: 1 })],
  ['#core', .0, () => ({ lat: 16, lon: 6, brg: -10, az: 70, el: 16, ...from(.66, .52, .40) })], ['#core', .07, () => ({ lat: 20, lon: 14, brg: -10, az: 70, el: 16, ...from(.66, .52, .36), boom: .14 })],
  ['#core', .15, () => near(3, 33, { brg: -14, az: 80, el: 14, alt: 1.34, sx: .36, sy: -.02, ty: .36, tz: 2.1, boom: .95, rings: 0, on: -1 })], ['#core', .90, () => near(1, 87, { brg: -6, az: 80, el: 14, alt: 1.46, sx: .38, sy: -.02, ty: .36, tz: 2.1, boom: .95, rings: 9, on: 8.6 })],
  ['#core', 1, () => ({ lat: 22, lon: 58, brg: -12, az: 78, el: 14, ...from(.68, .5, .40), boom: 0 })],
  ['#speed', 0, () => ({ lat: 14, lon: 52, brg: -14, az: 78, el: 12, ...from(.66, .48, .30), race: 1 })], ['#speed', .45, () => ({ lat: 20, lon: 60, brg: -16, az: 78, el: 12, ...from(.66, .48, .31), race: 1 })], ['#speed', 1, () => near(43, 62, { brg: 40, pitch: 52, az: 70, el: 10, alt: .78, sx: .22, sy: -.10, race: 0 })],
  ['#proof', 0, () => near(-34, 57, { brg: 0, pitch: 12, az: -78, el: 16, alt: 1.9, sx: .34, sy: .02 })], ['#proof', 1, () => near(-46, 57, { brg: 0, pitch: 54, az: -70, el: 12, alt: .66, sx: .22, sy: -.22 })],
  ['#games', 0, () => near(2, 116, { brg: 14, pitch: 10, az: 82, el: 10, alt: 1.8, sx: .34, sy: .02 })], ['#games', 1, () => near(-2, 124, { brg: 22, pitch: 50, az: 84, el: 7, alt: .72, sx: .24, sy: -.16 })],
  ['#names', 0, () => near(44, 176, { brg: 0, pitch: 4, az: 96, el: 1, alt: 1.8, sx: .34, sy: .02, night: 1 })], ['#names', 1, () => near(38, 180, { brg: -7, pitch: 46, az: 100, el: 3, alt: .62, sx: .20, sy: -.16, night: 1 })],
  ['#types', 0, () => near(-42, 184, { brg: -8, pitch: 8, az: 60, el: 14, alt: 1.8, sx: .34, sy: .02 })], ['#types', 1, () => near(-50, 188, { brg: -22, pitch: 56, az: 58, el: 10, alt: .58, sx: .24, sy: -.18 })],
  ['#bytes', 0, () => near(0, 240, { brg: 0, pitch: 4, az: 100, el: -8, alt: 1.8, sx: .34, sy: .02, night: 1.1 })], ['#bytes', 1, () => near(-7, 241, { brg: 8, pitch: 50, az: 96, el: -5, alt: .64, sx: .22, sy: -.18, night: 1.1 })],
  ['#calls', 0, () => near(44, 299, { brg: 0, pitch: 8, az: 76, el: 13, alt: 1.75, sx: .34, sy: .02 })], ['#calls', 1, () => near(34, 302, { brg: 12, pitch: 50, az: 80, el: 11, alt: .72, sx: .24, sy: -.18 })],
  ['#reading', 0, () => near(-42, 297, { brg: 0, pitch: 14, az: 30, el: 13, alt: 1.75, sx: .34, sy: .02, night: 1 })], ['#reading', 1, () => near(-46, 281, { brg: -2, pitch: 55, az: 20, el: 7, alt: .70, sx: .27, sy: -.26, night: 1 })],
  ['#end', 0, () => ({ lat: 10, lon: 345, brg: -15, az: -42, el: -89, ...ball('#orb-end'), flare: 1, free: .4, night: 1.15 })], ['#end', .92, () => ({ lat: 10, lon: 360, brg: -15, az: -42, el: -90 + rise(), ...ball('#orb-end'), flare: 1, free: .4, night: 1.15 })]];
const ZERO = { brg: 0, pitch: 0, az: 70, el: 14, sx: 0, sy: 0, boom: 0, rings: 9, on: -1, race: 0, air: 1, flare: 0, night: .85, free: 0, pick: 0, stars: 1, exp: 1, seam: 1 };
let keys = [];
const place = () => { keys = TRACK.map(([s, p, f]) => { const e = $(s), r = e.getBoundingClientRect(), t = r.top + scrollY, h = r.height - vh; return { y: t + p*Math.max(0, h), f }; }); };
const turn = (a, b) => ((b - a + 540) % 360) - 180;
function mix(a, b, k) {                                  // between two poses: along a great circle over the ground, evenly in height
  if (k <= 0) return a; if (k >= 1) return b; const p = ll(a.lat, a.lon), q = ll(b.lat, b.lon), w = Math.acos(clamp(p[0]*q[0] + p[1]*q[1] + p[2]*q[2], -1, 1)), s = Math.sin(w), u = w < 1e-4 ? 1 - k : Math.sin((1 - k)*w)/s, v = w < 1e-4 ? k : Math.sin(k*w)/s, c = p.map((x, i) => x*u + q[i]*v), o = {};
  for (const n in ZERO) o[n] = lerp(a[n] ?? ZERO[n], b[n] ?? ZERO[n], k); o.lat = Math.asin(clamp(c[1]/Math.hypot(...c), -1, 1))*DEG; o.lon = Math.atan2(c[0], c[2])*DEG; o.brg = (a.brg ?? 0) + turn(a.brg ?? 0, b.brg ?? 0)*k; o.az = (a.az ?? 70) + turn(a.az ?? 70, b.az ?? 70)*k; o.alt = Math.exp(lerp(Math.log(a.alt), Math.log(b.alt), k)); return o;
}
const wanted = y => { let i = keys.findIndex(k => k.y > y); if (i < 0) i = keys.length; if (!i) return keys[0].f(); if (i === keys.length) return keys[i - 1].f(); const a = keys[i - 1], b = keys[i]; return mix(a.f(), b.f(), sm((y - a.y)/(b.y - a.y || 1))); };

// ---- the two circles. k: 1 one circle, 0 apart; what they share is cut out of the world
const what = $('#what'), ds = $('.disc.src'), db = $('.disc.byt'), rings = $('.rings'); let split = 1;
const glass = $('.glass'), pane = $('img', glass);
const geo = () => !live ? { r: pane.offsetWidth/2.8, x: pane.offsetLeft + pane.offsetWidth/2, y: pane.offsetTop + pane.offsetWidth/2, ax: tall ? 0 : 1, ay: tall ? 1 : 0 } : tall ? { r: Math.min(vw*.36, vh*.189 - 26), x: vw/2, y: vh*.375, ax: 0, ay: 1 } : vh < 580 ? { r: vh*.315, x: vw/2, y: vh*.40, ax: 1, ay: 0 } : { r: Math.min(vh*.32, vw*.215), x: vw/2, y: vh*.437, ax: 1, ay: 0 };
const lens = () => { const g = geo(); return disc(g.x, g.y, g.r); };
function circles(p) {
  const g = geo(), apart = sm(ramp(p, .02, .16)), back = sm(ramp(p, .50, .66)), whole = sm(ramp(p, .82, .95)); const d = g.r*(tall ? lerp(0, .98, apart) - back*.40 - whole*.58 : lerp(0, 1.16, apart) - back*.50 - whole*.66), on = p > 0 && p < 1;
  const A = [g.x - g.ax*d, g.y - g.ay*d], B = [g.x + g.ax*d, g.y + g.ay*d], h = Math.sqrt(Math.max(0, g.r*g.r - d*d)), text = sm(ramp(p, .10, .20))*(1 - sm(ramp(p, .80, .88)));
  for (const [e, c, k] of [[ds, A, sm(ramp(p, .12, .22))], [db, B, sm(ramp(p, .26, .36))]]) { e.style.transform = `translate(${c[0] - g.r}px, ${c[1] - g.r}px)`; e.style.width = e.style.height = g.r*2 + 'px'; e.style.setProperty('--f', Math.max(7.6, g.r*(e === ds ? .042 : .045)) + 'px'); e.style.opacity = k*(1 - sm(ramp(p, .80, .88))); const o = e === ds ? B : A, x = o[0] - c[0] + g.r, y = o[1] - c[1] + g.r; e.style.maskImage = e.style.webkitMaskImage = d < g.r ? `radial-gradient(circle at ${x}px ${y}px, transparent ${g.r - .5}px, #000 ${g.r + .5}px)` : 'none'; }
  const set = (n, a) => { for (const k in a) n.setAttribute(k, a[k]); }; if (live) rings.setAttribute('viewBox', `0 0 ${vw} ${vh}`); else rings.removeAttribute('viewBox');      // still: plain pixels, whatever happens to the height of the section
  for (const [q, c] of [['.g-s', A], ['.g-b', B]]) { set($(q + ' .r', rings), { cx: c[0], cy: c[1], r: g.r }); set($(q + ' .t', rings), { cx: c[0], cy: c[1], r: g.r + 9 }); }
  const arc = (c, r, bottom) => bottom ? `M${c[0] - r} ${c[1]}A${r} ${r} 0 0 0 ${c[0] + r} ${c[1]}` : `M${c[0] - r} ${c[1]}A${r} ${r} 0 0 1 ${c[0] + r} ${c[1]}`; $('#arc-s').setAttribute('d', arc(A, g.r + 24)); $('#arc-b').setAttribute('d', tall ? arc(B, g.r + 38, 1) : arc(B, g.r + 24));
  const gone = 1 - sm(ramp(p, .77, .83)); $('.cap.s').style.opacity = sm(ramp(p, .12, .2))*gone; $('.cap.b').style.opacity = sm(ramp(p, .26, .34))*gone; const m = $('.cap.mid'); set(m, { x: g.x, y: tall ? g.y + 5 : g.y - h - 30 }); m.style.opacity = tall ? 0 : sm(ramp(p, .66, .72))*(1 - whole); rings.style.opacity = on ? sm(ramp(p, .0, .04))*(1 - ramp(p, .985, 1)) : 0;
  (live ? screen : glass).style.clipPath = !on || d < .5 || live && !W ? '' : tall ? `path("M${g.x - h} ${g.y}A${g.r} ${g.r} 0 0 1 ${g.x + h} ${g.y}A${g.r} ${g.r} 0 0 1 ${g.x - h} ${g.y}Z")` : `path("M${g.x} ${g.y - h}A${g.r} ${g.r} 0 0 1 ${g.x} ${g.y + h}A${g.r} ${g.r} 0 0 1 ${g.x} ${g.y - h}Z")`;
  if (!live) return; const T = [.14, .30, .47, .66, .86]; $$('.say li').forEach((li, i) => { const k = sm(ramp(p, T[i], T[i] + .04))*(1 - sm(ramp(p, T[i + 1] - .03, T[i + 1]))); li.style.opacity = k; li.style.transform = `translateY(${(1 - k)*(p > T[i] + .05 ? -14 : 14)}px)`; });
}

// ---- names of the regions around the world, each on a thin line to its place
const places = $$('#places a'), svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg'); svg.classList.add('leaders'); svg.setAttribute('aria-hidden', 'true'); $('#places').before(svg); svg.innerHTML = places.map(() => '<g><path/><circle r="4"/></g>').join(''); const leads = $$('g', svg); const spots = places.map(a => a.dataset.at.split(',').map(Number)); let over = -1, lit = -1;
function labels(k) {
  const box = $('#places'); box.style.opacity = svg.style.opacity = k; box.style.visibility = k > .01 ? 'visible' : 'hidden'; if (k <= .01) return; const q = $('.top .stage').getBoundingClientRect(), o = $('#orb-top').getBoundingClientRect(), R = o.width/2, cx = o.left - q.left + R, cy = o.top - q.top + R, band = tall ? 0 : parseFloat(getComputedStyle($('.word')).fontSize)*.40; const L = [];
  places.forEach((a, i) => { const [x, y, f] = live ? W.project(view, W.spot(i, 1.01)) : spots[i], px = live ? x*cw : cx + x*R, py = live ? y*ch : cy + y*R, dx = px - cx, dy = py - cy, l = Math.hypot(dx, dy) || 1, s = dx < 0 ? -1 : 1; let ty = cy + dy/l*R*1.10, tx = cx + dx/l*R*1.10; if (Math.abs(ty - cy) < band + 16) ty = cy + (dy < 0 ? -1 : 1)*(band + 16); tx = cx + s*Math.sqrt(Math.max(0, (R*1.07)**2 - Math.min((R*1.07)**2, (ty - cy)**2))) + s*14; L.push({ i, a, px, py, tx, ty, s, k: live ? sm(ramp(f, .04, .24)) : +(f > .1) }); });
  for (const s of [-1, 1]) { const c = L.filter(e => e.s === s && e.k > 0).sort((p, q) => p.ty - q.ty); for (let j = 1; j < c.length; j++) if (c[j].ty - c[j - 1].ty < 24) c[j].ty = c[j - 1].ty + 24; }
  for (const { i, a, px, py, tx, ty, s, k: q } of L) { a.style.pointerEvents = q > .3 ? 'auto' : 'none'; a.style.opacity = document.activeElement === a ? 1 : q; if (!live) a.style.visibility = q > .1 ? '' : 'hidden'; const w = a.offsetWidth, X = clamp(s > 0 ? tx : tx - w, 12, vw - w - 12), Y = px > X - 8 && px < X + w + 8 && Math.abs(py - ty) < 24 ? py - 27 : ty; a.style.transform = `translate(${X}px, ${Y - 14}px)`; const g = leads[i]; g.style.opacity = q; g.classList.toggle('on', i === over); g.firstChild.setAttribute('d', `M${px} ${py}L${s > 0 ? X - 7 : X + w + 7} ${Y}`); g.lastChild.setAttribute('cx', px); g.lastChild.setAttribute('cy', py); }
}

// ---- turning the world by hand
const lean = { x: 0, y: 0, tx: 0, ty: 0 }; addEventListener('pointermove', e => { if (e.pointerType === 'mouse') { lean.tx = e.clientX/vw*2 - 1; lean.ty = e.clientY/vh*2 - 1; } }, { passive: true });   // the camera leans a little with the pointer
const grab = { on: false, x: 0, y: 0, d: 0 }; let mouse = null, view = null, freedom = 0;
const inside = e => view && W && W.pick(view, e.clientX/cw, e.clientY/ch);
for (const st of [$('.top .stage'), $('.new')]) {
  st.addEventListener('pointerdown', e => { if (e.button || e.target.closest('a, button') || freedom < .5 || !(inside(e) >= 0)) return; Object.assign(grab, { on: true, id: e.pointerId, x: e.clientX, y: e.clientY, d: 0 }); spin.vx = spin.vy = 0; if (e.pointerType === 'mouse') { st.setPointerCapture(e.pointerId); root.classList.add('grabbing'); } });
  st.addEventListener('pointermove', e => { mouse = e.pointerType === 'mouse' ? e : null; if (!grab.on || e.pointerId !== grab.id) return; const dx = e.clientX - grab.x, dy = e.clientY - grab.y, r = 57/(ch/2/tanF/(view ? view.p.alt + 1 : 4)); grab.x = e.clientX; grab.y = e.clientY; grab.d += Math.abs(dx) + Math.abs(dy); spin.vx = -dx*r; spin.vy = e.pointerType === 'mouse' ? dy*r : 0; spin.lon += spin.vx; spin.lat = clamp(spin.lat + spin.vy, -62, 62); });
  const drop = e => { if (!grab.on) return; grab.on = false; root.classList.remove('grabbing'); if (grab.d < 6 && e.type === 'pointerup') { const i = inside(e); if (i >= 0) go(i); } }; st.addEventListener('pointerup', drop); st.addEventListener('pointercancel', drop); st.addEventListener('pointerleave', () => { mouse = null; });
}

// ---- the camera: follows the scroll closely, flies when the way is far
const legend = $('.legend'); let hold = null, woke = 0, cur = null, fly = null, last = 0, asleep = true, shown = -1; const windows = $$('.top, .what, .new, .flight, .end');
const far = (a, b) => { const p = ll(a.lat, a.lon), q = ll(b.lat, b.lon); return Math.acos(clamp(p[0]*q[0] + p[1]*q[1] + p[2]*q[2], -1, 1)); };
function frame(now) {
  if (!root.classList.contains('live')) return;
  const dt = Math.min(.05, (now - last)/1000 || .016); last = now; const y = scrollY, r = what.getBoundingClientRect(), p = clamp(-r.top/(r.height - vh)); near9(); circles(p); hero(ramp(y, 0, $('#top').offsetHeight - vh)); steps();
  const open = windows.some(e => { const q = e.getBoundingClientRect(); return q.bottom > 0 && q.top < vh; }); let busy = false;
  if (W && W.ready && open) {
    let t = wanted(y); if (!cur) cur = t; const idle = live && !grab.on && t.free > .3; spin.idle = lerp(spin.idle, idle && over < 0 ? 1 : 0, 1 - Math.exp(-dt*3)); spin.lon += spin.idle*dt*2.2; if (!grab.on) { spin.lon += spin.vx; spin.lat += spin.vy; const e = Math.exp(-dt*2.6); spin.vx *= e; spin.vy *= e; }
    if (t.free < .02 && !fly) { const e = Math.exp(-dt*2.5); spin.lon = turn(0, spin.lon)*e; spin.lat *= e; } if (t.pick && lit >= 0) { const c = home[lit]; const s = 1 - Math.exp(-dt*3.4); spin.lon += turn(t.lon + spin.lon*t.free, c[1] - 10)*s; spin.lat += (c[0]*.8 - t.lat - spin.lat*t.free)*s; } t = { ...t, lat: clamp(t.lat + spin.lat*t.free, -78, 78), lon: t.lon + spin.lon*t.free };
    if (fly) { fly.t += dt/fly.T; const k = sm(sm(fly.t)*.55 + fly.t*.45); cur = mix(fly.a, t, k); cur.alt *= 1 + fly.up*Math.sin(Math.PI*clamp(k)); if (fly.t >= 1) fly = null; busy = true; } else cur = live ? mix(cur, t, 1 - Math.exp(-dt*7)) : t;
    freedom = t.free; if (mouse && !grab.on && freedom > .5 && !fly) { const h = inside(mouse); over = h; root.classList.toggle('overland', h >= 0); } else if (!grab.on && !places.includes(document.activeElement)) over = -1;
    const f = places.indexOf(document.activeElement); if (f >= 0) { over = f; const c = home[f], s = 1 - Math.exp(-dt*3); spin.lon += turn(t.lon, c[1])*s; spin.lat += (c[0]*.7 - t.lat)*s; }
    const L = over >= 0 ? over : t.pick ? lit : -1; for (let i = 0; i < 9; i++) { const d = (i === L ? 1 : 0) - W.lift[i]; W.lift[i] += d*(1 - Math.exp(-dt*7)); }
    if (hold) cur = hold; const le = 1 - Math.exp(-dt*2.2), still = 1 - (cur.free ?? 0); lean.x += (lean.tx - lean.x)*le; lean.y += (lean.ty - lean.y)*le; const seenAs = still > .02 && !hold ? { ...cur, brg: (cur.brg ?? 0) + lean.x*2.2*still, pitch: Math.max(0, (cur.pitch ?? 0) - lean.y*2.4*still), lon: cur.lon + lean.x*.9*still } : cur; const b = woke ? (now - woke)/1000 : 9; W.draw(b < 3.4 && cur.free ? { ...cur, boom: .075*Math.sin(Math.PI*sm(ramp(b, .5, 3.4)))**2, seam: 1 + 1.1*Math.sin(Math.PI*ramp(b, .5, 3.4)) } : seenAs, dt); view = W.v; legend.style.opacity = cur.race ?? 0; labels(1 - sm(ramp(y, 4, vh*.35))); pace(dt, busy); if (shown < 1) { screen.classList.add('ok'); shown = 1; }
  }
  requestAnimationFrame(frame);
}
// frames that take too long make the picture coarser, step by step; a fast card gets every pixel
const tempo = { sum: 0, n: 0, wait: 0, up: 3 }; function pace(dt) { tempo.sum += dt; if (++tempo.n < 40) return; const ms = tempo.sum/tempo.n*1000; tempo.sum = tempo.n = 0; if (ms > 26 && W.scale <= .5 && !W.lite) { W.lite = true; W.W = 0; size(); } else if (ms > 21 && W.scale > .5) { W.scale = Math.max(.5, W.scale*(ms > 32 ? .72 : .86)); tempo.wait = tempo.up = 16; size(); } else if (ms < 17.6 && W.scale < W.best && --tempo.wait < 0) { W.scale = Math.min(W.best, W.scale*1.12); tempo.wait = tempo.up; size(); } }
function size() { vw = root.clientWidth; vh = innerHeight; cw = screen.clientWidth; ch = screen.clientHeight; tall = vw < vh*.86; root.classList.toggle('tall', tall); if (W) W.size(cw, ch); live ? place() : still(); }
// ---- the still form: the two circles as they stand when Tovek is between them, the names around the world; pointing at a line of the index shows that side of it
function still() { circles(.74); labels(1); near9(); }
const orb = $('#orb-new'), sides = []; let side = -1;
async function show(i) { if (live || i === side) return; side = i; const v = sides[i] ??= Object.assign(new Image(), { className: 'globe side', alt: '', src: `art/view-${SECT[i]}.avif` }); if (!await v.decode().then(() => 1, () => 0) || side !== i) return; v.classList.remove('on'); orb.append(v); v.offsetWidth; v.classList.add('on'); }

// ---- the opening: the letters step aside, the world stays
function hero(p) { const w = $('.top .word'), a = sm(ramp(p, .05, .75)); if (tall) w.style.opacity = 1 - sm(ramp(p, 0, .4)); else [...w.children].forEach((s, i) => { if (s.className) return; const d = i < 1 ? -1 : 1; s.style.transform = `translateX(${d*a*(38 + i*7)}vw)`; s.style.opacity = 1 - sm(ramp(p, .3, .8)); }); for (const q of ['.top .intro', '.top .hint']) { const e = $(q), k = 1 - sm(ramp(p, .02, .34)); e.style.opacity = k; e.style.visibility = k > .01 ? 'visible' : 'hidden'; } }

// ---- nine rings, nine steps
const core = $('#core'), li = $$('.steps li'), fine = $('#core .fine'), head = $('#core .head');
function steps() { const r = core.getBoundingClientRect(), p = clamp(-r.top/(r.height - vh)); if (r.top > vh || r.bottom < 0 || !live) return; const q = Math.max(0, (p - .15)/.75)*9, h = 1 - sm(ramp(p, .09, .13)); head.style.opacity = h; li.forEach((e, i) => { const k = p < .14 ? 0 : sm(ramp(q, i, i + .16))*(1 - sm(ramp(q, i + (i === 8 ? 1.06 : .9), i + (i === 8 ? 1.2 : 1.04)))); e.style.opacity = k; e.style.transform = `translateY(${(q < i + .5 ? 1 - k : k - 1)*22}px)`; }); const f = sm(ramp(p, .925, .955)); fine.style.opacity = f; }

// ---- jumps
const home = []; const SECT = ['core', 'speed', 'proof', 'games', 'names', 'types', 'bytes', 'calls', 'reading'];
function jump(id) { const e = document.getElementById(id); if (!e) return; const a = cur; history.pushState(null, '', '#' + id); py = -1; scrollTo({ top: e.getBoundingClientRect().top + scrollY + (e.classList.contains('flight') ? 2 : 0), behavior: 'instant' }); if (W && live && a) { const t = wanted(scrollY), d = far(a, t); fly = { a, t: 0, T: clamp(1.1 + d*.62, 1.2, 2.7), up: clamp(d*.45, 0, .9) }; } e.setAttribute('tabindex', '-1'); e.focus({ preventScroll: true }); }
const go = i => jump(SECT[i]); addEventListener('click', e => { const a = e.target.closest('a[href^="#"]'); if (!a || e.metaKey || e.ctrlKey || a.dataset.film !== undefined) return; e.preventDefault(); jump(a.hash.slice(1)); });
addEventListener('popstate', () => { const e = location.hash && document.getElementById(location.hash.slice(1)); if (e) e.scrollIntoView({ behavior: 'instant' }); });
$$('.index a').forEach((a, i) => { for (const t of ['pointerenter', 'focus']) a.addEventListener(t, () => { lit = i; show(i); }); }); places.forEach((a, i) => { for (const [t, n] of [['pointerenter', i], ['focus', i], ['pointerleave', -1], ['blur', -1]]) a.addEventListener(t, () => { if (!live) { over = n; labels(1); } }); }); $('.index').addEventListener('pointerleave', () => { lit = -1; }); $('.index').addEventListener('focusout', () => { lit = -1; });
// the compass and the sharp picture of the region that comes next
const comp = $('.compass'), marks = $$('.compass a'), where = $('.compass p'); let at = -2;
function near9() { const s = SECT.map(i => document.getElementById(i)); let n = -1; s.forEach((e, i) => { if (e.getBoundingClientRect().top < vh*.6) n = i; }); const b = n >= 0 && (live ? s[n] : $('.pic', s[n])).getBoundingClientRect().bottom > vh*(live ? .75 : .97) ? n : -1; if (b !== at) { at = b; if (b >= 0) { marks.forEach((m, i) => m.toggleAttribute('aria-current', i === b)); where.textContent = places[b].textContent; } comp.classList.toggle('on', b >= 0); } if (!W || !W.ready) return; for (const i of [n, n + 1]) if (i >= 0 && i < 9 && !W.tiles.has(i) && s[i].getBoundingClientRect().top < vh*1.6) W.tile(i, tileURL); }
const small = matchMedia('(max-width: 760px), (pointer: coarse) and (max-width: 1000px)').matches, tileURL = (i, k) => `art/tile-${SECT[i]}-${k}${small ? '-s' : ''}.avif`;

// ---- 46,504 points, as fast as the real thing. At rest: the moment when V3 has finished, and the whole times
const box = $('#discs'), N = 46504, GA = Math.PI*(3 - Math.sqrt(5)); let run = 0;
function race(asked) {
  const id = ++run, t0 = performance.now() + 500, D = [box.dataset.beta, box.dataset.v3].map(Number); $$('figure', box).forEach((f, j) => {
    const c = $('canvas', f), x = c.getContext('2d'), o = $('output', f), T = D[j], S = c.width = c.height = Math.min(1440, Math.round((c.clientWidth || 720)*Math.min(2, devicePixelRatio || 1))), u = S/720, R = S/2 - 4*u; let n = 0; x.fillStyle = j ? '#0f4029' : '#44290a'; x.clearRect(0, 0, S, S); for (let i = 0; i < N; i++) { const r = R*Math.sqrt(i/N), a = i*GA; x.fillRect(S/2 + r*Math.cos(a) - .7*u, S/2 + r*Math.sin(a) - .7*u, 1.5*u, 1.5*u); } if (!T) { o.innerHTML = '<span class="tbm">to be measured</span>'; return; }
    const lamp = i => { const r = R*Math.sqrt(i/N), a = i*GA, h = Math.abs(Math.sin(i*12.9898)*43758.5453) % 1; x.fillStyle = j ? h > .82 ? '#d8ffe6' : h > .4 ? '#35f092' : '#12b866' : h > .82 ? '#fff0c8' : h > .4 ? '#ffb63a' : '#d9820f'; x.fillRect(S/2 + r*Math.cos(a) - u, S/2 + r*Math.sin(a) - u, 2.1*u, 2.1*u); };
    const tick = now => { if (id !== run) return; const runs = live || asked, s = runs ? clamp((now - t0)/1000, 0, T) : Math.min(T, D[1] || T), m = Math.round(N*s/T); for (; n < m; n++) lamp(n); o.textContent = (runs ? s : T).toFixed(2) + ' s'; if (runs && s < T) requestAnimationFrame(tick); }; requestAnimationFrame(tick);
  });
}
$('#again').onclick = () => race(true); if (live) $('#again').textContent = 'Run it again';
// ---- things that start when they are seen
const seen = (e, f, th = .35) => { const o = new IntersectionObserver(l => l.forEach(x => { if (x.isIntersecting) { o.disconnect(); f(); } }), { threshold: th }); if (e) o.observe(e); };
seen(box, () => race()); for (const s of ['#dial', '#tell', '#flow', '#eclipse', '.gauge', '.versions']) seen($(s), () => $(s).classList.add('in'), .3);
if (live) { root.classList.add('reveal'); const o = new IntersectionObserver(l => l.forEach(x => { if (x.isIntersecting) { x.target.classList.add('in'); o.unobserve(x.target); } }), { rootMargin: '0px 0px -8% 0px' }); $$('.plate .wide > *, .plate .twin > *').forEach(e => o.observe(e)); }
function wires() { const f = $('#flow'), s = $('svg', f), r = s.getBoundingClientRect(); if (r.width < 20) return; s.setAttribute('viewBox', `0 0 ${r.width} ${r.height}`); s.innerHTML = ['a', 'b', 'c'].map(k => { const L = $$('.cp.' + k, f), q = $('.cl.' + k, f); if (!L.length || !q) return ''; const a = L[0].getBoundingClientRect(), b = L.at(-1).getBoundingClientRect(), c = q.getBoundingClientRect(), y0 = a.top - r.top + 2, y1 = b.bottom - r.top - 2, z = c.top + c.height/2 - r.top, w = r.width, m = (y0 + y1)/2; return `<path class="${k}" pathLength="1" d="M1 ${y0}H9V${y1}H1M9 ${m}C${w*.55} ${m} ${w*.45} ${z} ${w - 4} ${z}"/>`; }).join(''); }

// ---- the film, loaded only when somebody asks for it
const theatre = $('#theatre'), house = $('.house', theatre); $$('[data-film]').forEach(b => b.addEventListener('click', e => { e.preventDefault(); house.innerHTML = '<video controls autoplay playsinline poster="art/poster.webp"><source src="film.mp4" type="video/mp4; codecs=&quot;av01.0.09M.10, mp4a.40.2&quot;"><source src="film-h264.mp4" type="video/mp4"></video><p class="soon" hidden>The film could not be loaded.</p>'; const v = $('video', house); v.lastElementChild.onerror = () => { $('.soon', house).hidden = false; }; v.onerror = () => { if (v.src) return; const at = v.currentTime; v.src = 'film-h264.mp4'; v.currentTime = at; v.play().catch(() => {}); }; theatre.showModal(); })); $('.close', theatre).onclick = () => theatre.close(); theatre.addEventListener('close', () => { house.textContent = ''; }); theatre.addEventListener('click', e => { if (e.target === theatre) theatre.close(); });
// ---- motion: off until somebody switches it on, then remembered
const stir = () => { const s = $$('main > section').findLast(e => e.getBoundingClientRect().top < vh*.5); try { localStorage.motion = live ? 'off' : 'on'; sessionStorage.at = s ? s.id : ''; } catch {} history.scrollRestoration = 'manual'; location.reload(); };
$$('.motion').forEach(b => { b.setAttribute('aria-pressed', live); $('span', b).textContent = live ? 'Motion on' : 'Motion off'; b.onclick = stir; }); $$('.stir').forEach(b => { b.onclick = stir; });
try { const s = sessionStorage.at; if (s) { sessionStorage.removeItem('at'); addEventListener('load', () => setTimeout(() => { document.getElementById(s)?.scrollIntoView({ behavior: 'instant' }); history.scrollRestoration = 'auto'; }, 50)); } } catch {}
// the bar leaves when you read on and comes back when you look for it
let py = 0; const bar = $('.bar'); addEventListener('scroll', () => { const y = scrollY; bar.classList.toggle('off', y > py && y > vh*.5 && !bar.contains(document.activeElement)); bar.classList.toggle('solid', y > vh*.8); py = y; }, { passive: true });

async function start() {
  size(); addEventListener('resize', () => { size(); wires(); }); document.fonts.ready.then(() => { if (live) place(); wires(); }); if (!live) { document.fonts.ready.then(still); addEventListener('scroll', near9, { passive: true }); return; } new ResizeObserver(place).observe(document.body); requestAnimationFrame(frame);
  try {
    const L = await (await fetch('art/world.json')).json(); W = new World(screen, L, { small }); W.best = Math.min(devicePixelRatio || 1, small ? 1.6 : 1.5); W.scale = Math.min(W.best, small ? 1.25 : 1); L.frames.forEach(f => home.push([Math.asin(f[2][1])*DEG, Math.atan2(f[2][0], f[2][2])*DEG])); W.race = [1, +box.dataset.rb || 0, +box.dataset.r3 || 0]; size();
    await W.load((k, f) => `art/base-${k}.${f}`); await document.fonts.load('500 27px Jost'); W.engrave('Jost, sans-serif', $$('.steps li').map(l => [$('h3', l).textContent.toUpperCase(), $('p', l).textContent.replace(/[.:].*/, '').toLowerCase()])); root.classList.add('awake'); woke = performance.now() + 900;
  } catch (e) { console.warn('The world is shown as pictures:', e.message); W = null; live = false; root.classList.remove('live', 'reveal'); root.classList.add('flat'); screen.style.clipPath = ''; $$('.say li, .steps li, .word span, .top .intro, .legend, #core .head, #core .fine').forEach(e => e.removeAttribute('style')); size(); addEventListener('scroll', near9, { passive: true }); location.hash && document.getElementById(location.hash.slice(1))?.scrollIntoView(); }
}
start();
if (location.search.includes('debug')) Object.assign(window, { T: { set hold(p) { hold = p; }, disc, START, get W() { return W; }, get cur() { return cur; }, TRACK, wanted, spin } });
