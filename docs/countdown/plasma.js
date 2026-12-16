// A light-only pass. The corona lives in polar coordinates around the limb
// of the eclipse, leaving the full-resolution landscape and text untouched.
function createPlasma(canvas) {
  const gl = canvas.getContext('webgl', {
    alpha: false, depth: false, antialias: false, powerPreference: 'low-power',
  });
  if (!gl) return null;

  const vertex = `
    attribute vec2 position;
    varying vec2 uv;
    void main() {
      uv = position * vec2(.5, -.5) + .5;
      gl_Position = vec4(position, 0., 1.);
    }`;

  const fragment = `
    precision highp float;
    varying vec2 uv;
    uniform vec4 sun;
    uniform float t, heat, age, aspect;

    float hash(vec2 p) {
      vec3 q = fract(p.xyx * vec3(.1031, .1030, .0973));
      q += dot(q, q.yzx + 33.33);
      return fract((q.x + q.y) * q.z);
    }
    float noise(vec2 p) {
      vec2 id = floor(p), w = fract(p);
      w = w*w*(3.-2.*w);
      return mix(mix(hash(id), hash(id + vec2(1, 0)), w.x),
                 mix(hash(id + vec2(0,1)), hash(id + 1.), w.x), w.y);
    }

    vec3 corona(vec2 pos) {
      float h = length(pos) - 1.;
      if (h < -.18 || h > .56 || uv.y > .74) return vec3(0.);
      float angle = atan(pos.x, -pos.y);
      // Hot updrafts stretch the finer octaves out along the surface normal.
      vec2 p = vec2(angle * 9., h * 8. - t * .38);
      float current = noise(p + vec2(t * .23, 0.));
      p += vec2(1.7 * current, noise(p - 4.3)) + vec2(t * .08, -heat);
      float wisp = noise(p * vec2(3., 1.5) - vec2(0., t * .27));
      float strand = noise(8. * p + 3. * wisp);
      float gas = .55 * current + .3 * wisp + .15 * strand;
      float plume = smoothstep(.22, .88, gas - max(h, 0.) * (1.7 - heat));
      float limb = exp(-abs(h) * 70.);
      float falloff = exp(-max(h, 0.) * (9. - 5. * heat));
      float flame = pow(plume, 2.) * falloff * smoothstep(-.01, .02, h);
      float halo = exp(-abs(h) * 8.) * (.35 + .65 * current);
      float pulse = pow(max(0., cos(4. * angle + t * .42)), 10.);
      vec3 color = vec3(1., .19, .025) * (flame * 1.35 + .18 * halo);
      color += vec3(1., .56, .19) * limb * (.15 + .38 * pulse + .4 * strand);
      float mask = smoothstep(-.18, -.01, h) * (1. - smoothstep(.32, .56, h));
      return color * mask * (1. - smoothstep(.56, .74, uv.y)) * (1. + 2.3 * heat);
    }

    vec3 ignition(vec2 p) {
      float r = length(p);
      float shock = 0.;
      if (age >= 0.) {
        float d = r - .95 * (1. - exp(-2.5 * age));
        shock = (exp(-abs(d) * 48.) + 2. * exp(-r * 3.5)) * exp(-age * 3.5);
      }
      float beam = exp(-abs(p.y) * 165. - abs(p.x) * 3.6);
      float flare = exp(-r * 8.) + beam * .75;
      return vec3(1., .33, .08) * ((heat * heat) * flare + shock)
           + vec3(1., .88, .56) * shock * shock;
    }

    void main() {
      vec3 color = corona((uv - sun.xy) / sun.zw);
      if (heat > 0. || (age >= 0. && age < 1.8)) {
        color += ignition((uv - vec2(.5, .424)) * vec2(aspect, 1.));
      }
      gl_FragColor = vec4(color, 1.);
    }`;

  const program = gl.createProgram();
  function attach(type, source) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(program, shader);
    gl.deleteShader(shader);
  }
  attach(gl.VERTEX_SHADER, vertex);
  attach(gl.FRAGMENT_SHADER, fragment);
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    gl.deleteProgram(program);
    return null;
  }
  gl.useProgram(program);
  const location = name => gl.getUniformLocation(program, name);
  const sun = location('sun'), time = location('t'), heat = location('heat');
  const age = location('age'), aspect = location('aspect');
  const position = gl.getAttribLocation(program, 'position');
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  gl.vertexAttribPointer(position, 2, gl.FLOAT, false, 0, 0);
  gl.enableVertexAttribArray(position);
  canvas.addEventListener('webglcontextlost', () => { canvas.hidden = true; });

  return {
    resize(w, h, { x, y, rx, ry }) {
      // Render soft light at a capped resolution, independent of device pixel ratio.
      const scale = Math.min(1, Math.sqrt(520000 / (w * h)));
      canvas.width = Math.round(w * scale);
      canvas.height = Math.round(h * scale);
      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.uniform4f(sun, x / w, y / h, rx / w, ry / h);
      gl.uniform1f(aspect, w / h);
    },
    draw(t, charge, elapsed) {
      if (gl.isContextLost()) return;
      gl.uniform1f(time, t);
      gl.uniform1f(heat, charge);
      gl.uniform1f(age, elapsed);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    },
  };
}
