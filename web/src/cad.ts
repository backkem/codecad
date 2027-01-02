// CAD client: typed wrapper around the cad_call wasm-bindgen export.
//
// Multi-session aware. Each open document is a session.
// cad.useSession(id) sets which session cad.* calls target.
// cad.sessions.* manages session lifecycle.
// cad.viewport.* manages per-session renderers (canvas elements).

import init, {
  cad_call,
  export_dwg_bytes,
  export_pdf_bytes,
  gpu_devices_created,
  kernel_expect,
  kernel_status,
  session_create,
  session_current,
  session_destroy,
  session_list,
  session_load_bake,
  session_load_dwg,
  session_use,
  start_renderer,
  start_view3d,
  stop_renderer,
  view3d_command,
  view3d_playback,
  view3d_stats,
} from "cadview-wasm";
import type {
  CadApi,
  EntityJson,
  LayerInfo,
  RenderOptions,
  RenderResult,
  SavePdfOptions,
} from "./cad-api";
import { buildCadApi } from "./cad-api";
import { KERNEL_HINT, type KernelInfo, loadKernel } from "./kernel";
import {
  flushAndWaitSync,
  hasSyncServer,
  rpcCall,
  schedulePendingSync,
  startSessionSync,
  startSync,
  stopSessionSync,
} from "./sync";

import { type FilmOptions, type Job, sampleFilm } from "./video-api";

export type { CadApi, EntityJson, LayerInfo };

// ── Types ────────────────────────────────────────────────────────────

export interface SessionInfo {
  id: string;
  entity_count: number;
  /** Solid parts in the document. */
  part_count: number;
  /** A prebaked 3D scene is loaded. */
  baked: boolean;
  js_target: boolean;
  visible: boolean;
}

/** Options of a 3D view: the 3D `cad.render` options plus its own. */
export interface View3dOptions extends RenderOptions {
  quality?: "working" | "presentation";
}

/** A change to a running 3D view. */
export interface View3dCommand {
  quality?: "working" | "presentation";
  view?: RenderOptions["view"];
  projection?: "orthographic" | "perspective";
  /** Re-fit the camera to the parts. */
  fit?: boolean;
  /** Turn the camera: [yaw, pitch] in radians. */
  orbit?: [number, number];
  /** Presentation: fixed sample target (null: adapt to the GPU). */
  spp?: number | null;
  /** Presentation: 1 full resolution, 2 half. */
  traceScale?: 1 | 2;
  /** Presentation: the denoiser (default on, as in `cad.render`). */
  denoise?: boolean;
  /**
   * Render options to change (colours, materials, light, ...). The
   * session remembers its `materials`, `environment` and `ground` (sending
   * one shows colour; null forgets it), so a view started again shows them.
   */
  options?: RenderOptions;
  /** Show the remembered colour options (true) or plain grey (false). */
  colours?: boolean;
  /** The sampled film to play, or null to close it (see `cad.view3d.play`). */
  film?:
    | (ReturnType<typeof sampleFilm> &
        Pick<FilmOptions, "projection" | "lightsFollowCamera">)
    | null;
  play?: boolean;
  /** Seconds. */
  seek?: number;
  loop?: boolean;
}

/** What `cad.view3d.stats(key)` reports. */
export interface View3dStats {
  key: string;
  session: string;
  quality: "working" | "presentation";
  /** Frames drawn (raster frames and trace batches). */
  frames: number;
  rasterFrames: number;
  traceBatches: number;
  /** Animation-frame callbacks run. */
  ticks: number;
  /**
   * From the view's start to the arrival of geometry (ms): the wait for the
   * server's bake (and any script running on the document), or the kernel.
   */
  waitMs: number | null;
  /** From the arrival of geometry to the first frame (ms). */
  firstFrameMs: number | null;
  /** From the view's start to the first frame (ms): waitMs + firstFrameMs. */
  startToFrameMs: number | null;
  /** CPU time of the last scene build (ms). */
  sceneMs: number;
  /** From the start of the last scene build to the frame showing it (ms). */
  sceneToFrameMs: number | null;
  /** Meshes held on the GPU by the working render. */
  gpuMeshes: number;
  rasterCpuMs: number;
  rasterGpuMs: number;
  /** Presentation: samples accumulated, and the target. */
  samples: number;
  target: number;
  /** Time from the start of the accumulation to the target (ms). */
  traceDoneMs: number | null;
  /** GPU time of one sample at the current resolution (ms). */
  sampleMs: number;
  traceScale: number;
  denoise: boolean;
  batch: number;
  resets: number;
  sceneBuilds: number;
  parts: number;
  triangles: number;
  width: number;
  height: number;
  adapter: string;
  camera: {
    yaw: number;
    pitch: number;
    distance: number;
    target: [number, number, number];
    projection: string;
  } | null;
  /** The film the view plays, if any. */
  playback: Playback | null;
  /** The colour look: whether it shows, and whether there is any to show. */
  colours: { on: boolean; available: boolean };
  error: string | null;
}

/** Where the film of a 3D view stands. */
export interface Playback {
  /** Seconds. */
  duration: number;
  fps: number;
  frames: number;
  /** The frame on show, from 0, and the time in seconds. */
  frame: number;
  time: number;
  playing: boolean;
  loop: boolean;
}

/** Options for `cad.view3d.play`: the camera as `cad.renderVideo` takes it. */
export interface PlayOptions extends Omit<FilmOptions, "blur"> {
  /** Start again at the end. Default false. */
  loop?: boolean;
  /** Load it and stay at the first frame. Default false. */
  paused?: boolean;
}

export interface DocumentInfo {
  id: string;
  filename: string;
  prefix: string;
  loaded: boolean;
  entity_count?: number;
  layer_count?: number;
}

/** Callback for renaming tabs (set by App.tsx). */
let _onTabRenamed: ((sessionId: string, newLabel: string) => void) | null =
  null;

/** Register a callback for tab rename events. */
export function onTabRenamed(
  cb: (sessionId: string, newLabel: string) => void,
): void {
  _onTabRenamed = cb;
}

// ── Session management ──────────────────────────────────────────────

const sessions = {
  create(id: string): void {
    const result = JSON.parse(session_create(id, hasSyncServer()));
    if (result.error) throw new Error(result.error);
    startSessionSync(id);
  },

  destroy(id: string): void {
    stopSessionSync(id);
    const result = JSON.parse(session_destroy(id));
    if (result.error) throw new Error(result.error);
  },

  list(): SessionInfo[] {
    return JSON.parse(session_list()) as SessionInfo[];
  },

  loadDwgBytes(
    id: string,
    data: Uint8Array,
  ): { ok: boolean; entities: number } {
    const result = JSON.parse(session_load_dwg(id, data));
    if (result.error) throw new Error(result.error);
    schedulePendingSync();
    return result;
  },

  /**
   * Load a prebaked 3D scene (`cad.bake3d`'s file). `adopt`: the session's
   * parts become the bake's (a viewer); otherwise the bake only supplies
   * geometry for the parts the session already has.
   */
  loadBake(
    id: string,
    data: Uint8Array,
    adopt: boolean,
  ): { ok: boolean; parts: number; solids: number; triangles: number } {
    const result = JSON.parse(session_load_bake(id, data, adopt));
    if (result.error) throw new Error(result.error);
    return result;
  },
};

// ── 3D view ─────────────────────────────────────────────────────────

/** Is there a WebGPU adapter? The 3D view needs one (no fallback). */
export async function hasWebGpu(): Promise<boolean> {
  if (typeof navigator === "undefined" || !("gpu" in navigator)) return false;
  try {
    const adapter = await (navigator as any).gpu.requestAdapter();
    return !!adapter;
  } catch {
    return false;
  }
}

/** A message for pages without WebGPU. */
export const NO_WEBGPU_3D =
  "The 3D view needs WebGPU, which this browser does not offer (try a current Chrome or Edge). The 2D view still works.";

/** The running 3D views: key -> session, in the order they started. */
const views3d = new Map<string, string>();

/** The view a playback call means: `key`, or the current session's. */
function playingView(key?: string): string {
  if (key) return key;
  const session = cad.currentSession();
  const found = [...views3d].reverse().find(([, s]) => s === session);
  if (!found) {
    throw new Error(
      `cad.view3d: no 3D view of '${session}' is open (switch its tab to 3D first)`,
    );
  }
  return found[0];
}

/** Fired on a 3D view's canvas when its film starts, stops, jumps or goes. */
export const PLAYBACK_EVENT = "playback";

const view3d = {
  /** Show a session's parts on `canvas`. Returns a key for the calls below. */
  start(
    canvas: HTMLCanvasElement,
    sessionId: string,
    opts: View3dOptions = {},
  ): string {
    const r = JSON.parse(start_view3d(canvas, sessionId, JSON.stringify(opts)));
    if (r.error) throw new Error(r.error);
    views3d.set(r.key, sessionId);
    return r.key;
  },
  stop(key: string): void {
    views3d.delete(key);
    stop_renderer(key);
  },

  /**
   * Play a film in a 3D view (`key`, or the current session's): the camera
   * of `cad.renderVideo`, sampled the same way, in the view's working
   * render. Without options, go on with the film that is loaded. Touching
   * the view pauses it.
   */
  play(opts?: PlayOptions, key?: string): void {
    const view = playingView(key);
    if (!opts) {
      view3d.command(view, { play: true });
      return;
    }
    const { loop, paused, projection, lightsFollowCamera } = opts;
    const { fps, samples, cameras } = sampleFilm(
      { ...opts, blur: undefined } as FilmOptions,
      "cad.view3d.play",
    );
    view3d.command(view, {
      film: { fps, samples, cameras, projection, lightsFollowCamera },
      loop: loop ?? false,
      play: !paused,
    });
  },
  pause(key?: string): void {
    view3d.command(playingView(key), { play: false });
  },
  /** Go to a time in seconds, playing or paused. */
  seek(seconds: number, key?: string): void {
    view3d.command(playingView(key), { seek: seconds });
  },
  loop(on: boolean, key?: string): void {
    view3d.command(playingView(key), { loop: on });
  },
  /** Close the film; the view gets the camera back it had before. */
  closeFilm(key?: string): void {
    view3d.command(playingView(key), { film: null });
  },
  /** Where the film stands; null without one. */
  playback(key?: string): Playback | null {
    const r = JSON.parse(view3d_playback(playingView(key)));
    if (r.error) throw new Error(r.error);
    return r.playback;
  },

  command(key: string, cmd: View3dCommand): void {
    const r = JSON.parse(view3d_command(key, JSON.stringify(cmd)));
    if (r.error) throw new Error(r.error);
  },
  stats(key: string): View3dStats {
    const r = JSON.parse(view3d_stats(key));
    if (r.error && !r.key) throw new Error(r.error);
    return r as View3dStats;
  },
  /** GPU devices this page created (one is expected). */
  devices(): number {
    return gpu_devices_created();
  },
};

// ── Renderer selection ─────────────────────────────────────────────────

let _rendererType: "vello" | "egui" = "egui";

async function detectRenderer(): Promise<"vello" | "egui"> {
  if (typeof navigator === "undefined" || !("gpu" in navigator)) return "egui";
  try {
    const adapter = await (navigator as any).gpu.requestAdapter();
    return adapter ? "vello" : "egui";
  } catch {
    return "egui";
  }
}

const viewport = {
  /** Attach a renderer to a canvas for the given session. Returns an opaque key for stop(). */
  start(canvas: HTMLCanvasElement, sessionId: string): string {
    const result = JSON.parse(start_renderer(canvas, sessionId, _rendererType));
    if (result.error) throw new Error(result.error);
    return result.key;
  },

  stop(rendererKey: string): void {
    const result = JSON.parse(stop_renderer(rendererKey));
    if (result.error) throw new Error(result.error);
  },

  get rendererType(): "vello" | "egui" {
    return _rendererType;
  },

  /** Switch renderer for future viewport.start() calls. Existing viewports are unaffected. */
  setRendererType(type_: "vello" | "egui"): void {
    _rendererType = type_;
    console.log(`[CodeCAD] Renderer set to: ${type_}`);
  },
};

// ── Helpers ─────────────────────────────────────────────────────────

function downloadBlob(
  content: string | ArrayBuffer | Uint8Array,
  filename: string,
  mime: string,
) {
  const blob = new Blob([content as BlobPart], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

/**
 * A server call on the current session's document. The server works on its
 * own copy, so pending edits go first. The session is the one current at
 * the call, whatever `useSession` does while it waits.
 */
async function rpcOnCurrent(
  method: string,
  args: Record<string, unknown>,
): Promise<unknown> {
  const sid = cad.currentSession() ?? undefined;
  await flushAndWaitSync(sid);
  const result = (await rpcCall(method, args, sid)) as { error?: string };
  // As in a script: a failed call throws.
  if (result?.error) throw new Error(result.error);
  return result;
}

/** A saved drawing's tab takes the name of its file. */
function renameTabAfter(sessionId: string | null, path: string): void {
  if (!sessionId || !_onTabRenamed) return;
  const file = path.split("/").pop() || path;
  _onTabRenamed(sessionId, file.replace(/\.[^.]+$/, "") || path);
}

// ── Build CAD API from shared definition ────────────────────────────

const cadCore = buildCadApi({
  call: (method, argsJson) => {
    const raw = cad_call(method, argsJson);
    // A call that needed geometry before the kernel was loaded: start
    // fetching it now (once), so the call works when tried again.
    if (raw.includes("solid kernel is not loaded"))
      loadKernel().catch(() => {});
    schedulePendingSync();
    return raw;
  },
  rpc: async (method, argsJson) =>
    JSON.stringify(await rpcOnCurrent(method, JSON.parse(argsJson))),
  readFile: null,
  // cad.use: the server reads the library (from its working directory,
  // like inline scripts); cad-api.ts runs it here.
  library: (name) =>
    rpcCall("loadLibrary", { name }).then((r) => JSON.stringify(r)),
});

// ── CAD API object (shared core + browser-specific) ─────────────────

export const cad = {
  ...cadCore,

  // Browser-only: session management
  sessions,
  viewport,
  view3d,

  /**
   * Load the solid kernel (a separate WebAssembly module, fetched once).
   * Until then, calls that need geometry fail with a message saying so.
   */
  loadKernel: (): Promise<KernelInfo> => loadKernel(),
  kernel: {
    load: (): Promise<KernelInfo> => loadKernel(),
    status: (): {
      state: "none" | "not-loaded" | "loaded";
      kernel: string;
      evaluations: number;
    } => JSON.parse(kernel_status()),
  },

  useSession(id: string): void {
    const result = JSON.parse(session_use(id));
    if (result.error) throw new Error(result.error);
  },

  currentSession(): string | null {
    const raw = session_current();
    return JSON.parse(raw) as string | null;
  },

  // Override save/saveDwg to flush sync + rename tabs.
  // Falls back to browser download when no server is connected.
  save: async (path = "cadview-output.json") => {
    if (_serverAvailable) {
      const sid = cad.currentSession();
      const result = await rpcOnCurrent("save", { path });
      renameTabAfter(sid, path);
      return result;
    }
    // Standalone: download JSON via browser
    const entities = cad.entities();
    const json = JSON.stringify(entities, null, 2);
    downloadBlob(json, path, "application/json");
    return { ok: true, path, entities: entities.length };
  },
  saveDwg: async (path = "output.dwg", opts: { overlay?: string[] } = {}) => {
    if (_serverAvailable) {
      const sid = cad.currentSession();
      const result = await rpcOnCurrent("saveDwg", { ...opts, path });
      renameTabAfter(sid, path);
      return result;
    }
    // Standalone: export DWG bytes via WASM and trigger browser download
    if (opts.overlay != null) {
      throw new Error(
        "cad.saveDwg: overlay needs the CodeCAD server (it adds to the DWG file the document was opened from)",
      );
    }
    const sid = cad.currentSession();
    if (!sid) return { ok: false, error: "no session" };
    const bytes = export_dwg_bytes(sid);
    downloadBlob(bytes, path, "application/octet-stream");
    return { ok: true, path };
  },
  saveJson: (path = "document.json") => rpcOnCurrent("saveJson", { path }),
  savePdf: async (path = "output.pdf", opts: SavePdfOptions = {}) => {
    if (_serverAvailable) return rpcOnCurrent("savePdf", { ...opts, path });
    const sid = cad.currentSession();
    if (!sid) return { ok: false, error: "no session" };
    const bytes = export_pdf_bytes(sid, JSON.stringify(opts));
    downloadBlob(bytes, path, "application/pdf");
    return { ok: true, path };
  },
  // Server-side PNG render.
  render: async (opts: RenderOptions = {}): Promise<RenderResult> => {
    if (!_serverAvailable) {
      throw new Error("cad.render needs the CodeCAD server");
    }
    return (await rpcOnCurrent("render", {
      out: "render.png",
      ...opts,
    })) as RenderResult;
  },

  jobs: {
    ...cadCore.jobs,
    /**
     * Wait for a job, e.g. `await cad.jobs.wait(await cad.renderVideo(...))`,
     * with its progress on the way. Resolves when it is done or cancelled,
     * and throws when it fails.
     */
    async wait(
      job: string | { job: string },
      onProgress: (job: Job) => void = () => {},
    ): Promise<Job> {
      for (;;) {
        const now = await cadCore.jobs.status(job);
        onProgress(now);
        if (now.state === "failed") throw new Error(now.failure ?? "failed");
        if (now.state !== "queued" && now.state !== "running") return now;
        await new Promise((r) => setTimeout(r, 500));
      }
    },
  },

  // HTTP API
  api: {
    async listDocuments(): Promise<DocumentInfo[]> {
      const token = window.__CADVIEW_TOKEN;
      const headers: Record<string, string> = {};
      if (token) headers.Authorization = `Bearer ${token}`;
      const resp = await fetch("/api/documents", { headers });
      if (!resp.ok) throw new Error(`GET /api/documents: ${resp.status}`);
      return resp.json();
    },
    /**
     * The server's prebaked 3D scene of a document (its kernel evaluates
     * the parts): the interim geometry source of the app's 3D view while
     * the page has no kernel of its own. Pending edits are flushed first.
     */
    async fetchBake(
      docId: string,
      opts: RenderOptions = {},
    ): Promise<Uint8Array> {
      await flushAndWaitSync(docId);
      const token = window.__CADVIEW_TOKEN;
      const headers: Record<string, string> = {};
      if (token) headers.Authorization = `Bearer ${token}`;
      const q = new URLSearchParams({ doc: docId });
      if (Object.keys(opts).length) q.set("options", JSON.stringify(opts));
      const resp = await fetch(`/api/bake3d?${q}`, { headers });
      if (!resp.ok) {
        throw new Error(`GET /api/bake3d: ${resp.status} ${await resp.text()}`);
      }
      // How long the server waited for the document (a script running on
      // it) and baked: "wait;dur=<ms>, bake;dur=<ms>".
      const timing = resp.headers.get("server-timing");
      if (timing) console.log(`[CodeCAD] 3D: server bake timing: ${timing}`);
      return new Uint8Array(await resp.arrayBuffer());
    },
  },
};

// ── Init ─────────────────────────────────────────────────────────────

let _initialSessionId = "default";
let _serverAvailable = false;

export function getInitialSessionId(): string {
  return _initialSessionId;
}

export function isServerAvailable(): boolean {
  return _serverAvailable;
}

/** Intercept fetch to track WASM download progress. Returns cleanup fn. */
function trackWasmProgress(onProgress: (pct: number) => void): () => void {
  const original = window.fetch;
  const tracked: typeof fetch = async (input, init) => {
    const response = await original(input, init);
    const url = input instanceof Request ? input.url : input.toString();
    if (!url.endsWith(".wasm")) return response;

    const total = Number.parseInt(
      response.headers.get("content-length") || "0",
      10,
    );
    if (!total || !response.body) return response;

    const reader = response.body.getReader();
    let received = 0;
    const stream = new ReadableStream({
      async pull(controller) {
        const { done, value } = await reader.read();
        if (done) {
          controller.close();
          return;
        }
        received += value.length;
        onProgress(Math.round((received / total) * 100));
        controller.enqueue(value);
      },
    });
    return new Response(stream, {
      headers: response.headers,
      status: response.status,
      statusText: response.statusText,
    });
  };
  window.fetch = tracked;
  return () => {
    window.fetch = original;
  };
}

/** Set the loader percentage text (works for both app and embed). */
let _onLoadProgress: ((pct: number) => void) | null = null;

export function setLoadProgressCallback(cb: (pct: number) => void): void {
  _onLoadProgress = cb;
}

/** Lightweight init for embed viewers: WASM + renderer detection only.
 *  No server detection, no session creation, no WebTransport. */
export async function initCadEmbed(): Promise<void> {
  const cleanup = trackWasmProgress((pct) => _onLoadProgress?.(pct));
  await init();
  kernel_expect(KERNEL_HINT);
  cleanup();
  _rendererType = await detectRenderer();
}

export async function initCad(): Promise<void> {
  const cleanup = trackWasmProgress((pct) => _onLoadProgress?.(pct));
  await init();
  kernel_expect(KERNEL_HINT);
  cleanup();

  const params = new URLSearchParams(window.location.search);
  const forced = params.get("renderer");
  if (forced === "vello" || forced === "egui") {
    _rendererType = forced;
  } else {
    _rendererType = await detectRenderer();
  }
  console.log(
    `[CodeCAD] Renderer: ${_rendererType}${forced ? " (forced)" : ""}`,
  );

  (globalThis as Record<string, unknown>).cad = cad;
  (globalThis as Record<string, unknown>).cad_call = cad_call;

  let initialDocId = "default";
  try {
    const docs = await cad.api.listDocuments();
    _serverAvailable = true;
    if (docs.length > 0) {
      const loaded = docs.find((d) => d.loaded) ?? docs[0];
      initialDocId = loaded.id;
    }
  } catch {
    _serverAvailable = false;
  }

  _initialSessionId = initialDocId;

  try {
    cad.sessions.create(initialDocId);
  } catch {
    // Already exists
  }
  cad.useSession(initialDocId);

  if (!hasSyncServer()) {
    console.log("[CodeCAD] Standalone mode: local WASM only");
  } else if (await startSync()) {
    console.log("[CodeCAD] Server mode: syncing open documents");
  }
}
