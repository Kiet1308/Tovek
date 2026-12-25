// The browser build must print what the command line prints, before and after it is given the names of public libraries.
//   node scripts/check_browser.mjs <luau-lifter> [tovek.wasm] [folders with *.luaubc]
// Beside the module stands library.table, as scripts/build_browser.py writes both.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { runInNewContext } from 'node:vm';
import { gunzipSync } from 'node:zlib';

const root = join(import.meta.dirname, '..');
const [cli, wasm = join(root, 'docs/assets/v3/tovek/tovek.wasm'), ...given] = process.argv.slice(2);
if (!cli) throw new Error('usage: node scripts/check_browser.mjs <luau-lifter> [tovek.wasm] [folders]');
// The samples of the page are of one bytecode version, the fixtures of four.
const folders = given.length ? given : ['docs/assets/v26/tovek/samples', 'luau-lifter/tests/fixtures'].map((folder) => join(root, folder));
const module = await WebAssembly.compile(readFileSync(wasm)), zipped = readFileSync(join(dirname(wasm), 'library.table')), table = gunzipSync(zipped);

/** A running module, and whether it took each of these tables. */
async function run(...tables) {
  const { exports: x } = await WebAssembly.instantiate(module, {});
  const put = (bytes) => { const p = x.tovek_alloc(bytes.length); new Uint8Array(x.memory.buffer, p, bytes.length).set(bytes); return p; };
  const take = (p) => {
    const [status, key, form, length] = new Uint32Array(x.memory.buffer.slice(p, p + 16));
    const text = new TextDecoder().decode(new Uint8Array(x.memory.buffer, p + 16, length));
    x.tovek_free(p, 16 + length);
    return { status, key, form, text };
  };
  const decompile = (bytes, name) => {
    const n = new TextEncoder().encode(name), a = put(bytes), b = put(n);
    const r = take(x.tovek_decompile(a, bytes.length, 0, 0, 0, 0, b, n.length));
    x.tovek_free(a, bytes.length); x.tovek_free(b, n.length);
    return r;
  };
  const took = tables.map((bytes) => x.tovek_library(put(bytes), bytes.length) === 1);
  return { x, decompile, took, version: () => take(x.tovek_version()).text };
}

const bare = await run(), taught = await run(table.subarray(0, table.length - 1), Buffer.from('<html>'), table);
assert.deepEqual(taught.took, [false, false, true], 'a table that is cut off is refused, the whole one is not');
console.log(bare.version(), 'warm-up', bare.x.tovek_warm(), 'bytes');
let bad = 0, named = 0, files = folders.flatMap((folder) => readdirSync(folder).filter((f) => f.endsWith('.luaubc')).map((f) => join(folder, f)));
for (const path of files) {
  const file = basename(path), name = `${basename(file, '.luaubc')}.lua`, bytes = readFileSync(path);
  const native = (...options) => execFileSync(cli, [path, '--script-name', name, ...options], { encoding: 'utf8', maxBuffer: 1 << 28 }).replace(/\r\n/g, '\n').trimEnd();
  const start = performance.now(), here = taught.decompile(bytes, name), ms = performance.now() - start;
  const plain = native('--no-library-names'), full = native();
  const same = here.status === 0 && here.text.trimEnd() === full && bare.decompile(bytes, name).text.trimEnd() === plain;
  if (full !== plain) named++;
  // The form the Roblox client's scripts are saved in: a comment, then base64.
  const text = taught.decompile(new TextEncoder().encode(`-- saved\n${bytes.toString('base64')}\n`), name);
  const saved = text.status === 0 && text.form === 2 && text.key === here.key;
  if (!same || !saved) bad++;
  console.log(same && saved ? 'same' : 'DIFFERENT', file, `${bytes.length} bytes, ${ms.toFixed(1)} ms`, same && saved ? '' : JSON.stringify([here.status, text]).slice(0, 300));
}
for (const [what, bytes] of [['an empty file', new Uint8Array()], ['noise', new Uint8Array(300).fill(9)], ['a poem', new TextEncoder().encode('roses are red')]]) {
  const r = taught.decompile(bytes, '');
  if (r.status !== 2) bad++;
  console.log(r.status === 2 ? 'refused' : 'ACCEPTED', what, '-', r.text.slice(0, 90));
}
// An empty program by somebody who multiplies its operations, PREPVARARGS and RETURN, with 77.
const stored = (operation) => [...Array(256).keys()].find((byte) => (byte * 77) % 256 === operation);
const other = taught.decompile(new Uint8Array([3, 0, 1, 1, 0, 0, 1, 2, stored(65), 0, 0, 0, stored(22), 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]), '');
if (other.status !== 0 || other.key !== 77) bad++;
console.log(other.status === 0 && other.key === 77 ? 'read' : 'REFUSED', 'a script with key 77', other.text);

// The worker of the page: the table is asked for behind the program, one script waits for it a little, and none is lost without it.
const library = readFileSync(join(root, 'luau-lifter/tests/fixtures/public_library.luaubc'));
const sleep = (ms) => new Promise((go) => setTimeout(go, ms));
async function page(tableAfter, answer, comes, slower = 1) {
  const told = [], asked = [], start = performance.now(), waiting = new Map();
  const world = {
    onmessage: null,
    self: { location: { href: 'http://page/worker.js' } }, WebAssembly, URL, Response, DecompressionStream, TextDecoder, TextEncoder, Uint8Array, Uint32Array, performance,
    setTimeout: (go, ms) => setTimeout(go, ms * slower),
    fetch: async (url) => {
      asked.push(`${basename(url.pathname)} behind ${told.length}`);
      if (url.pathname.endsWith('.wasm')) return new Response(readFileSync(wasm), { headers: { 'content-type': 'application/wasm' } });
      await sleep(tableAfter); return answer();
    },
    postMessage: (message) => { told.push(message); waiting.get(message.id)?.(message); },
  };
  runInNewContext(readFileSync(join(root, 'docs/assets/v3/tovek/worker.js'), 'utf8'), world);
  let id = 0;
  const script = async () => {
    const { source } = await new Promise((done) => { waiting.set(++id, done); world.onmessage({ data: { id, bytes: new Uint8Array(library).buffer, name: 'timer.lua' } }); });
    return source.startsWith('-- 12 of 12 functions');
  };
  const first = await script(), waited = performance.now() - start;
  for (let left = comes ? 100 : 5; left && !(await script()); left--) await sleep(100);
  return { asked, waited, names: [first, await script()] };
}
// The first script waits 250 ms for the table, which a busy machine may need longer to unpack: there the page's clock goes slower.
const whole = () => new Response(zipped), soon = await page(20, whole, true, 40), late = await page(1500, whole, true);
const never = await page(20, () => new Response('', { status: 404 })), broken = await page(20, () => new Response('<html>'));
console.log('worker', JSON.stringify({ soon, late, never, broken }));
assert.deepEqual(soon.asked, ['tovek.wasm behind 0', 'library.table behind 1'], 'the table comes behind the program');
assert.deepEqual([soon, late, never, broken].map((page) => page.names), [[true, true], [false, true], [false, false], [false, false]]);
assert(late.waited < 1200, 'a script waited for the table until it came');
if (!files.length || !named || bad) { console.error(`${bad} of ${files.length} differ, ${named} have names of a library`); process.exit(1); }
console.log(`${files.length} files are the same, ${named} of them with names of a library`);
