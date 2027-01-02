// 16 - A walk through a lamp-lit flat at night.
//
// Three furnished rooms in a row: a living room with a shaded floor lamp, a
// pendant in a glass globe and a string of bulbs over the window; a hall
// under two spots and a glowing ceiling panel; a dark bedroom that gets its
// light through the door. All light comes from `lights` (lamps, in lumens)
// and from the panel's `emission`; outside it is night.
//
// The film is rendered with quality "realtime": shadows, pools of light and
// what the walls throw back, worked out once for the whole walk.
//
//   cargo run -p cadview-server --release -- --exec examples/3d/16-evening-walk.js
//
// Writes target/3d-views/16-evening-walk.mp4, the example's picture (the
// view from the first step) and that view as a prebaked scene, on which the
// speed of the realtime render is measured:
//
//   cargo run -p cadview-render3d --release --example profile -- \
//       examples/3d/16-evening-walk.bake3d --size 1920x1080 --turn 120

const fly = await cad.use("flythrough");
const bs = await cad.use("bookshelf");
const st = await cad.use("stool");
const sh = await cad.use("shapes");
const mat = await cad.use("materials");
const ck = await cad.use("checks");
const run = ck.start("16-evening-walk");
const { box } = sh;

// ── Parameters (mm) ──────────────────────────────────────────────────
const H = 2600, F = 20, DEPTH = 4200, DOOR_H = 2100;
// The rooms from west to east; 100 mm walls between them.
const LIVING = [0, 5200], HALL = [5300, 6800], BED = [6900, 10400];
const DOOR1 = [1500, 2400], DOOR2 = [2800, 3700]; // the doorways, y
const WINDOW = { x: [1600, 3000], z: [900, 2100] };
const a = (part, material) => ({ name: part, attrs: { part, material } });
const paint = (part) => a(part, "white paint");

// ── Walls, floor, ceiling ────────────────────────────────────────────
const north = box([-200, DEPTH, 0], [10600, DEPTH + 200, H], paint("north wall"));
cad.cut(north, sh.boxTool([WINDOW.x[0], DEPTH - 1, WINDOW.z[0]], [WINDOW.x[1], DEPTH + 201, WINDOW.z[1]]));
box([-200, -200, 0], [10600, 0, H], paint("south wall"));
box([-200, 0, 0], [0, DEPTH, H], paint("west wall"));
box([BED[1], 0, 0], [10600, DEPTH, H], paint("east wall"));
for (const [x0, x1, door] of [[LIVING[1], HALL[0], DOOR1], [HALL[1], BED[0], DOOR2]]) {
  const wall = box([x0, 0, F], [x1, DEPTH, H], paint("partition"));
  cad.cut(wall, sh.boxTool([x0 - 1, door[0], F - 1], [x1 + 1, door[1], DOOR_H]));
}
box([0, 0, 0], [BED[1], DEPTH, F], a("floor", "oak"));
box([-200, -200, H], [10600, DEPTH + 200, H + 200], paint("ceiling"));
box([WINDOW.x[0], DEPTH + 100, WINDOW.z[0]], [WINDOW.x[1], DEPTH + 106, WINDOW.z[1]], a("pane", "glass"));

// ── Furniture ────────────────────────────────────────────────────────
// What a walk has to keep clear of; the rug is not.
const inTheWay = [];
const stands = (...p) => { inTheWay.push(ck.boxOf([cad.part(box(...p).id)])); };
const partsOf = (list) => list.map((p) => cad.part(p.id));
const turned = ([x, y], profile, name, material) =>
  cad.move3d(cad.revolve(profile, { plane: "xz", axis: [[0, 0], [0, 1]], ...a(name, material) }), [x, y, 0]);

const shelf = bs.build();
cad.move3d(shelf.parts, [3700, DEPTH - shelf.D, F]);
const stool = st.build();
cad.move3d(stool.parts, [3500, 3000, F - ck.boxOf(partsOf(stool.parts)).min[2]]);
inTheWay.push(ck.boxOf(partsOf(shelf.parts)), ck.boxOf(partsOf(stool.parts)));

stands([900, 250, F + 120], [3100, 1000, F + 420], a("sofa seat", "fabric"));
stands([900, 60, F + 120], [3100, 250, F + 820], a("sofa back", "fabric"));
stands([720, 60, F + 120], [900, 1000, F + 600], a("sofa arm", "fabric"));
stands([3100, 60, F + 120], [3280, 1000, F + 600], a("sofa arm", "fabric"));
for (const x of [800, 3140]) for (const y of [120, 900]) box([x, y, F], [x + 50, y + 50, F + 120], a("sofa foot", "walnut"));
box([800, 1200, F], [3200, 2800, F + 12], a("rug", "rug"));
stands([1400, 1550, F + 380], [2600, 2250, F + 420], a("table top", "walnut"));
for (const x of [1440, 2510]) for (const y of [1590, 2160]) box([x, y, F + 12], [x + 50, y + 50, F + 380], a("table leg", "walnut"));
box([1700, 1750, F + 420], [1950, 1920, F + 450], a("book", "red cloth"));
turned([2200, 1900], [[0, F + 420], [45, F + 420], [60, F + 520], [54, F + 520], [40, F + 428], [0, F + 428]], "bowl", "blue glaze");
box([0, 1600, 1000], [30, 2600, 1700], a("frame", "walnut"));
box([30, 1650, 1050], [34, 2550, 1650], a("picture", "blue glaze"));

stands([5320, 200, F + 780], [5620, 1200, F + 810], a("console", "oak"));
for (const y of [210, 1160]) box([5330, y, F], [5600, y + 30, F + 780], a("console leg", "oak"));

stands([8300, 300, F + 150], [10300, 1900, F + 450], a("bed", "fabric"));
box([8350, 320, F + 450], [10300, 1880, F + 600], a("mattress", "white paint"));
box([10330, 300, F], [10390, 1900, F + 1000], a("headboard", "walnut"));
stands([7100, 20, F], [8000, 600, F + 2000], a("wardrobe", "oak"));

// ── Lamps ────────────────────────────────────────────────────────────
// The floor lamp: a foot, a pole and a shade open above and below.
const LAMP = [480, 620], SHADE = { z: [1420, 1720], r: [200, 140], t: 4 };
turned(LAMP, [[0, F], [140, F], [140, F + 20], [0, F + 20]], "lamp foot", "black plastic");
turned(LAMP, [[0, F + 20], [12, F + 20], [12, 1480], [0, 1480]], "lamp pole", "black plastic");
turned(LAMP, [[SHADE.r[0], SHADE.z[0]], [SHADE.r[0] + SHADE.t, SHADE.z[0]], [SHADE.r[1] + SHADE.t, SHADE.z[1]], [SHADE.r[1], SHADE.z[1]]], "shade", "shade");
// The pendant over the table: a glass globe on a cord.
const PENDANT = [2000, 1900, 1950], GLOBE = { r: 110, t: 4 };
const arc = (r) => Array.from({ length: 13 }, (_, i) => {
  const t = Math.PI * (0.015 + 0.97 * (i / 12));
  return [r * Math.sin(t), PENDANT[2] - r * Math.cos(t)];
});
turned(PENDANT, [...arc(GLOBE.r), ...arc(GLOBE.r - GLOBE.t).reverse()], "globe", "glass");
turned(PENDANT, [[0, PENDANT[2] + 112], [4, PENDANT[2] + 112], [4, H], [0, H]], "cord", "black plastic");
// The hall's ceiling panel glows.
box([5900, 300, H - 12], [6200, 1500, H], a("panel", "panel"));

const warm = "#ffc48a";
const spot = { kind: "spot", angle: 80, blend: 0.4, power: 350, radius: 25, color: "#ffd9b0" };
const lights = [
  { kind: "point", position: [...LAMP, 1560], power: 800, radius: 30, color: warm },
  { kind: "point", position: PENDANT, power: 600, radius: 25, color: warm },
  { ...spot, position: [6050, 2300, H - 2] },
  { ...spot, position: [6050, 3500, H - 2] },
  { kind: "string", path: [1300, 2300, 3300].map((x) => [x, DEPTH - 30, 2300]), spacing: 120, sag: 90, powerPerBulb: 6, radius: 7, color: "#ffd09a" },
];
const look = {
  environment: "night", exposure: 9, lights,
  materials: {
    fabric: { color: "#7d8a8f", roughness: 0.95 },
    rug: { color: "#a8452f", roughness: 1 },
    shade: { color: "#efe6d2", roughness: 0.9 },
    "red cloth": { color: "#8c2f28", roughness: 0.8 },
    panel: { color: "#ffffff", roughness: 1, emission: { color: "#fff0dd", strength: 0.02 } },
  },
};

// ── The walk ─────────────────────────────────────────────────────────
const mid = ([p, q]) => (p + q) / 2;
const route = [
  [700, 3200], [1900, 3150], [2950, 2480], [4100, 2000], [mid([LIVING[1], HALL[0]]), mid(DOOR1)],
  [6050, 2550], [mid([HALL[1], BED[0]]), mid(DOOR2)], [7800, 3200], [8700, 2900],
].map(([x, y]) => [x, y, F]);
const walk = fly.along(route, { eyeHeight: 1600, lookAhead: 1500, speed: 750, ease: "ramp", pitch: -8, fov: 68 });
const last = walk(walk.duration);
const bed = { eye: last.eye, target: [9300, 1100, 500], fov: 68 };
const camera = fly.join([walk, fly.between(last, bed, { duration: 2 }), fly.hold(bed, 1)]);
const DURATION = camera.duration, FPS = 30;

// ── Checks ───────────────────────────────────────────────────────────
run.ok("the floor lamp's bulb is inside its shade", 1560 - 30 > SHADE.z[0] && 1560 + 30 < SHADE.z[1]);
run.ok("the pendant's bulb is inside its globe", 25 < GLOBE.r - GLOBE.t);
// The stool's legs and stretchers are let into each other.
const joined = new Set(stool.parts.map((p) => p.id));
run.equal("parts that overlap", cad.overlapping3d(null).pairs.filter((p) => !(joined.has(p.a) && joined.has(p.b))).length, 0);
const frames = Array.from({ length: Math.round(DURATION * FPS) }, (_, i) => camera(i / FPS));
const clear = (p, b) => Math.hypot(...[0, 1].map((i) => Math.max(b.min[i] - p[i], 0, p[i] - b.max[i])));
const nearest = Math.min(...frames.flatMap((c) => inTheWay.map((b) => clear(c.eye, b))));
run.ok("the eye stays 250 clear of the furniture", nearest >= 250, `${nearest}`);
// Between the rooms only through a doorway, well inside it.
run.ok("and passes the walls through the doors", frames.every(({ eye: [x, y] }) => {
  const door = x > LIVING[1] - 250 && x < HALL[0] + 250 ? DOOR1 : x > HALL[1] - 250 && x < BED[0] + 250 ? DOOR2 : [0, DEPTH];
  return y >= door[0] + 250 && y <= door[1] - 250 && x >= 250 && x <= BED[1] - 250;
}));

// ── The film ─────────────────────────────────────────────────────────
const { materials, ...rest } = look;
const night = { ...rest, materials: mat.option(materials) };
await run.render([{ as: "iso", camera: camera(0), ...night, quality: "realtime", present: false }]);
await run.bake({ camera: camera(0) }, look);
const film = globalThis.EXAMPLE_RENDER === false || globalThis.EXAMPLE_FILM === false ? null
  : await cad.renderVideo({
    out: "target/3d-views/16-evening-walk.mp4",
    camera, duration: DURATION, fps: FPS, size: [1280, 720], ...night, quality: "realtime",
    ...globalThis.EXAMPLE_FILM,
  });

return run.summary({ duration: DURATION, film: film && film.job });
