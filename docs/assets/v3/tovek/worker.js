// Tovek in a Web Worker, so that the page never stops. The file comes in by postMessage and the source goes back the same way: nothing is sent anywhere.
'use strict';
let module, x;                                          // the compiled program, and one running copy of it
const start = async () => { x = (await WebAssembly.instantiate(module, {})).exports; };
const put = (bytes) => { const p = x.tovek_alloc(bytes.length); if (!p) throw new Error('out of memory'); new Uint8Array(x.memory.buffer, p, bytes.length).set(bytes); return p; };
const take = (p) => {
  const [status, , , length] = new Uint32Array(x.memory.buffer.slice(p, p + 16)), text = new TextDecoder().decode(new Uint8Array(x.memory.buffer, p + 16, length));
  x.tovek_free(p, 16 + length); return { status, text };
};
async function load() {
  const url = new URL('tovek.wasm', self.location.href);
  try { module = await WebAssembly.compileStreaming(fetch(url)); } catch (e) {
    if (e instanceof WebAssembly.CompileError) throw new Error('this browser is too old to run Tovek');
    const r = await fetch(url); if (!r.ok) throw new Error('Tovek could not be loaded'); module = await WebAssembly.compile(await r.arrayBuffer());
  }
  await start(); const { version } = JSON.parse(take(x.tovek_version()).text); x.tovek_warm(); return version;
}
const loading = load();
let queue = loading.then((version) => postMessage({ version }), (e) => postMessage({ failed: String(e.message || e) }));
onmessage = ({ data: { id, bytes, name } }) => { queue = queue.then(async () => {
  try {
    await loading; if (!x) await start();
    const file = new Uint8Array(bytes), label = new TextEncoder().encode(name), t = performance.now(), a = put(file), b = put(label);
    const { status, text } = take(x.tovek_decompile(a, file.length, 0, 0, 0, 0, b, label.length)), ms = performance.now() - t;
    x.tovek_free(a, file.length); x.tovek_free(b, label.length); if (x.memory.buffer.byteLength > 2 ** 28) x = null;   // memory never shrinks: begin again after a huge file
    postMessage(status ? { id, error: text, input: status === 2 } : { id, source: text, ms });
  } catch (e) { x = null; postMessage({ id, error: `Tovek stopped: ${e.message || e}` }); }
}); };
