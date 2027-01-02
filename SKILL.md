---
name: codecad
description: Create and modify CAD with CodeCAD, CAD you can program - exact 2D drawings and 3D solid models from one script. Use when asked to draw, sketch, model or document something - technical drawings (floor plans, mechanical sections, schematics, geometric constructions), solid parts and assemblies, checks between parts, part lists and projected views.
---

# CodeCAD skill

## Purpose

Create and modify drawings and models through JavaScript code executed
in the browser or server sandbox. Drawings are what you hand over;
models are where you think. The `cad` global is your drawing surface
and your workshop. You write JS, the geometry appears live in the
viewport, syncs to the server via Yrs CRDT, and can be saved to disk as
DWG or PDF. Solid parts (see "Solid parts") are built by the server's
kernel; check them with set queries, render them, and draw them with
projected views.

Multi-document: multiple drawings can be open in tabs. Use
`cad.useSession(id)` to select which drawing your code targets.

## When to use

Use when asked to draw, sketch, illustrate, or produce 2D technical
drawings: floor plans, mechanical cross-sections, schematics, site plans,
geometric constructions, or any 2D geometry. Use it as well to model
solid parts and assemblies, check them against rules, and document them
as part lists and projected views.

## API reference

All via `evaluate_script` in the browser (chrome-devtools MCP), or
directly in the browser console. The `cad` object is global.

### Session management

```js
cad.useSession("floor-plan.dwg")   // target an open document
cad.currentSession()                // verify: "floor-plan.dwg"
cad.sessions.create("my-drawing")   // creates + syncs to server
cad.sessions.destroy("my-drawing")
cad.sessions.list()                 // [{id, entity_count, ...}]
```

### Layers

```js
cad.addLayer("NAME", { color: [r,g,b] })   // create layer with color
```

Entities inherit their layer's color when no explicit color is given.

**ACI-safe colors**: DWG format converts RGB to AutoCAD Color Index
(ACI), which is lossy for non-standard colors. For lossless DWG
roundtrip, use ACI palette values: red `[255,0,0]`, yellow
`[255,255,0]`, green `[0,255,0]`, cyan `[0,255,255]`, blue
`[0,0,255]`, white `[255,255,255]`, gray `[128,128,128]`,
light gray `[192,192,192]`, dark gray `[80,80,80]`.

### Geometry creation

```js
cad.addLine([x1, y1], [x2, y2], { layer, color, linetype, lineweight, transparency })
cad.addCircle([cx, cy], radius, { layer, color, linetype, lineweight, transparency })
cad.addArc([cx, cy], radius, { from: deg, to: deg, layer, color, linetype, lineweight, transparency })
cad.addArc([cx, cy], radius, { p1: [x,y], p2: [x,y] })  // tangent points, always short arc
cad.addArc([cx, cy], radius, { from, to, shortest: true }) // auto-correct to <180 sweep
cad.addPolyline([[x,y], ...], { closed: bool, layer, color, linetype, lineweight, transparency })
cad.addText("label", [x, y], { height: 5, layer, color })
cad.addHatch([[x,y], ...], { angle: 45, spacing: 5, layer, color })
```

All return the created entity (with `.id`). Coordinates are in drawing
units (mm for mechanical, arbitrary for schematics). Color is optional:
omit it to inherit from the layer.

### Linetypes and line styles

Entities inherit style from their layer by default. Override per-entity
by passing explicit values.

**ByLayer inheritance** (omit a property to inherit from the layer):
```js
cad.addLayer("CL", { color: [80, 80, 80], linetype: "Center" })
cad.addLine([0,0], [100,0], { layer: "CL" })        // inherits Center linetype + gray color
cad.addLine([0,0], [100,0], { layer: "CL", linetype: "Dashed" })  // override linetype only
```

**Standard linetypes** (pre-populated in every document):
| Name | Pattern | Description |
|------|---------|-------------|
| Continuous | (solid) | Default |
| Dashed | `[5, 2.5]` | `__ __ __ __` |
| Center | `[12, 3, 3, 3]` | `____ _ ____ _` |
| Hidden | `[4, 2]` | `_ _ _ _ _ _` |
| Phantom | `[12, 3, 3, 3, 3, 3]` | `_____ _ _ _____` |
| Dot | `[0.5, 2.5]` | `. . . . . .` |

**Custom linetypes:**
```js
cad.addLinetype("MY_DASH", [10, 5, 2, 5])    // define custom pattern
cad.linetypes()                                // list all available linetypes
```

**Lineweight and transparency:**
```js
cad.addLine([0,0], [100,0], { lineweight: 0.5 })     // 0.5mm stroke (ByLayer default: 0.25mm)
cad.addCircle([0,0], 50, { transparency: 128 })        // 50% transparent (0=opaque, 255=fully transparent)
cad.addLayer("THIN", { color: [192,192,192], lineweight: 0.13 })  // thin layer
```

### Blocks (reusable symbols)

```js
cad.defineBlock("NAME", [
  { type: "line", start: [x,y], end: [x,y] },
  { type: "circle", center: [x,y], radius: r },
  { type: "arc", center: [x,y], radius: r, from: deg, to: deg },
  { type: "polyline", points: [...], closed: bool },
], { insert_point: [x,y], default_layer: "LAYER" })

cad.place("NAME", { at: [x,y], rotation: degrees, layer: "OVERRIDE" })
```

`cad.place()` creates a `block_insert` entity plus flattened child
geometry. The block_insert has `block_name`, `center`, `rotation`
(degrees), and `children` (array of child entity IDs).

### Queries

```js
cad.describe()                // summary: entity count, layers, bounds
cad.entities()                // all entities as array (filterable)
cad.entities({expand: true})  // flatten block inserts into world-coord sub-entities
cad.entities({layer: "NAME"}) // filter by layer (works with expand)
cad.entity("e_42")            // single entity by ID
cad.children("e_42")          // expanded sub-entities of a block insert
cad.connectedTo("e_42")      // entities sharing an endpoint (tolerance 0.01)
```

**`expand: true`** is critical when you need to access geometry inside
block inserts (e.g. C_WINDOWS, furniture blocks). Without it, block
inserts appear as single point entities with no child lines. With it,
each block's internal shapes are transformed to world coordinates and
returned as individual entities with their block's layer.

### Attributes and set queries

Mark geometry with your own facts, then check rules over whole sets in one
call. The core stores attributes and compares them; the meaning is yours.

```js
// Attributes: string, number or boolean values; keys like "net", "pcb.net"
cad.addLine([0, 0], [10, 0], { layer: "CU", attrs: { net: "GND" } })
cad.place("R0603", { at: [20, 0], attrs: { ref: "R1" } })   // insert attrs
cad.setAttrs({ layer: "CU" }, { checked: true })            // null removes a key
cad.entities({ attrs: { net: "GND" } })                     // select by value
cad.entities({ has: ["net"], expand: true })                // pads inside blocks too

// Set queries: { pairs, skipped }, exact lines and arcs, one call
cad.pairsWithin({ layer: "CU" }, null, 0.2, { differ: ["net"], attrs: true })
cad.overlapping({ layer: "PLAY" }, null, { areas: true })   // meeting or nested
cad.inside({ layer: "PLAY" }, { layer: "SITE" })            // or a {min, max} / ring
cad.nearest({ attrs: { kind: "socket" } }, { layer: "WALL" }, { k: 1 })
```

- **A selector** (`{layer, type, attrs, has, ids, bounds, expand}`) works
  everywhere a target or a set goes: `entities`, `move`, `remove`,
  `setAttrs`, the set queries.
- **Write the rule, not a loop.** Never call a distance per pair in
  script; ask `pairsWithin` once and filter its pairs.
- **Read `skipped`.** Splines, ellipses and text have no exact distance yet
  and are listed there, not silently passed.
- **Save with `cad.saveJson(path)`** to keep every attribute;
  `cad.saveDwg` keeps entity attributes (as extended data) and reports what
  it cannot hold in `attrs`.

### Introspection

```js
cad.methods()   // list all cad_call methods with args and descriptions
```

Returns an array of `{name, args, desc}` objects. Useful for discovering
available API methods and their parameters at runtime.

### Measurements and geometry helpers

```js
cad.distance([x,y], [x,y])                      // -> 111.8
cad.midpoint([x,y], [x,y])                       // -> [50, 25]
cad.direction([x,y], [x,y])                      // -> 26.5 (degrees, 0=east, 90=north)
cad.angleOf([px,py], [cx,cy])                     // -> -26.5 (degrees)
cad.projectOnto([px,py], [[lx1,ly1],[lx2,ly2]])   // -> [x, y]
cad.projectOntoCircle([px,py], [cx,cy], r)         // -> [x, y]
cad.lineCircleIntersection([[lx1,ly1],[lx2,ly2]], [cx,cy], r)  // -> [[x,y], ...]
cad.circleCircleIntersection([c1x,c1y], r1, [c2x,c2y], r2)    // -> [[x,y], ...]
cad.lineLineIntersection(l1, l2, { segments })   // l = [[x,y],[x,y]] or line id -> [x,y] | null
cad.tangentLines(c1, r1, c2, r2, "outer")        // "inner" for crossing -> [[p1, p2], ...]
cad.tangentFromPoint(p, c, r)                    // -> tangent points on the circle
cad.regionClip(a, b, "subtract")                 // polygon boolean -> [{outer, holes, area}]
```

All return bare numbers or arrays, no wrapped objects.

### Mutations

```js
cad.remove("e_42")                           // single ID
cad.remove(["e_1", "e_2"])                   // array of IDs
cad.remove(cad.entities().filter(predicate)) // filtered selection
cad.move(target, dx, dy)                     // relative move
cad.copy(target, dx, dy)                     // duplicate + offset
cad.rotate(target, center, degrees)          // rotate around point
cad.mirror(target, p1, p2)                   // mirror across line
cad.trim(id, cutPoint, keep)                 // shorten line/arc ("start"/"end")
cad.trimTo(id, boundary, keepPoint)          // cut at boundary entities, keep one piece
cad.extendTo(id, boundary)                   // grow line/arc until it hits boundary
cad.fillet(a, b, r, { pick })                // tangent arc + trim/extend both -> {arc, a, b}
cad.chamfer(a, b, d1, d2)                    // bevel two lines -> {line, a, b}
cad.array(target, { polar: { center, count } })        // or { rect: { rows, cols, dx, dy } }
cad.offset(entity, distance)                 // parallel copy (line/circle/arc)
cad.clear()                                  // remove entities + layers
cad.clear({ all: true })                     // ...and blocks; linetypes reset
```

Trim/extend/fillet/chamfer keep the IDs of the entities they modify.

### Dimensioning

```js
cad.measure(p1, p2, { offset, dir: "h"|"v"|"aligned", label: "<> mm", decimals, text_height, layer })
cad.dimRadius(arcOrCircle, { angle, label: "R<>" })
cad.dimDiameter(circle, { angle, label: "Ø<>" })
cad.dimAngle(vertex, p1, p2, { radius })             // CCW from p1 to p2
cad.addText("NOTE", at, { height, rotation, align: "center", valign: "middle" })
```

Dimensions are extension/dimension lines, filled arrowheads and one real
TEXT entity. They return `{value, label, ids, text}`; `"<>"` in `label`
is replaced by the measured value. Remove a dimension with
`cad.remove(result.ids)`.

### Fills, hatches, curves

```js
cad.addFill(boundary, { holes: [{center, radius}, circleId, points...] })  // solid
cad.addHatch(boundary, { holes, angle: 45, spacing: 3, pattern: "lines" | "cross" })
cad.addSpline(points, { fit: true })                 // smooth curve through points
cad.addPolyline([[0,0,0.5], [10,0]], { closed })     // [x, y, bulge] -> arc segment
```

### Persistence

```js
await cad.save("output.json")         // save as JSON to server disk
await cad.saveDwg("output.dwg")       // save the whole document as DWG to server disk
await cad.saveDwg("output.dwg", { overlay: ["E_"] }) // the DWG it was opened from, plus layers E_*
await cad.savePdf("output.pdf", { colors: "paper" })  // one-page PDF, fitted to A4 landscape
await cad.savePdf("output.pdf", { lineweights: true }) // stroke at each entity's lineweight where one is set
await cad.savePdf("output.pdf", { skipLayers: ["CONSTRUCTION"] }) // leave layers out by name
await cad.loadDwg("input.dwg")        // load DWG from server disk
await cad.exec("scripts/foo.js")      // run server-side script
```

`savePdf` colours: drawings are authored for a dark screen, so the
default `"paper"` makes them readable on white. White and greys get
their lightness inverted (white becomes black) and keep at least 3:1
contrast; light colours keep their hue and are darkened to at least
4.5:1. `"mono"` prints everything black, `"screen"` keeps the stored
colours. Any other value is an error.

`savePdf` layers: every visible layer prints. Hide a layer, or name it in
`skipLayers`, to leave it out. No layer name has a built-in meaning, apart
from DWG's `Defpoints`, which never plots.

`save` and `saveDwg` flush pending Yrs sync before writing. Paths are
relative to the server's working directory.

### Libraries

Shared helpers live in a library: a script in `lib/` next to yours. Load
it with `cad.use`, and `await` it:

```js
const draft = await cad.use("drafting");   // runs lib/drafting.js
draft.setup({ scale: 2 });
const { P, dim, text } = draft;
```

A library is a script that ends with `return { ... }`: what it returns is
what `cad.use` gives you. It runs once per run, may load other libraries
with `cad.use`, and uses only the public `cad.*` API. A name is a plain
word (`lib/<name>.js`), never a path. `flythrough` (camera moves) comes
with CodeCAD and needs no file. Errors name the library file and
line (`lib/drafting.js:42:7`). Details: `docs/api-surface.md`, "Script
libraries".

### Look at what you drew

```js
cad.render({ out: "check.png" })                     // 960x640, fit all
cad.render({ out: "detail.png", size: [960, 640],
             bounds: { min: [0, 0], max: [50, 30] } }) // zoom to a region
cad.render({ out: "no-dims.png", hiddenLayers: ["DIM"] })
// -> { ok, path, width, height, backend: "gpu" | "cpu", bytes, ms }
```

Renders on the server (GPU, else CPU) exactly what the browser's Vello
view shows: dark background, 1 px strokes, hatches as light tints. Read
the PNG back to check placement and proportions before saving the DWG.

### Solid parts

Exact 3D solids, in mm with Z up. A part places a definition (a feature
tree: shape only) and carries attributes. Server scripts evaluate every
change on the kernel, and so does a browser page after
`await cad.loadKernel()`; without a kernel, geometry queries throw and say
which.

```js
const side = cad.extrude({ min: [0, 0], max: [300, 800] },
                         { plane: "yz", at: [0, 0, 0], distance: 18, attrs: { part: "side" } });
const shelf = cad.extrude([[0, 0], [560, 0], [560, 300], [0, 300]], { at: [12, 0, 200], distance: 18 });
cad.cut(side, { extrude: { min: [0, 200], max: [300, 218] }, plane: "yz", at: [12, 0, 0], distance: 6 });
cad.cut(side, { part: shelf })                  // another part as the tool, as placed now
cad.hole(shelf, { at: [50, 40, 218], dia: 8, depth: 12 })   // dir defaults to [0, 0, -1]
const other = cad.copy3d(side, { rotate: { angle: 180, about: [292, 150, 0] } })
cad.copy3d(shelf, { move: [0, 0, 200], count: 2 })          // copies share the definition
cad.parts({ attrs: { part: "side" } })   // [{id, def, attrs, placement, bbox, localBbox, volume, centroid}]
cad.render({ view: "iso", out: "check3d.png", ground: true })
cad.render({ view: "iso", out: "cut.png", clip: { point: [300, 150, 0], normal: [0, -1, 0] } })
cad.render({ view: "iso", out: "exploded.png", explode: 0.6, colorBy: { attr: "part" } })
// Path traced, materials by attribute (names live in examples/3d/lib/materials.js)
cad.render({ view: "iso", out: "shot.png", ground: true, quality: "presentation",
             materials: (await cad.use("materials")).option(), environment: "studio" })
// A placed camera (perspective, not fitted); denoised by default; an interior
// names its windows as portals so daylight through them converges
cad.render({ camera: { eye: [4950, 2750, 1550], target: [1500, 5150, 1050], fov: 62 },
             quality: "presentation", environment: "sky", out: "inside.png",
             portals: [{ origin: [0, 3300, 900], u: [0, 1600, 0], v: [0, 0, 1200] }] })
// Orthographic placed camera (height in mm), another up; a ground with a material
cad.render({ camera: { eye: [0, -3000, 800], target: [0, 0, 800], height: 2000, up: [0, 0, 1] },
             ground: { material: (await cad.use("materials")).presets.lawn }, out: "front.png" })
```

- Profiles stay exact: vertex lists with bulges, `{center, radius}`,
  `{min, max}`, a closed 2D entity, or `{outer, holes}`.
- Planes: `"xy"` (normal +Z), `"xz"` (normal -Y), `"yz"` (normal +X), or
  `{origin, x, normal}`; `at` moves the origin. A negative `distance`
  extrudes against the normal.
- Modifying a part changes its definition, so every copy changes too.
  `copy3d(p, { unique: true })` makes an independent copy.
- Positions in modifying calls are world coordinates (`frame: "local"`
  for the part's own frame).
- A refused feature throws `hole: part p_3 ("name"), feature 4 (hole):
  <reason>` and changes nothing. Read the reason, change the input.
- Check what you built: compare `parts()` volumes and boxes with what you
  meant, and look at the render.
- In the browser console, `await cad.loadKernel()` once before calls that
  need geometry (until then they throw and say so). To show parts on a
  page without a kernel, bake them on the server:
  `cad.bake3d({ out: "x.bake3d", view: "iso", ground: true })`, then
  `<codecad-viewer scene="x.bake3d">` or the app's `?scene=x.bake3d`.
- Meaning goes in attributes (`attrs: { part: "shelf" }`), never in the
  geometry. Details: `docs/api-surface.md`, "Solid parts".
- Cut joints with the parts that fill them: `cad.cut(side, { part: shelf })`
  makes the dado exactly where the shelf sits.
- A `near` point picks the nearest real edge: seams (where a cylinder or a
  revolve's surface meets itself) are never picked, and a point at a corner
  prefers the edge it lies along. Put the point on the edge you mean, away
  from its ends.
- Check between parts, for whole sets in one call (exact solids):
  `cad.overlapping3d(null)` (pairs sharing volume, with the volume),
  `cad.pairsWithin3d(a, b, d)` (pairs closer than `d`, with closest
  points; touching parts are at 0), `cad.inside3d(a, { min, max })`,
  `cad.distance3d(p, q)`. A domain rule (no overlaps, a clearance, a fixing
  that must touch) is a filter on their pairs. Expect `skipped: []`.
- Write a rule as one query and a filter, never a loop of `distance3d`:
  "what rests on what" is one `pairsWithin3d(all, null, 1e-6)` and a table
  of who carries whom. A region that must stay free (a swing's arc, a
  probe along an edge) is a temporary part: add it with an attribute,
  ask `overlapping3d(zone, others)`, remove it. Make a broken copy of the
  model and see each rule fail with part names before trusting it passes.
  `examples/3d/lib/rules.js` has these rules for any model.
- `cad.mirror3d(p, { point, normal, copy: true })` makes the mirror image
  (a left side from a right side). It places a mirrored definition of its
  own, shared by all images of one definition.
- A part's `bboxTol` is 0 when its box is exact, else how loose it may be
  (1e-9 mm where two cylinders meet).
- Check volumes against closed forms the script computes (Pappus for a
  revolve, area times length for an extrude or sweep): a wrong bulge sign
  or a misplaced cut shows up as a number, not only in the picture. The
  helpers in `examples/3d/lib/shapes.js` do this for profiles with arcs.
- Views: `"iso"` is the south-east corner; `"iso-sw"`, `"iso-ne"` and
  `"iso-nw"` look from the others (stairs climbing toward +x face
  `"iso-sw"`). A quarter cutaway is two planes with `clipMode: "all"`.
- Shop drawings: `const v = cad.project({ view: "front", at: [120, 185],
  scale: 0.5, layers: { visible: "outline", hidden: "hidden" } })` draws the
  parts as a block of exact lines, arcs, circles and ellipses, hidden edges
  on their own layer (give that layer a dashed linetype). Place dimensions
  with `v.toSheet([x, y, z])` (or `cad.viewPoints`), select a part's lines
  with `entities({ expand: true, attrs: { partId } })`. Every view of one
  set of parts is centred on the same 3D point, so views line up;
  `examples/3d/lib/views.js` arranges them in first or third angle and
  draws a sheet. `v.open` must be empty (else some silhouette is missing).

### Lights, textures, cards and levels of detail

```js
const mat = await cad.use("materials");
// Dusk or night: lamps in lumens, glowing parts by `emission`; the housing a
// lamp sits in casts shadow, its glass lets the light through
cad.render({ camera, quality: "presentation", environment: "night", exposure: 12,
  materials: mat.option(), out: "night.png",
  lights: [
    { kind: "point", position: [0, -100, 1830], power: 250, color: "#ffb46b" },
    { kind: "spot", position: [0, 0, 3000], direction: [0, 0, -1], angle: 40, power: 400 },
    { kind: "string", path: [[0, 0, 2300], [2500, 0, 2300]], spacing: 200, sag: 120, powerPerBulb: 5 },
  ] })
// Image textures: no UVs, a projection (box, planar, cylinder) at one repeat's size
const materials = { attr: "material", map: {
  brick: { map: "textures/brick.png", normalMap: "textures/brick-normal.png", scale: [225, 150] },
  paving: { map: "textures/klinker.png", projection: "planar", space: "world", scale: [410, 210] },
  bark: { map: "textures/bark.png", projection: "cylinder", scale: [300, 600] },
} };
// Alpha cards: thousands of grass tufts in one entry; transparent pixels are holes
const grass = cad.cards({ texture: "textures/grass.png", size: [220, 330], points, jitter: 40 });
// Levels of detail per object, by camera distance (mm); the far one a card the
// server renders from the detailed level
const tree = cad.lod([{ parts: detailedTree, upTo: 15000 }, { parts: simpleTree, upTo: 60000 },
                      { impostor: true }]);
cad.render({ view: "iso", materials, cards: [grass], lods: [tree], out: "garden.png" });
```

- Light is in real units: lamps in lumens and the environment's sun and
  sky. Pick `exposure` (stops) for the scene: about 7 to 8 at dusk, 12 at
  night. A lamp must sit inside its fixture's glass, not inside the opaque
  housing; check it with `inside3d`. A night shot needs more samples:
  256 for a preview, 1024 for a final image.
- Image paths are relative to the script and read when the scene is
  rendered or baked; a bake carries its images. A map turns the base colour
  white unless the material also gives `color` (which then tints).
  `space: "world"` runs one pattern across several parts (paving slabs).
- Cards are upright and turn toward the camera (`facing: "camera-y"`), or
  face it fully (`"camera"`, a crown seen from above), or take a fixed
  normal. Put a level's cards in its `cad.lod` entry, not also in `cards`.
- The working render culls what is outside the view or under a pixel and
  draws far parts as coarser meshes, both on by default (`lod: false`,
  `cull: false` to compare). Its result's `lod` says how much each saved.
  The presentation render traces full detail.
- Model many repeated things (trees, stakes, flower clumps) as `copy3d`
  copies of a few definitions: renders share one mesh per definition.
- `adaptive: true` in a presentation render stops converged pixels early.
  It is off by default: it rarely beats taking fewer samples.

### Films: a walk through the model

```js
const fly = await cad.use("flythrough");        // comes with CodeCAD
// Points on the floor, or a curve drawn in the plan; speed in mm/s
const walk = fly.along(route, { eyeHeight: 1650, lookAhead: 1200, speed: 800, fov: 60 });
const camera = fly.join([walk, fly.hold(walk, 2)]);   // also orbit, between
cad.renderVideo({ out: "tour.mp4", camera, fps: 30, size: [1280, 720], environment: "sky" })
// -> a job: cad.jobs.status(job), cad.jobs.cancel(job)
cad.view3d.play({ camera })                     // the same film in the browser's 3D view
```

- The camera is a function of seconds that returns `{ eye, target, fov }`.
  It is sampled in the script, so check the walk before drawing it: the
  eye's distance to walls and furniture at every frame, the turn per second
  (`examples/3d/15-room-walk.js`).
- `quality: "realtime"` gives a film lamps, soft shadows and bounced light
  for a fraction of `"presentation"`'s time: light is worked out once for
  the whole walk (`examples/3d/16-evening-walk.js`, rooms lit by lamps).
  Smooth metal, mirrors and glass are only roughly right.
- Render single moments with `cad.render({ camera: camera(7.5), ... })` and
  look at them before starting a long film. Start small (640x360).
- The export is a job that outlives the script; `--exec` waits for it.
- Keep a walk at 600 to 1000 mm a second and turns under 90 degrees a
  second. A longer `lookAhead` turns earlier and more softly.
- A dark interior needs the default `videoQuality` or more: below about 70
  dim walls get blotchy.

### Viewport

```js
cad.fitView()                         // zoom to fit all entities
cad.zoomTo({bounds: {min, max}})      // zoom to bounding box
cad.zoomTo({id: "e_42"})             // zoom to entity (with padding)
cad.zoomTo({center: [x,y], zoom: N}) // explicit center + zoom
cad.zoomTo(entity)                    // zoom to an entity object
cad.zoomTo(entityArray)               // zoom to combined selection bounds
cad.getView()                         // returns {center: [x,y], zoom: N}
```

### Entity shapes by type

```js
// line:         { id, type, layer, color, bounds, start, end }
// circle:       { id, type, layer, color, bounds, center, radius }
// arc:          { id, type, layer, color, bounds, center, radius, from, to, points }
// polyline:     { id, type, layer, color, bounds, points, closed }
// block_insert: { id, type, layer, color, bounds, block_name, center, rotation, children }
```

Arc `from`/`to` are in degrees (CCW). `points` contains tessellated
waypoints including start and end of the sweep.

## Core creed

**Compute nothing that the geometry can tell you.**

Every point in a drawing should come from an intersection, projection,
or query on existing geometry. Not from arithmetic. Not from
trigonometry. Not from "I know the radius is 300 so x = sqrt(...)".

If you need a point where a line meets a circle: draw both, intersect.
If you need a point on a circle at a certain angle: raycast from center,
intersect with the circle. If you need a fillet center: offset both
parent surfaces, intersect the offsets.

The geometry engine does exact math. You don't. Every time you compute
a coordinate by hand, you introduce a potential error that compounds
with every subsequent step. The geometry engine doesn't drift.

This applies even inside scripts. You can draw construction geometry,
intersect it, use the results, and delete the construction, all in
one script. Nobody sees the scaffolding.

## Workflow

### Sketch, intersect, draw, round

The universal CAD sequence:

- **Sketch**: draw construction geometry generously (reference circles,
  rays from center, offset lines). Overshoot.
- **Intersect**: use `lineCircleIntersection`, `circleCircleIntersection`,
  `projectOnto`, `projectOntoCircle` to find exact junction points.
- **Draw**: draw the final geometry between the found points. Share
  each junction point between both entities that meet there.
- **Round**: add fillets at corners (offset, intersect, arc, trim).
- **Clean up**: remove construction geometry.

### Intersect, fillet, trim (instead of hand math)

The construction calls do the corner math for you. Don't compute
tangent points, fillet centres or trim points by hand:

```js
// Rough out the profile with overshooting lines, then let the engine
// find corners. Draw long; trim later.
const base = cad.addLine([-10, 0], [130, 0], { layer: "OUT" });
const side = cad.addLine([120, -10], [120, 70], { layer: "OUT" });
const left = cad.addLine([0, -10], [0, 70], { layer: "OUT" });

// Sharp corner: radius 0 trims/extends both lines to their intersection.
cad.fillet(base, left, 0);
// Rounded corner: a true tangent arc; both lines are trimmed, IDs kept.
const { arc } = cad.fillet(base, side, 12);
cad.dimRadius(arc, { label: "R<>", layer: "DIM" });

// Which side survives? Pass a point on the part to keep (like clicking).
cad.fillet(lineA, lineB, 5, { pick: [[40, 0], [0, 30]] });

// Cut a line back to whatever it crosses; keep the piece you point at.
cad.trimTo(slot, [wall1, holeCircle], [55, 20]);
// Grow a line until it meets a boundary.
cad.extendTo(rib, outerWall);

// Corner point of two (possibly not-touching) lines, no entities created.
const corner = cad.lineLineIntersection(base, side);

// Belt / tangent profiles between two circles.
const [[p1, p2], [q1, q2]] = cad.tangentLines(c1, 30, c2, 15, "outer");

// Bolt circles: draw one hole, array it.
cad.array(hole, { polar: { center: [0, 0], count: 6 } });
```

Rules of thumb:

- **Draw long, then trim.** Construction lines that overshoot are
  cheap; `fillet`, `trimTo` and `extendTo` clean up the ends exactly.
- **Fillet before dimensioning.** The returned `arc` is a real entity:
  feed it straight to `dimRadius`.
- **Errors are answers.** `cannot fillet parallel lines` and
  `radius too large` mean the geometry has no solution: check the picks
  or the radius instead of nudging coordinates.
- **Use `regionClip` for areas.** Subtract holes or cut regions, then
  hand `outer`/`holes` to `addFill`, `addHatch` or `addPolyline`.

### Build incrementally

Do NOT try to one-shot complex drawings. Build in stages:

- Major outlines first (casing, walls, boundaries)
- Internal structure (chambers, partitions, components)
- Details (fasteners, fillets, hatching, symbols)
- Verify after each stage with `cad.describe()` and screenshots
- Checkpoint before risky operations (fillets, trim). Undo if wrong.

### Find points, don't compute coordinates

Bad (fragile, error-prone):
```js
const x = Math.sqrt(R*R - y*y);  // easy to get wrong
```

Good (robust, self-verifying):
```js
const pts = cad.lineCircleIntersection([[0, y], [500, y]], [0, 0], R);
const junction = pts.sort((a, b) => b[0] - a[0])[0];  // rightmost
```

Good (discover from existing entities):
```js
const flangeLines = cad.entities().filter(e =>
  e.type === "line" && Math.abs(e.start[0] - e.end[0]) < 1 && e.start[0] > 400
);
const flangeX = flangeLines[0].start[0];  // found, not assumed
```

Every coordinate derived from another entity should use a query, not a
magic number. If the casing radius changes from 300 to 350, every
derived position should still be correct.

### Entity discovery

Find things by properties, not by ID:

```js
// Circles at a known center
cad.entities().find(e =>
  e.type === "circle" && Math.abs(e.center[0]) < 1 && e.radius < 40);

// Vertical lines in a region
cad.entities().filter(e =>
  e.type === "line" &&
  Math.abs(e.start[0] - e.end[0]) < 1 &&  // vertical
  e.start[0] > 400);                        // right side

// All entities on a layer
cad.entities().filter(e => e.layer === "S_FASTENER")
```

### Verify at every stage

After placing geometry, check it:

```js
// Numeric: verify distances and positions
const d = cad.distance(tangentPoint, expectedPoint);
if (d > 0.1) console.warn(`tangent off by ${d}`);

// Structural: verify entity counts
const desc = cad.describe();
console.log(`${desc.entities} entities on ${desc.layers.length} layers`);

// Visual: zoom in to the area you just modified, then screenshot
cad.zoomTo({ bounds: { min: [x-20, y-20], max: [x+20, y+20] } });
```

Do not glance at a zoomed-out thumbnail and declare success. Use
`zoomTo` to frame the area you just modified before screenshotting.

### Layers

```js
{ layer: "S_SECTION" }      // section cut geometry
{ layer: "S_FASTENER" }     // bolts, nuts, tapped holes
{ layer: "_CL" }            // centerlines
{ layer: "_CONSTRUCTION" }  // temporary construction geometry
{ layer: "E_POWR" }         // electrical: sockets
{ layer: "E_LITE" }         // electrical: lights
```

### Symmetric drawings

Draw one half, mirror with `cad.copy` + `cad.mirror`:

```js
const topIds = [line1.id, arc1.id, line2.id];
const copies = cad.copy(topIds, 0, 0);      // duplicate in place
cad.mirror(copies.map(e => e.id), [0,0], [1,0]);  // flip across X axis
```

Mirror in place (mutates the originals):
```js
cad.mirror(target, [0,0], [1,0]);  // mirror across X axis
cad.mirror(target, [0,0], [0,1]);  // mirror across Y axis
cad.mirror(target, p1, p2);        // mirror across arbitrary line
```

## Recipes

### Fillets

Fillets require careful reasoning about which side the arc sits on.

**Procedure:**

- Identify the two parent surfaces (line + circle, line + line, etc.)
- Decide which side: interior (machined radius) or exterior (weld bead).
  This determines the offset directions.
- Offset both surfaces away from the fillet arc center:
  - **Exterior fillet**: both offsets go OUTWARD from the corner
  - **Interior fillet**: both offsets go INWARD toward the corner
- Intersect the offset constructions to find the fillet center
- Project from center to each surface to find tangent points
- Draw the arc, trim the parent surfaces

**Offset rules by type:**

| Type | Offsets | Arc midpoint check |
|------|---------|-------------------|
| Internal (rounding inside corner) | Both INWARD | Inside the shape |
| External (bridging line and circle) | Both away from void | Outside parent circle |
| Weld (material at exterior junction) | Both OUTWARD into material | Outside parent circle |

The validation pattern is always the same: compute the arc midpoint,
check which side of the parent surface it's on. If wrong, swap the
arc's from/to angles.

**Prefer `cad.fillet(a, b, r)`** for line-line, line-arc and arc-arc
fillets: it finds the centre, trims/extends both entities and adds a
real arc. The manual procedure below is still useful for unusual cases
(e.g. fillets between a line and a spline you sampled yourself).

**Complete fillet workflow (trim + arc):**

```js
const fr = 15; // fillet radius
const fc = [cornerX - fr, cornerY + fr]; // for a right-angle corner

const tH = cad.projectOnto(fc, [hLine.start, hLine.end]);
const tV = cad.projectOnto(fc, [vLine.start, vLine.end]);

cad.trim(hLine.id, tH, "start");
cad.trim(vLine.id, tV, "end");

// p1/p2 mode: always gets the short arc, no angle reasoning needed
cad.addArc(fc, fr, { p1: tH, p2: tV, layer: "BRACKET" });
```

Three ways to specify arcs. Prefer `p1/p2` for fillets:

```js
cad.addArc(center, r, { p1: [x1,y1], p2: [x2,y2] })          // BEST for fillets
cad.addArc(center, r, { from: deg, to: deg, shortest: true }) // safe: auto-corrects
cad.addArc(center, r, { from: deg, to: deg })                 // raw CCW sweep
```

**Trim:** `cad.trim(entity, cutPoint, keep)` shortens a line or arc.
`keep` = `"start"`/`"from"` (keep start..cut) or `"end"`/`"to"`
(keep cut..end). Returns the new entity; original is removed.

**Common fillet mistakes:**
- Wrong offset direction: where is material, where is void? Validate
  with arc midpoint distance check.
- Forgetting to trim: parent lines still run through the arc. Trim
  both to their tangent points.
- Wrong arc sweep: `addArc` sweeps CCW. If sweep > 180, swap angles.

### Polar patterns

For geometry repeating around a center (gear teeth, bolt circles,
spoke patterns): design ONE instance, then rotate-copy.

```js
const master = [e1, e2, e3];  // IDs of the master instance
for (let i = 1; i < N; i++) {
  const copies = cad.copy(master, 0, 0);
  cad.rotate(copies.map(e => e.id), center, i * (360/N));
}
```

Do NOT compute each instance independently. Accumulated floating point
errors create visible gaps. One master + rotation is exact.

For bolt circles, use `projectOntoCircle` to place holes:

```js
for (let i = 0; i < N; i++) {
  const rad = i * (2 * Math.PI / N);
  const farPt = [500 * Math.cos(rad), 500 * Math.sin(rad)];
  const pt = cad.projectOntoCircle(farPt, center, boltCircleR);
  cad.addCircle(pt, holeR, { layer: "HOLES" });
}
```

### External tangent lines (center of similitude)

For two circles c1(r1) and c2(r2) where r1 > r2:

```js
const dr = rA - rB;
const S = [(rA*cB[0] - rB*cA[0])/dr, (rA*cB[1] - rB*cA[1])/dr];
const tangLen = Math.sqrt(cad.distance(S, cA)**2 - rA**2);
const tptsA = cad.circleCircleIntersection(cA, rA, S, tangLen);
const tangents = tptsA.map(tA => ({
  tA, tB: cad.projectOnto(cB, [tA, S])
}));
```

For trimmed profiles, replace full circles with arcs between their
tangent points. The "outside" arc (away from the other circle) is
the long sweep in CCW convention.

### Tangent circle construction (Apollonius-style)

When finding a circle tangent to multiple elements, reduce to distance
equations and solve algebraically:

- Tangent to line: `cx = r` (or `cy = r`)
- External tangent to circle (c, R): `dist(center, c) = r + R`
- Internal tangent: `dist(center, c) = |r - R|`

Substitute the line constraint first (reduces unknowns by one). Expand
distance equations, subtract pairwise to eliminate r^2 terms. Solve
the resulting linear + quadratic system.

Always verify solutions numerically: check all tangency distances.
Algebraic errors are common; verification is cheap.

### Involute gear tooth

The involute is the one curve that must be computed parametrically.
Everything else comes from intersections.

```js
function invPt(t, baseAngle, dir) {
  const r = baseR / Math.cos(t);
  const ang = baseAngle + dir * (Math.tan(t) - t);
  return [r * Math.cos(ang), r * Math.sin(ang)];
}
```

**Direction sign** for external spur gear:
- Right flank (CW side): `dir = -1` (angle decreases outward)
- Left flank (CCW side): `dir = +1`

Wrong sign produces a sawblade. Verify convexity: the involute
midpoint angle should be farther from the tooth centerline than the
straight-line midpoint between base and tip.

**Finding the tip point:** Do NOT compute `tTip = acos(baseR/outsideR)`
and trust it. Sample the involute past the expected tip, walk segments
to find the one crossing the outside circle, use
`lineCircleIntersection` on that segment.

**Base angle computation:**
```
rightBase = toothCenterAngle + halfToothAngle + inv(pressureAngle)
leftBase  = toothCenterAngle - halfToothAngle - inv(pressureAngle)
```
where `inv(a) = tan(a) - a` and `halfToothAngle = pi*module / (4*pitchR)`.

### S-bend construction

Two tangent arcs of equal radius connecting points on parallel lines:

- Arc 1 center directly above/below point A at distance R
- Arc 2 center directly above/below point B at distance R
- Tangency condition: dist(c1, c2) = 2R
- Solve: R = (dx^2 + dy^2) / (2 * lineSpacing)
- Inflection point = midpoint of the two centers

### Regular polygon by circle-stepping

Compass-only construction, no trig:

```js
const vertices = [v0];
for (let i = 0; i < N - 1; i++) {
  const prev = i > 0 ? vertices[i-1] : null;
  const hits = cad.circleCircleIntersection(vertices[i], chord, center, R);
  const next = prev
    ? hits.sort((a,b) =>
        Math.hypot(b[0]-prev[0], b[1]-prev[1]) -
        Math.hypot(a[0]-prev[0], a[1]-prev[1])
      )[0]
    : hits.sort((a,b) => b[1] - a[1])[0];
  vertices.push(next);
}
cad.addPolyline(vertices, { closed: true });
```

For hexagons, chord = R. For other N-gons: chord = 2*R*sin(pi/N).

### Pipe wall offset around bends

- Straight section: offset by +/-wall_thickness parallel to centerline
- Arc section: concentric arcs at bend_radius +/- wall_thickness
- End caps: short lines connecting inner and outer walls

### Block orientation

Before setting rotation on `cad.place()`, inspect the block's geometry
to understand its natural orientation at rotation=0. Then:
- Face east: rotation=0
- Face north: rotation=90
- Face west: rotation=180
- Face south: rotation=270

Always check the block geometry, don't assume.

### Mirror across an arbitrary angle

To mirror a point across a line through the origin at angle th:
```js
x_ = x * Math.cos(2*th) + y * Math.sin(2*th)
y_ = x * Math.sin(2*th) - y * Math.cos(2*th)
```

## Known API gaps

- **Dimensions are loose entities**, not DWG DIMENSION objects; they
  roundtrip as lines + SOLIDs + TEXT.
- **Text alignment is resolved at creation**: TEXT is stored left/baseline
  anchored (computed with the embedded Roboto Mono metrics), so centred
  text may shift slightly in AutoCAD with a different font.
- **Entity snap**: snap placement to existing entity endpoints/midpoints
- **Spatial index** (rstar) for fast query_near, query_bounds on large drawings
