// Kiểm tra Worker đã build trong workerd cục bộ; không gọi deployment thật.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
const build = resolve(process.argv[2] ?? 'luau-worker/build');
const require = createRequire(resolve(process.argv[3] ?? '.', 'package.json'));
const { Miniflare, Log, LogLevel } = require('miniflare');
const secret = randomUUID();
const manifest = {
  mainModule: 'index.js',
  modules: {
    'index.js': { type: 'esm', contents: readFileSync(resolve(build, 'index.js'), 'utf8') },
    'index_bg.wasm': { type: 'wasm', contents: new Uint8Array(readFileSync(resolve(build, 'index_bg.wasm'))) },
  },
};
function runtime(env = {}) {
  return new Miniflare({
    workers: [{ config: { name: 'review-test', compatibilityDate: '2026-06-15', manifest, env } }],
    log: new Log(LogLevel.ERROR),
    telemetry: { enabled: false },
  });
}
function abc(op, a=0, b=0, c=0) { return (op | a<<8 | b<<16 | c<<24) >>> 0; }
function chunk(words, constants=[]) {
  const data = [...[6,3,0,0,1,3,0,0,0,0,0,words.length]];
  for (const word of words) data.push(word&255,(word>>>8)&255,(word>>>16)&255,word>>>24);
  data.push(constants.length,...constants.flat(),0,0,0,0,0,0);
  return Buffer.from(data).toString('base64');
}
function integer(n) {
  const bytes=[9,0];
  do { const low=Number(n&127n);n>>=7n;bytes.push(low|(n?128:0)); } while(n);
  return bytes;
}
const good=chunk([abc(4,0,7),abc(22,0,2)]);
// Missing numeric step deliberately reaches the lift invariant. The public
// try API must catch it on the actual unwind-enabled wasm build as well.
const panic=chunk([abc(56),abc(22,0,1)]);
const big=chunk([abc(5),abc(22,0,2)],[integer(4294967297n)]);
const capture=readFileSync(new URL('../luau-lifter/tests/fixtures/inlined_capture_before_return.luaubc', import.meta.url));
const body=JSON.stringify({key:1,scripts:[
  {id:'before',encoded_bytecode:good},
  {id:'panic',encoded_bytecode:panic},
  {id:'after',encoded_bytecode:good},
  {id:'integer',encoded_bytecode:big},
  {id:'capture',encoded_bytecode:capture.toString('base64')},
]});
const mf = runtime({ AUTH_SECRET: { type: 'text', value: secret } });
try {
  const unauthorized=await mf.dispatchFetch('http://localhost/decompile_batch',{method:'POST',body});
  assert.equal(unauthorized.status,403);
  const profile = readFileSync(new URL('../luau-lifter/tests/fixtures/builtin_profiles.luaubc', import.meta.url));
  const profileBatch = flags => JSON.stringify({key:1, flags, scripts:[
    {id:'profile', encoded_bytecode:profile.toString('base64')},
  ]});
  for (const [policy, mask, portable] of [
    ['preserve-builtin-arity', 1 << 10, true],
    ['assume-standard-libraries', 1 << 8, false],
  ]) {
    const raw=await mf.dispatchFetch('http://localhost/decompile',{
      method:'POST', body:profile, headers:{Authorization:secret,'Content-Type':'application/octet-stream',
      'X-Encode-Key':'1','X-Decompile-Flags':policy+'|preserve-call-frames'},
    });
    assert.equal(raw.status,200);
    const source=await raw.text();
    assert.equal(source.includes('return (math.abs('),portable);
    assert.equal(source.includes('return (math.modf('),true);
    const batch=await mf.dispatchFetch('http://localhost/decompile_batch',{
      method:'POST',body:profileBatch(mask),headers:{Authorization:secret,'Content-Type':'application/json',
      'X-Decompile-Flags':'preserve-call-frames'},
    });
    assert.equal(batch.status,200);
    assert.equal((await batch.json()).results[0].decompilation,source);
  }
  const conflict=await mf.dispatchFetch('http://localhost/decompile_batch',{
    method:'POST',body:profileBatch('assume-standard-libraries'),
    headers:{Authorization:secret,'Content-Type':'application/json','X-Decompile-Flags':'preserve-builtin-arity'},
  });
  assert.equal(conflict.status,400);
  // Optional generated suite. Send the same bytecode through both entry
  // points before asking the independent VM to execute the result.
  if (process.argv[4]) {
    const samples=JSON.parse(readFileSync(process.argv[4],'utf8'));
    for(let first=0;first<samples.length;first+=16) {
      const scripts=samples.slice(first,first+16);
      const response=await mf.dispatchFetch('http://localhost/decompile_batch',{
        method:'POST',headers:{Authorization:secret,'Content-Type':'application/json'},
        body:JSON.stringify({key:1,scripts}),
      });
      assert.equal(response.status,200);
      const {results}=await response.json();
      assert.equal(results.length,scripts.length);
      for(const [index,script] of scripts.entries()){
        const item=results[index];
        assert.equal(item.id,script.id);
        assert.equal(item.ok,true,item.error);
        const single=await mf.dispatchFetch('http://localhost/decompile',{
          method:'POST',headers:{Authorization:secret,'Content-Type':'application/octet-stream','X-Encode-Key':'1'},
          body:Buffer.from(script.encoded_bytecode,'base64'),
        });
        assert.equal(single.status,200);
        assert.equal(await single.text(),item.decompilation);
        console.log('TOVEK_CAPTURE '+JSON.stringify([item.id,item.decompilation]));
      }
    }
  }
  const recovered=await mf.dispatchFetch('http://localhost/decompile',{
    method:'POST',body:capture, headers:{Authorization:secret,'Content-Type':'application/octet-stream',
    'X-Encode-Key':'1'},
  });
  assert.equal(recovered.status,200);
  const observed=await recovered.text();
  // The call writes the first returned cell. It must finish before
  // the final return reads that cell, regardless of local spelling.
  assert.match(observed,/local\s+(\w+)\s*=\s*\w+\(\)[^\n]*\n\s*return\s+\w+,\s*\1\b/);
  for(let round=0;round<2;round++) {
    const response=await mf.dispatchFetch('http://localhost/decompile_batch',{
      method:'POST',headers:{Authorization:secret,'Content-Type':'application/json'},body,
    });
    assert.equal(response.status,200);
    const result=await response.json();
    assert.equal(result.count,5);assert.equal(result.ok_count,4);
    assert.deepEqual(result.results.map(item=>item.ok),[true,false,true,true,true]);
    assert.equal(result.results[1].error,'prototype 0, pc 0: a loop without an end');
    assert.equal(result.results[2].decompilation.trim(),'return 7');
    assert.equal(result.results[3].decompilation.trim(),'return 4294967297i');
    assert.equal(result.results[4].decompilation,observed);
    console.log(JSON.stringify({vong:round+1,...result}));
  }
} finally { await mf.dispose(); }
const missing = runtime();
try {
  const response=await missing.dispatchFetch('http://localhost/decompile_batch',{method:'POST',body});
  assert.equal(response.status,503);
} finally { await missing.dispose(); }
console.log('PASS xác thực, biến ngoài, integer 64 bit và batch tiếp tục sau panic trên Wasm.');
