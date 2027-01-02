// The living room of example 09 with its furniture, loaded with
//
//   const room = (await cad.use("room")).build();
//
// The room of 07-floor-plan's drawing: walls with their openings, floor and
// ceiling, the bookshelf of 03 against the north wall and the stool of 08 in
// the sunlight. Used by 09 (the room) and 15 (a walk through it).
//
// Plain script code over the public cad.* calls.

const bs = await cad.use("bookshelf");
const st = await cad.use("stool");
const sh = await cad.use("shapes");
const ck = await cad.use("checks");
const { box } = sh;

// ── Parameters (mm) ──────────────────────────────────────────────────
// From 07-floor-plan: the apartment is 9000 x 6000; external walls 300,
// partitions 100. The living room is bounded by the north and west
// external walls, the partition V1 (x 5300) and the partition H1 (y 2400).
const PLAN = { H: 6000, te: 300, ti: 100, v1: 5300, h1: 2400 };
const W1 = [1200, 3200];             // north window, x
const W2 = [3300, 4900];             // west window, y
const D2 = [3200, 4000];             // door to the hall, x
const WALL_H = 2600, SILL = 900, HEAD = 2100, DOOR_H = 2100;
const FLOOR_T = 20, CEIL_T = 200;
// Inside faces of the room.
const IN = { x0: PLAN.te, x1: PLAN.v1, y0: PLAN.h1 + PLAN.ti, y1: PLAN.H - PLAN.te };
// Where the furniture stands.
const SHELF_AT = 3700;               // the bookshelf's left side, against the north wall
const STOOL_AT = [2350, 4450];       // the stool's axis, in the sunlight

const partsOf = (list) => list.map((p) => cad.part(p.id));

function build() {
  // ── Walls, floor, ceiling ────────────────────────────────────────────
  const paint = (part) => ({ name: part, attrs: { part, material: "white paint" } });
  const north = box([0, IN.y1, 0], [PLAN.v1 + PLAN.ti, PLAN.H, WALL_H], paint("north wall"));
  cad.cut(north, sh.boxTool([W1[0], IN.y1 - 1, SILL], [W1[1], PLAN.H + 1, HEAD]));
  const west = box([0, PLAN.h1, 0], [PLAN.te, IN.y1, WALL_H], paint("west wall"));
  cad.cut(west, sh.boxTool([-1, W2[0], SILL], [PLAN.te + 1, W2[1], HEAD]));
  const east = box([PLAN.v1, PLAN.h1, 0], [PLAN.v1 + PLAN.ti, IN.y1, WALL_H], paint("east wall"));
  const south = box([IN.x0, PLAN.h1, 0], [IN.x1, IN.y0, WALL_H], paint("south wall"));
  cad.cut(south, sh.boxTool([D2[0], PLAN.h1 - 1, -1], [D2[1], IN.y0 + 1, DOOR_H]));
  const floor = box([IN.x0, IN.y0, 0], [IN.x1, IN.y1, FLOOR_T], {
    name: "floor", attrs: { part: "floor", material: "oak" },
  });
  const ceiling = box([0, PLAN.h1, WALL_H], [PLAN.v1 + PLAN.ti, PLAN.H, WALL_H + CEIL_T], paint("ceiling"));
  const shell = [north, west, east, south, floor, ceiling];

  // ── Furniture, built by the libraries of 03 and 08 ───────────────────
  const shelf = bs.build();
  cad.move3d(shelf.parts, [SHELF_AT, IN.y1 - shelf.D, FLOOR_T]);
  const stool = st.build();
  // Its feet are square to the splayed legs, so their outer edges reach
  // below the plane they stand on: lift it until the lowest edge touches
  // the floor.
  const stoolLow = ck.boxOf(partsOf(stool.parts)).min[2];
  cad.move3d(stool.parts, [STOOL_AT[0], STOOL_AT[1], FLOOR_T - stoolLow]);
  return { north, west, east, south, floor, ceiling, shell, shelf, stool };
}

// The dollhouse cut: the ceiling, the south wall and the east wall taken
// away (clip planes remove the side their normal points into).
const DOLLHOUSE = [
  { point: [0, 0, WALL_H - 50], normal: [0, 0, 1] },
  { point: [0, IN.y0 + 50, 0], normal: [0, -1, 0] },
  { point: [IN.x1 - 50, 0, 0], normal: [1, 0, 0] },
];
// The windows as openings the sky lights the room through.
const PORTALS = [
  { origin: [W1[0], PLAN.H, SILL], u: [W1[1] - W1[0], 0, 0], v: [0, 0, HEAD - SILL] },
  { origin: [0, W2[0], SILL], u: [0, W2[1] - W2[0], 0], v: [0, 0, HEAD - SILL] },
];

return {
  PLAN, W1, W2, D2, WALL_H, SILL, HEAD, DOOR_H, FLOOR_T, CEIL_T, IN, SHELF_AT, STOOL_AT,
  DOLLHOUSE, PORTALS, partsOf, build,
};
