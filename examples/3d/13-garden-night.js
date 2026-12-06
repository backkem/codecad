// 13 - The play tower at dusk and at night.
//
// The play tower of 11 (lib/playtower.js) in a garden after dark, lit by its
// own fixtures: a wall lantern on the front post (glazed on three sides, a
// lamp inside), three path bollards toward the stairs (a glazed band under
// a cap, a lamp inside), a string of fairy lights under the swing beam and a
// fire bowl on the lawn. The fixtures are ordinary parts; the light comes
// from `lights` (lamps, given in lumens) and from the embers' `emission`.
// The tracer samples every lamp, every bulb of the string and the glowing
// embers directly, and shadow rays stop at the fixtures' housings and pass
// through their glass, so each lamp lights only through its glazing.
//
// Two looks of one model: dusk (the "dusk" environment: a low warm sun, the
// lamps barely showing yet) and night (the "night" environment: a dark sky
// and the moon, at an exposure 12 stops above daylight's). Light levels are
// real ones: the environments and the lamps share the renderer's lux scale,
// so the exposures are those a camera would need.
//
// Writes the working render (13-garden-night.png), the isometric view at
// night (13-garden-night-render.png, and its bake for the site's viewer),
// and the two looks from a standing eye height (13-garden-night-dusk.png,
// 13-garden-night-night.png). The looks are also written as prebaked scenes
// (target/3d-views/13-garden-night-{dusk,night}.bake3d), so a machine
// without a fast GPU can trace them natively, without the script's time
// limit:
//
//   cargo run -p cadview-render3d --release --example bake -- \
//       target/3d-views/13-garden-night-night.bake3d night.png --quality presentation --spp 1024

const tower = await cad.use("playtower");
const sh = await cad.use("shapes");
const ck = await cad.use("checks");
const mat = await cad.use("materials");
const run = ck.start("13-garden-night");

const m = tower.build();
const P = m.params;
const { SIZE, POST, SWING_H, BEAM_END } = P;
const mid = SIZE / 2;

// ── Fixtures (parts) ─────────────────────────────────────────────────
const fixture = (what, material) => ({ name: what, attrs: { part: what, member: what, material } });
const cyl = (c, r, z0, z1, opts) => cad.extrude({ center: [c[0], c[1]], radius: r }, { at: [0, 0, z0], distance: z1 - z0, ...opts });

// The wall lantern: a 150 x 150 x 220 box on a bracket in front of the
// front-right post, opaque at the back, top and bottom, glazed in front and
// at the sides (5 mm glass between corner frames).
const L = { x0: SIZE - POST / 2 - 75, y0: -190, z0: 1720, w: 150, h: 220, t: 8 };
const lx1 = L.x0 + L.w, ly1 = L.y0 + L.w, lz1 = L.z0 + L.h;
sh.box([SIZE - POST / 2 - 15, ly1, L.z0 + 90], [SIZE - POST / 2 + 15, 0, L.z0 + 130], fixture("lantern bracket", "lantern metal"));
sh.box([L.x0, ly1 - L.t, L.z0], [lx1, ly1, lz1], fixture("lantern back", "lantern metal"));
sh.box([L.x0 - 10, L.y0 - 10, lz1 - L.t], [lx1 + 10, ly1, lz1 + 12], fixture("lantern top", "lantern metal"));
sh.box([L.x0, L.y0, L.z0], [lx1, ly1 - L.t, L.z0 + L.t], fixture("lantern bottom", "lantern metal"));
for (const [x, y] of [[L.x0, L.y0], [lx1 - L.t, L.y0]]) {
  sh.box([x, y, L.z0 + L.t], [x + L.t, y + L.t, lz1 - L.t], fixture("lantern frame", "lantern metal"));
}
const glazing = [
  [[L.x0 + L.t, L.y0, L.z0 + L.t], [lx1 - L.t, L.y0 + 5, lz1 - L.t]],          // front
  [[L.x0, L.y0 + L.t, L.z0 + L.t], [L.x0 + 5, ly1 - L.t, lz1 - L.t]],          // left
  [[lx1 - 5, L.y0 + L.t, L.z0 + L.t], [lx1, ly1 - L.t, lz1 - L.t]],            // right
];
for (const [a, b] of glazing) sh.box(a, b, fixture("lantern glass", "lantern glass"));
const lanternLamp = [(L.x0 + lx1) / 2, (L.y0 + ly1) / 2, L.z0 + 0.45 * L.h];

// Path bollards toward the foot of the stairs (left of the tower): a body,
// a band of frosted glass and a cap, 640 high.
const bollards = [[-1500, -2600], [-1350, -1650], [-1200, -700]];
for (const c of bollards) {
  cyl(c, 55, 0, 520, fixture("bollard body", "bollard metal"));
  cyl(c, 48, 520, 600, fixture("bollard glass", "frosted glass"));
  cyl(c, 64, 600, 640, fixture("bollard cap", "bollard metal"));
}

// The fire bowl: a steel bowl 700 across on the lawn, embers inside.
const bowlAt = [2700, -1500];
const bowl = cyl(bowlAt, 350, 0, 300, fixture("fire bowl", "bowl steel"));
cad.cut(bowl, { extrude: { center: bowlAt, radius: 320 }, at: [0, 0, 60], distance: 300 });
cyl(bowlAt, 300, 60, 150, fixture("embers", "embers"));

// ── Lights ───────────────────────────────────────────────────────────
const warm = "#ffb46b";      // about 2700 K
const lights = [
  // The lantern: a 250 lm lamp, its bulb 20 mm across.
  { kind: "point", position: lanternLamp, power: 250, radius: 10, color: warm },
  // A 120 lm lamp in each bollard's glass band.
  ...bollards.map(([x, y]) => ({ kind: "point", position: [x, y, 560], power: 120, radius: 12, color: warm })),
  // Fairy lights under the swing beam: a bulb every 200 mm, 5 lm each,
  // drooping 120 mm between hooks every 650 mm.
  {
    kind: "string",
    path: [0, 1, 2, 3, 4].map((k) => [SIZE + 40 + k * ((BEAM_END - SIZE - 120) / 4), mid + 60, SWING_H - 20]),
    spacing: 200, sag: 120, powerPerBulb: 5, radius: 7, color: "#ffc98a",
  },
];

// ── Checks ───────────────────────────────────────────────────────────
// Every lamp sits inside its fixture: the lantern's between its glass, each
// bollard's inside its glass band.
const inside = (p, min, max) => p.every((v, i) => v > min[i] && v < max[i]);
run.ok("the lantern's lamp is inside the lantern", inside(lanternLamp, [L.x0 + 5, L.y0 + 5, L.z0 + L.t], [lx1 - 5, ly1 - L.t, lz1 - L.t]));
bollards.forEach(([x, y], i) => {
  const { position: [px, py, pz], radius: r } = lights[1 + i];
  run.ok(`bollard ${i + 1}'s lamp is inside its glass band`, Math.hypot(px - x, py - y) + r < 48 && pz - r > 520 && pz + r < 600);
});
// The string hangs clear of the beam and of the swings' ropes' tops.
run.ok("the fairy lights hang below the swing beam", lights[4].path.every((p) => p[2] < SWING_H));

// ── Looks ────────────────────────────────────────────────────────────
const materials = {
  "green stained timber": mat.wood("#4d7448", "#33502f", { spacing: 6, strength: 0.45, roughness: 0.7, coat: 0 }),
  "yellow plastic": mat.plastic("#e3a91c", { roughness: 0.3 }),
  "galvanised steel": mat.brushed("#b9bdc1", 0.4, { anisotropy: 0.3 }),
  rope: { color: "#c8b28a", roughness: 0.95 },
  sand: { color: "#dcc89a", roughness: 1 },
  "lantern metal": { color: "#2a2a2a", metallic: 1, roughness: 0.5 },
  "lantern glass": { color: "#fff6e8", transmission: 1, roughness: 0, ior: 1.5 },
  "bollard metal": { color: "#3a3d40", metallic: 1, roughness: 0.4 },
  "frosted glass": { color: "#ffffff", transmission: 1, roughness: 0.35, ior: 1.5 },
  "bowl steel": { color: "#4a3f38", metallic: 1, roughness: 0.6 },
  // Glowing embers, deep orange. Emission is a radiance in the renderer's
  // units, cd/m^2 times its lux (1/32000): 0.0005 is 16 cd/m^2, far dimmer
  // than real embers (a few thousand), so they stay orange instead of white
  // at the night's exposure, seen from above too.
  embers: { color: "#1a0d08", roughness: 1, emission: { color: "#ff7a2a", strength: 0.0005 } },
};
const b = ck.boxOf(cad.parts());
const c = [(b.min[0] + b.max[0]) / 2, (b.min[1] + b.max[1]) / 2];
const away = 0.78 * Math.hypot(b.max[0] - b.min[0], b.max[1] - b.min[1]);
const camera = { eye: [c[0] - 0.62 * away, c[1] - 0.95 * away, 1500], target: [c[0] - 300, c[1] - 600, 1100], fov: 55 };
const base = { camera, ground: { material: mat.presets.lawn }, materials: mat.option(materials), lights };
const looks = {
  dusk: { ...base, environment: "dusk", exposure: 7.5 },
  night: { ...base, environment: "night", exposure: 12 },
};

// The working render (the example's picture) and the night look for the
// site's viewer (its presentation mode), then both looks path traced.
await run.render([
  {
    as: "iso", view: "iso-sw", ground: true, colorBy: { attr: "member" },
    present: { materials, environment: "night", exposure: 12, lights, ground: { material: mat.presets.lawn } },
  },
]);
// The looks: pictures next to the script, bakes to target/3d-views.
const site = [];
for (const [name, look] of Object.entries(looks)) {
  if (globalThis.EXAMPLE_RENDER === false) break;
  const dir = globalThis.EXAMPLE_RENDER_DIR;
  const r = await cad.bake3d({ ...look, out: `${dir ?? "target/3d-views"}/13-garden-night-${name}.bake3d` });
  site.push({ path: r.path, bytes: r.bytes });
  if (globalThis.EXAMPLE_PRESENT !== false) {
    const spp = globalThis.EXAMPLE_PRESENT_SPP;
    const out = `${dir ?? "examples/3d"}/13-garden-night-${name}.png`;
    const p = await cad.render({ size: [960, 640], ...look, quality: "presentation", ...(spp ? { spp } : {}), out });
    site.push({ path: p.path, ms: p.ms, samples: p.samples });
  }
}

return run.summary({ lights: lights.length, looks: site });
