// Tovek in a Web Worker, so that the page never stops. The file comes in by postMessage and the source goes back the same way: nothing is sent anywhere.
'use strict';
let module, x, table;                                   // the compiled program, one running copy of it, and the names of public libraries
const PATIENCE = 250;                                   // the first script waits for those names, but no longer than so many milliseconds
const start = async () => { x = (await WebAssembly.instantiate(module, {})).exports; if (table) teach(); };
const teach = () => { const p = put(table); if (!x.tovek_library?.(p, table.length)) x.tovek_free(p, table.length); };
const put = (bytes) => { const p = x.tovek_alloc(bytes.length); if (!p) throw new Error('out of memory'); new Uint8Array(x.memory.buffer, p, bytes.length).set(bytes); return p; };
const take = (p) => {
  const [status, key, form, length] = new Uint32Array(x.memory.buffer.slice(p, p + 16)), text = new TextDecoder().decode(new Uint8Array(x.memory.buffer, p + 16, length));
  x.tovek_free(p, 16 + length); return { status, key, form, text };
};
async function load() {
  const url = new URL('tovek.wasm', self.location.href);
  try { module = await WebAssembly.compileStreaming(fetch(url)); } catch (e) {
    if (e instanceof WebAssembly.CompileError) throw new Error('this browser is too old to run Tovek');
    const r = await fetch(url); if (!r.ok) throw new Error('Tovek could not be loaded'); module = await WebAssembly.compile(await r.arrayBuffer());
  }
  await start(); const { version } = JSON.parse(take(x.tovek_version()).text); x.tovek_warm(); return version;
}
// Behind the program and never in its way. It lies there compressed: not every server does that for a file it does not know.
async function learn() {
  const r = await fetch(new URL('library.table', self.location.href)); if (!r.ok) return;
  table = new Uint8Array(await new Response(r.body.pipeThrough(new DecompressionStream('gzip'))).arrayBuffer()); if (x) teach();
}
const loading = load();
let queue = loading.then((version) => postMessage({ version }), (e) => postMessage({ failed: String(e.message || e) }));
let names = loading.then(learn).catch(() => {});       // without them everything works as well
onmessage = ({ data: { id, bytes, name } }) => { queue = queue.then(async () => {
  try {
    await loading; if (names) { await Promise.race([names, new Promise((go) => setTimeout(go, PATIENCE))]); names = null; }
    if (!x) await start();
    const file = new Uint8Array(bytes), label = new TextEncoder().encode(name), t = performance.now(), a = put(file), b = put(label);
    const { status, key, form, text } = take(x.tovek_decompile(a, file.length, 0, 0, 0, 0, b, label.length)), ms = performance.now() - t;
    x.tovek_free(a, file.length); x.tovek_free(b, label.length); if (x.memory.buffer.byteLength > 2 ** 28) x = null;   // memory never shrinks: begin again after a huge file
    postMessage(status ? { id, error: text, input: status === 2 } : { id, source: text, ms, key, form });
  } catch (e) { x = null; postMessage({ id, error: `Tovek stopped: ${e.message || e}` }); }
}); };
