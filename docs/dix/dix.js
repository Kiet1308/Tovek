// The DIX page: the walk along the nine pillars, the board, the ten-in-a-row toy, the history chart.
import { $, $$, moving, clamp, smooth, ramp, bump, show, walk, dots, playScenes, seen } from '../changelog/v3-beta/reel.js';

if (moving) {
  $$('.hero h1, .hero .tag, .hero .lead').forEach(x => x.classList.add('lit'));
  playScenes({
    pillars(S) {                                        // every stop is one evaluation; the pull-back shows what they add up to
      const li = $$('.nine li', S.el), hero = $('.hero', S.el), one = $('.one', S.el), big = $('.big', one), n = 9, a = .08, b = .90, W = { n, IN: 30, STEP: 14, last: 167, a, b }, at = dots(S, li, i => a + (b - a)/n*(i + .72)), end = parseFloat(big.textContent);
      return p => {
        const { q, f } = walk(p, W), k = 1 - smooth(ramp(p, .012, .05)), e = smooth(ramp(p, b + .02, b + .05)); hero.style.opacity = k; hero.style.visibility = k > .01 ? 'visible' : 'hidden'; hero.style.transform = `translateY(${-(1 - k)*46}px)`;
        li.forEach((x, j) => show(x, bump(q, j + .36, j + 1.08, .15))); show(one, e, -18); big.textContent = (end*(1 - (1 - ramp(p, b + .02, b + .055))**3)).toFixed(1);
        at(q > .3 && q < n + .1 ? Math.round(clamp(q - .5, 0, n - 1)) : -1); $('.bar').classList.toggle('on', p > .03); $('.bar').classList.toggle('over', p < .999); return f;
      };
    }
  });
}

// ---- the board: the same rows, sorted by what you ask for
const rows = $$('#board .rows li'), about = $('.about'), SAY = { ix: 'The plain average of all nine evaluations.', ok: 'Run, Strip, Fuzz and EMI: is the code still right, every single time?', rd: 'Struct, Read, Inline and Names: would you want to read it?', ho: 'Fuzz and EMI: programs a machine made on 18 December. Tovek V3 and its Beta are newer than they are and were run on them while we built them.' };
$$('.tabs button').forEach(b => b.onclick = () => {
  const k = b.dataset.k; $$('.tabs button').forEach(x => x.setAttribute('aria-pressed', x === b)); about.textContent = SAY[k];
  [...rows].sort((x, y) => y.dataset[k] - x.dataset[k] || x.dataset.o - y.dataset.o).forEach((r, i) => { r.style.setProperty('--r', i); r.parentNode.append(r); });
  rows.forEach(r => { $('.b', r).style.setProperty('--v', r.dataset[k]); $('output', r).textContent = (+r.dataset[k]).toFixed(1); });
});
if (moving) $$('.rows').forEach(list => { const R = $$('li', list), v = R.map(r => $('.b', r).style.getPropertyValue('--v')); R.forEach(r => $('.b', r).style.setProperty('--v', 0)); seen(list, () => R.forEach((r, i) => setTimeout(() => $('.b', r).style.setProperty('--v', v[i]), i*55)), .12); });

// ---- ten in a row: 100 rows of ten files. Row r breaks when the rate falls under its own limit, so the lit rows are the score
const cv = $('#tiles'), c = cv.getContext('2d'), rate = $('#rate'), N = 100; let seed = 7; const rnd = () => ((seed = Math.imul(seed ^ seed >>> 15, seed | 1) + 0x6D2B79F5 | 0) >>> 0)/4294967296;
const order = [...Array(N).keys()].map(i => [rnd(), i]).sort((a, b) => a[0] - b[0]).map(x => x[1]), U = order.map(r => { const m = ((r + .5)/N)**.1, t = Array.from({ length: 10 }, () => rnd()*m); t[Math.floor(rnd()*10)] = m; return t; });
const glow = new Float32Array(N), COL = 4, RW = N/COL, sc = 2; cv.width = 880*sc; cv.height = 620*sc; let raf = 0;
const paint = () => {
  const p = rate.value/100; let busy = false; c.setTransform(sc, 0, 0, sc, 0, 0); c.clearRect(0, 0, 880, 620);
  for (let r = 0; r < N; r++) {
    const ok = U[r].every(u => u <= p), g = ok ? 1 : 0; glow[r] += (g - glow[r])*(moving ? .16 : 1); if (Math.abs(g - glow[r]) > .01) busy = true; const x0 = Math.floor(r/RW)*224 + 4, y0 = (r % RW)*24.6 + 5, k = glow[r];
    if (k > .02) { c.fillStyle = `rgba(45, 245, 142, ${.10*k})`; c.beginPath(); c.roundRect(x0 - 4, y0 - 4, 204, 22, 6); c.fill(); }
    U[r].forEach((u, i) => { const bad = u > p; c.fillStyle = bad ? '#e07b33' : `rgb(${Math.round(38 + (45 - 38)*k)}, ${Math.round(74 + (236 - 74)*k)}, ${Math.round(57 + (140 - 57)*k)})`; c.beginPath(); c.roundRect(x0 + i*20, y0, 15, 14, 3.5); c.fill(); if (bad) { c.strokeStyle = '#1c0b02'; c.lineWidth = 2; c.beginPath(); c.moveTo(x0 + i*20 + 4.5, y0 + 4); c.lineTo(x0 + i*20 + 10.5, y0 + 10); c.moveTo(x0 + i*20 + 10.5, y0 + 4); c.lineTo(x0 + i*20 + 4.5, y0 + 10); c.stroke(); } });
  }
  raf = busy ? requestAnimationFrame(paint) : 0;
};
const set = () => {
  const p = rate.value/100, s = 100*p**10, n = U.filter(t => t.every(u => u <= p)).length; $('#rate-o').textContent = (+rate.value).toFixed(1) + '%'; rate.style.setProperty('--f', (rate.value - 80)*5 + '%'); $('#ten-s').textContent = s.toFixed(s === 100 ? 0 : 1);
  $('#ten-t').textContent = n === 100 ? 'All of 100 people who decompile ten files get ten good ones.' : n ? `${n} of 100 people who decompile ten files get ten good ones.` : 'Nobody who decompiles ten files gets ten good ones.'; if (!raf) raf = requestAnimationFrame(paint);
};
rate.oninput = set; set();
if (moving) seen($('.toy'), () => { const from = 100, to = 95, t0 = performance.now(); let own = false; rate.addEventListener('pointerdown', () => own = true, { once: true }); rate.addEventListener('keydown', () => own = true, { once: true }); const go = t => { if (own) return; const k = clamp((t - t0 - 350)/2200); rate.value = from + (to - from)*(1 - (1 - k)**3); set(); if (k < 1) requestAnimationFrame(go); }; rate.value = 100; set(); requestAnimationFrame(go); }, .35);

// ---- history
const plot = $('.plot'), tip = $('.tip'); seen(plot, () => plot.classList.add('in'), .3);
$$('g.pt', plot).forEach(g => { const on = () => { const h = $('.dot', g).getBoundingClientRect(), r = plot.getBoundingClientRect(); tip.textContent = g.dataset.tip; tip.style.opacity = 1; const w = tip.offsetWidth; tip.style.left = clamp(h.left + h.width/2 - r.left - w/2, 0, r.width - w) + 'px'; tip.style.top = h.top - r.top - 46 + 'px'; }; g.addEventListener('pointerenter', on); g.addEventListener('focus', on); for (const e of ['pointerleave', 'blur']) g.addEventListener(e, () => tip.style.opacity = 0); });
