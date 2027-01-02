# Ladder R: a real-time presentation render, and fly-throughs

> **The presentation look, at interactive speed.** A third render quality, `"realtime"`, draws the same scene, camera, materials and light as the path tracer and looks practically the same, but costs a few milliseconds a frame. With a camera path written in code it turns a model into a fly-through, on screen and as a video file.
>
> Builds on the working raster (`cadview-render3d/src/raster.rs`), the path tracer and its bounding volume hierarchies (`trace.rs`, `trace.wgsl`, `bvh.rs`), and the core's scene description (`cadview-core/src/scene3d/`). Background: [3d-design.md](3d-design.md) §9 and §14, [LADDER-3D.md](LADDER-3D.md) 3D5a.
>
> **Status:** R0, R1 and R3a (lamps) are built and tested on a software GPU. 12 of the 13 examples with a reference reach the look target; the one that misses needs R3b (foliage cards). A furnished interior at night agrees with the path tracer in its light within about 3 %, by small, noisy references. No speed has been measured on real hardware. Lamps came before R2 because the main use is walking through furnished rooms lit by lamps. Next: R2. Films (F0 to F2) are built: paths in code, export in every quality, playback in the 3D view.

## Why this is interesting here

- **The view stops changing its look when the camera moves.** Today presentation mode falls back to the flat working render during an orbit and needs seconds of stillness to come back.
- **Video needs frames, many of them.** A 20 s clip at 30 frames a second is 600 images. Noise that is invisible in one still flickers in a sequence, so frames must be stable, not only fast.
- **The path tracer is the reference.** Both renders share one scene, so "practically the same" is a number a test can check, per example.

## Key decisions

- **Raster first, light cached in the world, rays only where raster cannot do it.** Parts stand still while the camera moves, so light that does not depend on the view (sky visibility, bounced light) is computed once with the existing hierarchy and reused by every frame. What is left per frame is a raster pass. The result has no per-frame noise and does not smear in motion, which a screen-space denoiser over a few rays per pixel cannot promise. Rays remain for mirrors, polished metal and glass, on the pixels that show them.
- **Shared shading code, not a copy.** Patterns, textures, GGX lobes, dome, backdrop, haze and tone curve move out of `trace.wgsl` into WGSL both renders include. Materials then agree by construction.
- **Use what is known in closed form.** The dome is a function of elevation only: its diffuse light depends on the normal's tilt, its blurred reflection on elevation and roughness, so small tables replace environment maps.
- **Approximations are named and measured.** Each one (soft shadows from a shadow map, cached bounce light, blurred reflections) has a test scene where it is compared with the tracer. What differs is written down in this file.
- **A new quality, not a replacement.** `"working"` keeps its edges and exact shading formula. `"presentation"` stays the reference and the final still.
- **No new GPU requirements.** Plain WebGPU: no ray-tracing extensions, no optional features, one device per page.
- **Same input, same pixels.** A frame depends on the scene and camera only, never on the frames before it, once the cached light is complete. Headless renders wait for that; the browser shows the light while it fills in.

## How it is judged

- **Look:** mean ꟻLIP and root-mean-square error in display levels against the committed `*-render.png` of each 3D example (same bake, camera and size). Target: mean ꟻLIP ≤ 0.05 on every example. The working render's score is listed beside it for scale. A mean hides local faults, so every pair is also looked at side by side.
- **Speed:** p95 frame time during an orbit at 1920x1080, on the reference hardware of LADDER-3D: ≤ 8 ms on GPU-A, ≤ 16.7 ms on GPU-B. A software GPU only gives relative cost; numbers from one are labelled as such and never claim the gate.

## Rungs

| Rung | Content | Done when |
|---|---|---|
| **R0** same surfaces, direct light | A ꟻLIP comparison tool in Rust. Shared shading WGSL. `RealtimeRenderer` behind `Renderer3d`, `quality: "realtime"` in `cad.render`. High-range colour with 4x MSAA. Sun with soft shadows sized by its angle, unshadowed dome light (diffuse and blurred reflection), coat, emission, ground, backdrop sweep, haze, cut faces, textures and alpha holes. | The tracer's own tests pass unchanged and its images do not change. A plate under the dome and under the sun matches the closed forms of `tests/present.rs` within 2 %. Scores for every example are in this file. |
| **R1** sky visibility and bounced light | View-independent light computed with the hierarchy, cached in the world and filtered at lookup. A camera-fixed key light (the studio's) must keep working in an orbit. The representation is chosen on evidence: leaks through thin boards, memory, time to fill. | Shelves, the room and the enclosure's inside reach the look target. No light leaks through a board of 18 mm. Two renders of one scene are byte-identical. |
| **R3a** lamps | Point, spot and string lights with shadows, lamps behind clear glass, emitting parts, and the light all of them bounce, in the same cache as the sky's. Then portals. | A plate under a point and a spot light matches the closed forms. No light passes a wall of 100 mm between a lit and a dark room. A furnished interior at night, seen at eye height along a walk, reaches the look target, and its frames do not pop or flicker. |
| **R2** reflections and glass | Rays for mirrors, polished metal and clear glass, on the pixels that need them, blurred reflections of neighbours on rougher metal. | Still life, flange and piston reach the look target. Cost per frame is reported with and without these pixels. |
| **R3b** cards, big scenes | Foliage cards, levels of detail and culling as in the working render. | The textured garden reaches the look target. |
| **R4** in the browser | A "Realtime" mode in the 3D view. Presentation mode shows it, not the working render, while the camera moves. | The browser's image equals the native one within the tolerance of LADDER-NATIVE. No frames while idle. One GPU device. |
| **R5** speed gate | `profile.rs` covers the new render. Quality steps down on slow GPUs (shadow samples, ray resolution) by measured frame time. | The speed targets above, measured on GPU-A and GPU-B. |
| **F0** camera path *(built)* | `camera` as a function of time in scripts, sampled per frame. Helpers in a script library: smooth paths through points, constant speed, easing, look-ahead, orbit, and following a curve drawn in the plan at eye height. | A path's position, speed and view direction match closed forms on a line and a circle. |
| **F1** video export *(built)* | `cad.renderVideo`: a job on the server that outlives the script's time limit, with progress and cancel. The only outputs are AV1 in MP4 and numbered PNGs. Optional motion blur from several sub-frames. | A 10 s clip of the room has the right frame count, size and duration in an independent player. Two exports are identical. |
| **F2** playback in the view *(built)* | Play, pause and scrub the same path in the 3D view. | The frame at time t equals the exported frame. |
| **R🎯** vision | A script models a house, walks through it at eye height and writes the video, in less time than the video lasts. | |

## Risks

- **Interiors.** Most light in a closed room is bounced. Cached light that is too coarse shows as leaks and blotches at contacts. Hence R1 as its own rung, with the room and the bookshelf as its tests.
- **Very soft key light.** The studio's key is 16 degrees wide; shadow-map tricks made for a small sun can look wrong. Fallback: several shadow maps across the light's disc.
- **A light that turns with the camera** makes sunlight and its bounce view-dependent, which defeats caching and looks odd in a fly-through. Video should fix the key light in the world at the first frame unless told otherwise.
- **No GPU in automated tests.** Images can be checked on a software driver, speed cannot.

## What landed

### R0 and R1

`quality: "realtime"` works in `cad.render`, the headless functions and the `bake` and `profile` examples. The browser refuses it until R4.

**How a frame is made** (`cadview-render3d/src/realtime.rs`, `realtime.wgsl`)

- **Sun:** one shadow map for each of up to 32 points on its disc (8 for a small sun), so a penumbra has the disc's own shape.
- **Dome:** its diffuse light from a closed form over the normal's tilt, its blurred reflection from a small table by elevation and roughness.
- **Surfaces:** linear half-float colour with 4x MSAA, shaded by the WGSL shared with the tracer (`src/wgsl/`), then the tracer's tone curve.

**How light is cached** (`light_cells.rs`, `light.wgsl`)

- Surfaces are covered by square cells along the axis their normal is closest to. Cells get smaller at contacts and where a wall stands between a cell's corners. Each corner is a node.
- Neighbouring nodes send their rays in between each other's, and every node is averaged with its neighbours. Close to something, only with those that see it at the same distance: along the foot of a wall, not away from it. A mean flattens shade that bends, near contacts above all, so what a second mean shows it to flatten is put back. Without that step the sky under a board came out 2 % of the open sky too bright. It is left out where a node's own rays say little: a few of them met a small bright patch, such as the inside of a lampshade.
- A node traces 256 rays once per scene and keeps what each one met (a link), not the light it brought. Sun and bounces then move along the links, ten rounds, without rays. So a key light that turns with the camera needs no new rays, and no frame depends on an earlier one.
- The budget is 90 000 nodes, about 1.5 kB each on the GPU (130 MB when full), and 8 bytes more per lamp. A scene that needs more gets a coarser lattice.

**Why this representation.** Mean ꟻLIP / RMS of the cache at several densities, 960x640:

| | Bookshelf (03) | Room (09) |
|---|---|---|
| No cache, open sky everywhere | 0.1052 / 15.03 | 0.1078 / 15.73 |
| Even cells | 0.0253 / 1.81 | 0.0320 / 3.38 |
| One extra split at contacts (shipped) | 0.0250 / 1.73 | 0.0315 / 3.29 |
| Two extra splits, 240 000 nodes allowed | 0.0250 / 1.71 | 0.0317 / 3.21 |

The cache itself matters, finer cells hardly do. Ruled out by reasoning, not by a trial: a probe volume, whose spacing would have to be below the 18 mm of a board; texels per surface, which need an unwrapping and waste memory on large flat faces; light stored per sun direction, which blurs the key light. A screen-space occlusion term was not added: shelves, contacts and corners are within the target without one.

**Scores** (with the lamps of R3a built in, but from before stray rays were shared; not measured again since) against the committed `*-render.png`, 960x640, mean ꟻLIP / RMS in display levels:

| Example | Working | Realtime | What differs |
|---|---|---|---|
| 01 pipe flange | 0.2395 / 37.99 | 0.0455 / 10.10 | metal that mirrors metal: a streak, the bore (R2) |
| 02 mounting bracket | 0.2444 / 39.41 | 0.0302 / 4.76 | glints in the counterbores (R2) |
| 03 bookshelf | 0.2179 / 24.29 | 0.0238 / 1.59 | nothing visible |
| 04 enclosure | 0.2059 / 23.18 | 0.0405 / 2.20 | evenly 2 to 3 levels darker |
| 05 piston | 0.2199 / 35.76 | 0.0241 / 3.64 | the rod's shaded side too bright, ring highlights (R2) |
| 06 gears | 0.2526 / 41.35 | 0.0404 / 5.92 | tooth flanks, bores (R2) |
| 07 spool | 0.1700 / 24.56 | 0.0214 / 3.53 | the pipe's mirror image on the post (R2) |
| 08 stool | 0.2062 / 23.05 | 0.0309 / 2.63 | only the seat's grain: the image was made from another version of the part, the tracer draws this bake as the realtime render does |
| 09 room | 0.1932 / 21.44 | 0.0312 / 3.19 | jagged cut edges, a dark notch where the cut walls meet, a faint strip under the window |
| 10 still life | 0.2131 / 24.39 | 0.0285 / 3.17 | bottle and wine glass (R2) |
| 11 play tower | 0.3731 / 34.76 | 0.0127 / 1.60 | nothing visible |
| 13 garden at night | 0.9323 / 205.40 | 0.0290 / 2.45 | faint rings and lumps in the shade around the bollards |
| 14 textured garden | 0.5220 / 62.30 | **0.1245 / 10.93, miss** | grass cards too bright and too solid, no shadow of the tree on the wall (R3b) |

Example 12 has no presentation image. The bake of 11 has another ground colour than its image, so it was rendered with the image's ground (`bake --set`).

**Tests** (`tests/realtime.rs`, all on a software GPU)

- Plates under the dome and under the sun are within 0.1 % of the closed forms, a penumbra within 0.011 of full light, a glowing box with all its bounces within 0.1 %.
- A closed box of 18 mm boards is black inside, a cupboard and a hall. The back faces of a closed mesh are not drawn: seen edge-on, they could win single samples on a joint and show the lit outside.
- Two renders are byte-identical, also after an orbit or another scene.
- The tracer's images (5 examples at 192x128, 4 samples) and the working images (all 14 at 480x320) are byte-identical to before.

**Speed**, relative only: a software GPU, 480x320, 12 orbit frames, warm, median per frame (`profile --orbit 12`). It says nothing about the gate.

| Example | Working | Realtime, light fixed in the world | Realtime, key light turns with the camera | Rays, once per scene |
|---|---|---|---|---|
| 09 room | 76 ms | 535 ms (7x) | 4546 ms (60x) | 20 s |
| 03 bookshelf | 53 ms | 393 ms (7x) | 1883 ms (36x) | 22 s |
| 01 pipe flange | 94 ms | 585 ms (6x) | 2718 ms (29x) | 36 s |

Relighting is most of an orbit frame under the studio's light: the shadow maps and every bounce round are done again. On real hardware, measure with `cargo run -p cadview-render3d --release --example profile -- examples/3d/09-room.bake3d --size 1920x1080 --orbit 120`, and indoors under lamps with `examples/3d/16-evening-walk.bake3d` and `--turn 120`.

### R3a: lamps

Point, spot and string lights and emitting parts light the scene in `quality: "realtime"`, directly and by all their bounces.

**How** (`lamps.rs`, `wgsl/lamps.wgsl`, `nearest.wgsl`, and the files above)

- **Shadow maps, drawn once.** Lamps stand still, so the strongest get maps that last as long as the scene: a cube for a point light, one map for a narrow spot. A frame only reads them. The width of a penumbra follows the lamp's radius: each of 32 points on the lamp looks for what hides it, near the lamp (its own housing) and far from it.
- **The cache carries the rest.** Every node sends 8 rays to every lamp, once. Through clear glass they pass, tinted. A long string is split into groups of at most 8 bulbs. Lamps without a map get their shadows from the nodes too, so more lamps cost rays once, not time per frame.
- **Stray rays are shared, not dropped.** A node may meet something small and bright (the inside of a lampshade) with one ray that its neighbours miss. What single rays bring beyond four times the rays around them is kept apart and spread over the nodes within two and a half cells on the same surface, and over theirs, as long as no wall stands between. The rest of a node's light keeps its narrower mean, so contacts stay sharp.
- **Nodes under a wall say nothing.** Where a floor runs on beneath a wall, a ray that lands beside the wall takes the nearest node in the open, not one under the wall. Without that a thin bright line ran along the wall's foot.
- **Emitting parts.** A compact one (a globe, a bulb) is a lamp with a map. A large flat one (a ceiling panel) gives each pixel the closed form of a polygon light, times the share of it the nodes see.
- **Dimming is free.** Brightness is not part of what was traced: a lamp switched brighter or darker needs no rays and no maps.

**For a walk or a film.** What is cached belongs to the scene at rest (`Frame3d::at_rest`): every part, the finest of its authored levels, a camera-facing card as it is placed. The camera is no part of its key. So one `RealtimeRenderer` renders a film without tracing again and without `reset()`, also across a switch of `cad.lod` levels, and a frame is the same bytes whether it comes from a walk or from a fresh renderer. `RealtimeStats` tells: `relit`, `links_ms`. The renderer is `Send`. `examples/walk.rs` renders one bake from a list of cameras this way.

**Tests** (`tests/realtime.rs`)

| What | Result |
|---|---|
| Plates under a point, a spot and a string light | within 0.15 % of the closed form |
| Penumbra of lamps of 10 and 40 mm radius | within 0.05 of full light, the worst 1 mm from the edge of the smaller |
| Glowing ceiling panel, 700 and 1500 mm below | -0.31 %, -0.04 % |
| A lamp behind clear glass | -0.12 % |
| A lamp in a shade open above and below | within 0.015 of the closed form, seen on a wall 480 mm away |
| A dark room beside a lit one, wall of 100 mm | 0 in the dark room, 6.8 beside it |
| A post a metre from a lamp that stands on a post of its own | black along its shadow, full light 60 mm beside it |
| A lamp in a closed drum of 4 mm | no lit pixel on its outline |
| The foot of a wall on a floor that runs on beneath it | no brighter than the wall above (3.4 % brighter without the rule) |
| Twice the power | 2.0000 times the light, no rays |
| A walk in 12 mm steps | a place on the wall changes by at most 1.6 % from frame to frame |
| A walk across level switches | nothing traced again, and the same bytes as a fresh frame |

**Against the path tracer.** A furnished interior at night (living room, hall, bedroom; 59 parts; a shaded floor lamp, a pendant in a glass globe, two spots, a string of bulbs, a glowing panel), seen from eye height, and one corner with a shaded lamp. The references are small and still noisy (150x100 to 300x200, 192 or 512 samples), so ꟻLIP mostly measures their grain. Means over blocks show the light itself:

| View | Mean ꟻLIP / RMS | Light of the whole image (red, green, blue) | RMS of block means, levels |
|---|---|---|---|
| A corner with a shaded lamp | 0.088 / 9.4 | 98 %, 99 %, 99 % | 1.7 |
| Living room, from the door | 0.083 / 9.0 | 97 %, 98 %, 110 % | 2.2 |
| Living room, toward the sofa | 0.080 / 8.6 | 97 %, 98 %, 106 % | 1.7 |
| Hall, toward the glowing panel | 0.052 / 5.3 | 98 %, 98 %, 97 % | 1.4 |

(Blue carries next to no light under the warm lamps.) By eye the pairs agree in every pool of light, shadow and corner. What differs is the window, which mirrors the room in the tracer's image and not in the realtime one (R2). The ꟻLIP target of 0.05 is not shown to be met here: that takes cleaner references.

Cost, relative only (software GPU, 480x320, 25 views of this house, median): 59 ms for the working render, 1045 ms (18x) for the realtime one with 7 lamps. The rays of 71 545 nodes took 158 s, once. Where the time goes within such a frame was not measured.

**Crude or missing**

- Two faces in exactly the same plane (a doorway cut down to the top of the floor) flicker as the camera moves, as in every raster render. Cut a little deeper.
- Dim walls keep faint uneven patches near corners and edges, standing still. They were up to 10 levels before stray rays were shared (below).
- On a software GPU single pixels on the outline of an open lampshade show its lit inside. The same rasterizer error made lit dots on closed parts; those no longer draw back faces. Not checked on real hardware.
- At the dark end of a wide penumbra, a shade's edge lets through up to 4 % of full light too much.
- Smooth metal and glass show the blurred surroundings, not their neighbours. Glass does not bend or tint what is behind it, and casts no shadow in the sun (R2). Lamps do shine through it, tinted.
- `portals` do nothing, and nothing is missing without them: in the path tracer they only steer samples toward openings and add no light. Every node sees the sky through a window with its own 256 rays. The room (09), whose light comes through windows, is the test.
- Foliage cards test alpha once per pixel and hardly shade each other. A card that turns to the camera keeps the light and the shadow of its place at rest, not of the way it turns. Authored levels switch as in the working render; automatic ones are not used (R3b).
- Edges made by a clip plane are not smoothed: the clip is tested once per pixel.
- Whenever the sun turns, all bounce rounds run again. It is the largest cost of an orbit frame on a software GPU; on a real one it is not measured (R5). Fewer rounds, or fewer nodes relit per frame, are the first things to try.

**As a film.** `examples/3d/16-evening-walk.js` walks through three rooms lit by lamps alone. Exported small with `cad.renderVideo` (480x270, 148 frames, software GPU), the video and the numbered pictures are complete, and eight frames compared in Chromium match their pictures in time and, within the encoder's loss, in colour.

### F0 to F2: films

**F0.** `camera` is a function of seconds, sampled in the script once per frame (frame i at i / fps, the last at duration - 1 / fps). The `flythrough` library comes with the server: walks along points (centripetal Catmull-Rom) or a drawn curve at constant speed, a gaze that averages the route ahead, orbits, holds, joins. Core gained `pointsAlong`, exact points and tangents at a distance along any curve. Position, speed and view direction match closed forms on a line and a circle.

**F1.** `cad.renderVideo` starts a server job that outlives the script, with progress and cancel from scripts, the browser and HTTP; `--exec` waits for it. AV1 in MP4 (rav1e, own muxer, index first, BT.709 limited range) and numbered PNGs. One renderer serves all frames, in all three qualities; the realtime one works out the scene's light at the first frame and keeps it. Checked in Chromium: frame count, size, duration, seeking and colour. Two exports of the furnished room are byte-identical. Speed is measured on a software GPU only.

**F2.** `cad.view3d.play` plays the same sampled path, with play, pause, scrub and loop in a bar. Four compared frames equal the exported pictures exactly. No frames are drawn when nothing plays. The browser plays in working quality; realtime comes with R4.
