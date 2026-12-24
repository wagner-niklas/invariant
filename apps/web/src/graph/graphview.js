// GPU graph view: one WebGL2 renderer with two cameras.
//  - network: 2D force layout, pan and zoom
//  - stacked: the planes (sources, data, entities, concepts) in 3D, orbit and zoom
// Layout runs on the CPU (grid-accelerated forces); drawing, blending and point sprites run on the GPU.
import { createGL, program, mesh, mat4, project, fit, POINT_VS, POINT_FS, EDGE_VS, EDGE_FS, LINE_VS, LINE_FS } from './core.js';
import { createLayout, dotSize } from './layout.js';
import { cssRgb, token, LAYER_TOKENS } from './color';

const LAYER_GAP = 40;
const FOV = 0.7;

export function createGraphView(host, data, opts = {}) {
  const canvas = document.createElement('canvas');
  const labels = document.createElement('div'); labels.className = 'labels';
  const tip = document.createElement('div'); tip.className = 'tip'; tip.hidden = true;
  const perf = document.createElement('div'); perf.className = 'perf';
  host.append(canvas, labels, tip, perf);
  const gl = createGL(canvas);
  if (!gl) {
    const m = document.createElement('div'); m.className = 'nogl';
    m.textContent = 'This browser has no WebGL2, which the graph views need. The review table, query console and resource pages work without it.';
    host.append(m);
    return { destroy() { host.innerHTML = ''; }, setMode() {}, select() {}, selectId() {}, reframe() {}, setLayerVisible() {}, setRuleOverlay() {}, find() { return null; }, state() { return null; }, positions() { return new Map(); }, reset() {}, zoomBy() {} };
  }

  const pts = program(gl, POINT_VS, POINT_FS);
  const lns = program(gl, LINE_VS, LINE_FS);
  const nodeMesh = mesh(gl, pts, [['a_pos', 3], ['a_color', 3], ['a_size', 1], ['a_state', 1]]);
  const eds = program(gl, EDGE_VS, EDGE_FS);
  const edgeMesh = mesh(gl, eds, [['a_from', 3], ['a_to', 3], ['a_cfrom', 4], ['a_cto', 4], ['a_width', 1]], true);
  const planeMesh = mesh(gl, lns, [['a_pos', 3], ['a_color', 4]]);
  const frameMesh = mesh(gl, lns, [['a_pos', 3], ['a_color', 4]]);

  const N = data.nodes.length;
  const nodes = data.nodes;
  const edges = data.edges;
  const adj = Array.from({ length: N }, () => []);
  for (const [a, b] of edges) { if (a < N && b < N && a !== b) { adj[a].push(b); adj[b].push(a); } }

  const byDegree = [...Array(N).keys()].sort((a, b) => (nodes[b].degree || 0) - (nodes[a].degree || 0));

  let mode = opts.mode || 'network';
  const fresh = !opts.positions && !matchMedia('(prefers-reduced-motion: reduce)').matches; // opened, not redrawn for new data
  let lift = mode === 'stacked' && !fresh ? 1 : 0;   // 0 = layers collapsed, 1 = separated
  let liftTarget = mode === 'stacked' ? 1 : 0;
  let unfold = fresh ? 0 : 1;                // the network opening: 0 = all in the middle, 1 = in place
  let unfoldFrom = 0;                        // when that began
  const hidden = new Set(opts.hidden);
  const resume = opts.resume; // state() of the view before: the same graph with more or less of it drawn
  let ruled = false;                         // highlight what rules apply to
  const PLANES = Math.max(1, data.layers.length);
  const mid = (PLANES - 1) / 2;
  let selected = -1, hover = -1, drag = null;
  const { pos, pinned, tick, settle, warm } = createLayout({ nodes, edges, adj, byDegree, positions: opts.positions, keep: !!resume, aspect: (host.clientWidth || 1) / (host.clientHeight || 1) });
  const cam2 = { x: 0, y: 0, zoom: 1 };
  const cam3 = { yaw: 0.72, pitch: 0.4, dist: 490, x: 0, y: 0, z: 0, side: 0 }; // looks at x, y, z, shown `side` pixels right of the middle
  const goal2 = { ...cam2 }, goal3 = { ...cam3 }; // the cameras glide to these
  const still = matchMedia('(prefers-reduced-motion: reduce)');
  let home = resume?.home ?? null;           // where the cameras were before a node was opened
  let follow = resume?.follow ?? false;      // the camera still frames the selected node
  let touched = resume?.touched ?? false;    // until the first pan or zoom, the whole graph stays in view
  let colors = [], bg = [1, 1, 1], edgeRgb = [0.5, 0.5, 0.5];
  let mvp = mat4.ident(), view = { w: 1, h: 1, dpr: 1 };
  let raf = 0, destroyed = false, dirty = true;

  function readColors() {
    colors = LAYER_TOKENS.map(t => cssRgb(token(t)));
    bg = cssRgb(token('--background'));
    edgeRgb = cssRgb(token('--muted-foreground'));
    dirty = true;
  }
  readColors();
  const themeObs = new MutationObserver(readColors);
  themeObs.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });

  // Layout to world: centred, about 200 units across.
  let wcx = 0, wcy = 0, wscale = 1;
  let fillX = 1, fillZ = 1; // the planes are square, the layout is wide: stretched a little to use them
  function fitWorld() {
    let minx = Infinity, maxx = -Infinity, miny = Infinity, maxy = -Infinity;
    for (let i = 0; i < N; i++) {
      if (hidden.has(nodes[i].layer)) continue;
      minx = Math.min(minx, pos[i * 2]); maxx = Math.max(maxx, pos[i * 2]);
      miny = Math.min(miny, pos[i * 2 + 1]); maxy = Math.max(maxy, pos[i * 2 + 1]);
    }
    if (!isFinite(minx)) { minx = miny = -1; maxx = maxy = 1; }
    wcx = (minx + maxx) / 2; wcy = (miny + maxy) / 2;
    wscale = 200 / Math.max(40, maxx - minx, maxy - miny);
    const ratio = Math.max(1, maxx - minx) / Math.max(1, maxy - miny);
    fillX = Math.min(1.5, Math.max(1, 1 / ratio)); fillZ = Math.min(1.5, Math.max(1, ratio));
  }
  /** The zoom at which every visible node fits, with room for labels. */
  function fitZoom() {
    let hx = 1, hy = 1;
    for (let i = 0; i < N; i++) if (!hidden.has(nodes[i].layer)) { hx = Math.max(hx, Math.abs(pos[i * 2] - wcx) * wscale); hy = Math.max(hy, Math.abs(pos[i * 2 + 1] - wcy) * wscale); }
    const w = canvas.clientWidth || 1, h = canvas.clientHeight || 1;
    return Math.max(0.2, Math.min(4, 120 / hy * Math.max(0.5, 1 - 90 / h), 120 * (w / h) / hx * Math.max(0.5, 1 - 110 / w)));
  }
  /** The view that shows everything; it moves over when nodes would lie under the planes card. */
  function overall() {
    const zoom = fitZoom(), w = canvas.clientWidth || 1, h = canvas.clientHeight || 1, card = { left: 0, top: 0, ...opts.covered?.() };
    const px = h * zoom / 240;
    let low = Infinity, high = -Infinity, under = false;
    for (let i = 0; i < N; i++) {
      if (hidden.has(nodes[i].layer)) continue;
      const x = (pos[i * 2] - wcx) * wscale, y = (pos[i * 2 + 1] - wcy) * wscale;
      low = Math.min(low, x); high = Math.max(high, x);
      if (w / 2 + x * px < card.left + 12 && h / 2 + y * px < card.top + 12) under = true;
    }
    if (!under || w - card.left < 420) return { x: 0, y: 0, zoom };
    const room = w - card.left - 90, near = Math.min(zoom, 240 / h * room / Math.max(1, high - low));
    return { x: (low + high) / 2 - (card.left / 2) * 240 / (h * near), y: 0, zoom: near };
  }
  function world(i, up = lift, at = pos) {
    const x = (at[i * 2] - wcx) * wscale, z = (at[i * 2 + 1] - wcy) * wscale;
    if (mode === 'network') return [x, -z, 0];
    const y = (nodes[i].layer - mid) * LAYER_GAP * up;
    return [x * fillX, y, z * fillZ];
  }

  // Opening the network: hubs spread from the middle, then their neighbours out of them
  const UNFOLD_MS = 1300;
  const parent = new Int32Array(N).fill(-1), depth = new Uint8Array(N);
  { const rank = new Int32Array(N); byDegree.forEach((i, k) => { rank[i] = k; });
    for (const i of byDegree) {
      for (const j of adj[i]) if (rank[j] < rank[i] && (parent[i] < 0 || rank[j] < rank[parent[i]])) parent[i] = j;
      if (parent[i] >= 0) depth[i] = Math.min(3, depth[parent[i]] + 1);
    } }
  const grown = new Float32Array(N).fill(1), spot = new Float32Array(N * 2);
  /** Where every node is at this moment of the opening. */
  function unfolding() {
    for (const i of byDegree) {
      const t = Math.max(0, Math.min(1, (unfold - depth[i] * 0.17) / 0.49)), e = 1 - (1 - t) ** 3;
      const [x, y] = world(i), from = parent[i];
      const fx = from < 0 ? 0 : spot[from * 2], fy = from < 0 ? 0 : spot[from * 2 + 1];
      grown[i] = e; spot[i * 2] = fx + (x - fx) * e; spot[i * 2 + 1] = fy + (y - fy) * e;
    }
  }
  // More is drawn, or less: one movement from the picture before to the new one, camera included
  const STEP_MS = 750;
  let step = null; // { from, at, born, e, began, cams }
  /** What was drawn starts where it was; what is new grows out of the node it belongs to. */
  function beginStep() {
    const was = nodes.map((n) => resume.shown.get(n.id)), opened = nodes.findIndex((n) => n.id === resume.selected);
    const from = new Float32Array(N * 2), born = new Uint8Array(N);
    for (let i = 0; i < N; i++) {
      const source = was[i] ? i : was[opened] && adj[i].includes(opened) ? opened : adj[i].find((j) => was[j]) ?? -1;
      born[i] = was[i] ? 0 : 1;
      from.set(source < 0 ? [pos[i * 2], pos[i * 2 + 1]] : was[source], i * 2);
    }
    step = { from, at: from.slice(), born, e: 0, began: 0, cams: [{ ...cam2 }, { ...cam3 }] };
  }
  function takeStep() {
    const now = performance.now(), t = Math.min(1, (now - (step.began ||= now)) / STEP_MS);
    if (t >= 1) { if (step.cams) { Object.assign(cam2, goal2); Object.assign(cam3, goal3); } step = null; return; }
    step.e = t < 0.5 ? 4 * t ** 3 : 1 - (2 - 2 * t) ** 3 / 2;
    for (let k = 0; k < N * 2; k++) step.at[k] = step.from[k] + (pos[k] - step.from[k]) * step.e;
    if (step.cams) [[cam2, goal2], [cam3, goal3]].forEach(([cam, goal], c) => { const was = step.cams[c]; for (const k in cam) cam[k] = k === 'zoom' || k === 'dist' ? was[k] * (goal[k] / was[k]) ** step.e : was[k] + (goal[k] - was[k]) * step.e; });
  }

  const opening = () => mode === 'network' && unfold < 1;
  /** Where a node is drawn now; world() is where it belongs. */
  const place = (i) => (opening() ? [spot[i * 2], spot[i * 2 + 1], 0] : world(i, lift, step ? step.at : pos));
  const presence = (i) => (opening() ? grown[i] : step?.born[i] ? step.e : 1);

  function camera() {
    view = fit(canvas, gl);
    const aspect = view.w / view.h;
    if (mode === 'network') {
      const half = 120 / cam2.zoom;
      mvp = mat4.ortho(cam2.x - half * aspect, cam2.x + half * aspect, cam2.y - half, cam2.y + half, -10, 10);
    } else {
      const { yaw, pitch, dist, x, y, z } = cam3;
      const eye = [x + dist * Math.cos(pitch) * Math.sin(yaw), y + dist * Math.sin(pitch), z + dist * Math.cos(pitch) * Math.cos(yaw)];
      mvp = mat4.mul(mat4.perspective(FOV, aspect, 1, 4000), mat4.lookAt(eye, [x, y, z], [0, 1, 0]));
      for (let c = 0; c < 16; c += 4) mvp[c] += 2 * cam3.side / view.w * mvp[c + 3];
    }
  }

  /** Move the cameras towards their goals; true while they are still moving. */
  let glided = 0;
  function glide() {
    const now = performance.now(), share = 1 - Math.exp(-Math.min(50, now - glided) / 130); // as fast on every screen
    glided = now;
    let moving = false;
    for (const [cam, goal] of [[cam2, goal2], [cam3, goal3]]) for (const k in cam) {
      const d = goal[k] - cam[k];
      if (!d) continue;
      if (still.matches || Math.abs(d) < Math.abs(goal[k]) * 0.001 + 0.001) cam[k] = goal[k]; else cam[k] += d * share;
      moving = true;
    }
    return moving;
  }

  /** What stands out with its neighbours: the selected node, or else the one under the pointer. */
  const focused = () => (selected >= 0 ? selected : drag ? -1 : hover);

  function states() {
    const st = new Float32Array(N);
    const focus = focused();
    if (focus >= 0) {
      st.fill(1);
      st[focus] = focus === selected ? 3 : 2;
      for (const j of adj[focus]) st[j] = 2;
    }
    if (focus < 0 && ruled) for (let i = 0; i < N; i++) st[i] = nodes[i].rules ? 2 : 1;
    if (hover >= 0 && hover !== selected) st[hover] = 2;
    return st;
  }

  const nodeSize = (i) => dotSize(nodes[i]);
  const nameOf = (i) => (nodes[i].kind === 'Group' ? `${short(nodes[i].label)} (${nodes[i].holds.toLocaleString('en-GB')})` : short(nodes[i].label));

  function build() {
    const st = states();
    const visible = (i) => !hidden.has(nodes[i].layer);
    // nodes: draw dimmed first so highlighted nodes sit on top
    const order = [...Array(N).keys()].filter(visible).sort((a, b) => st[a] - st[b]);
    const nd = new Float32Array(order.length * 8);
    order.forEach((i, k) => {
      const [x, y, z] = place(i); const c = colors[nodes[i].layer] || [0.6, 0.7, 0.65];
      const size = nodeSize(i) * presence(i);
      nd.set([x, y, z, c[0], c[1], c[2], size, st[i]], k * 8);
    });
    nodeMesh.upload(nd);
    // edges
    const focus = focused();
    const ed = new Float32Array(edges.length * 15);
    let row = 0;
    const put = (a, b, hi) => {
      const across = mode === 'stacked' && nodes[a].layer !== nodes[b].layer;
      const tint = hi || across;
      const al = (hi ? 0.95 : focus >= 0 ? 0.2 : across ? 0.6 : 0.5) * Math.min(presence(a), presence(b));
      ed.set([...place(a), ...place(b), ...(tint ? colors[nodes[a].layer] : edgeRgb), al, ...(tint ? colors[nodes[b].layer] : edgeRgb), al, hi ? 1.8 : 1], row++ * 15);
    };
    const drawn = edges.filter(([a, b]) => a < N && b < N && visible(a) && visible(b));
    const near = ([a, b]) => focus >= 0 && (a === focus || b === focus);
    for (const e of drawn) if (!near(e)) put(e[0], e[1], false);
    for (const e of drawn) if (near(e)) put(e[0], e[1], true); // on top of the others
    edgeMesh.upload(ed.subarray(0, row * 15));
    // layer planes
    if (mode === 'stacked') {
      const pl = [], fr = [], s = 118;
      for (let L = 0; L < PLANES; L++) {
        if (hidden.has(L)) continue;
        const y = (L - mid) * LAYER_GAP * lift, c = colors[L];
        const v = [[-s, y, -s], [s, y, -s], [s, y, s], [-s, y, s]];
        for (const [i, j, k] of [[0, 1, 2], [0, 2, 3]]) for (const p of [v[i], v[j], v[k]]) pl.push(...p, ...c, 0.12);
        for (let e = 0; e < 4; e++) fr.push(...v[e], ...c, 0.5, ...v[(e + 1) % 4], ...c, 0.5);
      }
      planeMesh.upload(new Float32Array(pl));
      frameMesh.upload(new Float32Array(fr));
    }
  }

  function draw() {
    camera();
    if (opening()) unfolding();
    labels.style.opacity = opening() ? Math.max(0, (unfold - 0.65) / 0.35) : ''; // names come last
    build();
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.useProgram(lns.p);
    gl.uniformMatrix4fv(lns.uniforms.u_mvp, false, mvp);
    if (mode === 'stacked') {
      gl.bindVertexArray(planeMesh.vao); gl.drawArrays(gl.TRIANGLES, 0, planeMesh.count);
      gl.bindVertexArray(frameMesh.vao); gl.drawArrays(gl.LINES, 0, frameMesh.count);
    }
    gl.useProgram(eds.p);
    gl.uniformMatrix4fv(eds.uniforms.u_mvp, false, mvp);
    gl.uniform2f(eds.uniforms.u_view, view.w, view.h);
    gl.bindVertexArray(edgeMesh.vao); gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, edgeMesh.count);
    gl.useProgram(pts.p);
    gl.uniformMatrix4fv(pts.uniforms.u_mvp, false, mvp);
    gl.uniform1f(pts.uniforms.u_px, view.dpr * (mode === 'network' ? Math.sqrt(cam2.zoom) : 1));
    gl.uniform1f(pts.uniforms.u_persp, mode === 'stacked' ? 1 : 0);
    gl.uniform1f(pts.uniforms.u_ref, 490);
    gl.uniform3fv(pts.uniforms.u_bg, bg);
    gl.uniform1f(pts.uniforms.u_dpr, view.dpr);
    gl.bindVertexArray(nodeMesh.vao); gl.drawArrays(gl.POINTS, 0, nodeMesh.count);
    gl.bindVertexArray(null);
    drawLabels();
  }

  // Labels (HTML overlay): the most connected first, more while zooming in, never on top of each other
  const labelPool = [];
  const chosen = new Map(nodes.flatMap((n, i) => (opts.resume?.sides.has(n.id) ? [[i, opts.resume.sides.get(n.id)]] : []))); // the side of its dot each name is on
  const ruler = document.createElement('canvas').getContext('2d');
  const FONT = getComputedStyle(document.body).fontFamily;
  const widths = new Map();
  const short = (text) => (text.length > 32 ? text.slice(0, 31) + '…' : text);
  function widthOf(text) {
    let w = widths.get(text);
    if (w === undefined) { ruler.font = `500 11px ${FONT}`; widths.set(text, w = ruler.measureText(text).width + 6); }
    return w;
  }
  function drawLabels() {
    const shown = (i) => !hidden.has(nodes[i].layer);
    const at = (i) => { const [x, y, z] = place(i); return project(mvp, x, y, z, view.w, view.h); };
    const radius = (p, i) => nodeSize(i) / 2 * (mode === 'network' ? Math.sqrt(cam2.zoom) : 490 / p[2]) + 2;
    const focus = focused();
    let want;
    if (focus >= 0) want = [focus, ...adj[focus].filter((j, k, all) => all.indexOf(j) === k).sort((a, b) => (nodes[b].degree || 0) - (nodes[a].degree || 0)).slice(0, 60)];
    else if (ruled) want = byDegree.filter((i) => nodes[i].rules).slice(0, 40);
    else want = byDegree.slice(0, N <= 80 ? N : mode === 'stacked' ? 24 : Math.round(Math.min(160, 26 * Math.max(1, cam2.zoom / fitZoom()) ** 1.6)));
    if (hover >= 0 && hover !== focus) want = [hover, ...want.filter((i) => i !== hover)];

    const items = [], taken = [];
    const free = (b) => taken.every((t) => b[2] < t[0] || b[0] > t[2] || b[3] < t[1] || b[1] > t[3]);
    const inside = (b) => b[0] >= 2 && b[2] <= view.w - 2;
    if (mode === 'stacked') {
      for (let L = 0; L < PLANES; L++) {
        if (hidden.has(L)) continue;
        const y = (L - mid) * LAYER_GAP * lift;
        const corners = [[-118, -118], [118, -118], [118, 118], [-118, 118]].map(([x, z]) => project(mvp, x, y, z, view.w, view.h)).filter(Boolean);
        if (!corners.length) continue;
        const p = corners.reduce((a, c) => (c[0] < a[0] ? c : a));
        const text = data.layers[L]?.title || '', w = widthOf(text), x = Math.max(w + 8, Math.min(view.w - 8, p[0] - 8));
        items.push({ text, x: x - w / 2, y: p[1] - 7, kind: 'layer' });
        taken.push([x - w, p[1] - 8, x, p[1] + 8]);
      }
    }
    // The biggest dots are kept clear of other nodes' names.
    const dots = [];
    for (const i of byDegree.slice(0, 30)) { if (!shown(i)) continue; const p = at(i); if (p) { const r = radius(p, i); dots.push([i, p[0] - r, p[1] - r, p[0] + r, p[1] + r]); } }
    // Every other dot, by where it is on screen: a name goes where it covers the fewest.
    const CELL = 24, bins = new Map();
    for (let i = 0; i < N; i++) { if (!shown(i)) continue; const p = at(i); if (!p) continue; const k = Math.floor(p[0] / CELL) * 4096 + Math.floor(p[1] / CELL), list = bins.get(k); if (list) list.push(i, p[0], p[1]); else bins.set(k, [i, p[0], p[1]]); }
    const covers = (b, own) => {
      let n = 0;
      for (let cx = Math.floor((b[0] - 4) / CELL); cx <= Math.floor((b[2] + 4) / CELL); cx++) for (let cy = Math.floor((b[1] - 4) / CELL); cy <= Math.floor((b[3] + 4) / CELL); cy++) {
        const list = bins.get(cx * 4096 + cy); if (!list) continue;
        for (let k = 0; k < list.length; k += 3) if (list[k] !== own && list[k + 1] > b[0] - 4 && list[k + 1] < b[2] + 4 && list[k + 2] > b[1] - 4 && list[k + 2] < b[3] + 4) n++;
      }
      return n;
    };
    for (const i of want) {
      if (!shown(i) || (step?.born[i] && step.e < 0.6)) continue;
      const p = at(i);
      if (!p || p[0] < 0 || p[0] > view.w || p[1] < 0 || p[1] > view.h) continue;
      const text = nameOf(i), w = widthOf(text) / 2, r = radius(p, i), strong = i === focus || i === hover;
      const spots = [[p[0], p[1] + r + 1], [p[0], p[1] - r - 15], [p[0] + r + w + 1, p[1] - 7], [p[0] - r - w - 1, p[1] - 7]];
      const box = ([x, y]) => [x - w, y, x + w, y + 14];
      const clear = (s) => { const b = box(s); return dots.every((d) => d[0] === i || b[2] < d[1] || b[0] > d[3] || b[3] < d[2] || b[1] > d[4]); };
      let spot = null, least = Infinity;
      spots.forEach((s, k) => {
        if (!inside(box(s)) || !free(box(s))) return;
        const cost = covers(box(s), i) + (clear(s) ? 0 : 6) + k * 0.1 - (chosen.get(i) === k ? (step ? 50 : 1.5) : 0); // stays where it was unless elsewhere is better, and always while things move
        if (cost < least) { least = cost; spot = s; }
      });
      if (!strong && least > 5 && want.indexOf(i) >= 12) spot = null;
      if (!spot && strong) spot = spots[0];
      if (spot) chosen.set(i, spots.indexOf(spot));
      if (!spot) continue;
      taken.push(box(spot));
      items.push({ text, x: spot[0], y: spot[1], kind: strong ? 'strong' : covers(box(spot), i) ? 'over' : '' });
    }
    while (labelPool.length < items.length) { const s = document.createElement('span'); labels.append(s); labelPool.push(s); }
    labelPool.forEach((s, k) => {
      const it = items[k];
      if (!it) { s.style.display = 'none'; return; }
      s.style.display = '';
      if (s.textContent !== it.text) s.textContent = it.text;
      if (s.className !== it.kind) s.className = it.kind;
      s.style.transform = `translate(${it.x.toFixed(1)}px, ${it.y.toFixed(1)}px) translateX(-50%)`;
    });
  }

  function pick(mx, my) {
    let best = -1, bd = 14 * 14;
    for (let i = 0; i < N; i++) {
      if (hidden.has(nodes[i].layer)) continue;
      const [x, y, z] = place(i);
      const p = project(mvp, x, y, z, view.w, view.h);
      if (!p) continue;
      const d = (p[0] - mx) ** 2 + (p[1] - my) ** 2;
      if (d < bd) { bd = d; best = i; }
    }
    return best;
  }

  // The last click. It may have been on the view before, with the second click of a double click still to come.
  const again = resume?.last && resume.last.id !== null ? nodes.findIndex((n) => n.id === resume.last.id) : -1;
  let last = resume?.last ? { ...resume.last, node: again } : { at: -1e9, x: 0, y: 0, node: -1 };
  canvas.addEventListener('pointerdown', (e) => {
    canvas.setPointerCapture(e.pointerId);
    const r = canvas.getBoundingClientRect();
    // The second click of a double click means the same node, though the view already moves.
    const again = e.timeStamp - last.at < 400 && Math.hypot(e.clientX - last.x, e.clientY - last.y) < 8;
    const i = again ? last.node : pick(e.clientX - r.left, e.clientY - r.top);
    tip.hidden = true;
    drag = { x: e.clientX, y: e.clientY, moved: false, node: mode === 'network' ? i : -1, start: i };
    canvas.classList.add('dragging');
  });
  canvas.addEventListener('pointermove', (e) => {
    const r = canvas.getBoundingClientRect();
    const mx = e.clientX - r.left, my = e.clientY - r.top;
    if (drag) {
      const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
      if (Math.abs(dx) + Math.abs(dy) > 3) drag.moved = true;
      drag.x = e.clientX; drag.y = e.clientY;
      if (mode === 'network') {
        const k = 240 / cam2.zoom / view.h;
        if (drag.node >= 0 && drag.moved) {
          pinned[drag.node] = 1;
          pos[drag.node * 2] += dx * k / wscale; pos[drag.node * 2 + 1] += dy * k / wscale;
          warm(0.08);
        } else if (drag.moved) { moved(); cam2.x -= dx * k; cam2.y += dy * k; Object.assign(goal2, cam2); }
      } else {
        goal3.yaw = cam3.yaw -= dx * 0.006;
        goal3.pitch = cam3.pitch = Math.max(-0.2, Math.min(1.45, cam3.pitch + dy * 0.005));
        if (home) { home.cam3.yaw = goal3.yaw; home.cam3.pitch = goal3.pitch; } // turning is not leaving
      }
      dirty = true;
      return;
    }
    const h = pick(mx, my);
    if (h !== hover) { hover = h; dirty = true; canvas.classList.toggle('over', h >= 0); }
    if (h >= 0) {
      const n = nodes[h];
      tip.hidden = false;
      tip.innerHTML = '';
      const t = document.createElement('div'); t.textContent = n.label;
      const k = document.createElement('div'); k.className = 'k';
      const kinds = n.roles?.length ? n.roles.map(role => role[0].toUpperCase() + role.slice(1).replaceAll('_', ' ')).join(', ') : n.kind;
      const plane = (data.layers[n.layer] || {}).title || '';
      k.textContent = n.kind === 'Group' ? `${plane} · ${opts.holds(n)}` : `${kinds} · ${plane}${n.domain && !n.domain.startsWith('source:') ? ' · ' + n.domain : ''}${n.holds ? ' · ' + opts.holds(n) : ''} · ${n.degree} links`;
      tip.append(t, k);
      tip.style.left = Math.min(mx + 14, view.w - 240) + 'px'; tip.style.top = (my + 14) + 'px';
    } else tip.hidden = true;
  });
  const end = (e) => {
    if (!drag) return;
    canvas.classList.remove('dragging');
    const { moved: dragged, start } = drag;
    drag = null; dirty = true;
    if (dragged) return;
    const twice = e.timeStamp - last.at < 400;
    last = { at: e.timeStamp, x: e.clientX, y: e.clientY, node: start };
    if (start !== selected) { select(start, true); return; }
    reframe();
    if (start >= 0 && !twice) opts.onAgain?.(nodes[start]);
  };
  canvas.addEventListener('pointerup', end);
  canvas.addEventListener('pointercancel', () => { drag = null; canvas.classList.remove('dragging'); });
  canvas.addEventListener('pointerleave', () => { if (hover >= 0) { hover = -1; dirty = true; } tip.hidden = true; });
  canvas.addEventListener('wheel', (e) => {
    e.preventDefault();
    const f = Math.exp(-e.deltaY * (e.deltaMode ? 0.03 : e.ctrlKey ? 0.01 : 0.0015)); // pinching sends small steps
    moved();
    if (mode === 'network') {
      const r = canvas.getBoundingClientRect();
      const aspect = view.w / view.h, half = 120 / cam2.zoom;
      const wx = cam2.x + ((e.clientX - r.left) / view.w * 2 - 1) * half * aspect;
      const wy = cam2.y - ((e.clientY - r.top) / view.h * 2 - 1) * half;
      const all = overall(), whole = all.zoom;
      cam2.zoom = Math.max(whole * 0.5, Math.min(40, cam2.zoom * f));
      const nh = 120 / cam2.zoom;
      cam2.x = wx - ((e.clientX - r.left) / view.w * 2 - 1) * nh * aspect;
      cam2.y = wy + ((e.clientY - r.top) / view.h * 2 - 1) * nh;
      if (f < 1 && cam2.zoom < whole) { cam2.x = all.x + (cam2.x - all.x) * 0.85; cam2.y *= 0.85; } // far out, the graph comes back to the middle
      Object.assign(goal2, cam2);
    } else goal3.dist = cam3.dist = Math.max(60, Math.min(1600, cam3.dist / f));
    dirty = true;
  }, { passive: false });
  canvas.addEventListener('dblclick', () => { if (last.node >= 0) closer(last.node); else reset(); });

  let waiting = 0; // more is on its way for the selected node: the camera moves once, when that is here
  /** Opening a node zooms to it; closing it goes back to the view from before, unless the person has moved since. */
  function select(i, fromUser) {
    clearTimeout(waiting); waiting = i >= 0 && opts.grows?.(nodes[i]) ? setTimeout(() => { waiting = 0; reframe(); }, 1500) : 0;
    if (i >= 0) {
      if (!home) home = { cam2: { ...goal2 }, cam3: { ...goal3 }, touched };
      follow = true;
    } else {
      if (home) { Object.assign(goal2, home.cam2); Object.assign(goal3, home.cam3); touched = home.touched; }
      home = null; follow = false;
    }
    selected = i;
    dirty = true;
    if (opts.onSelect) opts.onSelect(i >= 0 ? nodes[i] : null, fromUser);
    if (!waiting) frame(i);
  }

  function reset() {
    touched = false; follow = false; home = null;
    fitWorld();
    Object.assign(goal2, overall());
    Object.assign(goal3, { yaw: 0.72, pitch: 0.4, dist: 490, x: 0, y: 0, z: 0, side: 0 });
    dirty = true;
  }

  /** The person moved the camera: leave it alone from here on. */
  function moved() { if (step) step.cams = null; touched = true; follow = false; home = null; }

  /** Zoom to a node together with what it is connected to, clear of the cards that lie over the canvas. */
  function frame(i) {
    if (i < 0) return;
    const w = canvas.clientWidth, h = canvas.clientHeight;
    if (!w || !h) return;
    touched = true; dirty = true;
    const cover = { left: 0, bottom: 0, ...opts.covered?.() };
    const left = cover.left + 70, right = w - 70, top = 50, bottom = h - cover.bottom - 50;
    const room = [Math.max(120, right - left), Math.max(100, bottom - top)];
    const middle = [(left + right) / 2 - w / 2, (top + bottom) / 2 - h / 2]; // from the canvas centre, in pixels
    // The few neighbours furthest away do not decide how far out to go.
    const far = (j) => Math.hypot(pos[j * 2] - pos[i * 2], pos[j * 2 + 1] - pos[i * 2 + 1]);
    const near = [...new Set(adj[i])].filter((j) => !hidden.has(nodes[j].layer)).sort((a, b) => far(a) - far(b));
    const points = [i, ...near.slice(0, near.length > 10 ? Math.ceil(near.length * 0.9) : near.length)].map((j) => world(j, liftTarget));
    const lo = [0, 1, 2].map((k) => Math.min(...points.map((p) => p[k]))), hi = [0, 1, 2].map((k) => Math.max(...points.map((p) => p[k])));
    const c = lo.map((v, k) => (v + hi[k]) / 2);
    if (mode === 'network') {
      const whole = fitZoom(), closest = Math.max(whole, Math.min(40, 720 / (h * wscale))); // closer than this only spreads the dots
      const zoom = Math.max(whole * 0.6, Math.min(closest, 240 / h * Math.min(room[0] / Math.max(1e-6, hi[0] - lo[0]), room[1] / Math.max(1e-6, hi[1] - lo[1]))));
      const now = h * goal2.zoom / 240;
      const seen = points.every(([x, y]) => { const sx = w / 2 + (x - goal2.x) * now, sy = h / 2 - (y - goal2.y) * now; return sx > left - 30 && sx < right + 30 && sy > top - 25 && sy < bottom + 25; });
      if (seen && goal2.zoom >= zoom * 0.55) return; // already easy to read: stay put
      const px = h * zoom / 240;
      Object.assign(goal2, { x: c[0] - middle[0] / px, y: c[1] + middle[1] / px, zoom });
    } else {
      const { yaw, pitch } = goal3, half = Math.tan(FOV / 2);
      const r = Math.max(...points.map((p) => Math.hypot(p[0] - c[0], p[1] - c[1], p[2] - c[2])));
      const dist = Math.max(170, Math.min(490, r * h / (half * Math.min(...room)) + r * 0.5));
      const unit = 2 * dist * half / h, ox = middle[0] * unit, oy = -middle[1] * unit;
      Object.assign(goal3, {
        dist, side: 0,
        x: c[0] - Math.cos(yaw) * ox + Math.sin(pitch) * Math.sin(yaw) * oy,
        y: c[1] - Math.cos(pitch) * oy,
        z: c[2] + Math.sin(yaw) * ox + Math.sin(pitch) * Math.cos(yaw) * oy,
      });
    }
  }
  const reframe = () => { if (!waiting && follow && selected >= 0) frame(selected); };

  /** Straight at one node, twice as near. */
  function closer(i) {
    const [x, y, z] = world(i, liftTarget);
    moved(); dirty = true;
    if (mode === 'network') Object.assign(goal2, { x, y, zoom: Math.min(40, goal2.zoom * 2) });
    else Object.assign(goal3, { x, y, z, side: 0, dist: Math.max(60, goal3.dist / 2) });
  }

  let settledFit = !!resume;
  let heldAt = 0; // the canvas width that hold() has already dealt with
  let width = resume?.width ?? canvas.clientWidth; // the one the cameras were set for
  /** The details came or went beside the canvas: what is drawn stays where it was, and glides to its new place from there. */
  function widen() {
    const shift = (canvas.clientWidth - width) / 2, h = canvas.clientHeight || 1;
    width = canvas.clientWidth;
    if (!shift || !width) return false;
    for (const cam of [cam2, step?.cams?.[0]]) if (cam) cam.x += shift * 240 / (h * cam.zoom);
    for (const cam of [cam3, step?.cams?.[1]]) if (cam) cam.side -= shift;
    return true;
  }
  const ro = new ResizeObserver(() => {
    dirty = true;
    if (canvas.clientWidth !== heldAt) { if (widen()) draw(); reframe(); }
    heldAt = 0;
  });
  /** Runs a change beside the canvas that makes it wider or narrower; what is drawn stays where it is on the screen. */
  function hold(change) {
    const before = canvas.clientWidth;
    change();
    dirty = true;
    const shift = (canvas.clientWidth - before) / 2, h = canvas.clientHeight || 1;
    if (!shift) return;
    heldAt = width = canvas.clientWidth;
    for (const cam of [cam2, goal2]) cam.x += shift * 240 / (h * cam.zoom);
    for (const cam of [cam3, goal3]) cam.side -= shift;
    draw(); // at once, or the old picture shows stretched for a moment
  }
  ro.observe(canvas);
  function loop() {
    if (destroyed) return;
    const moving = tick();
    if (moving) { if (!settledFit && !touched) fitWorld(); dirty = true; }
    else if (!settledFit) { if (!touched) fitWorld(); settledFit = true; dirty = true; reframe(); }
    if (dirty && !touched && mode === 'network') Object.assign(goal2, overall());
    if (step) { takeStep(); dirty = true; }
    if (!step?.cams && glide()) dirty = true;
    if (Math.abs(liftTarget - lift) > 0.001) { lift += (liftTarget - lift) * 0.12; dirty = true; } else lift = liftTarget;
    if (opening()) {
      const now = performance.now();
      unfoldFrom ||= now;
      unfold = still.matches ? 1 : Math.min(1, (now - unfoldFrom) / UNFOLD_MS);
      dirty = true;
    }
    if (!dirty) { raf = requestAnimationFrame(loop); return; }
    dirty = false;
    draw();
    const count = (n, word) => `${n.toLocaleString('en-GB')} ${word}${n === 1 ? '' : 's'}`;
    perf.textContent = `${count(nodeMesh.count, 'node')}, ${count(edgeMesh.count, 'link')}`;
    raf = requestAnimationFrame(loop);
  }
  // Settle most of the layout before the first frame (bounded, so large graphs still open fast).
  if (!resume) { const t0 = performance.now(); while (performance.now() - t0 < 350 && tick()) { /* layout */ } }
  if (resume) {
    settle(250);
    [wcx, wcy, wscale, fillX, fillZ] = resume.world;
    Object.assign(cam2, resume.cam2); Object.assign(goal2, resume.goal2); Object.assign(cam3, resume.cam3); Object.assign(goal3, resume.goal3);
    widen();
    if (!still.matches) beginStep();
  } else {
    fitWorld();
    Object.assign(goal2, overall()); Object.assign(cam2, goal2);
  }
  raf = requestAnimationFrame(loop);

  return {
    setMode(m) {
      if (m === mode) return;
      mode = m;
      if (m === 'stacked') { lift = 0; liftTarget = 1; } else { lift = 0; liftTarget = 0; unfold = 0; unfoldFrom = 0; }
      hover = -1; dirty = true;
      reframe();
    },
    get mode() { return mode; },
    select(i) { select(i, false); },
    reframe,
    hold,
    selectId(id) { const i = nodes.findIndex(n => n.id === id); select(i, false); return i; },
    setLayerVisible(L, on) { if (on) hidden.delete(L); else hidden.add(L); if (selected >= 0 && hidden.has(nodes[selected].layer)) select(-1, true); fitWorld(); dirty = true; reframe(); },
    find(q) {
      q = q.trim().toLowerCase(); if (!q) return null;
      const i = nodes.findIndex(n => !hidden.has(n.layer) && n.label.toLowerCase() === q);
      const j = i >= 0 ? i : nodes.findIndex(n => !hidden.has(n.layer) && n.label.toLowerCase().includes(q));
      if (j >= 0) select(j, true);
      return j >= 0 ? nodes[j] : null;
    },
    reset,
    zoomBy(f) {
      moved(); dirty = true;
      if (mode === 'network') {
        const from = goal2.zoom, all = overall(), whole = all.zoom, to = Math.max(whole * 0.5, Math.min(40, from * f));
        // In: towards the selected node. Out: back towards the middle of the whole graph.
        if (to > from && selected >= 0) { const [x, y] = world(selected); goal2.x = x + (goal2.x - x) * from / to; goal2.y = y + (goal2.y - y) * from / to; }
        else if (to < from) { const keep = from > whole ? Math.max(0, (to - whole) / (from - whole)) : 0; goal2.x = all.x + (goal2.x - all.x) * keep; goal2.y *= keep; }
        goal2.zoom = to;
      } else goal3.dist = Math.max(60, Math.min(1600, goal3.dist / f));
    },
    setRuleOverlay(on) { ruled = on; dirty = true; },
    /** Where the person is, for a view that goes on from here. */
    state() { return { cam2: { ...cam2 }, goal2: { ...goal2 }, cam3: { ...cam3 }, goal3: { ...goal3 }, world: [wcx, wcy, wscale, fillX, fillZ], home, follow, touched, width, shown: new Map(nodes.map((n, i) => { const at = step ? step.at : pos; return [n.id, [at[i * 2], at[i * 2 + 1]]]; })), sides: new Map([...chosen].map(([i, side]) => [nodes[i].id, side])), last: { ...last, id: nodes[last.node]?.id ?? null }, selected: nodes[selected]?.id ?? null }; },
    positions() { const m = new Map(); for (let i = 0; i < N; i++) m.set(nodes[i].id, [pos[i * 2], pos[i * 2 + 1]]); return m; },
    destroy() { destroyed = true; clearTimeout(waiting); cancelAnimationFrame(raf); ro.disconnect(); themeObs.disconnect(); const ext = gl.getExtension('WEBGL_lose_context'); if (ext) ext.loseContext(); host.innerHTML = ''; },
  };
}
