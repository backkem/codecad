// Closed-form checks of cad-client/lib/flythrough.js, run by tests.rs in the
// sandbox. Throws on the first wrong number; returns how many it checked.

const fly = await cad.use("flythrough");
let checks = 0;
const near = (what, got, want, tol) => {
  checks++;
  const g = [got].flat(), w = [want].flat();
  if (g.length !== w.length || !g.every((v, i) => Math.abs(v - w[i]) <= tol)) {
    throw new Error(`${what}: got ${JSON.stringify(got)}, want ${JSON.stringify(want)} within ${tol}`);
  }
};
const throws = (what, f, text) => {
  checks++;
  let message = null;
  try { f(); } catch (e) { message = e.message; }
  if (message === null || !message.includes(text)) {
    throw new Error(`${what}: expected an error with "${text}", got ${message}`);
  }
};
const sub = (a, b) => a.map((v, i) => v - b[i]);
const len = (a) => Math.hypot(...a);
const gaze = (c) => { const d = sub(c.target, c.eye); return d.map((v) => v / len(d)); };
const TAU = 2 * Math.PI;

// A straight walk: even speed, eye height, looking straight on to the end.
{
  const w = fly.along([[1000, 2000], [4000, 6000]], { eyeHeight: 1650, ease: "linear", duration: 10 });
  near("line length", w.distance, 5000, 1e-9);
  for (const t of [0, 1.3, 5, 9.9, 10]) {
    const c = w(t);
    near(`line place at ${t}`, c.eye, [1000 + 300 * t, 2000 + 400 * t, 1650], 1e-6);
    near(`line gaze at ${t}`, gaze(c), [0.6, 0.8, 0], 1e-9);
  }
  near("before the start", w(-3).eye, w(0).eye, 0);
  near("after the end", w(99).eye, w(10).eye, 0);
  // Three points in a row and unevenly spaced are still that line.
  const v = fly.along([[0, 0], [100, 0], [5000, 0]], { ease: "linear", duration: 5 });
  for (const t of [0.01, 1, 4]) near(`uneven points at ${t}`, v(t).eye, [1000 * t, 0, 1650], 1e-5);
  // Up a stair, looking up it.
  const up = fly.along([[0, 0, 0], [4000, 0, 3000]], { ease: "linear", duration: 1, eyeHeight: 0 });
  near("stair place", up(0.5).eye, [2000, 0, 1500], 1e-6);
  near("stair gaze", gaze(up(0.5)), [0.8, 0, 0.6], 1e-9);
}

// Easing and speed.
{
  const w = fly.along([[0, 0], [8000, 0]], { duration: 4 });
  near("inOut quarter", w(1).eye[0], 8000 * (3 / 16 - 2 / 64), 1e-6);
  near("inOut half", w(2).eye[0], 4000, 1e-6);
  const s = fly.along([[0, 0], [8000, 0]], { speed: 1000, ease: "linear" });
  near("length from speed", s.duration, 8, 1e-12);
  for (const [name, e] of Object.entries(fly.eases)) {
    near(`${name} ends`, [e(0), e(1)], [0, 1], 1e-12);
    for (let i = 0; i < 100; i++) {
      checks++;
      if (!(e((i + 1) / 100) > e(i / 100))) throw new Error(`${name} goes back at ${i}`);
    }
  }
}

// A drawn circle: position, even speed, and the gaze of a walker on it is
// the direction half of lookAhead further on.
{
  const R = 2000, ahead = 800;
  const ring = cad.addCircle([500, 0], R);
  const w = fly.along(ring, { eyeHeight: 1600, lookAhead: ahead, ease: "linear", duration: 20 });
  near("circle length", w.distance, TAU * R, 1e-6);
  for (const t of [0, 3, 11.7, 19.99]) {
    const a = (TAU * t) / 20, g = a + ahead / 2 / R;
    near(`circle place at ${t}`, w(t).eye, [500 + R * Math.cos(a), R * Math.sin(a), 1600], 1e-6);
    near(`circle gaze at ${t}`, gaze(w(t)), [-Math.sin(g), Math.cos(g), 0], 2e-5);
  }
  near("circle closes", w(20).eye, w(0).eye, 1e-6);
  near("circle gaze closes", gaze(w(20)), gaze(w(0)), 1e-12);
  // Centred look-at.
  const c = fly.along(ring, { lookAt: [500, 0, 1000], duration: 1 })(0.3);
  near("fixed target", c.target, [500, 0, 1000], 0);
  const m = fly.along(ring, { lookAt: (t) => [t, 0, 0], duration: 8 })(2);
  near("moving target", m.target, [2, 0, 0], 1e-12);
}

// Points on a circle, closed: near the circle, even speed, no seam.
{
  const n = 12, R = 1000;
  const pts = Array.from({ length: n + 1 }, (_, i) => [R * Math.cos((TAU * i) / n), R * Math.sin((TAU * i) / n)]);
  const w = fly.along(pts, { ease: "linear", duration: 10, eyeHeight: 0 });
  let last = w(0).eye;
  const step = w.distance / 1000;
  for (let i = 1; i <= 1000; i++) {
    const p = w(i / 100).eye;
    checks++;
    if (Math.abs(len(p) - R) > 0.003 * R) throw new Error(`spline leaves the circle: ${len(p)}`);
    // Even speed: the chord is shorter than the arc by s^3 / 24 R^2.
    near(`even speed at ${i}`, len(sub(p, last)), step, 1e-3);
    last = p;
  }
  near("passes its points", w((10 * 5) / n).eye.slice(0, 2), pts[5], 1e-3);
}

// A right-angled corner drawn as a polyline: the eye follows the corner, the
// gaze starts to turn before it, turns one way only and without jerks.
{
  const wall = cad.addPolyline([[0, 0], [5000, 0], [5000, 5000]]);
  const w = fly.along(wall, { lookAhead: 1000, ease: "linear", duration: 10 });
  near("on the corner", w(5).eye, [5000, 0, 1650], 1e-6);
  const angle = (t) => { const g = gaze(w(t)); return Math.atan2(g[1], g[0]); };
  near("before the corner", angle(3.99), 0, 1e-9);
  near("half way round", angle(4.5), Math.PI / 4, 2e-3);
  near("after the corner", angle(5.01), Math.PI / 2, 1e-9);
  // Fastest turn: a right angle under a triangle one second wide.
  let last = angle(3.9), rate = 0, jerk = 0;
  for (let t = 3.92; t < 5.1; t += 0.02) {
    const a = angle(t), r = (a - last) / 0.02;
    checks++;
    if (a < last - 1e-12) throw new Error(`the gaze turns back at ${t}`);
    jerk = Math.max(jerk, Math.abs(r - rate) / 0.02);
    [last, rate] = [a, r];
  }
  checks++;
  if (jerk > 1.1 * 4 * (Math.PI / 2)) throw new Error(`the gaze jerks: ${jerk}`);
}

// Sharp, uneven points: the curve makes no loops, so it never turns back on
// itself by more than the route does.
{
  const w = fly.along([[0, 0], [100, 0], [110, 3000], [6000, 3000]], { ease: "linear", duration: 1 });
  for (let i = 0; i < 400; i++) {
    const a = w(i / 400).eye, b = w((i + 1) / 400).eye;
    checks++;
    if (b[1] < a[1] - 30 || b[0] < a[0] - 30) throw new Error(`the curve runs back at ${i}`);
  }
}

// Orbit.
{
  const o = fly.orbit([100, 200, 900], { radius: 3000, height: 700, from: 90, sweep: 180, duration: 6, ease: "linear" });
  near("orbit start", o(0).eye, [100, 3200, 1600], 1e-9);
  near("orbit middle", o(3).eye, [-2900, 200, 1600], 1e-9);
  near("orbit target", o(4).target, [100, 200, 900], 0);
  const whole = fly.orbit([0, 0, 0], { radius: 1, duration: 4 });
  near("a whole turn is even", whole(1).eye, [0, 1, 0], 1e-12);
  near("and closes", whole(4).eye, whole(0).eye, 1e-12);
}

// Joins: cuts, and blends that are continuous.
{
  const a = fly.along([[0, 0], [1000, 0]], { duration: 2, ease: "linear" });
  const b = fly.along([[1000, 0], [1000, 1000]], { duration: 3, ease: "linear" });
  const cut = fly.join([a, fly.hold(a, 1), b]);
  near("joined length", cut.duration, 6, 1e-12);
  near("first piece", cut(1).eye[0], 500, 1e-9);
  near("hold", cut(2.5).eye, a(2).eye, 1e-9);
  near("the cut frame is the next piece's", gaze(cut(3)), [0, 1, 0], 1e-9);
  near("last piece", cut(4.5).eye, [1000, 500, 1650], 1e-9);

  const soft = fly.join([a, b], { blend: 1 });
  near("blended length", soft.duration, 4, 1e-12);
  near("blend begins", soft(1).eye, a(1).eye, 1e-9);
  near("blend ends", soft(2).eye, b(1).eye, 1e-9);
  near("gaze half way", gaze(soft(1.5)), [Math.SQRT1_2, Math.SQRT1_2, 0], 1e-9);
  let last = soft(0);
  for (let t = 0.01; t < 4; t += 0.01) {
    const c = soft(t);
    checks++;
    if (len(sub(c.eye, last.eye)) > 25 || len(sub(gaze(c), gaze(last))) > 0.04) {
      throw new Error(`a jump at ${t}`);
    }
    last = c;
  }
  // Pieces without a length share the rest of the film.
  const free = fly.join([fly.along([[0, 0], [1, 0]]), fly.hold(a, 2), fly.along([[5, 0], [6, 0]])]);
  const shot = { duration: 12 };
  near("first share", free(4.999, shot).eye[0], 1, 1e-3);
  near("fixed piece", free(6, shot).eye[0], 1000, 1e-9);
  near("second share", free(7, shot).eye[0], 5, 1e-9);
  const turn = fly.between({ eye: [0, 0, 0], target: [1, 0, 0] }, { eye: [0, 0, 0], target: [-1, 0, 0] }, { duration: 1 });
  near("about face", gaze(turn(0.5)), [0, 1, 0], 1e-9);
}

// What is wrong says so.
throws("one point", () => fly.along([[0, 0], [0, 0]]), "two different points");
throws("bad point", () => fly.along([[0, 0], [1, NaN]]), "route point 1");
throws("bad ease", () => fly.along([[0, 0], [1, 0]], { ease: "bouncy" }), "ease is one of");
throws("both", () => fly.along([[0, 0], [1, 0]], { speed: 1, duration: 1 }), "not both");
throws("no length", () => fly.along([[0, 0], [1, 0]])(0.5), "needs a duration");
throws("no radius", () => fly.orbit([0, 0, 0]), "radius");
return checks;
