// The reader: a compiled script goes in, its source comes out. Everything happens in this browser.
import { load, decompile, stop } from '../v3/tovek/tovek.js';
import { html, tokens, lines, hexRows, prepare } from './luau.js';
const $ = s => document.querySelector(s), $$ = s => [...document.querySelectorAll(s)];

// ---- words
const size = n => n < 1000 ? `${n} byte${n === 1 ? '' : 's'}` : n < 1e6 ? `${(n/1000).toFixed(n < 1e4 ? 1 : 0)} KB` : `${(n/1e6).toFixed(1)} MB`, many = (n, word) => `${n.toLocaleString('en')} ${word}${n === 1 ? '' : 's'}`;
const short = name => name.length > 36 ? `${name.slice(0, 22)}…${name.slice(-12)}` : name;                              // for a heading
const SCRIPT = 'Tovek wants a compiled script.', WANTS = 'It wants Luau bytecode, or the base64 text that script savers write.';
const KINDS = [[/^\x89PNG|^\xff\xd8\xff|^GIF8|^RIFF....WEBP/s, 'is a picture'], [/^PK\x03\x04|^\x1f\x8b|^7z\xbc\xaf|^Rar!/, 'is an archive', 'Unpack it first, then open one script out of it.'], [/^MZ|^\x7fELF|^\xcf\xfa\xed\xfe/, 'is a program for a computer'], [/^%PDF/, 'is a PDF'], [/^OggS|^ID3|^\xff\xfb/, 'is a sound'],
  [/^<roblox[ !]/, 'is a place or a model', 'Tovek reads single scripts: a script saver writes one file for each.'], [/^\x1bLJ/, 'is bytecode of LuaJIT', 'Tovek reads Luau, the language of Roblox.'], [/^\x1bLua/, 'is bytecode of another Lua', 'Tovek reads Luau, the language of Roblox.'], [/^\s*(<!doctype html|<html)/i, 'is a web page'], [/^\s*[{[]\s*("|\{|\[|\]|\})/, 'is a JSON file']];
/** Why a file could not be read: one sentence for the heading, the rest of it, and what the engine said, for a report. */
export function why(name, bytes, error) {
  const head = String.fromCharCode(...bytes.subarray(0, 4000)), text = head.replace(/^\xef\xbb\xbf/, ''), kind = KINDS.find(([test]) => test.test(text)), is = (what, rest = SCRIPT, said) => [`${short(name)} ${what}.`, rest, said], none = () => is('is no script Tovek can read', WANTS);
  if (kind) return is(kind[1], kind[2]);
  if (error === 'the file is empty') { const said = text.match(/^\s*--+\s*(.{4,90}?)\s*$/m); return bytes.length < 1 || !said ? is('is empty', '') : [`There is no script in ${short(name)}.`, `The program that saved it wrote only: “${said[1]}”`]; }
  if (error.startsWith('this is source text')) return /[=(){}]|\b(local|function|return|end)\b/.test(text) ? is('is source code already', 'Tovek wants the compiled script, the one nobody can read.') : is('is a text without a script in it', 'Tovek wants bytecode, or the base64 text that script savers write.');
  if (error.startsWith('base64')) { const at = error.match(/offset (\d+)/)?.[1]; return /^[A-Za-z0-9+/=\s-]{40}/.test(text.replace(/^(--.*\n)+/, '')) ? is('is damaged', `It holds a script as text, but ${/length/.test(error) ? 'a piece of it is missing' : at ? `there is a wrong character at position ${(+at + 1).toLocaleString('en')}` : 'the text is broken'}. Save it again.`) : none(); }
  if (error.includes('no version')) { const v = bytes[0]; return v > 14 && v < 32 && bytes[1] < 8 ? is('is too new', `It says it is Luau bytecode of version ${v}. Tovek reads versions 3 to 14.`) : v && v < 3 && bytes[1] < 32 ? is('is too old', `It is Luau bytecode of version ${v}. Tovek reads versions 3 to 14.`) : none(); }
  if (error.includes('cut off')) return is('breaks off in the middle', 'Tovek does not guess the rest.');
  if (error.includes('budget exceeded')) return is(...LARGE);
  if (/NaN constant|cannot preserve/.test(error)) return [`Tovek writes no code for ${short(name)}.`, 'There is one place in it that it cannot prove, and it does not guess.', error];
  return is('is damaged', 'It looks like a script, but something in it was lost or changed. Tovek does not guess.', error);
}
const LARGE = ['is too large for this page', 'This page reads scripts of up to 16 MB, the program for your computer larger ones.'];
const KEY = { 1: 'the one of Luau itself', 203: 'the one of the Roblox client' };
/** A key other than the usual one was needed: say so. */
const keyed = ({ key, form }) => { const usual = form === 2 ? 203 : 1; return key === usual || !key ? '' : ` Its instructions are written with key ${key}${KEY[key] ? `, ${KEY[key]}` : `, not the usual ${usual}`}. Tovek found that by itself.`; };

// ---- what is on the page
const part = $('#try'), code = $('#code'), slab = $('#slab'), say = $('#say'), wait = $('#wait'), hex = $('#hex'), hint = $('#hint'), both = $('#both'), no = $('#no');
const first = { name: 'Buy.luau', chip: $('.chip'), source: code.textContent, ...prepare(code.textContent), bytes: Uint8Array.from(hex.dataset.bytes.match(/../g), h => parseInt(h, 16)) };
let shown = first, job = 0;
export const sand = { here: () => false, sun: () => null, hold() {}, async wave() {}, goes() {} };     // what the shore and the bar do with it: home.js

// a long source stands in the page piece by piece, each one plain text that never changes: so the browser finds words in it and keeps what is selected.
// Colours and line numbers come when a piece is near: as highlights over the text, or as elements in a browser without them and where the text runs from right to left (each string is then set by itself)
const inks = globalThis.Highlight && CSS.highlights ? Object.fromEntries([...'ksnfc'].map(kind => [kind, new Highlight()])) : null; for (const kind in inks) CSS.highlights.set('luau-' + kind, inks[kind]);
const RTL = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff]|[\ud802\ud803\ud83a\ud83b]/;
function ink(q, on) {
  if (on) q.dataset.n = Array.from({ length: q.count }, (_, i) => q.n + i).join('\n');
  if (!inks || q.rtl) { if (on && !q.lit) { q.lit = []; q.innerHTML = html(q.text); } return; }
  if (on === !!q.lit) return; if (!on) { for (const [kind, range] of q.lit) inks[kind].delete(range); q.lit = null; return; }
  const node = q.firstChild; let at = 0; q.lit = []; if (node) tokens(q.text, (text, kind) => { if (kind) { const range = new StaticRange({ startContainer: node, startOffset: at, endContainer: node, endOffset: at + text.length }); inks[kind].add(range); q.lit.push([kind, range]); } at += text.length; });
}
const near = new IntersectionObserver(L => { for (const e of L) ink(e.target, e.isIntersecting); }, { root: code, rootMargin: '1400px 0px' });
// Safari does not paint highlights that were set while their text was skipped by content-visibility: they are set again when it is drawn
if (inks) code.addEventListener('contentvisibilityautostatechange', e => { const L = e.target.lit; if (!e.skipped && L) requestAnimationFrame(() => { if (e.target.lit === L) for (const [kind, range] of L) { inks[kind].delete(range); inks[kind].add(range); } }); }, true);
function draw({ pieces, count, wide }) {
  near.disconnect(); const box = code.firstElementChild; for (const kind in inks) inks[kind].clear();
  box.replaceChildren(...pieces.map(([n, text, count]) => { const q = document.createElement('span'); q.className = 'q'; q.textContent = text; q.style.setProperty('--n', count); return Object.assign(q, { n, text, count, rtl: RTL.test(text) }); }));
  box.style.setProperty('--wide', wide); code.style.setProperty('--digits', Math.max(2, String(count).length)); slab.style.setProperty('--count', count); code.scrollTo(0, 0); ink(box.firstElementChild, true); for (const q of box.children) near.observe(q);
}
// on paper: all of it, with its numbers and colours; afterwards only what is near
addEventListener('beforeprint', () => { for (const q of $$('#code .q')) if (q.text !== undefined) ink(q, true); }); addEventListener('afterprint', () => { near.disconnect(); for (const q of $$('#code .q')) if (q.text !== undefined) near.observe(q); });
// the bytes: only the rows that are seen, and they run along with the source
const ROW = 8;
function bytes() {
  const pane = hex.parentElement, lh = parseFloat(getComputedStyle(hex).lineHeight), rows = Math.ceil(shown.bytes.length/ROW), view = pane.clientHeight; if (!view) return;
  const top = code.scrollTop/Math.max(1, code.scrollHeight - code.clientHeight)*Math.max(0, rows*lh - view + 60), from = Math.max(0, Math.floor(top/lh) - 2), to = Math.min(rows, from + Math.ceil(view/lh) + 5);
  hex.style.transform = `translateY(${from*lh - top}px)`; hex.innerHTML = hexRows(shown.bytes, from, to, ROW);
}
const page = $('.page'), edge = () => { page.style.setProperty('--bar', `${code.offsetWidth - code.clientWidth}px`); page.classList.toggle('more', code.scrollWidth - code.clientWidth - code.scrollLeft > 6); };        // lines go on to the right: they fade there
let asked = 0; const later = () => { asked ||= requestAnimationFrame(() => { asked = 0; bytes(); edge(); }); }; code.addEventListener('scroll', later, { passive: true }); new ResizeObserver(later).observe(slab);

const moving = () => document.documentElement.classList.contains('live'), seen = e => { const b = e.getBoundingClientRect(); return b.height > 0 && b.bottom > 0 && b.top < innerHeight; }, behavior = () => moving() ? 'smooth' : 'instant';
const make = (name, text, more = {}) => Object.assign(document.createElement(name), { textContent: text }, more), bad = on => { part.classList.toggle('bad', on); both.hidden = on; no.hidden = !on; hint.classList.toggle('bad', on); };
/** The words beside the source. `spoken` stands under the buttons of the shore as well: a screen reader hears it there */
function tell(text, spoken = text, ...more) { bad(false); say.replaceChildren(text, ...more); hint.textContent = spoken; }
/** A file that is no script: the heading says what it is, and the source of before is dimmed */
async function refuse([head, rest, said]) {
  bad(true); no.textContent = head; say.replaceChildren(rest, ...said ? [make('small', `Tovek says: ${said}`)] : []); hint.textContent = `${head} ${rest}`.trim();
  const show = () => { if (!seen(no) && !seen(hint)) { sand.goes(); part.scrollIntoView({ behavior: behavior() }); } };        // dropped somewhere else on the page: show the answer
  if (document.fullscreenElement) { await document.exitFullscreen(); setTimeout(show, 700); } show();        // half a second after the full screen the browser goes back to where the page was: so once more
}
function print(r) {
  shown = r; draw(r); const { count, calls } = r;
  $('#in').textContent = size(r.bytes.length); $('#outn').textContent = many(count, 'line'); $('#name').textContent = r.name; bytes();
  $('#f-calls').textContent = calls.toLocaleString('en'); $('#f-calls-t').textContent = calls ? `call${calls === 1 ? '' : 's'} brought back. The compiler had put a copy of the function there. The comment beside ${calls === 1 ? 'the call' : 'each call'} says so, because a hook will not see that place.` : 'calls brought back. Tovek found no copied function here that it could prove. Where it does, it writes the call again.';
  $('#f-ms').textContent = r.ms < .05 ? 'under 1 ms' : r.ms < 1000 ? `${r.ms.toFixed(r.ms < 10 ? 1 : 0)} ms` : `${(r.ms/1000).toFixed(1)} s`; $('#f-ms-t').textContent = 'to decompile it, in this browser. For a whole folder take the program.';
}
const sweep = () => { slab.classList.remove('dim', 'fresh'); void slab.offsetWidth; slab.classList.add('fresh'); };      // the line of light passes once, and the source is lit
const rest = () => new Promise(done => { let y = scrollY, still = 0; const t0 = performance.now(), f = t => { still = scrollY === y ? still + 1 : 0; y = scrollY; still > 5 || t - t0 > 1600 ? done() : requestAnimationFrame(f); }; requestAnimationFrame(f); });        // the page has come to rest
/** To the reader, when it is not there already; to the source itself where the words above it would fill half of a low window. Says whether the page moves */
function go() { const gap = parseFloat(getComputedStyle(part).scrollMarginTop), top = e => e.getBoundingClientRect().top, to = top(slab) - top(part) + gap > innerHeight*.45 ? slab : part, y = top(to); if (y <= innerHeight*.35 && y >= -innerHeight*.5) return false; sand.goes(); to.scrollIntoView({ behavior: behavior() }); return true; }
const mark = chip => { for (const c of $$('.chip')) c.setAttribute('aria-pressed', c === chip); };

// ---- reading. Tovek itself (0.8 MB) comes after the first picture: then the page can read without a connection
let there = false; export const ahead = () => load().then(() => { there = true; }, () => {});
/** What stands there while somebody waits: nothing at first, then a word and a button to stop it. On the shore the word stands under the buttons, and the page goes on to the reader only when it takes long */
function busy(id, shore) {
  const T = [], at = (ms, f) => T.push(setTimeout(() => { if (id === job) f(); }, ms)), word = () => { wait.firstElementChild.textContent = hint.textContent = there ? 'Reading it now.' : 'Tovek is on its way. It has to come only once.'; }, panel = () => { word(); wait.hidden = false; go(); };
  let over = false; if (!there) ahead().then(() => { if (!over && id === job && (!wait.hidden || shore)) word(); });
  if (shore) { at(350, word); at(there ? 1500 : 5000, panel); } else at(350, panel); return () => { over = true; T.forEach(clearTimeout); };
}
/** Everything that is opened goes this way, and the newest wins, however long an older one takes. `get` gives the bytes, or throws the words of refuse() */
async function take(get, name, { chip = null, note = '', file = name } = {}) {
  const id = ++job, shore = sand.here(), over = busy(id, shore); mark(chip); if (shore) sand.hold(true);
  let r, bytes; try { bytes = await get(); if (id === job) r = await decompile(bytes, name.replace(/\.luau$/, '.lua')); } catch (e) { r = { words: Array.isArray(e) ? e : ['This did not work.', String(e?.message ?? e)] }; }
  over(); if (id !== job) return; wait.hidden = true; sand.hold(false);
  if (r.words || r.error !== undefined) {
    mark(shown.chip); if (r.error === 'stopped') { there = false; return tell('Stopped. Nothing was changed.'); }
    return refuse(r.words ?? (r.start ? ['Tovek itself could not start here.', /too old/.test(r.error) ? 'This browser is too old. The program for your computer does not need one.' : 'Is there a connection? Your file is not the reason. Try it again in a moment.'] : why(file, bytes, r.error)));
  }
  const { source, ...said } = r, by = chip?.dataset.by; print({ name, chip, bytes, source, ...said, ...prepare(source.trimEnd()) });
  const spoken = `${name}: ${size(bytes.length)} in, ${many(shown.count, 'line')} out.`;
  if (!shown.count) tell(`There is no code in ${file}. The script is empty.`); else if (by) tell(`This is ${name}, an open source library by ${by} (`, spoken, make('a', 'MIT licence', { href: chip.dataset.licence }), /take their names from there/.test(source.slice(0, 400)) ? '). Tovek knows it and writes the names its author chose.' : ').');
  else tell(chip ? `This is ${name}, a small script of ours, decompiled in your browser just now.` : `This is ${name}, decompiled in your browser. Nothing was sent anywhere.${note}${keyed(r)}`, spoken);
  slab.classList.remove('fresh'); slab.classList.add('dim'); await sand.wave(shown.pieces.slice(0, 5).map(p => p[1]).join('\n')); if (id !== job) return;
  if (go() && moving()) await rest(); if (id !== job) return; sweep(); if ($('#top').contains(document.activeElement)) code.focus({ preventScroll: true });        // who came by keyboard goes on in the source, not back on the shore
}
const clean = name => name.replace(/\.(luac|luauc|luaubc|luau|txt|bin)$/i, '').replace(/(\.lua)?$/, '.luau');
const open = (file, note) => file && take(async () => {
  if (file.size > 2 ** 26) throw [`${short(file.name)} ${LARGE[0]}.`, `It has ${size(file.size)}. ${LARGE[1]}`];
  try { return new Uint8Array(await file.arrayBuffer()); } catch { throw [`${short(file.name)} cannot be opened.`, 'If it is a folder, open one script out of it. The program for your computer reads whole folders.']; }
}, clean(file.name), { note, file: file.name });
const only = n => n > 1 ? ` Only the first of ${n} files is open. The program for your computer reads whole folders.` : '';
for (const i of $$('.pick')) i.onchange = () => { open(i.files[0]); i.value = ''; };
for (const chip of $$('.chip')) chip.onclick = () => take(async () => { const r = await fetch(chip.dataset.src).catch(() => null); if (!r?.ok) throw ['This sample could not be loaded.', 'Is there a connection?']; return new Uint8Array(await r.arrayBuffer()); }, chip.dataset.name, { chip });
$('#halt').onclick = () => stop();
let ours = 0; $('#ours').onclick = () => { const C = $$('.chip:not([data-by])'); ours = ours % (C.length - 1) + 1; C[ours].click(); };        // our own ones in turn; the first of them stands in the sand already
const full = $('#full'); full.hidden = !document.fullscreenEnabled; full.onclick = () => document.fullscreenElement ? document.exitFullscreen() : slab.requestFullscreen();
slab.addEventListener('fullscreenchange', () => { full.textContent = document.fullscreenElement ? 'Close' : 'Full screen'; });
for (const e of ['pointerenter', 'focusin']) for (const x of $$('.open, .chips, #ours')) x.addEventListener(e, ahead, { once: true });   // who saves data has not loaded it yet

// ---- a file over the page, and Ctrl+V
const drop = $('#drop'), files = e => e.dataTransfer?.types.includes('Files');
addEventListener('dragover', e => {
  if (!files(e)) return; e.preventDefault(); e.dataTransfer.dropEffect = 'copy'; if (!drop.hidden) return; const sun = sand.sun(); drop.hidden = false; drop.classList.toggle('beach', !!sun); for (const k in sun) drop.style.setProperty(`--${k}`, `${sun[k]}px`);
  document.documentElement.classList.add('holding'); ahead(); sand.hold(true);
});
const away = () => { drop.hidden = true; document.documentElement.classList.remove('holding'); sand.hold(false); }; addEventListener('dragleave', e => { if (!e.relatedTarget) away(); });
addEventListener('drop', e => { if (!files(e)) return; e.preventDefault(); away(); const F = [...e.dataTransfer.files], E = [...e.dataTransfer.items].filter(i => i.kind === 'file').map(i => i.webkitGetAsEntry?.()); open(F.find((_, i) => !E[i]?.isDirectory) ?? F[0], only(F.length)); });
addEventListener('paste', e => {
  if (e.target.closest?.('input:not([type=file]), textarea, [contenteditable]')) return; const F = e.clipboardData.files, text = e.clipboardData.getData('text/plain');
  if (F.length) { e.preventDefault(); open(F[0], only(F.length)); } else if (text.trim()) { e.preventDefault(); take(async () => new TextEncoder().encode(text), 'Pasted.luau', { file: 'What you pasted' }); }
});

const copied = async (button, text, what) => { button.dataset.was ??= button.textContent; clearTimeout(button.back); try { await navigator.clipboard.writeText(text); button.textContent = 'Copied'; } catch { const r = document.createRange(); r.selectNodeContents(what); getSelection().removeAllRanges(); getSelection().addRange(r); button.textContent = 'Press Ctrl+C'; } button.back = setTimeout(() => { button.textContent = button.dataset.was; }, 1600); };
$('#copy').onclick = e => copied(e.currentTarget, shown.source, code); for (const b of $$('.term button')) b.onclick = () => copied(b, b.dataset.copy, b.parentElement);
$('#save').onclick = () => { const a = make('a', '', { href: URL.createObjectURL(new Blob([shown.source], { type: 'text/plain' })), download: shown.name }); a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 1000); };
code.addEventListener('keydown', e => { if ((e.ctrlKey || e.metaKey) && e.key === 'a') { e.preventDefault(); getSelection().selectAllChildren(code); } });       // Ctrl+A in the source means the source
later(); for (const i of $$('.pick')) if (i.files[0]) i.onchange();        // chosen before this script was there
/** The lines for the sand: from the first function on, without comments, two spaces for a tab. */
export function firstLines(source, rows) {
  const L = lines(source.slice(0, 60000)).map(l => l.filter(([, kind]) => kind !== 'c').map(([text, kind]) => [text.replace(/\t/g, '  '), kind])), at = Math.max(0, L.findIndex(l => l.some(([text]) => text === 'function')));
  return L.slice(at, at + rows).map(l => { const end = l.at(-1); if (end) end[0] = end[0].trimEnd(); return l; });
}
