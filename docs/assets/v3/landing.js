import { $, $$, moving, clamp, smooth, ramp, show, seen } from '../../changelog/v3-beta/reel.js';
import { html } from './luau.js';
import { load, decompile, stop } from './tovek/tovek.js';

// ---- the opening
const door = $('.door'), bar = $('.bar'), tall = matchMedia('(max-aspect-ratio: 4/5)').matches; let machine;
const first = { source: $$('#code .l').map((l) => l.textContent.trimEnd()).join('\n'), bytes: Uint8Array.from($('#hex').textContent.trim().split(/\s+/), (x) => parseInt(x, 16)) };
if (moving) {
  import('./door.js').then(async ({ Door }) => {
    const film = $('.loop'); if (!tall) { film.src = 'assets/v3/door.mp4'; film.play().catch(() => {}); }
    machine = await new Door($('.live'), tall ? null : film, tall).load(first.bytes, first.source); let near = true, last = performance.now(); new IntersectionObserver(([e]) => { near = e.isIntersecting; if (!tall) near ? film.play().catch(() => {}) : film.pause(); }).observe(door);
    addEventListener('pointermove', (e) => { machine.near = [(e.clientX/innerWidth - .5)*2, (e.clientY/innerHeight - .5)*2]; }, { passive: true });
    const tick = (now) => { if (near) machine.draw(now/1000, Math.min(.05, (now - last)/1000)); last = now; requestAnimationFrame(tick); }; requestAnimationFrame(tick);
  }).catch(console.warn);
}
const top = () => bar.classList.toggle('on', !moving || scrollY > 40); addEventListener('scroll', top, { passive: true }); top();

// ---- the scenes further down are made when the reader comes near
const scene = (el, make) => { const io = new IntersectionObserver(([e]) => { if (e.isIntersecting) { io.disconnect(); make(el).catch(console.warn); } }, { rootMargin: '150% 0px' }); io.observe(el); };
if (moving) scene($('.how'), async (el) => {
  const { How, clock } = await import('./how.js'), items = $$('.steps li', el), s = await new How($('.morph', el), innerWidth < innerHeight).load(); let p = -1, last = performance.now();
  addEventListener('pointermove', (e) => { s.near = [(e.clientX/innerWidth - .5)*2, (e.clientY/innerHeight - .5)*2]; }, { passive: true });
  const tick = (now) => {
    const dt = Math.min(.05, (now - last)/1000), y = scrollY - el.offsetTop, span = el.offsetHeight - innerHeight; last = now; requestAnimationFrame(tick); if (y < -innerHeight || y > span + innerHeight) return;
    const want = clamp(y/span); p = p < 0 || Math.abs(want - p) > .4 ? want : p + (want - p)*(1 - Math.exp(-dt*9)); const u = clock(p); s.draw(u, now/1000, dt);
    items.forEach((li, i) => { const k = Math.min(i ? smooth(ramp(u, i - .46, i - .22)) : 1, i < 5 ? 1 - smooth(ramp(u, i + .16, i + .40)) : 1); if (li.k !== k) { li.k = k; show(li, k, u < i ? 30 : -30); } });
  }; requestAnimationFrame(tick);
});
if (moving) scene($('.speed'), async (el) => {
  const { City, RATE, TIME } = await import('./city.js'), count = $('#count'), time = $('#time'), again = $('#again'), tip = $('#hover'), view = $('.city', el), s = await new City(view, innerWidth < innerHeight).load(); let began = 0, last = performance.now(), near = false, at = null, done = false;
  const tell = (n, sec) => { count.textContent = n.toLocaleString('en'); time.textContent = `${sec.toFixed(1)} s`; }, run = () => { began = performance.now(); done = false; }; tell(0, 0); again.onclick = run; seen(el, run, .5);
  new IntersectionObserver(([e]) => { near = e.isIntersecting; }).observe(el); addEventListener('pointermove', (e) => { s.near = [(e.clientX/innerWidth - .5)*2, (e.clientY/innerHeight - .5)*2]; }, { passive: true });
  view.addEventListener('pointermove', (e) => { if (e.pointerType === 'mouse') at = [e.offsetX, e.offsetY]; }); view.addEventListener('pointerleave', () => { at = null; });
  const tick = (now) => {
    const dt = Math.min(.05, (now - last)/1000); last = now; requestAnimationFrame(tick); if (!near) return; const sec = began ? (now - began)/1000 : -1; s.draw(sec, now/1000, dt);
    if (began && !done) { done = sec >= TIME; tell(done ? s.n : Math.floor(sec*RATE), Math.min(sec, TIME)); }
    const i = at ? s.pick(at[0]/view.clientWidth, at[1]/view.clientHeight, view.clientWidth, view.clientHeight) : -1, on = i >= 0 && i/RATE < sec; tip.hidden = !on;
    if (on) { const q = s.about(i); tip.textContent = `Script ${(i + 1).toLocaleString('en')}: ${size(Math.round(q.size))} of bytecode, read after ${q.at.toFixed(1)} s`; tip.style.transform = `translate(${Math.min(at[0] + 16, view.clientWidth - tip.offsetWidth - 12)}px, ${at[1] + 18}px)`; }
  }; requestAnimationFrame(tick);
});

// ---- a file goes in, source comes out
const size = (n) => n < 1000 ? `${n} byte${n === 1 ? '' : 's'}` : n < 1e6 ? `${(n/1000).toFixed(n < 1e4 ? 1 : 0)} KB` : `${(n/1e6).toFixed(1)} MB`, many = (n, w) => `${n.toLocaleString('en')} ${w}${n === 1 ? '' : 's'}`;
const code = $('#code'), slab = $('#slab'), say = $('#say'), wait = $('#wait'); let job = 0, shown = { ...first, name: 'DailyGift.lua' };
const print = ({ name, bytes, source, ms }) => {
  const lines = source.replace(/\n+$/, '').split('\n').length, calls = source.split('\n').filter((l) => l.includes('-- inferred equivalent call')).length;
  $('#in').textContent = size(bytes.length); $('#outn').textContent = many(lines, 'line'); $('#name').textContent = name; $('#hex').textContent = Array.from(bytes.subarray(0, 2600), (b) => b.toString(16).padStart(2, '0').toUpperCase()).join(' ');
  code.firstChild.innerHTML = html(source.replace(/\n+$/, '')); code.scrollTo(0, 0); shown = { name, bytes, source };
  $('#f-calls').textContent = calls.toLocaleString('en'); $('#f-calls-t').textContent = calls ? `call${calls === 1 ? '' : 's'} brought back. The compiler had pasted the function in. The comment beside each call says so, because a hook will not see that place.` : 'calls to bring back in this one. When the compiler pastes a function in, Tovek finds the place and writes the call again.';
  $('#f-ms').textContent = ms < 1000 ? `${ms.toFixed(ms < 10 ? 1 : 0)} ms` : `${(ms/1000).toFixed(1)} s`; $('#f-ms-t').textContent = 'to decompile it, in this browser. The program for your PC is faster.';
  slab.classList.remove('fresh'); void slab.offsetWidth; slab.classList.add('fresh');
};
const tell = (text, bad) => { say.textContent = text; say.classList.toggle('bad', !!bad); };
/** Why a file could not be read. */
const why = (name, bytes, error) => {
  if (!bytes.length) return `${name} is empty.`; const v = bytes[0];
  if (error.startsWith('deserialize')) return v > 31 || (v > 3 && v < 15) ? `${name} looks like a script, but it breaks off or somebody changed it. Tovek does not guess the rest.` : `${name} starts like Luau bytecode version ${v}. Tovek reads version 4 to 14.`;
  if (/\b(local|function|return|print)\b/.test(new TextDecoder().decode(bytes.subarray(0, 4000)))) return `${name} is source code already. Tovek wants the compiled script.`;
  return `${name} is not a script Tovek can read. It wants Luau bytecode, or the text that a script saver writes.`;
};
async function read(bytes, name, chip) {
  const id = ++job, slow = setTimeout(() => { if (id === job) wait.hidden = false; }, 350); $$('.chip[data-src]').forEach((c) => c.setAttribute('aria-pressed', c === chip));
  if (machine && scrollY < innerHeight*.5) { machine.feed(bytes); machine.gulp(); }
  const [r] = await Promise.all([decompile(bytes, name), new Promise((go) => setTimeout(go, machine && scrollY < innerHeight*.5 ? 900 : 0))]); clearTimeout(slow); if (id !== job) return; wait.hidden = true;
  if (r.error !== undefined) tell(r.error === 'stopped' ? 'Stopped. Nothing was changed.' : r.input ? why(name, bytes, r.error) : `Tovek could not decompile ${name}: ${r.error}`, true);
  else { tell(chip ? `This is ${name.replace('.lua', '')}, decompiled in your browser just now.` : `This is your file, decompiled in your browser. It never left this computer.`); print({ name, bytes, source: r.source, ms: r.ms }); if (machine) machine.speak(r.source); }
  const y = $('#try').getBoundingClientRect().top; if (Math.abs(y) > innerHeight*.35) $('#try').scrollIntoView({ behavior: moving ? 'smooth' : 'instant' });
}
const open = async (file) => { if (file) read(new Uint8Array(await file.arrayBuffer()), file.name.replace(/\.(luac|luaubc|luau|txt|bin)$/i, '') .replace(/(\.lua)?$/, '.lua')); };
$$('.pick').forEach((i) => { i.onchange = () => { open(i.files[0]); i.value = ''; }; }); $$('.chip[data-src]').forEach((c) => { c.onclick = async () => { const r = await fetch(c.dataset.src); read(new Uint8Array(await r.arrayBuffer()), c.dataset.name, c); }; });
$('#halt').onclick = () => { stop(); };
for (const e of ['pointerenter', 'focusin']) $$('.open, .chips').forEach((x) => x.addEventListener(e, () => load().catch(() => {}), { once: true }));   // fetch the program when somebody is about to use it
const drop = $('#drop'), files = (e) => e.dataTransfer?.types.includes('Files');
addEventListener('dragover', (e) => { if (!files(e)) return; e.preventDefault(); e.dataTransfer.dropEffect = 'copy'; if (drop.hidden) { drop.hidden = false; load().catch(() => {}); if (machine) machine.want = .55; } });
const away = () => { drop.hidden = true; if (machine) machine.want = 0; }; addEventListener('dragleave', (e) => { if (!e.relatedTarget) away(); }); addEventListener('drop', (e) => { if (!files(e)) return; e.preventDefault(); away(); open(e.dataTransfer.files[0]); });
const copy = $('#copy'); copy.onclick = async () => { try { await navigator.clipboard.writeText(shown.source); copy.textContent = 'Copied'; } catch { const r = document.createRange(); r.selectNodeContents(code); getSelection().removeAllRanges(); getSelection().addRange(r); copy.textContent = 'Press Ctrl+C'; } setTimeout(() => { copy.textContent = 'Copy'; }, 1600); };
$('#save').onclick = () => { const a = document.createElement('a'); a.href = URL.createObjectURL(new Blob([shown.source + '\n'], { type: 'text/plain' })); a.download = shown.name.replace(/\.lua$/, '.luau'); a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 1000); };

// ---- downloads: this computer's own first
const here = /Windows/.test(navigator.userAgent) ? 0 : /Mac/.test(navigator.userAgent) ? 3 : /Linux/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent) ? /aarch64|arm/.test(navigator.userAgent) ? 2 : 1 : -1; if (here >= 0) $$('.dl a')[here].classList.add('here');
