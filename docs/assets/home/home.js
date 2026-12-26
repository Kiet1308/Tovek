// The home page: the shore and the morning at the end, the four pictures of "How it works", the clip of the wave, the three terminals. The tool itself is reader.js.
import { Shore } from './shore.js';
import { sand, firstLines, ahead } from './reader.js';
const root = document.documentElement, $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)];
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)), sm = x => { x = clamp(x); return x*x*(3 - 2*x); }, ramp = (x, a, b) => clamp((x - a)/(b - a)), live = () => root.classList.contains('live');
const idle = f => (window.requestIdleCallback || setTimeout)(f, { timeout: 2000 });

// ---- the shore, and the words in its sand
const top = $('#top'), sea = $('#sea'), end = $('#dawn'); let shore, last, words = $('#code').textContent, owed = false;        // last: the shore at the end of the page; owed: new words came while nobody looked at the shore, the wave comes when he is back
let program; const tovek = () => program ??= new Promise(done => idle(() => ahead().then(done)));        // Tovek itself comes before the clip of the sea
// as many lines as stand free above a block of the page: the text and the buttons on phones, the downloads at the end. Never one or two: then three on the first shore, none on the last
const fit = (s, block, source) => { const n = block.offsetLeft < s.box.x + s.box.w*.6 ? s.above(block.offsetTop - (s === last ? 12 : 2)) : s.rows; return firstLines(source, n < 3 ? s === last ? 0 : 3 : n); };
const write = () => { shore.write(fit(shore, $('.deal'), words)); last?.write(fit(last, $('.get .in'), words)); };
function land() { owed = false; shore?.remove(); shore = window.shore = new Shore(sea, { live: live(), before: tovek }); shore.write(fit(shore, $('.deal'), words)); shore.ready.then(() => { top.classList.add('stands'); if (!navigator.connection?.saveData) tovek(); }); }
land(); let size = ''; const again = () => { const s = innerWidth + 'x' + innerHeight; if (s !== size) { size = s; shore.fit(); last?.fit(); write(); } }; addEventListener('resize', () => requestAnimationFrame(again)); document.fonts.ready.then(again);
new IntersectionObserver(([e], me) => { if (!e.isIntersecting) return; me.disconnect(); idle(() => { last = window.last = new Shore(end, { scene: 'dawn-' }); last.write(fit(last, $('.get .in'), words)); last.ready.then(() => $('#get').classList.add('stands')); }); }, { rootMargin: '150% 0px' }).observe(end);
const inView = () => scrollY < innerHeight*.5, acted = () => new Promise(r => { for (const e of ['wheel', 'touchmove', 'keydown', 'pointerdown']) addEventListener(e, r, { once: true, passive: true }); }), pause = ms => new Promise(r => setTimeout(r, ms));
sand.here = () => inView() && live(); sand.sun = () => { const { x, y, r, h } = shore.sun; return inView() && y - scrollY > 90 ? { x, y: y - scrollY, r, h: h - scrollY } : null; }; sand.hold = on => shore.wait(on);
sand.wave = async source => {
  words = source; last?.write(fit(last, $('.get .in'), source)); const L = fit(shore, $('.deal'), source); if (!live()) return void idle(() => shore.write(L)); if (!inView()) { owed = true; return; }
  await Promise.race([shore.wash(L).then(() => shore.clear()).then(() => pause(870)), acted()]);        // clear: they can really be read. They stand whole for a good second, then, 2.5 s after the drop, the page goes on; at once when somebody clicks or scrolls
};

// ---- the bar: on the shore only at its top, further down it leaves when you read on and comes back when you look for it, not when the page goes up by itself
const bar = $('.bar'); let before = 0, own = 0; sand.goes = () => { own = performance.now() + 1500; }; addEventListener('click', e => {
  const a = e.target.closest?.('a[href^="#"]'); if (!a || e.ctrlKey || e.metaKey || e.shiftKey) return; sand.goes(); scrollTo({ top: scrollY, behavior: 'instant' });
  requestAnimationFrame(() => $(a.hash).scrollIntoView({ behavior: 'instant' }));        // Chrome forgets the jump of a link while the page still scrolls smoothly: so that ends first, and the jump is made once more
});
const scrolled = () => { const y = scrollY, H = innerHeight; bar.classList.toggle('off', y > 24 && (y < H*.8 || y > before || performance.now() < own) && !bar.querySelector(':focus-visible')); bar.classList.toggle('solid', y > 24); before = y; shore.dark(clamp((y/H - .4)/.6)); if (owed && y < H*.4) { owed = false; shore.wash(fit(shore, $('.deal'), words)); } wake(); };
addEventListener('scroll', scrolled, { passive: true });

// ---- how it works: one stage, four states. u runs from 0 to 3
const how = $('#how'), stage = $('.stage', how), states = $$('.states li', how), edge = $('.edge', how), title = $('h2', how), steps = $$('.steps button', how); let u = -1, was = 0, frame = 0;
const HOLD = .42;                                            // the share of each step in which nothing moves
const lead = () => title.offsetTop + title.offsetHeight + parseFloat(getComputedStyle(title).marginBottom);      // where the stage begins
function wanted(r, y) { const p = clamp((-r.top - y)/(r.height - y - innerHeight))*(3 + HOLD), k = Math.floor(p); return Math.min(3, k + sm(ramp(p - k, HOLD, 1))); }
function draw() {
  states.forEach((li, i) => { li.style.setProperty('--a', (i ? clamp(u - i + 1) : 1).toFixed(4)); li.style.setProperty('--z', clamp(u - i).toFixed(4)); li.classList.toggle('off', u < i - 1 || u > i + 1 || u === i + 1 || u === i - 1); });
  steps.forEach((b, i) => { b.style.setProperty('--k', i ? clamp(u - i + 1).toFixed(3) : 1); b.setAttribute('aria-current', Math.round(u) === i ? 'step' : 'false'); });
  const k = Math.min(2, Math.floor(u)), t = u - k; edge.style.setProperty('--t', t.toFixed(4)); edge.classList.toggle('cr', k === 1); edge.style.opacity = k ? clamp(Math.min(9*t, 9*(1 - t))) : 0;
}
function tick(now) {
  frame = 0; if (!live() || innerHeight < 500) return; const r = how.getBoundingClientRect(); if (r.bottom < -200 || r.top > innerHeight + 200) { was = 0; return; }
  const y = lead(), w = wanted(r, y), dt = was ? Math.min(.05, (now - was)/1000) : .016; was = now; u = u < 0 || Math.abs(w - u) > 1.6 ? w : u + (w - u)*(1 - Math.exp(-dt*9)); if (Math.abs(w - u) < .0008) u = w; draw(); stage.style.setProperty('--in', clamp((r.top + y)/innerHeight*2.4).toFixed(4)); if (u !== w) wake(); else was = 0;
}
function wake() { frame ||= requestAnimationFrame(tick); }
steps.forEach((b, i) => { b.onclick = () => { const y = lead(); sand.goes(); scrollTo({ top: how.getBoundingClientRect().top + scrollY + y + (how.offsetHeight - y - innerHeight)*(i + HOLD/2)/(3 + HOLD), behavior: 'smooth' }); }; });
addEventListener('resize', wake); scrolled();

// ---- clips of the film. Each runs once, when it is seen; until then its first picture stands there, and its last is the still behind it
let form; const best = () => form ??= (async () => {        // the sharp one where it runs smoothly, a small one on phones
  if (innerWidth <= 760 && innerWidth <= innerHeight) return 'tall'; try { if ((await navigator.mediaCapabilities.decodingInfo({ type: 'file', video: { contentType: 'video/mp4; codecs="av01.0.09M.10"', width: 1920, height: 804, bitrate: 6e6, framerate: 60 } })).smooth) return 'fine'; } catch {} return 'wide';
})();
function reel(film, seen, threshold, tick = () => {}) {
  let got, ran = false; const get = () => got ??= best().then(q => { film.preload = 'auto'; film.src = film.dataset[q]; });
  const run = async () => { ran = true; await get(); film.currentTime = 0; try { await film.play(); film.classList.add('on'); requestAnimationFrame(tick); } catch { film.classList.remove('on'); } };
  film.onended = tick; film.onloadeddata = () => { if (live()) film.classList.add('on'); tick(); };
  new IntersectionObserver(([e]) => { if (e.isIntersecting && live()) get(); }, { rootMargin: '150% 0px' }).observe(film);
  new IntersectionObserver(([e]) => { if (e.isIntersecting && live() && !ran) run(); }, { threshold }).observe(seen);
  return run;
}
const lock = $('#lock'); if (lock) reel(lock, lock, .7);           // the check: two rows of slits slide until they agree

// ---- speed: a breath in the dark, then the light runs over the stones in real time, then the morning. The counter tells how many are lit in the picture
const clock = $('.clock'), film = $('#wave'), { run, breath, wave, count } = clock.dataset, TABLE = count.split(',').map(Number), N = 46504, time = $('#time'), done = time?.innerHTML;
const lit = k => { if (k <= 0) return 0; const x = clamp(k)*(TABLE.length - 1), i = Math.min(TABLE.length - 2, Math.floor(x)); return Math.round((TABLE[i] + (TABLE[i + 1] - TABLE[i])*(x - i))*N); };
let beat = 0; function show() { cancelAnimationFrame(beat); if (!film.classList.contains('on')) return; const k = film.ended ? 1 : clamp((film.currentTime - breath)/wave); $('#count').textContent = lit(k).toLocaleString('en'); if (time) time.innerHTML = k < 1 ? `${(k*run).toFixed(2)} s` : done; if (!film.paused && !film.ended) beat = requestAnimationFrame(show); }
$('#again').onclick = reel(film, clock, .9, show);        // when the numbers are seen: they stand in the picture

// ---- three ways: each picture lights up when it is seen, one after the other. Its command writes itself once when the terminal is seen, and what the program answers comes after it
let turn = 0; const glow = new IntersectionObserver(L => { for (const e of L) if (e.isIntersecting) { glow.unobserve(e.target); const at = Math.max(performance.now(), turn); turn = at + 330; setTimeout(() => e.target.closest('li').classList.add('lit'), at - performance.now()); } }, { threshold: .5 }); for (const e of $$('.three .pic')) glow.observe(e);
let free = 0; const typed = new IntersectionObserver(L => { for (const e of L) if (e.isIntersecting) { typed.unobserve(e.target); type(e.target.closest('li')); } }, { threshold: .6 });
async function type(li) {
  const cmd = $('.cmd', li), text = cmd.textContent, at = Math.max(performance.now(), free); free = at + 900; if (!live()) return li.classList.add('lit', 'said');
  await pause(at - performance.now()); li.classList.add('lit'); const on = document.createElement('span'), off = document.createElement('i'); off.textContent = text; cmd.replaceChildren(on, off); const t0 = performance.now() + 350;
  await new Promise(r => { const f = t => { const n = clamp(Math.floor((t - t0)/26), 0, text.length); on.textContent = text.slice(0, n); off.textContent = text.slice(n); n < text.length && live() ? requestAnimationFrame(f) : r(); }; requestAnimationFrame(f); }); cmd.textContent = text; await pause(160); li.classList.add('said');
}
for (const t of $$('.three .term')) typed.observe(t);

// ---- motion: on for everybody, off with one click, remembered for the whole site
const knob = $('.motion'), tellKnob = () => knob.setAttribute('aria-pressed', live());
knob.onclick = () => { const on = !live(), at = $$('main > section').findLast(e => e.getBoundingClientRect().top < innerHeight*.5), y = at?.getBoundingClientRect().top; root.classList.toggle('live', on); root.classList.toggle('still', !on); try { localStorage.motion = on ? 'on' : 'off'; } catch {} tellKnob(); land(); if (!on) { for (const v of $$('.screen video')) { v.pause(); v.classList.remove('on'); } $('#count').textContent = N.toLocaleString('en'); if (time) time.innerHTML = done; } if (at) scrollBy({ top: at.getBoundingClientRect().top - y, behavior: 'instant' }); u = -1; wake(); }; tellKnob();

// ---- downloads: this computer's own first
const ua = navigator.userAgent, mac = /Mac/.test(ua) && !navigator.maxTouchPoints, mine = /Windows/.test(ua) ? 0 : mac ? 3 : /Linux/.test(ua) && !/Android/.test(ua) ? /aarch64|arm/.test(ua) ? 2 : 1 : -1;
if (mine >= 0) { const li = $$('.dl li')[mine], a = $('a', li); li.classList.add('here'); li.parentElement.prepend(li); const b = $('#mine'), to = `Download V3 for ${$('b', a).textContent}, ${$('span', a).textContent}`; if (!mac) { b.href = a.href; b.title = to; b.setAttribute('aria-label', to); } }        // a Mac does not tell whether its chip is Apple's or Intel's: there the button leads to the list, which says so
