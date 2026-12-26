// The least of WebGL2 this page needs: programs, targets, meshes. No library.
export const mul = (a, b) => { const o = new Float32Array(16); for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) o[c*4 + r] = a[r]*b[c*4] + a[4 + r]*b[c*4 + 1] + a[8 + r]*b[c*4 + 2] + a[12 + r]*b[c*4 + 3]; return o; };
export const dot = (a, b) => a[0]*b[0] + a[1]*b[1] + a[2]*b[2], cross = (a, b) => [a[1]*b[2] - a[2]*b[1], a[2]*b[0] - a[0]*b[2], a[0]*b[1] - a[1]*b[0]];
export const add = (a, b, k = 1) => [a[0] + b[0]*k, a[1] + b[1]*k, a[2] + b[2]*k], scale = (a, k) => [a[0]*k, a[1]*k, a[2]*k], len = a => Math.hypot(...a), norm = a => scale(a, 1/(len(a) || 1));

export class GL {
  constructor(canvas) {
    const g = this.g = canvas.getContext('webgl2', { alpha: false, antialias: false, depth: false, stencil: false, powerPreference: 'high-performance' }); if (!g) throw Error('no WebGL2');
    this.hdr = !!g.getExtension('EXT_color_buffer_float'); this.aniso = g.getExtension('EXT_texture_filter_anisotropic'); this.empty = g.createVertexArray(); g.pixelStorei(g.UNPACK_ALIGNMENT, 1);
  }
  program(name, vs, fs) {
    const g = this.g, p = g.createProgram(), sh = (k, s) => { const x = g.createShader(k); g.shaderSource(x, '#version 300 es\nprecision highp float; precision highp int; precision highp sampler2D; precision highp sampler2DArray; precision highp sampler3D;\n' + s); g.compileShader(x); return x; };
    const v = sh(g.VERTEX_SHADER, vs), f = sh(g.FRAGMENT_SHADER, fs); g.attachShader(p, v); g.attachShader(p, f); g.linkProgram(p); p.done = () => {
      if (p.u) return p; if (!g.getProgramParameter(p, g.LINK_STATUS)) throw Error(name + ': ' + (g.getShaderInfoLog(v) || '') + (g.getShaderInfoLog(f) || '') + (g.getProgramInfoLog(p) || ''));
      p.u = {}; for (let i = g.getProgramParameter(p, g.ACTIVE_UNIFORMS) - 1; i >= 0; i--) { const a = g.getActiveUniform(p, i), n = a.name.replace('[0]', ''); p.u[n] = { at: g.getUniformLocation(p, a.name), type: a.type, size: a.size }; } return p; }; return p;
  }
  use(p, u) {                                            // values by name; a texture takes the next free unit
    const g = this.g; p.done(); g.useProgram(p); let unit = 0;
    for (const k in u) {
      const d = p.u[k], v = u[k]; if (!d) continue; const l = d.at;
      switch (d.type) {
        case g.FLOAT: d.size > 1 ? g.uniform1fv(l, v) : g.uniform1f(l, v); break; case g.FLOAT_VEC2: g.uniform2fv(l, v); break; case g.FLOAT_VEC3: g.uniform3fv(l, v); break; case g.FLOAT_VEC4: g.uniform4fv(l, v); break;
        case g.INT: case g.BOOL: g.uniform1i(l, v); break; case g.FLOAT_MAT3: g.uniformMatrix3fv(l, false, v); break; case g.FLOAT_MAT4: g.uniformMatrix4fv(l, false, v); break;
        default: g.activeTexture(g.TEXTURE0 + unit); g.bindTexture(v.target, v.t); g.uniform1i(l, unit++);
      }
    }
  }
  tex(target, f, { wrap = this.g.CLAMP_TO_EDGE, min = this.g.LINEAR, mag = this.g.LINEAR, aniso = 0 } = {}) {
    const g = this.g, t = g.createTexture(); g.bindTexture(target, t); f(g); g.texParameteri(target, g.TEXTURE_WRAP_S, wrap); g.texParameteri(target, g.TEXTURE_WRAP_T, wrap); g.texParameteri(target, g.TEXTURE_MIN_FILTER, min); g.texParameteri(target, g.TEXTURE_MAG_FILTER, mag);
    if (aniso && this.aniso) g.texParameterf(target, this.aniso.TEXTURE_MAX_ANISOTROPY_EXT, aniso); return { t, target };
  }
  target(w, h, { samples = 0, depth = false } = {}) {     // a picture to draw into: light in 11-bit floats where the card can
    const g = this.g, F = this.hdr ? g.R11F_G11F_B10F : g.RGBA8, o = { w, h, fb: g.createFramebuffer(), free: [] };
    if (samples) { const n = Math.min(samples, g.getInternalformatParameter(g.RENDERBUFFER, F, g.SAMPLES)[0] || 0); const rb = (f, at) => { const r = g.createRenderbuffer(); g.bindRenderbuffer(g.RENDERBUFFER, r); n ? g.renderbufferStorageMultisample(g.RENDERBUFFER, n, f, w, h) : g.renderbufferStorage(g.RENDERBUFFER, f, w, h); g.framebufferRenderbuffer(g.FRAMEBUFFER, at, g.RENDERBUFFER, r); o.free.push(() => g.deleteRenderbuffer(r)); }; g.bindFramebuffer(g.FRAMEBUFFER, o.fb); rb(F, g.COLOR_ATTACHMENT0); if (depth) rb(g.DEPTH_COMPONENT24, g.DEPTH_ATTACHMENT); }
    else { o.tex = this.tex(g.TEXTURE_2D, () => g.texStorage2D(g.TEXTURE_2D, 1, F, w, h)); g.bindFramebuffer(g.FRAMEBUFFER, o.fb); g.framebufferTexture2D(g.FRAMEBUFFER, g.COLOR_ATTACHMENT0, g.TEXTURE_2D, o.tex.t, 0); o.free.push(() => g.deleteTexture(o.tex.t)); }
    o.drop = () => { o.free.forEach(f => f()); g.deleteFramebuffer(o.fb); }; return o;
  }
  into(o) { const g = this.g; g.bindFramebuffer(g.FRAMEBUFFER, o ? o.fb : null); g.viewport(0, 0, o ? o.w : g.canvas.width, o ? o.h : g.canvas.height); }
  full() { this.g.bindVertexArray(this.empty); this.g.drawArrays(this.g.TRIANGLES, 0, 3); }   // one triangle over the whole picture
  mesh(data, idx, size) { const g = this.g, m = { vao: g.createVertexArray(), n: idx.length }; g.bindVertexArray(m.vao); const b = g.createBuffer(); g.bindBuffer(g.ARRAY_BUFFER, b); g.bufferData(g.ARRAY_BUFFER, data, g.STATIC_DRAW); g.enableVertexAttribArray(0); g.vertexAttribPointer(0, size, g.FLOAT, false, 0, 0); const e = g.createBuffer(); g.bindBuffer(g.ELEMENT_ARRAY_BUFFER, e); g.bufferData(g.ELEMENT_ARRAY_BUFFER, idx, g.STATIC_DRAW); g.bindVertexArray(null); m.draw = () => { g.bindVertexArray(m.vao); g.drawElements(g.TRIANGLES, m.n, g.UNSIGNED_INT, 0); }; return m; }
}
export const FULL = 'out vec2 uv; void main(){ uv = vec2(gl_VertexID == 1 ? 2. : 0., gl_VertexID == 2 ? 2. : 0.); gl_Position = vec4(uv*2. - 1., 0., 1.); }';
