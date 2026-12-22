// Luau in the page's colours. `marks` gives one letter per character: k keyword, s text, n number, f call, c comment, space the rest.
const KEY = new Set('and break continue do else elseif end false for function if in local nil not or repeat return then true until while'.split(' '));
const TOKEN = /(--\[(=*)\[[\s\S]*?\]\2\]|--[^\n]*)|("(?:[^"\\\n]|\\[\s\S])*"|'(?:[^'\\\n]|\\[\s\S])*'|`(?:[^`\\]|\\[\s\S])*`|\[(=*)\[[\s\S]*?\]\4\])|(\b\d[\w.]*)|([A-Za-z_]\w*)/g;

export function tokens(source, each) {
  let at = 0;
  for (const m of source.matchAll(TOKEN)) {
    const kind = m[1] ? 'c' : m[3] ? 's' : m[5] ? 'n' : KEY.has(m[6]) ? 'k' : source[m.index + m[0].length] === '(' ? 'f' : '';
    if (!kind) continue;
    if (m.index > at) each(source.slice(at, m.index), ' ');
    each(m[0], kind); at = m.index + m[0].length;
  }
  if (at < source.length) each(source.slice(at), ' ');
}
export function marks(source) { let r = ''; tokens(source, (text, kind) => { r += kind.repeat(text.length); }); return r; }

const safe = { '&': '&amp;', '<': '&lt;', '>': '&gt;' };
/** One <span class="l"> with its number per line, in blocks of 200 so that the browser only lays out what is on the screen. */
export function html(source) {
  let r = '<span class="q"><span class="l" data-n="1">', n = 1;
  tokens(source, (text, kind) => {
    text.split('\n').forEach((part, i) => {
      if (i) r += `${n++ % 200 ? '</span>' : '</span></span><span class="q">'}<span class="l" data-n="${n}">`;
      if (part) { part = part.replace(/[&<>]/g, (x) => safe[x]).replace(/\t/g, '    '); r += kind === ' ' ? part : `<i class="${kind}">${part}</i>`; }
    });
  });
  return r + '</span></span>';
}
export const INK = { ' ': [.80, .95, .87], k: [.10, .92, .42], s: [1, .62, .32], n: [1, .62, .32], f: [1, 1, 1], c: [.33, .52, .42] };
