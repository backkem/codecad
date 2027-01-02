// Camera moves for films: walks along a route, orbits, holds, cuts.
//
//   const fly = await cad.use("flythrough");
//   const walk = fly.along(route, { eyeHeight: 1650, lookAhead: 800 });
//   await cad.renderVideo({ duration: 20, camera: walk, out: "tour.mp4" });
//
// Comes with CodeCAD; a file lib/flythrough.js next to a script replaces it.
// Plain script code over the public cad.* calls.
//
// A move is a function of time in seconds that gives {eye, target, fov}. It
// runs from 0 to its length and stands still before and after. Its length is
// `duration` seconds, or the route's length at `speed` mm a second; a move
// with neither takes as long as the film it is used in (cad.shot()).
// `move.duration` is the length when the move has one of its own.

const fail = (message) => {
  throw new Error(`flythrough: ${message}`);
};
const num = (v, name, min = -Infinity, max = Infinity) => {
  if (typeof v !== "number" || !Number.isFinite(v) || v < min || v > max) {
    const range = min > -Infinity ? ` from ${min}${max < Infinity ? ` to ${max}` : " up"}` : "";
    fail(`${name} must be a number${range}, got ${typeof v === "number" ? v : JSON.stringify(v)}`);
  }
  return v;
};
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const add = (a, b, k = 1) => a.map((v, i) => v + k * b[i]);
const sub = (a, b) => a.map((v, i) => v - b[i]);
const len = (a) => Math.hypot(...a);
const mix = (a, b, k) => a.map((v, i) => v + (b[i] - v) * k);
const RAD = Math.PI / 180;

// ── Easing: how far along a move is, by the share of its time ───────

const eases = {
  linear: (x) => x,
  in: (x) => x * x,
  out: (x) => x * (2 - x),
  // Speeds up to the middle, slows down after it.
  inOut: (x) => x * x * (3 - 2 * x),
  // Walking pace nearly all the way: a tenth of the time to get up to it and
  // a tenth to stop.
  ramp: (x) => {
    const r = 0.1, v = 1 / (1 - r);
    if (x < r) return (v * x * x) / (2 * r);
    if (x > 1 - r) return 1 - (v * (1 - x) * (1 - x)) / (2 * r);
    return v * (x - r / 2);
  },
};

function easing(e, fallback) {
  if (e === undefined) return eases[fallback];
  if (typeof e === "function") return e;
  if (typeof e === "string" && Object.hasOwn(eases, e)) return eases[e];
  return fail(`ease is one of ${Object.keys(eases).join(", ")}, or a function from 0..1 to 0..1`);
}

// ── Time ─────────────────────────────────────────────────────────────

// A move from `at(x)`, x from 0 to 1 over its length.
function move(duration, at) {
  if (duration !== undefined) num(duration, "duration", 1e-3);
  const f = (t, shot) => {
    num(t, "the time");
    const d = f.duration ?? shot?.duration ?? cad.shot()?.duration;
    if (d === undefined) {
      fail("this move needs a duration (or speed), or to be used as the camera of a film");
    }
    return at(clamp(t / d, 0, 1), d);
  };
  f.duration = duration;
  return f;
}

// ── Routes: a place by the distance walked ───────────────────────────
//
// A route has {length, closed, at(s) -> point}. Points are [x, y] or
// [x, y, z]; z defaults to 0 and is the floor the eye is above.

// A smooth curve through points: a centripetal Catmull-Rom spline, which
// makes no loops and no cusps however the points are spaced. Each span is a
// cubic; lengths come from integrating its speed.
const GAUSS = [
  [-0.9061798459386640, 0.2369268850561891], [-0.5384693101056831, 0.4786286704993665],
  [0, 0.5688888888888889],
  [0.5384693101056831, 0.4786286704993665], [0.9061798459386640, 0.2369268850561891],
];

function smoothRoute(points, closed) {
  const n = points.length;
  const at = (i) => {
    if (closed) return points[((i % n) + n) % n];
    // Beyond an end: the neighbour mirrored, so the curve starts straight.
    if (i < 0) return sub(add(points[0], points[0]), points[1]);
    if (i >= n) return sub(add(points[n - 1], points[n - 1]), points[n - 2]);
    return points[i];
  };
  const spans = [];
  let length = 0;
  const count = closed ? n : n - 1;
  for (let i = 0; i < count; i++) {
    const [p0, p1, p2, p3] = [at(i - 1), at(i), at(i + 1), at(i + 2)];
    const [d0, d1, d2] = [[p0, p1], [p1, p2], [p2, p3]].map(([a, b]) => Math.sqrt(len(sub(b, a))));
    // Tangents of the centripetal curve over this span's own parameter 0..1.
    const tangent = (a, b, c, u, v) =>
      a.map((_, k) => d1 * ((b[k] - a[k]) / u - (c[k] - a[k]) / (u + v) + (c[k] - b[k]) / v));
    const m1 = tangent(p0, p1, p2, d0, d1), m2 = tangent(p1, p2, p3, d1, d2);
    const a = p1.map((_, k) => 2 * (p1[k] - p2[k]) + m1[k] + m2[k]);
    const b = p1.map((_, k) => 3 * (p2[k] - p1[k]) - 2 * m1[k] - m2[k]);
    const speed = (u) => len(p1.map((_, k) => (3 * a[k] * u + 2 * b[k]) * u + m1[k]));
    const point = (u) => p1.map((v, k) => ((a[k] * u + b[k]) * u + m1[k]) * u + v);
    const PIECES = 16;
    for (let j = 0; j < PIECES; j++) {
      const from = j / PIECES, h = 1 / PIECES;
      const arc = (w) => (w / 2) * GAUSS.reduce((s, [x, g]) => s + g * speed(from + (w / 2) * (1 + x)), 0);
      spans.push({ start: length, size: arc(h), h, from, arc, speed, point });
      length += spans[spans.length - 1].size;
    }
  }
  return {
    length,
    closed,
    at(s) {
      s = closed ? ((s % length) + length) % length : clamp(s, 0, length);
      let lo = 0, hi = spans.length - 1;
      while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (spans[mid].start <= s) lo = mid;
        else hi = mid - 1;
      }
      const c = spans[lo], want = s - c.start;
      let w = c.h * (c.size > 0 ? want / c.size : 0);
      for (let i = 0; i < 8; i++) {
        const error = c.arc(w) - want;
        if (Math.abs(error) < 1e-9 * (1 + length)) break;
        w = clamp(w - error / Math.max(c.speed(c.from + w), 1e-12), 0, c.h);
      }
      return c.point(c.from + w);
    },
  };
}

// Straight from point to point.
function straightRoute(points, closed) {
  const pts = closed ? [...points, points[0]] : points;
  const starts = [0];
  for (let i = 1; i < pts.length; i++) starts.push(starts[i - 1] + len(sub(pts[i], pts[i - 1])));
  const length = starts[starts.length - 1];
  return {
    length,
    closed,
    at(s) {
      s = closed ? ((s % length) + length) % length : clamp(s, 0, length);
      let i = starts.findIndex((v) => v > s);
      if (i < 0) i = pts.length - 1;
      return mix(pts[i - 1], pts[i], (s - starts[i - 1]) / (starts[i] - starts[i - 1]));
    },
  };
}

// A curve of the drawing, looked up in one call at the distances the move
// needs (`prepare`), which are exact.
function drawnRoute(id) {
  const { length, closed } = cad.pointsAlong(id);
  const known = new Map();
  const wrap = (s) => (closed ? ((s % length) + length) % length : clamp(s, 0, length));
  const load = (distances) => {
    const need = [...new Set(distances.map(wrap))].filter((s) => !known.has(s));
    for (let i = 0; i < need.length; i += 50000) {
      const at = need.slice(i, i + 50000);
      cad.pointsAlong(id, { at }).points.forEach((p, k) => known.set(at[k], [...p, 0]));
    }
  };
  return {
    length,
    closed,
    prepare: load,
    at(s) {
      s = wrap(s);
      if (!known.has(s)) load([s]);
      return known.get(s);
    },
  };
}

function routeOf(route, opts) {
  const isEntity = typeof route === "string" || (route && typeof route.id === "string");
  if (isEntity) return drawnRoute(route);
  if (!Array.isArray(route)) {
    return fail("a route is a list of points [x, y] or [x, y, z], or a curve of the drawing");
  }
  const points = route.map((p, i) => {
    if (!Array.isArray(p) || p.length < 2 || p.length > 3) {
      fail(`route point ${i} must be [x, y] or [x, y, z]`);
    }
    return [p[0], p[1], p[2] ?? 0].map((v) => num(v, `route point ${i}`));
  });
  let closed = opts.closed ?? false;
  // The same point twice in a row is one point.
  const same = (a, b) => len(sub(a, b)) < 1e-9;
  const pts = points.filter((p, i) => i === 0 || !same(p, points[i - 1]));
  if (pts.length > 2 && same(pts[0], pts[pts.length - 1])) {
    pts.pop();
    closed = true;
  }
  if (pts.length < 2) fail("a route needs at least two different points");
  if (pts.length < 3) closed = false;
  return opts.smooth === false ? straightRoute(pts, closed) : smoothRoute(pts, closed);
}

// ── Gaze: where someone walking the route looks ──────────────────────
//
// The heading is the mean direction of the next `ahead` mm of route,
// weighted to its middle: a walker looks into a corner before reaching it.
// On a straight route it is exactly the route's direction. Even where the
// route has a sharp corner the heading turns smoothly, without a jump in
// how fast it turns. Directions are averaged as angles that keep counting,
// so a route can wind round any number of times.

const STEPS = 2048;

function gazeAlong(route, ahead) {
  const { length, closed } = route;
  const h = length / STEPS;
  route.prepare?.(Array.from({ length: STEPS + 1 }, (_, i) => i * h));
  const places = Array.from({ length: STEPS + 1 }, (_, i) =>
    i === STEPS && closed ? route.at(0) : route.at(i * h));
  // Heading and slope of each step.
  const heading = [], slope = [];
  for (let i = 0; i < STEPS; i++) {
    const d = sub(places[i + 1], places[i]);
    const flat = Math.hypot(d[0], d[1]);
    let a = flat > 1e-9 * h ? Math.atan2(d[1], d[0]) : (heading[i - 1] ?? 0);
    if (i > 0) a += 2 * Math.PI * Math.round((heading[i - 1] - a) / (2 * Math.PI));
    heading.push(a);
    slope.push(Math.atan2(d[2], flat));
  }
  // How far the heading has turned once round a closed route.
  const turns = closed
    ? 2 * Math.PI * Math.round((heading[STEPS - 1] - heading[0]) / (2 * Math.PI))
    : 0;
  const value = (list, i, turn) => {
    if (i >= 0 && i < STEPS) return list[i];
    if (!closed) return list[clamp(i, 0, STEPS - 1)];
    const round = Math.floor(i / STEPS);
    return list[i - round * STEPS] + round * turn;
  };
  // The weighted mean over s .. s + ahead of a value that is constant per
  // step: weights 0 at both ends and highest in the middle, integrated
  // exactly.
  const share = (x) => (x <= 0 ? 0 : x >= 1 ? 1 : x < 0.5 ? 2 * x * x : 1 - 2 * (1 - x) * (1 - x));
  const mean = (list, s, turn) => {
    let sum = 0, before = 0;
    for (let i = Math.floor(s / h); ; i++) {
      const upTo = share(((i + 1) * h - s) / ahead);
      sum += (upTo - before) * value(list, i, turn);
      before = upTo;
      if (upTo >= 1) return sum;
    }
  };
  return (s) => ({ heading: mean(heading, s, turns), slope: mean(slope, s, 0) });
}

// ── Moves ────────────────────────────────────────────────────────────

const placeOrMove = (v, name) => {
  if (typeof v === "function") return v;
  if (!Array.isArray(v) || v.length !== 3) fail(`${name} is a point [x, y, z] or a function`);
  v.forEach((x) => num(x, name));
  return () => v;
};

// Walk a route: points, or a curve drawn in the plan (an entity).
function along(route, opts = {}) {
  const path = routeOf(route, opts);
  const eyeHeight = num(opts.eyeHeight ?? 1650, "eyeHeight");
  const fov = num(opts.fov ?? 50, "fov", 1, 170);
  const ease = easing(opts.ease, "inOut");
  const pitch = num(opts.pitch ?? 0, "pitch", -89, 89) * RAD;
  const ahead = num(opts.lookAhead ?? 1200, "lookAhead", 0);
  const turn = num(opts.turn ?? 0, "turn") * RAD;
  let duration = opts.duration;
  if (opts.speed !== undefined) {
    if (duration !== undefined) fail("give duration or speed, not both");
    duration = path.length / num(opts.speed, "speed", 1e-6);
  }
  const lookAt = opts.lookAt === undefined ? null : placeOrMove(opts.lookAt, "lookAt");
  // Shorter than a step or longer than the route make no sense of "ahead".
  const gaze = lookAt ? null : gazeAlong(path, clamp(ahead, path.length / STEPS, path.length));

  const f = move(duration, (x, d) => {
    const s = path.length * clamp(num(ease(x), "the ease function's result"), 0, 1);
    const eye = add(path.at(s), [0, 0, eyeHeight]);
    if (lookAt) return { eye, target: lookAt(x * d), fov };
    // A closed route ends as it began, so a loop has no seam.
    const g = gaze(path.closed && s >= path.length ? 0 : s);
    const a = g.heading + turn, b = clamp(g.slope + pitch, -89 * RAD, 89 * RAD);
    const reach = Math.max(ahead, 1000);
    const target = add(eye, [Math.cos(a) * Math.cos(b), Math.sin(a) * Math.cos(b), Math.sin(b)], reach);
    return { eye, target, fov };
  });
  f.distance = path.length; // mm
  return f;
}

// Round a place, looking at it. Angles in degrees, counter-clockwise from
// +X seen from above.
function orbit(target, opts = {}) {
  const at = placeOrMove(target, "the orbit's target");
  const radius = num(opts.radius ?? fail("orbit needs a radius"), "radius", 1e-6);
  const from = num(opts.from ?? 0, "from"), sweep = num(opts.sweep ?? 360, "sweep");
  const height = num(opts.height ?? 0, "height");
  const fov = num(opts.fov ?? 50, "fov", 1, 170);
  // A whole turn at even speed loops without a stop.
  const ease = easing(opts.ease, sweep % 360 === 0 ? "linear" : "inOut");
  return move(opts.duration, (x, d) => {
    const c = at(x * d);
    const a = (from + sweep * ease(x)) * RAD;
    return { eye: add(c, [radius * Math.cos(a), radius * Math.sin(a), height]), target: c, fov };
  });
}

// Stand still: at a camera, or where a move begins or ends (`at: "start"`).
function hold(camera, duration, opts = {}) {
  if (typeof camera === "function") {
    const shot = { duration: camera.duration ?? 1 };
    const t = opts.at === "start" ? 0 : shot.duration;
    return move(duration, () => camera(t, shot));
  }
  if (!camera || typeof camera !== "object") fail("hold needs a camera {eye, target} or a move");
  return move(duration, () => camera);
}

// From one camera to another: place, gaze and field of view.
function between(a, b, opts = {}) {
  const ease = easing(opts.ease, "inOut");
  return move(opts.duration, (x) => blend(a, b, ease(x)));
}

// Part of the way from camera a to b: the eye goes straight, the direction
// turns evenly.
function blend(a, b, k) {
  const va = sub(a.target, a.eye), vb = sub(b.target, b.eye);
  const la = len(va), lb = len(vb);
  const ua = va.map((v) => v / la), ub = vb.map((v) => v / lb);
  const angle = Math.atan2(
    len([ua[1] * ub[2] - ua[2] * ub[1], ua[2] * ub[0] - ua[0] * ub[2], ua[0] * ub[1] - ua[1] * ub[0]]),
    ua[0] * ub[0] + ua[1] * ub[1] + ua[2] * ub[2],
  );
  let d;
  if (angle > Math.PI - 1e-6) {
    // Opposite ways: turn round level, not through the floor.
    const turn = (v, r) => [v[0] * Math.cos(r) - v[1] * Math.sin(r), v[0] * Math.sin(r) + v[1] * Math.cos(r), v[2]];
    d = turn(ua, Math.PI * k);
    d[2] = ua[2] + (ub[2] - ua[2]) * k;
  } else if (angle < 1e-9) {
    d = mix(ua, ub, k);
  } else {
    d = ua.map((v, i) => (Math.sin((1 - k) * angle) * v + Math.sin(k * angle) * ub[i]) / Math.sin(angle));
  }
  const eye = mix(a.eye, b.eye, k);
  const unit = len(d) || 1;
  const reach = la + (lb - la) * k;
  const out = { eye, target: add(eye, d, reach / unit) };
  if (a.fov !== undefined || b.fov !== undefined) {
    out.fov = (a.fov ?? b.fov) + ((b.fov ?? a.fov) - (a.fov ?? b.fov)) * k;
  }
  const up = a.up ?? b.up;
  if (up) out.up = mix(a.up ?? [0, 0, 1], b.up ?? [0, 0, 1], k);
  return out;
}

// One move after the other. A change of move is a cut; with `blend` seconds
// the camera glides over from the one to the next instead, and the film is
// that much shorter at each change. Moves without a length of their own
// share what is left of the film evenly.
function join(moves, opts = {}) {
  if (!Array.isArray(moves) || moves.length === 0) fail("join needs a list of moves");
  moves.forEach((m, i) => typeof m === "function" || fail(`join: piece ${i} is not a move`));
  const over = num(opts.blend ?? 0, "blend", 0);
  const overlap = over * (moves.length - 1);
  const own = moves.reduce((s, m) => s + (m.duration ?? 0), 0);
  const open = moves.filter((m) => m.duration === undefined).length;
  // Every move lasts at least its two blends.
  const plan = (total) => {
    const share = open ? (total + overlap - own) / open : 0;
    if (open && !(share > 0)) fail(`join: the film (${total} s) is too short for its moves`);
    let at = 0;
    return moves.map((m, i) => {
      const takes = m.duration ?? share;
      const blends = (i > 0 ? over : 0) + (i < moves.length - 1 ? over : 0);
      if (takes < blends) fail(`join: piece ${i} (${takes} s) is shorter than its blends`);
      const piece = { run: (t) => m(t, { duration: takes }), start: at, end: at + takes };
      at += takes - over;
      return piece;
    });
  };
  let planned = null, plannedFor;
  const total = open ? undefined : own - overlap;
  return move(total, (x, d) => {
    if (plannedFor !== d) [planned, plannedFor] = [plan(d), d];
    const t = x * d;
    // The last piece that has begun; times like i / fps fall on a start.
    let i = planned.length - 1;
    while (i > 0 && t < planned[i].start - 1e-9) i--;
    const now = planned[i], before = planned[i - 1];
    const camera = now.run(t - now.start);
    if (!before || over === 0 || t >= before.end) return camera;
    return blend(before.run(t - before.start), camera, eases.inOut((t - now.start) / over));
  });
}

return { along, orbit, hold, between, join, blend, eases };
