// Minimal WebGL2 toolkit: programs, buffers and 4x4 matrices. Column-major, like GLSL.

export function createGL(canvas) {
  const gl = canvas.getContext('webgl2', { antialias: true, premultipliedAlpha: true, alpha: true, powerPreference: 'high-performance' });
  if (!gl) return null;
  gl.enable(gl.BLEND);
  // The shaders give plain colours; blending stores them multiplied by alpha, which is how the
  // page then composites the canvas. Alpha itself accumulates as 'over'.
  gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  return gl;
}

export function program(gl, vs, fs) {
  const sh = (type, src) => {
    const s = gl.createShader(type);
    gl.shaderSource(s, src);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
    return s;
  };
  const p = gl.createProgram();
  gl.attachShader(p, sh(gl.VERTEX_SHADER, vs));
  gl.attachShader(p, sh(gl.FRAGMENT_SHADER, fs));
  gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
  const attribs = {}, uniforms = {};
  for (let i = 0; i < gl.getProgramParameter(p, gl.ACTIVE_ATTRIBUTES); i++) { const a = gl.getActiveAttrib(p, i); attribs[a.name] = gl.getAttribLocation(p, a.name); }
  for (let i = 0; i < gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS); i++) { const u = gl.getActiveUniform(p, i); uniforms[u.name] = gl.getUniformLocation(p, u.name); }
  return { p, attribs, uniforms };
}

/** A vertex array with one interleaved Float32 buffer. layout: [[name, size], ...]; instanced: one row per copy. */
export function mesh(gl, prog, layout, instanced = false) {
  const vao = gl.createVertexArray();
  const buf = gl.createBuffer();
  const stride = layout.reduce((s, [, n]) => s + n, 0);
  gl.bindVertexArray(vao);
  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  let off = 0;
  for (const [name, n] of layout) {
    const loc = prog.attribs[name];
    if (loc !== undefined && loc >= 0) {
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, n, gl.FLOAT, false, stride * 4, off * 4);
      if (instanced) gl.vertexAttribDivisor(loc, 1);
    }
    off += n;
  }
  gl.bindVertexArray(null);
  return {
    vao, buf, stride, count: 0,
    upload(data, usage) { gl.bindBuffer(gl.ARRAY_BUFFER, buf); gl.bufferData(gl.ARRAY_BUFFER, data, usage || gl.DYNAMIC_DRAW); this.count = data.length / stride; },
  };
}

export const mat4 = {
  ident() { const m = new Float32Array(16); m[0] = m[5] = m[10] = m[15] = 1; return m; },
  mul(a, b) {
    const o = new Float32Array(16);
    for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) {
      let s = 0; for (let k = 0; k < 4; k++) s += a[k * 4 + r] * b[c * 4 + k];
      o[c * 4 + r] = s;
    }
    return o;
  },
  perspective(fovy, aspect, near, far) {
    const f = 1 / Math.tan(fovy / 2), nf = 1 / (near - far), m = new Float32Array(16);
    m[0] = f / aspect; m[5] = f; m[10] = (far + near) * nf; m[11] = -1; m[14] = 2 * far * near * nf;
    return m;
  },
  ortho(l, r, b, t, n, f) {
    const m = mat4.ident();
    m[0] = 2 / (r - l); m[5] = 2 / (t - b); m[10] = -2 / (f - n);
    m[12] = -(r + l) / (r - l); m[13] = -(t + b) / (t - b); m[14] = -(f + n) / (f - n);
    return m;
  },
  lookAt(eye, at, up) {
    const z = norm(sub(eye, at)), x = norm(cross(up, z)), y = cross(z, x), m = new Float32Array(16);
    m[0] = x[0]; m[4] = x[1]; m[8] = x[2]; m[12] = -dot(x, eye);
    m[1] = y[0]; m[5] = y[1]; m[9] = y[2]; m[13] = -dot(y, eye);
    m[2] = z[0]; m[6] = z[1]; m[10] = z[2]; m[14] = -dot(z, eye);
    m[15] = 1;
    return m;
  },
};
const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const norm = (a) => { const l = Math.hypot(a[0], a[1], a[2]) || 1; return [a[0] / l, a[1] / l, a[2] / l]; };

/** Project a world point to CSS pixels; returns null when behind the camera. */
export function project(m, x, y, z, w, h) {
  const cx = m[0] * x + m[4] * y + m[8] * z + m[12];
  const cy = m[1] * x + m[5] * y + m[9] * z + m[13];
  const cw = m[3] * x + m[7] * y + m[11] * z + m[15];
  if (cw <= 0.0001) return null;
  return [(cx / cw * 0.5 + 0.5) * w, (1 - (cy / cw * 0.5 + 0.5)) * h, cw];
}

// Shaders shared by both views
export const POINT_VS = `#version 300 es
in vec3 a_pos; in vec3 a_color; in float a_size; in float a_state;
uniform mat4 u_mvp; uniform float u_px; uniform float u_persp; uniform float u_ref; uniform float u_dpr;
out vec3 v_color; out float v_state; out float v_half;
void main() {
  gl_Position = u_mvp * vec4(a_pos, 1.0);
  float s = a_size * u_px;
  if (u_persp > 0.5) s = s * u_ref / max(gl_Position.w, 0.1);
  s = clamp(s, 3.0 * u_dpr, 80.0) + (a_state > 2.5 ? 12.0 : 3.0) * u_dpr; // room for the outline or halo
  gl_PointSize = s; v_half = s * 0.5;
  v_color = a_color; v_state = a_state;
}`;

// A flat dot with an outline in the background colour, so that it stands clear of the lines.
// a_state: 0 normal, 1 dimmed, 2 highlighted, 3 selected (with a halo)
export const POINT_FS = `#version 300 es
precision highp float;
in vec3 v_color; in float v_state; in float v_half;
uniform vec3 u_bg; uniform float u_dpr;
out vec4 o;
void main() {
  float r = length(gl_PointCoord * 2.0 - 1.0) * v_half;
  if (r > v_half) discard;
  bool halo = v_state > 2.5;
  float core = v_half - (halo ? 6.0 : 1.5) * u_dpr;
  float dot_ = 1.0 - smoothstep(core - 0.6, core + 0.6, r);
  float outer = 1.0 - smoothstep(v_half - 1.2, v_half, r);
  vec3 c = v_state > 0.5 && v_state < 1.5 ? mix(u_bg, v_color, 0.22) : v_color;
  if (halo) {
    float gap = 1.0 - smoothstep(core + 1.4 * u_dpr, core + 2.2 * u_dpr, r);
    o = vec4(mix(mix(v_color, u_bg, gap), c, dot_), mix(0.38, 1.0, gap) * outer);
  } else o = vec4(mix(u_bg, c, dot_), outer);
}`;

/** Smooth lines of any width: one four-cornered strip per line, widened in screen space. */
export const EDGE_VS = `#version 300 es
in vec3 a_from; in vec3 a_to; in vec4 a_cfrom; in vec4 a_cto; in float a_width;
uniform mat4 u_mvp; uniform vec2 u_view;
out vec4 v_color; out float v_d; out float v_w;
void main() {
  vec4 a = u_mvp * vec4(a_from, 1.0), b = u_mvp * vec4(a_to, 1.0);
  const float near = 0.5;
  if (a.w < near && b.w < near) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); return; }
  if (a.w < near) a = mix(a, b, (near - a.w) / (b.w - a.w));
  if (b.w < near) b = mix(b, a, (near - b.w) / (a.w - b.w));
  vec2 d = (b.xy / b.w - a.xy / a.w) * u_view;
  d = length(d) > 0.0001 ? normalize(d) : vec2(1.0, 0.0);
  float side = gl_VertexID % 2 == 0 ? -1.0 : 1.0;
  vec4 p = gl_VertexID < 2 ? a : b;
  v_color = gl_VertexID < 2 ? a_cfrom : a_cto;
  v_w = a_width * 0.5; v_d = side * (v_w + 1.0);
  p.xy += vec2(-d.y, d.x) * v_d * 2.0 / u_view * p.w;
  gl_Position = p;
}`;

export const EDGE_FS = `#version 300 es
precision highp float;
in vec4 v_color; in float v_d; in float v_w; out vec4 o;
void main() { o = vec4(v_color.rgb, v_color.a * (1.0 - smoothstep(v_w - 0.5, v_w + 0.5, abs(v_d)))); }`;

export const LINE_VS = `#version 300 es
in vec3 a_pos; in vec4 a_color;
uniform mat4 u_mvp;
out vec4 v_color;
void main() { gl_Position = u_mvp * vec4(a_pos, 1.0); v_color = a_color; }`;

export const LINE_FS = `#version 300 es
precision mediump float;
in vec4 v_color; out vec4 o;
void main() { o = v_color; }`;

/** Resize the drawing buffer to the element's CSS size times devicePixelRatio. */
export function fit(canvas, gl) {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr)), h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
  gl.viewport(0, 0, w, h);
  return { w: canvas.clientWidth, h: canvas.clientHeight, dpr };
}
