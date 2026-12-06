// Writes the images example 14 textures its garden with, drawn here from
// simple rules (no photographs), so they can be remade and changed:
//
//   node examples/3d/textures/make-textures.mjs
//
// brick.png + brick-normal.png  running bond, 215 x 65 bricks, 10 mm joints:
//                               one repeat is 225 x 150 mm (two courses)
// klinker.png                   paving bricks 200 x 100 in stretcher bond,
//                               5 mm joints: one repeat 410 x 210 mm
// lawn.png                      mown grass seen from above, a 1 m repeat
// bark.png                      vertical fissures, 300 x 600 mm
// grass.png, flower.png         alpha cards: a tuft, a flowering stem
// crown.png                     alpha card: a tree's crown seen from the side

import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));

// ── PNG writing ─────────────────────────────────────────────────────────
const crcTable = new Uint32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}
function writePng(name, w, h, rgba) {
  const raw = Buffer.alloc((4 * w + 1) * h);
  for (let y = 0; y < h; y++) {
    raw[y * (4 * w + 1)] = 0;
    for (let i = 0; i < 4 * w; i++) raw[y * (4 * w + 1) + 1 + i] = rgba[4 * w * y + i];
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  const png = Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
  writeFileSync(join(here, name), png);
  console.log(`${name}: ${w}x${h}, ${png.length} bytes`);
}

// ── Noise (deterministic) ───────────────────────────────────────────────
function hash(x, y, seed) {
  let h = (x * 374761393 + y * 668265263 + seed * 2147483647) | 0;
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}
// Value noise that repeats every `period` cells.
function noise(x, y, period, seed) {
  const x0 = Math.floor(x), y0 = Math.floor(y);
  const fx = x - x0, fy = y - y0;
  const sx = fx * fx * (3 - 2 * fx), sy = fy * fy * (3 - 2 * fy);
  const m = (v) => ((v % period) + period) % period;
  const a = hash(m(x0), m(y0), seed), b = hash(m(x0 + 1), m(y0), seed);
  const c = hash(m(x0), m(y0 + 1), seed), d = hash(m(x0 + 1), m(y0 + 1), seed);
  return a + (b - a) * sx + (c - a) * sy + (a - b - c + d) * sx * sy;
}
// Octaves of tiling noise over a w x h image: cells across the width.
function fbm(px, py, w, h, cells, seed, octaves = 4) {
  let sum = 0, amp = 0.5, norm = 0;
  for (let o = 0; o < octaves; o++) {
    const c = cells << o;
    sum += amp * noise((px / w) * c, (py / h) * c * Math.round(h / w || 1), c, seed + o);
    norm += amp;
    amp *= 0.5;
  }
  return sum / norm;
}
function rng(seed) {
  let s = seed >>> 0;
  return () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 4294967296;
  };
}
const clamp = (v, lo = 0, hi = 255) => Math.max(lo, Math.min(hi, v));

function image(w, h) {
  return { w, h, px: new Uint8ClampedArray(4 * w * h) };
}
function set(img, x, y, [r, g, b, a = 255]) {
  const i = 4 * (y * img.w + x);
  img.px[i] = r;
  img.px[i + 1] = g;
  img.px[i + 2] = b;
  img.px[i + 3] = a;
}
// Alpha-blend a colour over a pixel (for cards drawn stroke by stroke).
function over(img, x, y, [r, g, b], a) {
  if (x < 0 || y < 0 || x >= img.w || y >= img.h) return;
  const i = 4 * (y * img.w + x);
  const da = img.px[i + 3] / 255;
  const oa = a + da * (1 - a);
  if (oa <= 0) return;
  img.px[i] = (r * a + img.px[i] * da * (1 - a)) / oa;
  img.px[i + 1] = (g * a + img.px[i + 1] * da * (1 - a)) / oa;
  img.px[i + 2] = (b * a + img.px[i + 2] * da * (1 - a)) / oa;
  img.px[i + 3] = oa * 255;
}
function disc(img, cx, cy, r, col, a = 1) {
  for (let y = Math.floor(cy - r); y <= cy + r; y++) {
    for (let x = Math.floor(cx - r); x <= cx + r; x++) {
      const d = Math.hypot(x + 0.5 - cx, y + 0.5 - cy);
      if (d <= r) over(img, x, y, col, a * clamp(r - d, 0, 1));
    }
  }
}

// ── Bricks (running bond), 2 px per mm ──────────────────────────────────
{
  const k = 2, bw = 215, bh = 65, j = 10;
  const W = (bw + j) * k, H = 2 * (bh + j) * k;
  const col = image(W, H), nrm = image(W, H);
  const height = new Float32Array(W * H);
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      const mmx = x / k, mmy = y / k;
      const course = Math.floor(mmy / (bh + j));
      const shift = course % 2 ? (bw + j) / 2 : 0;
      const lx = (mmx + shift) % (bw + j), ly = mmy % (bh + j);
      const brick = Math.floor((mmx + shift) / (bw + j)) + 7 * course;
      // Distance into the brick from its nearest joint (mm).
      const inside = Math.min(lx - j / 2, bw + j / 2 - lx, ly - j / 2, bh + j / 2 - ly);
      const n = fbm(x, y, W, H, 8, 11);
      let c, hgt;
      if (inside < 0) {
        const m = 150 + 40 * n;
        c = [m, m * 0.97, m * 0.9];
        hgt = 0;
      } else {
        const t = hash(brick, course, 3);
        const base = [150 + 50 * t, 62 + 22 * t, 45 + 12 * t];
        const speck = fbm(x, y, W, H, 32, 5 + (brick % 5), 2);
        c = base.map((v) => v * (0.82 + 0.3 * n) * (0.9 + 0.2 * speck));
        hgt = Math.min(1, inside / 2.5) * (0.85 + 0.15 * speck);
      }
      set(col, x, y, c.map((v) => clamp(v)));
      height[y * W + x] = hgt;
    }
  }
  // Normals from the height (OpenGL: +y up the image), 3 mm of relief.
  const relief = 3 * k;
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      const hgt = (xx, yy) => height[((yy + H) % H) * W + ((xx + W) % W)];
      const dx = (hgt(x + 1, y) - hgt(x - 1, y)) * relief * 0.5;
      const dy = (hgt(x, y - 1) - hgt(x, y + 1)) * relief * 0.5;
      const l = Math.hypot(dx, dy, 1);
      set(nrm, x, y, [128 - (127 * dx) / l, 128 - (127 * dy) / l, 128 + 127 / l]);
    }
  }
  writePng("brick.png", W, H, col.px);
  writePng("brick-normal.png", W, H, nrm.px);
}

// ── Klinker paving (stretcher bond), 1 px per mm ────────────────────────
{
  const bw = 200, bh = 100, j = 5;
  const W = 2 * (bw + j), H = 2 * (bh + j);
  const img = image(W, H);
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      const row = Math.floor(y / (bh + j));
      const shift = row % 2 ? (bw + j) / 2 : 0;
      const lx = (x + shift) % (bw + j), ly = y % (bh + j);
      const id = Math.floor((x + shift) / (bw + j)) + 5 * row;
      const inside = Math.min(lx - j / 2, bw + j / 2 - lx, ly - j / 2, bh + j / 2 - ly);
      const n = fbm(x, y, W, H, 8, 21);
      let c;
      if (inside < 0) {
        c = [96 + 20 * n, 92 + 20 * n, 84 + 18 * n];
      } else {
        const t = hash(id, row, 9);
        const shade = 0.75 + 0.35 * t;
        const edge = Math.min(1, inside / 3);
        c = [118 * shade, 82 * shade, 70 * shade].map((v) => v * (0.85 + 0.25 * n) * (0.8 + 0.2 * edge));
      }
      set(img, x, y, c.map((v) => clamp(v)));
    }
  }
  writePng("klinker.png", W, H, img.px);
}

// ── Lawn from above, 512 px per metre ───────────────────────────────────
{
  const W = 512, H = 512;
  const img = image(W, H);
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      const broad = fbm(x, y, W, H, 4, 31);
      const fine = fbm(x, y, W, H, 64, 37, 2);
      const g = 0.75 + 0.35 * broad;
      const blade = 0.8 + 0.4 * fine;
      set(img, x, y, [52 * g * blade, 96 * g * blade, 34 * g * blade].map((v) => clamp(v)));
    }
  }
  writePng("lawn.png", W, H, img.px);
}

// ── Bark, 300 x 600 mm at 1 px per mm ───────────────────────────────────
{
  const W = 256, H = 512;
  const img = image(W, H);
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      // Fissures: dark valleys of noise stretched along the trunk.
      const n = noise((x / W) * 12, (y / H) * 3, 12, 41) * 0.7 + noise((x / W) * 24, (y / H) * 6, 24, 43) * 0.3;
      const ridge = 1 - Math.abs(2 * n - 1);
      const v = 0.45 + 0.75 * ridge ** 2;
      set(img, x, y, [96 * v, 80 * v, 66 * v].map((c) => clamp(c)));
    }
  }
  writePng("bark.png", W, H, img.px);
}

// ── Cards: a grass tuft, a flowering stem, a tree's crown ───────────────
// Strokes on a transparent image; the bottom row is the ground.
function blade(img, x0, y0, len, lean, width, col, r) {
  const steps = Math.ceil(len * 1.5);
  for (let s = 0; s <= steps; s++) {
    const t = s / steps;
    const x = x0 + lean * len * t * t;
    const y = y0 - len * t;
    const w = width * (1 - t) + 0.6;
    const shade = 0.7 + 0.5 * t + 0.15 * (r() - 0.5);
    disc(img, x, y, w, col.map((c) => clamp(c * shade)), 1);
  }
}
{
  const W = 256, H = 384;
  const img = image(W, H);
  const r = rng(5);
  for (let i = 0; i < 70; i++) {
    const x = W / 2 + (r() - 0.5) * W * 0.55;
    const len = H * (0.45 + 0.5 * r());
    const lean = (r() - 0.5) * 0.9;
    const col = r() < 0.2 ? [140, 150, 60] : [64 + 30 * r(), 120 + 40 * r(), 40];
    blade(img, x, H - 1, len, lean, 2.2 + 1.6 * r(), col, r);
  }
  writePng("grass.png", W, H, img.px);
}
{
  const W = 256, H = 512;
  const img = image(W, H);
  const r = rng(17);
  blade(img, W / 2, H - 1, H * 0.62, 0.08, 2.5, [70, 120, 45], r);
  for (let i = 0; i < 9; i++) {
    blade(img, W / 2 + (r() - 0.5) * 30, H - 1, H * (0.18 + 0.2 * r()), (r() - 0.5) * 1.6, 7, [60, 115, 45], r);
  }
  const cx = W / 2 + 0.08 * H * 0.62, cy = H - H * 0.62;
  for (let p = 0; p < 14; p++) {
    const a = (p / 14) * 2 * Math.PI;
    disc(img, cx + Math.cos(a) * 26, cy + Math.sin(a) * 26, 17, [205 + 30 * r(), 70 + 30 * r(), 140 + 40 * r()]);
  }
  disc(img, cx, cy, 15, [240, 200, 60]);
  writePng("flower.png", W, H, img.px);
}
{
  const W = 512, H = 512;
  const img = image(W, H);
  const r = rng(29);
  // Leaf clusters inside an egg shape, darker inside and below.
  for (let i = 0; i < 2600; i++) {
    const a = r() * 2 * Math.PI, rad = Math.sqrt(r());
    const x = W / 2 + Math.cos(a) * rad * W * 0.45;
    const y = H * 0.46 + Math.sin(a) * rad * H * 0.42 * (Math.sin(a) > 0 ? 0.9 : 1.05);
    const light = 0.55 + 0.6 * (1 - y / H) * (0.6 + 0.4 * r()) - 0.25 * rad * (r() < 0.5 ? 1 : 0);
    const col = [50 + 30 * r(), 95 + 50 * r(), 35 + 15 * r()].map((c) => clamp(c * light));
    disc(img, x, y, 4 + 7 * r(), col, 1);
  }
  writePng("crown.png", W, H, img.px);
}
