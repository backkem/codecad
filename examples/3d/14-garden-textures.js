// 14 - A garden corner in image textures and alpha cards.
//
// A brick wall with a coping, a terrace of klinkers, a step and a bench
// along it, a lawn of a few thousand grass tufts and flowers, and a tree:
// a trunk with bark and a crown that is one card. The images are in
// textures/ (drawn by textures/make-textures.mjs, no photographs).
//
// Textures need no texture coordinates: a material names its images (map,
// normalMap, roughnessMap, paths relative to the script) and how they lie
// on the surface. The wall and the step use the box projection (each face
// takes the plane its normal is nearest), in the part's own frame, at the
// size of one repeat of the image (two courses of bricks, 225 x 150 mm).
// The terrace is several slabs with one planar projection from above in
// the world frame, so the klinker bond runs on across the slabs' joints.
// The trunk uses the cylinder projection: a whole number of bark repeats
// round, whatever its radius.
//
// Cards are one render option entry each, however many there are
// (cad.cards checks one): a texture, a size and the points of their bottom
// edges. Grass and flowers stand upright and turn about z toward the
// camera ("camera-y"); the crown faces the camera fully. Transparent
// pixels are holes, for shadows too: the crown's shadow on the lawn is the
// shape of its leaves.
//
// Writes the working render (14-garden-textures.png), the presentation
// render (14-garden-textures-render.png) and the bake for the site's
// viewer, which carries the images.

const sh = await cad.use("shapes");
const ck = await cad.use("checks");
const mat = await cad.use("materials");
const run = ck.start("14-garden-textures");

const part = (name, material) => ({ name, attrs: { part: name, material } });

// ── The wall, its coping, a bench and the step ───────────────────────
const WALL = { x0: -3000, x1: 3000, y: 2000, t: 215, h: 1350 };
sh.box([WALL.x0, WALL.y, 0], [WALL.x1, WALL.y + WALL.t, WALL.h], part("wall", "brick"));
sh.box([WALL.x0 - 30, WALL.y - 30, WALL.h], [WALL.x1 + 30, WALL.y + WALL.t + 30, WALL.h + 60], part("coping", "coping"));
sh.box([-1200, WALL.y - 450, 0], [600, WALL.y - 20, 420], part("bench", "brick"));
sh.box([-1250, WALL.y - 500, 420], [650, WALL.y - 10, 470], part("bench top", "oiled oak"));

// ── The terrace: slabs of one klinker bond ───────────────────────────
const SLAB = 1500;
const terrace = { x0: -3000, x1: 1500, y0: -1000, y1: WALL.y };
let slabs = 0;
for (let x = terrace.x0; x < terrace.x1; x += SLAB) {
  for (let y = terrace.y0; y < terrace.y1; y += SLAB) {
    const y1 = Math.min(y + SLAB, terrace.y1);
    sh.box([x + 3, y + 3, 0], [x + SLAB - 3, y1 - 3, 40], part("terrace slab", "klinker"));
    slabs++;
  }
}
sh.box([terrace.x0, terrace.y0 - 400, 0], [terrace.x1, terrace.y0, 18], part("step", "brick"));

// ── The tree: a trunk, its crown a card ──────────────────────────────
const TREE = [2700, 600];
const trunk = cad.extrude({ center: TREE, radius: 140 }, { at: [0, 0, 0], distance: 2300, ...part("trunk", "bark") });

// ── Cards ────────────────────────────────────────────────────────────
// The lawn: everything in front of the wall that is not terrace or step.
const lawn = { x0: -3000, x1: 5000, y0: -3500, y1: WALL.y };
const onTerrace = (x, y) => x >= terrace.x0 - 50 && x <= terrace.x1 + 50 && y >= terrace.y0 - 450 && y <= terrace.y1;
function scatter(count, seed, keep) {
  let s = seed;
  const r = () => ((s = (Math.imul(s, 1664525) + 1013904223) >>> 0) / 4294967296);
  const pts = [];
  while (pts.length < count) {
    const p = [lawn.x0 + r() * (lawn.x1 - lawn.x0), lawn.y0 + r() * (lawn.y1 - lawn.y0)];
    if (!onTerrace(p[0], p[1]) && Math.hypot(p[0] - TREE[0], p[1] - TREE[1]) > 200 && keep(p, r())) pts.push(p);
  }
  return pts;
}
const grass = cad.cards({
  texture: "textures/grass.png",
  size: [220, 330],
  points: scatter(3000, 7, () => true),
  jitter: 40,
  seed: 3,
});
// Flowers along the foot of the wall, thinning out toward the front.
const flowers = cad.cards({
  texture: "textures/flower.png",
  size: [140, 280],
  points: scatter(400, 11, ([, y], u) => (y - lawn.y0) / (lawn.y1 - lawn.y0) > 0.55 + 0.45 * u),
  seed: 5,
});
const crown = cad.cards({
  texture: "textures/crown.png",
  size: [2600, 2600],
  points: [[TREE[0], TREE[1], 1500]],
  facing: "camera",
});
const cards = [grass, flowers, crown];

// ── Checks ───────────────────────────────────────────────────────────
run.ok("the terrace is slabs (the bond runs on across them)", slabs > 1);
run.ok("the lawn holds a few thousand cards", grass.points.length + flowers.points.length >= 3000);
run.ok("no card stands on the terrace", [...grass.points, ...flowers.points].every(([x, y]) => !onTerrace(x, y)));
run.ok("the crown sits on the trunk", crown.points[0][2] < 2300);

// ── Looks ────────────────────────────────────────────────────────────
const materials = {
  brick: { map: "textures/brick.png", normalMap: "textures/brick-normal.png", scale: [225, 150], roughness: 0.85 },
  coping: { color: "#b9b2a6", roughness: 0.8, pattern: { kind: "mottle", scale: 300, strength: 0.3 } },
  klinker: { map: "textures/klinker.png", projection: "planar", space: "world", scale: [410, 210], roughness: 0.75 },
  bark: { map: "textures/bark.png", projection: "cylinder", scale: [300, 600], roughness: 0.95 },
  "oiled oak": mat.wood("#9c7448", "#6d4c2c", { spacing: 5, strength: 0.4, roughness: 0.5, coat: 0.2 }),
};
const lawnGround = { map: "textures/lawn.png", projection: "planar", space: "world", scale: 1000, roughness: 1 };
const b = ck.boxOf(cad.parts());
const camera = { eye: [-3600, -5600, 2300], target: [600, 900, 500], fov: 50 };
await run.render([
  {
    as: "iso",
    view: "iso-sw",
    // The working render draws the ground's colour, the presentation
    // render its material (the lawn image).
    ground: { color: "#5f7f45", material: lawnGround },
    materials: mat.option(materials),
    cards,
    present: { materials, camera, environment: "sky" },
  },
]);

return run.summary({
  cards: { grass: grass.points.length, flowers: flowers.points.length, crown: 1 },
  box: b,
});
