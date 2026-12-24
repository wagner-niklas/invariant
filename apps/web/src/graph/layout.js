// Where the nodes go: a force layout in the manner of d3-force, without its dependencies.
//  - every node pushes every other away (Barnes-Hut), so groups keep clear of each other
//  - links pull, and the end with fewer links gives way: leaves gather around their hub
//  - dots never overlap, whatever their size
// The same graph always gives the same picture.

/** Diameter of a node's dot on screen, by how connected it is; a whole domain by how much is in it. */
export const dotSize = (node) => (node.kind === 'Group' ? Math.min(44, 14 + Math.log2(1 + node.holds) * 2.6) : Math.min(24, 5 + Math.sqrt(node.degree || 0) * 2.4));

const THETA2 = 0.5;        // how coarse the far field may be
const CHARGE = 120;
const REACH = 400;         // groups further apart than this leave each other alone, so the whole stays together
const PULL = 0.27;
const HOLD = 0.7;          // how firmly a node that was already drawn keeps its place when more is drawn
const GOLDEN = Math.PI * (3 - Math.sqrt(5));

export function createLayout({ nodes, edges, adj, byDegree, positions, keep = false, aspect = 1 }) {
  const N = nodes.length;
  const pos = new Float32Array(N * 2), vel = new Float32Array(N * 2), pinned = new Uint8Array(N);
  const degree = Float32Array.from(adj, (a) => new Set(a).size);
  const half = Float32Array.from(nodes, (n) => dotSize(n) / 2);
  const wide = Math.max(1, Math.min(1.7, aspect)); // use the width of the canvas
  let anchor = null; // where the nodes that stay were
  let alpha = 1, ticks = 0, unit = 1; // unit: layout length of one pixel of a dot when the whole graph is in view

  // One spring for each connected pair, however many relations it has.
  const springs = [];
  { const seen = new Set();
    for (const [a, b] of edges) {
      if (a >= N || b >= N || a === b) continue;
      const key = a < b ? a * N + b : b * N + a;
      if (seen.has(key)) continue;
      seen.add(key);
      const least = Math.min(degree[a], degree[b]);
      springs.push([a, b, 30 + Math.min(60, Math.sqrt(least) * 5), PULL / Math.sqrt(Math.max(1, Math.min(least, 16))), degree[a] / (degree[a] + degree[b])]);
    } }

  // Start untangled: hubs on a spiral, everything else next to the most connected node it belongs to.
  { const rank = new Int32Array(N); byDegree.forEach((i, k) => { rank[i] = k; });
    const children = new Int32Array(N); let roots = 0;
    for (const i of byDegree) {
      let up = -1;
      for (const j of adj[i]) if (rank[j] < rank[i] && (up < 0 || rank[j] < rank[up])) up = j;
      const k = up < 0 ? roots++ : children[up]++;
      const r = up < 0 ? 90 * Math.sqrt(k) : 14 + 9 * Math.sqrt(k), a = k * GOLDEN + (up < 0 ? 0 : up);
      pos[i * 2] = (up < 0 ? 0 : pos[up * 2]) + Math.cos(a) * r;
      pos[i * 2 + 1] = (up < 0 ? 0 : pos[up * 2 + 1]) + Math.sin(a) * r;
    } }
  if (positions) {
    const known = new Uint8Array(N), out = new Int32Array(N);
    for (let i = 0; i < N; i++) { const p = positions.get(nodes[i].id); if (p) { pos[i * 2] = p[0]; pos[i * 2 + 1] = p[1]; known[i] = 1; alpha = 0.3; } }
    // What is new grows out of what it belongs to.
    if (alpha < 1) for (const i of byDegree) {
      const from = known[i] ? undefined : adj[i].find((j) => known[j] === 1);
      if (from === undefined) continue;
      const k = out[from]++, r = 14 + 9 * Math.sqrt(k), a = k * GOLDEN;
      pos[i * 2] = pos[from * 2] + Math.cos(a) * r; pos[i * 2 + 1] = pos[from * 2 + 1] + Math.sin(a) * r;
    }
    if (keep) { anchor = pos.slice(); for (let i = 0; i < N; i++) if (!known[i]) anchor[i * 2] = NaN; }
  }

  // Quadtree in flat arrays: four children, mass, centre of mass, and the single node of a leaf
  let cap = Math.max(64, N * 4), kids = new Int32Array(cap * 4), mass = new Float32Array(cap), mx = new Float32Array(cap), my = new Float32Array(cap), one = new Int32Array(cap);
  const next = new Int32Array(N); // nodes at the same place
  let used = 0, x0 = 0, y0 = 0, side = 1;
  function cell() {
    if (used === cap) {
      const grow = (old, size) => { const a = new old.constructor(size); a.set(old); return a; };
      cap *= 2; kids = grow(kids, cap * 4); mass = grow(mass, cap); mx = grow(mx, cap); my = grow(my, cap); one = grow(one, cap);
    }
    kids.fill(-1, used * 4, used * 4 + 4); mass[used] = mx[used] = my[used] = 0; one[used] = -1;
    return used++;
  }
  function plant() {
    let x1 = -Infinity, y1 = -Infinity; x0 = y0 = Infinity;
    for (let i = 0; i < N; i++) { x0 = Math.min(x0, pos[i * 2]); x1 = Math.max(x1, pos[i * 2]); y0 = Math.min(y0, pos[i * 2 + 1]); y1 = Math.max(y1, pos[i * 2 + 1]); }
    // The grid lies a little differently every time, or dots would line up along it.
    side = Math.max(x1 - x0, y1 - y0, 1);
    x0 -= side * (0.02 + 0.45 * ((ticks * 0.618034) % 1)); y0 -= side * (0.02 + 0.45 * ((ticks * 0.754878) % 1)); side *= 1.5;
    used = 0; cell();
    for (let i = 0; i < N; i++) {
      const x = pos[i * 2], y = pos[i * 2 + 1];
      let c = 0, s = side / 2, cx = x0 + s, cy = y0 + s;
      for (let depth = 0; ; depth++) {
        const old = one[c];
        if (old < 0 && mass[c] === 0) { one[c] = i; next[i] = -1; mass[c] = -1; break; }
        if (old >= 0) {
          if (depth > 24 || (pos[old * 2] === x && pos[old * 2 + 1] === y)) { next[i] = old; one[c] = i; break; }
          one[c] = -1; // split: the node that was here moves one level down
          const q = (pos[old * 2] >= cx ? 1 : 0) + (pos[old * 2 + 1] >= cy ? 2 : 0), k = cell();
          kids[c * 4 + q] = k; one[k] = old; mass[k] = -1;
        }
        const q = (x >= cx ? 1 : 0) + (y >= cy ? 2 : 0);
        if (kids[c * 4 + q] < 0) { const k = cell(); kids[c * 4 + q] = k; }
        c = kids[c * 4 + q]; s /= 2; cx += x >= cx ? s : -s; cy += y >= cy ? s : -s;
      }
    }
    // Children always come after their parent, so one pass from the end adds everything up.
    for (let c = used - 1; c >= 0; c--) {
      let m = 0, sx = 0, sy = 0;
      if (one[c] >= 0) for (let i = one[c]; i >= 0; i = next[i]) { m += 1; sx += pos[i * 2]; sy += pos[i * 2 + 1]; }
      else for (let q = 0; q < 4; q++) { const k = kids[c * 4 + q]; if (k >= 0) { m += mass[k]; sx += mx[k] * mass[k]; sy += my[k] * mass[k]; } }
      mass[c] = m; mx[c] = m ? sx / m : 0; my[c] = m ? sy / m : 0;
    }
  }
  const stack = new Int32Array(512), sizes = new Float32Array(512);
  function push() {
    const force = CHARGE * alpha;
    for (let i = 0; i < N; i++) {
      const x = pos[i * 2], y = pos[i * 2 + 1];
      let top = 0, fx = 0, fy = 0;
      stack[top] = 0; sizes[top++] = side;
      while (top) {
        const c = stack[--top], s = sizes[top];
        const dx = x - mx[c], dy = y - my[c], d2 = dx * dx + dy * dy;
        if (one[c] < 0 && s * s >= THETA2 * d2) { for (let q = 0; q < 4; q++) { const k = kids[c * 4 + q]; if (k >= 0) { stack[top] = k; sizes[top++] = s / 2; } } continue; }
        if (one[c] === i && next[i] < 0) continue;
        if (d2 > REACH * REACH) continue;
        if (d2 < 1e-6) { fx += Math.cos(i) * force * 0.2; fy += Math.sin(i) * force * 0.2; continue; }
        const f = force * mass[c] / Math.max(d2, 20) * (1 - d2 / (REACH * REACH));
        fx += dx * f; fy += dy * f;
      }
      vel[i * 2] += fx; vel[i * 2 + 1] += fy;
    }
  }

  /** Move overlapping dots apart. */
  function separate() {
    const r = (i) => (half[i] + 2.5) * unit;
    let most = 0; for (let i = 0; i < N; i++) most = Math.max(most, r(i));
    const big = []; for (let i = 0; i < N; i++) if (r(i) > most / 2) big.push(i);
    const small = Math.max(4, most / 2 * 2), grid = new Map(), at = (x, y) => Math.floor(x / small) * 73856093 ^ Math.floor(y / small) * 19349663;
    const apart = (i, j) => {
      let dx = pos[j * 2] - pos[i * 2], dy = pos[j * 2 + 1] - pos[i * 2 + 1];
      const want = r(i) + r(j); let d = Math.hypot(dx, dy);
      if (d >= want) return;
      if (d < 1e-3) { dx = Math.cos(i + j); dy = Math.sin(i + j); d = 1; }
      const f = (want - d) / d * 0.6, a = half[i] ** 2, b = half[j] ** 2, si = pinned[i] ? 0 : pinned[j] ? 1 : b / (a + b), sj = pinned[j] ? 0 : 1 - si;
      pos[i * 2] -= dx * f * si; pos[i * 2 + 1] -= dy * f * si; pos[j * 2] += dx * f * sj; pos[j * 2 + 1] += dy * f * sj;
    };
    const isBig = new Uint8Array(N); for (const i of big) isBig[i] = 1;
    for (let i = 0; i < N; i++) if (!isBig[i]) { const k = at(pos[i * 2], pos[i * 2 + 1]), list = grid.get(k); if (list) list.push(i); else grid.set(k, [i]); }
    for (let i = 0; i < N; i++) if (!isBig[i]) for (let dx = -1; dx <= 1; dx++) for (let dy = -1; dy <= 1; dy++) { const list = grid.get(at(pos[i * 2] + dx * small, pos[i * 2 + 1] + dy * small)); if (list) for (const j of list) if (j > i) apart(i, j); }
    // Few dots are big, unless all are alike.
    if (big.length < 400) for (const i of big) for (let j = 0; j < N; j++) if (!isBig[j] || j > i) apart(i, j);
  }

  function measure() {
    let ax = Infinity, bx = -Infinity, ay = Infinity, by = -Infinity;
    for (let i = 0; i < N; i++) { ax = Math.min(ax, pos[i * 2]); bx = Math.max(bx, pos[i * 2]); ay = Math.min(ay, pos[i * 2 + 1]); by = Math.max(by, pos[i * 2 + 1]); }
const w = Math.max(1, bx - ax), h = Math.max(1, by - ay), px = Math.min(510 / h, Math.max(120, 600 * aspect - 110) / w);
    // The view draws dots larger the closer it is, by the square root of its zoom.
    unit = Math.min(3, Math.sqrt(Math.max(0.04, px * Math.max(w, h) / 500)) / px);
  }

  /** One step; false once everything rests. */
  function tick() {
    if (alpha < 0.004) return false;
    if (ticks++ % 15 === 0) measure();
    plant();
    push();
    for (const [a, b, rest, strength, share] of springs) {
      const dx = pos[b * 2] + vel[b * 2] - pos[a * 2] - vel[a * 2], dy = pos[b * 2 + 1] + vel[b * 2 + 1] - pos[a * 2 + 1] - vel[a * 2 + 1];
      const d = Math.hypot(dx, dy) || 1, f = (d - rest) / d * alpha * strength;
      vel[b * 2] -= dx * f * share; vel[b * 2 + 1] -= dy * f * share;
      vel[a * 2] += dx * f * (1 - share); vel[a * 2 + 1] += dy * f * (1 - share);
    }
    const gx = 0.08 * alpha / wide, gy = 0.08 * alpha * wide;
    for (let i = 0; i < N; i++) {
      if (pinned[i]) { vel[i * 2] = vel[i * 2 + 1] = 0; continue; }
      if (anchor && anchor[i * 2] === anchor[i * 2]) { vel[i * 2] += (anchor[i * 2] - pos[i * 2]) * HOLD * alpha; vel[i * 2 + 1] += (anchor[i * 2 + 1] - pos[i * 2 + 1]) * HOLD * alpha; }
      vel[i * 2] = (vel[i * 2] - pos[i * 2] * gx) * 0.6; vel[i * 2 + 1] = (vel[i * 2 + 1] - pos[i * 2 + 1] * gy) * 0.6;
      const fast = Math.hypot(vel[i * 2], vel[i * 2 + 1]);
      if (fast > 40) { vel[i * 2] *= 40 / fast; vel[i * 2 + 1] *= 40 / fast; }
      pos[i * 2] += vel[i * 2]; pos[i * 2 + 1] += vel[i * 2 + 1];
    }
    if (alpha < 0.5) separate();
    if (alpha < 0.1) separate();
    alpha *= anchor ? 0.95 : 0.98;
    return true;
  }

  /** Steps until everything rests, for at most `ms`; then it rests anyway. */
  function settle(ms) { const from = performance.now(); while (performance.now() - from < ms && tick()) { /* layout */ } alpha = 0; }

  return { pos, pinned, tick, settle, warm(a) { alpha = Math.max(alpha, a); } };
}
