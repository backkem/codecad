// 15 - A walk through the room.
//
// A film of the furnished room of 09 (lib/room.js): in from the hall through
// the door, round the stool, and up to the bookshelf. The path is a list of
// points on the floor; the library that comes with CodeCAD, "flythrough",
// makes a smooth walk of it: a curve through the points at a steady pace,
// the eyes 1650 above the floor, looking where the walk goes and turning
// into a corner before reaching it.
//
// The camera of a film is a function of time, so the script can check the
// whole walk before drawing it: the eye never comes closer than 250 to a
// wall or a piece of furniture, and never jumps or jerks round.
//
// The film is a job that goes on after the script has ended (cad.jobs); run
// from the command line, the program waits for it:
//
//   cargo run -p cadview-server --release -- --exec examples/3d/15-room-walk.js
//
// Writes target/3d-views/15-room-walk.mp4 and, as the example's picture, the
// view at 2.4 seconds. In the browser the same walk plays in the 3D view with
// cad.view3d.play({ camera, duration }).

const fly = await cad.use("flythrough");
const rm = await cad.use("room");
const mat = await cad.use("materials");
const ck = await cad.use("checks");
const run = ck.start("15-room-walk");

const room = rm.build();
const { D2, IN, FLOOR_T, PLAN, SHELF_AT } = rm;

// ── The walk ─────────────────────────────────────────────────────────
const door = (D2[0] + D2[1]) / 2;
const route = [
  [door, 1000], [door, PLAN.h1], [3350, 3250], [2250, 3450], [1300, 3950],
  [1250, 4800], [2100, 5250], [3000, 4700], [3650, 4150],
].map(([x, y]) => [x, y, FLOOR_T]);
const shelfMid = [SHELF_AT + room.shelf.W / 2, IN.y1 - room.shelf.D, 1000];

const walk = fly.along(route, { eyeHeight: 1650, lookAhead: 1400, speed: 700, ease: "ramp", pitch: -6, fov: 62 });
// At the end, turn to the bookshelf and stand a moment.
const last = walk(walk.duration);
const look = { eye: last.eye, target: shelfMid, fov: 62 };
const camera = fly.join([walk, fly.between(last, look, { duration: 2.5 }), fly.hold(look, 1)]);
const DURATION = camera.duration, FPS = 30;

// ── Checks ───────────────────────────────────────────────────────────
run.near("the walk runs at 700 mm a second", walk.distance / walk.duration, 700);
const dist = (a, b) => Math.hypot(...a.map((v, i) => v - b[i]));
const frames = Array.from({ length: Math.round(DURATION * FPS) }, (_, i) => camera(i / FPS));
const heading = (c) => Math.atan2(c.target[1] - c.eye[1], c.target[0] - c.eye[0]);
const turn = (a, b) => Math.abs(Math.atan2(Math.sin(b - a), Math.cos(b - a)));
const steps = frames.slice(1).map((c, i) => dist(c.eye, frames[i].eye));
const turns = frames.slice(1).map((c, i) => (turn(heading(frames[i]), heading(c)) * 180) / Math.PI);
run.ok("no step is longer than the pace", Math.max(...steps) <= (700 / FPS) * 1.12, `${Math.max(...steps)}`);
run.ok("the view turns at most 90 degrees a second", Math.max(...turns) * FPS <= 90, `${Math.max(...turns) * FPS}`);
// Distances in plan, to the boxes of what stands on the floor and to the
// walls; the door is an opening.
const clear = (p, b) => Math.hypot(...[0, 1].map((i) => Math.max(b.min[i] - p[i], 0, p[i] - b.max[i])));
const furniture = [room.shelf, room.stool].map((f) => ck.boxOf(rm.partsOf(f.parts)));
const nearest = Math.min(...frames.flatMap((c) => furniture.map((b) => clear(c.eye, b))));
run.ok("the eye stays 250 clear of the furniture", nearest >= 250, `${nearest}`);
run.ok("and of the walls, the door frame included", frames.every(({ eye: [x, y] }) =>
  y > IN.y0 + 250
    ? x >= IN.x0 + 250 && x <= IN.x1 - 250 && y <= IN.y1 - 250
    : x >= D2[0] + 250 && x <= D2[1] - 250));

// ── The film ─────────────────────────────────────────────────────────
const look3d = {
  materials: mat.option(), ground: { color: [120, 124, 108] },
  environment: { preset: "sky", sun: { direction: [-0.8, -0.25, 0.55] } }, portals: rm.PORTALS,
};
await run.render([{ as: "iso", camera: camera(2.4), ...look3d, present: false }]);
const film = globalThis.EXAMPLE_RENDER === false || globalThis.EXAMPLE_FILM === false ? null
  : await cad.renderVideo({
    out: "target/3d-views/15-room-walk.mp4",
    camera, duration: DURATION, fps: FPS, size: [1280, 720], ...look3d,
  });

return run.summary({ duration: DURATION, film: film && film.job });
