// Tovek V3 Beta in the browser.   decompile(bytes, 'Name.lua') -> { source, ms } or { error }
let worker, ready, jobs = new Map(), n = 0;
const settle = (r) => { for (const f of jobs.values()) f(r); jobs.clear(); };

/** Starts the worker once and answers with the version. */
export function load() {
  return ready ??= new Promise((yes, no) => {
    const fail = (message) => { no(new Error(message)); stop(message); };
    worker = new Worker(new URL('worker.js', import.meta.url));
    fetch(new URL('tovek.wasm', import.meta.url)).catch(() => {});   // on its way while the worker starts, which then finds it in the cache
    worker.onerror = (e) => fail(e.message || 'the worker could not start');
    worker.onmessage = ({ data }) => { if (data.version) yes(data.version); else if (data.failed) fail(data.failed); else { jobs.get(data.id)?.(data); jobs.delete(data.id); } };
  });
}
export async function decompile(bytes, name = '') {
  try { await load(); } catch (e) { return { error: e.message }; }
  if (!worker) return { error: 'stopped' };
  const id = ++n, copy = bytes.slice().buffer;
  return new Promise((done) => { jobs.set(id, done); worker.postMessage({ id, bytes: copy, name }, [copy]); });
}
/** Gives up on whatever is running. The next call starts again. */
export function stop(error = 'stopped') { worker?.terminate(); worker = ready = undefined; settle({ error }); }
