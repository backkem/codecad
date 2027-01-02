// video-api.ts - Films: a camera that is a function of time.
//
// `cad.renderVideo` (and the browser's `cad.view3d.play`) sample that
// function here, in the script, once per frame, and send plain cameras.
//
// Time. Frame i shows the camera at i / fps seconds and stays for 1 / fps,
// so a film of `duration` seconds has duration * fps frames and its last
// frame is at duration - 1 / fps: a camera that ends where it began loops
// without showing that place twice. With motion blur a frame is the average
// of `samples` moments while the shutter is open, which is from i / fps for
// `shutter` frames.

import type { PartTarget, Point3, RenderOptions } from "./cad-api";

/** A camera placed by hand, as in `cad.render`'s `camera`. */
export type PlacedCamera = NonNullable<RenderOptions["camera"]>;

/** The film a camera function is asked for (its second argument, and `cad.shot()`). */
export interface Shot {
  /** Seconds. */
  duration: number;
  fps: number;
  /** The frame being sampled, from 0, and how many there are. */
  frame: number;
  frames: number;
}

/** A camera as a function of time in seconds. */
export interface CameraMove {
  (t: number, shot: Shot): PlacedCamera;
  /** Seconds it takes, if it knows: then the film needs no `duration`. */
  duration?: number;
}

/** What `cad.view3d.play` and `cad.renderVideo` share: the camera's path. */
export interface FilmOptions {
  /**
   * The camera: a function of time in seconds, called once per frame (and
   * per sub-frame with `blur`), or a list with one camera per frame.
   */
  camera: CameraMove | PlacedCamera[];
  /** Seconds. Not needed for a list, or a camera that knows its own. */
  duration?: number;
  /** Frames per second, 1 to 120. Default 30. */
  fps?: number;
  /** Default "perspective". */
  projection?: "orthographic" | "perspective";
  /**
   * Motion blur: each frame is the average (in linear light) of `samples`
   * renders, 2 to 32, spread over the time the shutter is open, a fraction
   * of a frame (default 0.5). Default none. It takes `samples` times as long.
   */
  blur?: { samples: number; shutter?: number };
  /**
   * The light that `cad.render` ties to the camera (the "studio" key light,
   * and the working render's) stays in the world as it stands at the first
   * frame. True lets it turn with the camera instead. Default false.
   */
  lightsFollowCamera?: boolean;
}

/** Options for `cad.renderVideo`: the film, the files, and the 3D options of `cad.render`. */
export interface VideoOptions
  extends FilmOptions,
    Omit<
      RenderOptions,
      | "backend"
      | "bounds"
      | "camera"
      | "fit"
      | "hiddenLayers"
      | "mode"
      | "out"
      | "pixelRatio"
      | "projection"
      | "view"
    > {
  /**
   * The video file (AV1 in MP4), relative to the server's working
   * directory. Default "video.mp4"; false with `pngs` for pictures only.
   */
  out?: string | false;
  /** A folder for the frames as pictures: 00000.png, 00001.png, ... */
  pngs?: string;
  /** Pixels, both even. Default [1280, 720]. */
  size?: [number, number];
  /**
   * 1 (small file) to 100 (finest). Default 80, fine enough for dark rooms.
   * The size of the file follows from the content: there is no bit rate.
   */
  videoQuality?: number;
  select?: PartTarget | null;
}

/** A job on the server: an export that goes on after the script has ended. */
export interface Job {
  ok: boolean;
  /** For `cad.jobs.status(job)` and `cad.jobs.cancel(job)`. */
  job: string;
  kind: "video";
  state: "queued" | "running" | "done" | "failed" | "cancelled";
  /** Steps done and in all: the frames of a video. */
  done: number;
  total: number;
  /** Seconds since it began to run, and a guess of what is left. */
  seconds: number;
  remaining: number | null;
  /** Why it failed. */
  failure: string | null;
  /** When done: what it made. */
  result: VideoResult | null;
}

export interface VideoResult {
  /** The video file; null when only pictures were asked for. */
  path: string | null;
  /** The folder of pictures; null without `pngs`. */
  pngs: string | null;
  width: number;
  height: number;
  fps: number;
  frames: number;
  duration: number;
  /** Size of the video file. */
  bytes: number;
  /**
   * Numbered pictures beyond this film's that were in the folder already,
   * from an earlier, longer one.
   */
  olderPngs: number;
  quality: string;
  parts: number;
  triangles: number;
  ms: number;
  /** Of `ms`: building the scene, and drawing (the encoder works beside it). */
  sceneMs: number;
  renderMs: number;
}

/** The cameras of a film as they are sent. */
export interface SampledFilm {
  fps: number;
  /** Cameras per frame: 1, or `blur.samples`. */
  samples: number;
  cameras: PlacedCamera[];
}

/** As in the core (`CameraPath`). */
const MAX_FRAMES = 18_000;
const MAX_CAMERAS = 72_000;
const MAX_SAMPLES = 32;

let currentShot: Shot | null = null;

/**
 * The film whose camera is being sampled right now, or null. It is how a
 * move such as `flythrough`'s `along` knows how long it has, whoever calls
 * it.
 */
export function shot(): Shot | null {
  return currentShot;
}

const show = (v: unknown): string => {
  if (typeof v === "function") return "a function";
  if (typeof v === "number") return String(v);
  return (
    JSON.stringify(v, (_, x) =>
      typeof x === "number" && !Number.isFinite(x) ? String(x) : x,
    ) ?? String(v)
  );
};

const finite = (v: unknown): v is number =>
  typeof v === "number" && Number.isFinite(v);

const point = (v: unknown): v is Point3 =>
  Array.isArray(v) && v.length === 3 && v.every(finite);

/** Check one camera and keep only what is sent. */
function checked(c: unknown, where: () => string): PlacedCamera {
  const fail = (what: string): never => {
    throw new Error(`${where()}: ${what}`);
  };
  if (typeof c !== "object" || c === null || Array.isArray(c)) {
    return fail(`expected {eye, target, fov?}, got ${show(c)}`);
  }
  if (typeof (c as { then?: unknown }).then === "function") {
    return fail("the camera function must not be async");
  }
  const { eye, target, fov, height, up } = c as PlacedCamera;
  for (const [name, v] of Object.entries({ eye, target })) {
    if (!point(v)) fail(`${name} must be three numbers, got ${show(v)}`);
  }
  if (eye.every((v, i) => v === target[i])) {
    fail(`eye and target are the same point ${show(eye)}`);
  }
  if (up !== undefined && !(point(up) && up.some((v) => v !== 0))) {
    fail(`up must be a direction [x, y, z], got ${show(up)}`);
  }
  if (fov !== undefined && !(finite(fov) && fov >= 1 && fov <= 170)) {
    fail(`fov is 1 to 170 degrees, got ${show(fov)}`);
  }
  if (height !== undefined && !(finite(height) && height > 0)) {
    fail(`height must be above 0, got ${show(height)}`);
  }
  // Only what is set: JSON leaves out undefined.
  return { eye, target, fov, height, up };
}

/** Sample a film's camera. `who` starts the error messages. */
export function sampleFilm(opts: FilmOptions, who: string): SampledFilm {
  const fail = (what: string): never => {
    throw new Error(`${who}: ${what}`);
  };
  const { camera, blur } = opts;
  const fps = opts.fps ?? 30;
  if (!(finite(fps) && fps >= 1 && fps <= 120)) {
    fail(`fps is 1 to 120, got ${show(fps)}`);
  }
  const tooMany = (frames: number) =>
    fail(
      `${frames} frames are too many (at most ${MAX_FRAMES}: ${MAX_FRAMES / fps} s at ${fps} frames a second)`,
    );

  if (Array.isArray(camera)) {
    const frames = camera.length;
    if (frames === 0) fail("camera is an empty list");
    if (frames > MAX_FRAMES) tooMany(frames);
    if (blur) fail("blur needs the camera as a function of time, not a list");
    if (
      opts.duration !== undefined &&
      Math.round(opts.duration * fps) !== frames
    ) {
      fail(
        `${frames} cameras at ${fps} frames a second last ${frames / fps} s, not ${show(opts.duration)}; leave duration out`,
      );
    }
    const cameras = camera.map((c, i) =>
      checked(c, () => `${who}: camera ${i}`),
    );
    return { fps, samples: 1, cameras };
  }
  if (typeof camera !== "function") {
    return fail(
      `camera must be a function of time that returns {eye, target, fov?}, or a list of these, got ${show(camera)}`,
    );
  }

  const duration = opts.duration ?? camera.duration;
  if (duration === undefined) {
    return fail("say how long the film is: duration, in seconds");
  }
  if (!(finite(duration) && duration > 0)) {
    fail(`duration must be seconds above 0, got ${show(duration)}`);
  }
  const frames = Math.max(1, Math.round(duration * fps));
  if (frames > MAX_FRAMES) tooMany(frames);

  const samples = blur ? blur.samples : 1;
  const open = blur?.shutter ?? 0.5;
  if (blur) {
    if (
      !(Number.isInteger(samples) && samples >= 2 && samples <= MAX_SAMPLES)
    ) {
      fail(`blur.samples is 2 to ${MAX_SAMPLES}, got ${show(samples)}`);
    }
    if (!(finite(open) && open > 0 && open <= 1)) {
      fail(
        `blur.shutter is a fraction of a frame, above 0 to 1, got ${show(open)}`,
      );
    }
    if (frames * samples > MAX_CAMERAS) {
      fail(
        `${frames} frames of ${samples} samples are too many (at most ${MAX_CAMERAS} in all)`,
      );
    }
  }

  const cameras: PlacedCamera[] = [];
  const outer = currentShot;
  try {
    for (let frame = 0; frame < frames; frame++) {
      const now: Shot = { duration, fps, frame, frames };
      currentShot = now;
      for (let k = 0; k < samples; k++) {
        const within = blur ? ((k + 0.5) / samples) * open : 0;
        const t = (frame + within) / fps;
        cameras.push(
          checked(
            camera(t, now),
            () =>
              `${who}: the camera at ${Number(t.toFixed(4))} s (frame ${frame})`,
          ),
        );
      }
    }
  } finally {
    currentShot = outer;
  }
  return { fps, samples, cameras };
}

/** What `cad.renderVideo` sends. */
export function videoArgs(opts: VideoOptions): Record<string, unknown> {
  const who = "cad.renderVideo";
  if (typeof opts !== "object" || opts === null) {
    throw new Error(`${who}: options are needed, at least a camera`);
  }
  const { camera: _camera, duration: _duration, blur: _blur, ...rest } = opts;
  return { out: "video.mp4", ...rest, ...sampleFilm(opts, who) };
}
