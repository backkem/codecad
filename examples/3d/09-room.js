// 09 - Room.
//
// The living room of the apartment in examples/07-floor-plan.js, built in
// 3D: its two external walls (300) with a window each, its two partitions
// (100), one with the door to the hall, a wooden floor and a ceiling. The
// bookshelf of 03 stands against the north wall, the stool of 08 in the
// sunlight from the west window; both are built by the same library code
// as their own examples (lib/bookshelf.js, lib/stool.js) and moved into
// place. The room is written once, in lib/room.js (15 walks through it).
//
// The wall layout is 07's (the same millimetres: external walls 300,
// partitions 100, the living room 5000 x 3200 inside, windows W1 and W2,
// door D2), typed in here: a script under examples/3d can read files only
// below its own folder, so it cannot open 07's script or its DWG. Heights
// are this script's: walls 2600, sills 900, window and door heads 2100.
// The windows are open (no glass): sunlight would pass a pane (shadow rays
// cross glass), but the sky would then reach the room only by chance
// bounces again (see the portals below).
//
// The presentation render stands inside the room, in daylight: the sky
// with the sun low in the west. The two windows are named as portals, so
// the tracer samples the sky through them directly; without that an
// interior lit through windows converges very slowly.
//
// x = east, y = north, z = up; the plan's origin is the apartment's
// south-west outside corner.

const rm = await cad.use("room");
const ck = await cad.use("checks");
const run = ck.start("09-room");

// ── The room and its furniture (lib/room.js) ─────────────────────────
const {
  PLAN, W1, W2, D2, WALL_H, SILL, HEAD, DOOR_H, FLOOR_T, IN, SHELF_AT, STOOL_AT,
  DOLLHOUSE, PORTALS, partsOf,
} = rm;
const { north, west, east, south, floor, shell: room, shelf, stool } = rm.build();
// Toward the sun (world frame): low in the west, a little south.
const SUN = [-0.8, -0.25, 0.55];

// ── Checks ───────────────────────────────────────────────────────────
const parts = cad.parts();
run.equal("25 parts: six for the room, twelve for the bookshelf, seven for the stool", parts.length, 25);
const vol = (p) => cad.part(p.id).volume;
const win = (a, b) => (b - a) * (HEAD - SILL);
run.near("north wall volume", vol(north), (PLAN.v1 + PLAN.ti) * PLAN.te * WALL_H - win(...W1) * PLAN.te);
run.near("west wall volume", vol(west), PLAN.te * (IN.y1 - PLAN.h1) * WALL_H - win(...W2) * PLAN.te);
run.near("east wall volume", vol(east), PLAN.ti * (IN.y1 - PLAN.h1) * WALL_H);
run.near("south wall volume", vol(south), (IN.x1 - IN.x0) * PLAN.ti * WALL_H - (D2[1] - D2[0]) * PLAN.ti * DOOR_H);
run.near("floor volume", vol(floor), (IN.x1 - IN.x0) * (IN.y1 - IN.y0) * FLOOR_T);
run.near("the room is 5000 x 3200 inside", (IN.x1 - IN.x0) * (IN.y1 - IN.y0), 5000 * 3200, 0, 1e-9);
// The bookshelf is the bookshelf of 03, unchanged, moved.
run.near("bookshelf shelf volume", vol(shelf.shelf), shelf.SHELF_W * shelf.SHELF_D * shelf.T);
run.box("bookshelf in place", ck.boxOf(partsOf(shelf.parts)), {
  min: [SHELF_AT, IN.y1 - shelf.D, FLOOR_T], max: [SHELF_AT + shelf.W, IN.y1, FLOOR_T + shelf.H],
});
run.ok("the bookshelf clears the north window", SHELF_AT > W1[1]);
// Nothing of the room overlaps the furniture, nor the bookshelf the
// stool. (The stool's own joints are not cut: its tenons overlap the seat
// and the legs, as in 08.)
const roomIds = room.map((p) => p.id);
const shelfIds = shelf.parts.map((p) => p.id);
const stoolIds = stool.parts.map((p) => p.id);
for (const [what, a, b] of [
  ["the room and the bookshelf", roomIds, shelfIds],
  ["the room and the stool", roomIds, stoolIds],
  ["the bookshelf and the stool", shelfIds, stoolIds],
  ["the room's own parts", roomIds, null],
]) {
  const c = cad.overlapping3d(a, b);
  run.ok(`${what} do not overlap`, c.pairs.length === 0 && c.skipped.length === 0, JSON.stringify(c));
}
const backOnWall = cad.pairsWithin3d(shelf.back, north, 1e-6);
run.equal("the bookshelf's back touches the north wall", backOnWall.pairs.length, 1);
const onFloor = cad.pairsWithin3d(floor, [...shelfIds, ...stoolIds], 1e-6);
run.ok("the bookshelf and all three stool legs touch the floor",
  onFloor.pairs.length >= 3 + 3 && partsOf(stool.parts).every((p) => p.bbox.min[2] >= FLOOR_T - 1e-9));
// The stool stands in the sun: the patch of floor the sun reaches through
// the west window is the window's inside opening carried along the sun's
// rays down to the floor (a parallelogram); the stool's axis lies in it.
const k = (HEAD - FLOOR_T) / SUN[2], k0 = (SILL - FLOOR_T) / SUN[2];
const patch = [
  [PLAN.te - SUN[0] * k0, W2[0] - SUN[1] * k0], [PLAN.te - SUN[0] * k0, W2[1] - SUN[1] * k0],
  [PLAN.te - SUN[0] * k, W2[1] - SUN[1] * k], [PLAN.te - SUN[0] * k, W2[0] - SUN[1] * k],
];
const inside = (p, poly) => {
  const side = poly.map((a, i) => {
    const b = poly[(i + 1) % poly.length];
    return Math.sign((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]));
  });
  return side.every((s) => s >= 0) || side.every((s) => s <= 0);
};
run.ok("the stool stands in the sunlight from the west window", inside(STOOL_AT, patch), JSON.stringify(patch));

// ── Renders ──────────────────────────────────────────────────────────
// The working picture: from above, as a dollhouse. The presentation
// render: inside, from the door's corner, looking north-west at both
// windows, in daylight through the two portals.
const CAMERA = { eye: [4950, 2750, 1550], target: [1500, 5150, 1050], fov: 62 };
const DAYLIGHT = {
  environment: { preset: "sky", sun: { direction: SUN } },
  portals: PORTALS,
  exposure: 1.7,
  // 512 samples, denoised, look converged here; at the default 1024 the
  // script would pass the sandbox's 30 s limit.
  spp: globalThis.EXAMPLE_PRESENT_SPP ?? 512,
};
await run.render([
  { as: "iso", view: "iso", ground: true, clip: DOLLHOUSE },
  { as: "inside", camera: CAMERA, ground: { color: [120, 124, 108] }, present: DAYLIGHT },
]);

return run.summary({ sunPatch: patch.map((p) => p.map((v) => Math.round(v))) });
