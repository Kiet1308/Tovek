// Luau as text with colours. Kinds: k word of the language, s string, n number, f function that is called, c comment, '' the rest.
const WORDS = new Set('and break do else elseif end false for function if in local nil not or repeat return then true until while'.split(' '));
const AT_START = new Set('class continue export extends private public type'.split(' '));      // words only where a line begins or after another of them
const TOKEN = /(--\[(=*)\[[\s\S]*?\]\2\]|--[^\n]*)|("[^"\\\n]*(?:\\[\s\S][^"\\\n]*)*"|'[^'\\\n]*(?:\\[\s\S][^'\\\n]*)*'|`[^`\\]*(?:\\[\s\S][^`\\]*)*`|\[(=*)\[[\s\S]*?\]\4\])|(\b\d[\w.]*)|([A-Za-z_]\w*)/g;

export function tokens(source, each) {
  let at = 0;
  for (const m of source.matchAll(TOKEN)) {
    const word = m[6], after = m.index + m[0].length;
    const kind = m[1] ? 'c' : m[3] ? 's' : m[5] ? 'n' : WORDS.has(word) || AT_START.has(word) && /(^|\n|\b(export|private|public))[ \t]*$/.test(source.slice(Math.max(0, m.index - 24), m.index)) && /^(\s*$| +\w|\n)/.test(source.slice(after, after + 9)) ? 'k' : source[after] === '(' || source[after] === '"' ? 'f' : '';
    if (!kind) continue;
    if (m.index > at) each(source.slice(at, m.index), '');
    each(m[0], kind); at = after;
  }
  if (at < source.length) each(source.slice(at), '');
}

/** The source as lines of [text, kind]. */
export function lines(source) {
  const all = [[]];
  tokens(source, (text, kind) => text.split('\n').forEach((part, i) => { if (i) all.push([]); if (part) all.at(-1).push([part, kind]); }));
  return all;
}

const SAFE = { '&': '&amp;', '<': '&lt;', '>': '&gt;' };
const mark = (text, kind) => { const t = text.replace(/[&<>]/g, x => SAFE[x]); return kind ? `<i class="${kind}">${t}</i>` : t; };
export function html(source) { let r = ''; tokens(source, (text, kind) => { r += mark(text, kind); }); return r; }
/** HTML with a box for every line. */
export const boxes = source => lines(source).map(line => `<span class="l">${line.map(part => mark(...part)).join('') || '\n'}</span>`).join('');

const widest = lines => { let w = 0; for (const l of lines) if (l.length + 12 > w) w = Math.max(w, l.length + 3*(l.match(/\t/g)?.length ?? 0)); return w; };
const LONG = 100_000;                                        // letters of one line that are shown: a browser draws nothing of a line of three million
const cut = line => line.length > LONG ? `${line.slice(0, LONG)} \u2026 ${(line.length - LONG).toLocaleString('en')} letters more in this line: Copy and Save have all of them` : line;
/** All the page has to know to show a source: { pieces: [[first line, text, lines], ..], count, wide, calls }. 60,000 lines take 15 ms. */
export function prepare(source) {
  let wide = 0, count = 0, parts; try { parts = pieces(source); } catch { parts = [[1, source]]; }        // a browser may give up on a string of many megabytes: then without its pieces
  const all = parts.map(([n, text]) => { const L = text.split('\n').map(cut); wide = Math.max(wide, widest(L)); count += L.length; return [n, L.join('\n'), L.length]; });
  return { pieces: all, count: source ? count : 0, wide, calls: source.split('-- inferred equivalent call').length - 1 };
}
/** Cuts a long source into pieces of about `size` lines, never inside a string or comment that goes over several lines: [[first line, text], ..]. */
function pieces(source, size = 200) {
  const r = [], long = source.matchAll(TOKEN); let from = 0, line = 1, count = 0, first = 1, at = -1, end = 0;
  const past = i => { while (end <= i) { const m = long.next().value; if (!m) { end = Infinity; at = Infinity; break; } if (m[0].includes('\n')) { at = m.index; end = at + m[0].length; } else if (m.index > i) { at = m.index; end = at; break; } } return at < i && i < end; };
  for (let i = source.indexOf('\n'); i >= 0; i = source.indexOf('\n', i + 1)) { line++; if (++count >= size && !past(i)) { r.push([first, source.slice(from, i)]); from = i + 1; first = line; count = 0; } }
  r.push([first, source.slice(from)]); return r;
}

const seen = b => b > 32 && b < 127;
/** Some rows of a file as a hex editor shows them, HTML. Runs of three and more letters are names and texts: they are set off. */
export function hexRows(bytes, from, to, width = 8) {
  let left = '', right = '';
  for (let r = from; r < to; r++) {
    for (let i = r*width; i < Math.min(bytes.length, r*width + width); i++) {
      const b = bytes[i], h = b.toString(16).toUpperCase().padStart(2, '0'); let n = seen(b) ? 1 : 0;
      if (n) { for (let k = i - 1; n < 3 && seen(bytes[k]); k--) n++; for (let k = i + 1; n < 3 && seen(bytes[k]); k++) n++; }
      left += n > 2 ? `<b>${h}</b> ` : h + ' '; right += seen(b) ? String.fromCharCode(b).replace(/[&<>]/, x => SAFE[x]) : '<s>\u00b7</s>';
    }
    left += '\n'; right += '\n';
  }
  return `<span>${left}</span><span class="t">${right}</span>`;
}
