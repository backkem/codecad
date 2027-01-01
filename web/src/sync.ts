// The page's link to the server: one WebTransport connection (kept alive by
// reconnecting), one sync stream per open session on it, and RPC calls.
//
// What a session holds lives in the WASM module; this file only moves Yrs
// updates. Edits stay pending there until they are flushed here, so an edit
// made while there is no stream is not lost: the next handshake sends it.

import {
  session_current,
  session_list,
  yrs_apply_update,
  yrs_encode_update,
  yrs_pending_update,
  yrs_state_vector,
} from "cadview-wasm";
import { FrameReader, writeMessage } from "./framing";

declare global {
  interface Window {
    __CADVIEW_WT_PORT?: number;
    __CADVIEW_CERT_HASH?: Uint8Array;
    __CADVIEW_TOKEN?: string;
  }
}

/** Waits between attempts, for the connection and for one session's stream. */
const FIRST_RETRY_MS = 1000;
const MAX_RETRY_MS = 30_000;
/** How long a save waits for the server to confirm the edits before it. */
const ACK_TIMEOUT_MS = 5000;

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const nextDelay = (ms: number) => Math.min(ms * 2, MAX_RETRY_MS);

/** The live connection, if there is one. */
let _transport: WebTransport | null = null;

/** The sync of each session on the live connection. Key = session ID. */
const _syncs = new Map<string, SessionSync>();

/** Was this page served by a CodeCAD server it can sync with? */
export function hasSyncServer(): boolean {
  return !!window.__CADVIEW_WT_PORT && !!window.__CADVIEW_CERT_HASH;
}

// ── One session's sync ──────────────────────────────────────────────

/** Apply a server update; throws when the session cannot take it. */
function applyUpdate(sessionId: string, update: Uint8Array): void {
  const r = JSON.parse(yrs_apply_update(sessionId, update));
  if (r.error) throw new Error(r.error);
}

function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
  return a.byteLength === b.byteLength && a.every((v, i) => v === b[i]);
}

/**
 * Keeps one session in sync over one connection, until `stop`. When the
 * stream ends while the connection lives, it opens another one.
 */
class SessionSync {
  private transport: WebTransport;
  private sessionId: string;
  private stopped = false;
  /** Set while the stream is open and past its handshake. */
  private stream: {
    writer: WritableStreamDefaultWriter<Uint8Array>;
    reader: FrameReader;
  } | null = null;
  /**
   * Updates sent and not yet confirmed, oldest first. The server sends each
   * update it applied to every client of the document, its sender included,
   * byte for byte and in order: that echo is the confirmation.
   */
  private unconfirmed: Uint8Array[] = [];
  /** Called when `stream`, `unconfirmed` or `stopped` changed. */
  private waiting: (() => void)[] = [];

  constructor(transport: WebTransport, sessionId: string) {
    this.transport = transport;
    this.sessionId = sessionId;
    void this.run();
  }

  /** Send the session's pending edits, if any. */
  flush(): void {
    if (!this.stream) return;
    const update = yrs_pending_update(this.sessionId);
    if (update.byteLength > 0) this.send(update);
  }

  /** Send what is pending and end the stream. */
  stop(): void {
    this.flush();
    this.stopped = true;
    this.stream?.writer.close().catch(() => {});
    this.stream = null;
    this.notify();
  }

  /**
   * Wait until the server has confirmed everything sent so far. False when
   * it did not within `timeoutMs`, or the sync was stopped.
   */
  async confirmed(timeoutMs: number): Promise<boolean> {
    const deadline = Date.now() + timeoutMs;
    while (!this.stream || this.unconfirmed.length > 0) {
      const left = deadline - Date.now();
      if (this.stopped || left <= 0) {
        // An echo can go missing (the server sends a client that fell
        // behind the whole state instead): do not wait for it again.
        this.unconfirmed = [];
        return false;
      }
      await Promise.race([
        new Promise<void>((r) => this.waiting.push(r)),
        sleep(left),
      ]);
    }
    return true;
  }

  private notify(): void {
    const waiting = this.waiting;
    this.waiting = [];
    for (const wake of waiting) wake();
  }

  private send(update: Uint8Array): void {
    const stream = this.stream;
    if (!stream) return;
    this.unconfirmed.push(update);
    writeMessage(stream.writer, update).catch((e: Error) => {
      console.warn(
        `[CodeCAD] Failed to send Yrs update for ${this.sessionId}:`,
        e,
      );
      // End the stream: the next handshake sends what is missing.
      stream.reader.cancel();
    });
  }

  /** Is this one of our own updates coming back? */
  private confirm(update: Uint8Array): boolean {
    const i = this.unconfirmed.findIndex((u) => sameBytes(u, update));
    if (i < 0) return false;
    this.unconfirmed.splice(0, i + 1);
    this.notify();
    return true;
  }

  private async run(): Promise<void> {
    let delay = FIRST_RETRY_MS;
    while (!this.stopped) {
      const startedAt = Date.now();
      try {
        await this.syncUntilClosed();
      } catch (e) {
        if (this.stopped) return;
        console.warn(
          `[CodeCAD] Sync of '${this.sessionId}' ended: ${(e as Error).message}; trying again in ${delay}ms`,
        );
      }
      if (this.stopped) return;
      if (Date.now() - startedAt > MAX_RETRY_MS) delay = FIRST_RETRY_MS;
      await sleep(delay);
      delay = nextDelay(delay);
    }
  }

  /** One stream: the handshake, then the server's updates until it ends. */
  private async syncUntilClosed(): Promise<void> {
    const id = this.sessionId;
    const bidi = await this.transport.createBidirectionalStream();
    const writer = bidi.writable.getWriter();
    const reader = new FrameReader(bidi.readable.getReader());
    try {
      const header = JSON.stringify({ type: "document", id });
      await writeMessage(writer, new TextEncoder().encode(header));
      await writeMessage(writer, yrs_state_vector(id));
      const serverUpdate = await reader.readMessage();
      const serverSv = await reader.readMessage();
      if (this.stopped) return;
      applyUpdate(id, serverUpdate);

      // The handshake ends with what the server is missing. Leave that
      // message empty and send the edits as an ordinary update, so there is
      // one way to send and every update gets its confirmation.
      await writeMessage(writer, new Uint8Array(0));
      if (this.stopped) return;
      this.stream = { writer, reader };
      yrs_pending_update(id); // part of the missing edits below
      const missing = yrs_encode_update(id, serverSv);
      if (missing.byteLength > 0) this.send(missing);
      console.log(`[CodeCAD] Yrs sync complete for session '${id}'`);
      this.notify();

      for (;;) {
        const update = await reader.readMessage();
        if (this.stopped) return;
        if (!this.confirm(update)) applyUpdate(id, update);
      }
    } finally {
      this.stream = null;
      this.unconfirmed = [];
      writer.close().catch(() => {});
    }
  }
}

/** Sync a session with the server, now or as soon as there is a connection. */
export function startSessionSync(sessionId: string): void {
  // Without a connection there is nothing to do: connecting starts the sync
  // of every open session.
  if (!_transport || _syncs.has(sessionId)) return;
  _syncs.set(sessionId, new SessionSync(_transport, sessionId));
}

/** Stop syncing a session that is about to be closed. */
export function stopSessionSync(sessionId: string): void {
  _syncs.get(sessionId)?.stop();
  _syncs.delete(sessionId);
}

// ── Flushing edits ──────────────────────────────────────────────────

let _flushScheduled = false;

/** Send pending edits at the end of this tick, as one update per session. */
export function schedulePendingSync(): void {
  if (_flushScheduled) return;
  _flushScheduled = true;
  queueMicrotask(flushPendingSync);
}

/** Send the pending edits of every session, not only the current one. */
function flushPendingSync(): void {
  _flushScheduled = false;
  for (const sync of _syncs.values()) sync.flush();
}

/**
 * Send every session's pending edits and wait until the server has applied
 * those of one session (default: the current one). Before a server call
 * that reads the document.
 */
export async function flushAndWaitSync(sessionId?: string): Promise<void> {
  flushPendingSync();
  const id = sessionId ?? (JSON.parse(session_current()) as string | null);
  const sync = id ? _syncs.get(id) : undefined;
  if (sync && !(await sync.confirmed(ACK_TIMEOUT_MS))) {
    console.warn(
      `[CodeCAD] The server has not confirmed the latest edits of '${id}'`,
    );
  }
}

// ── RPC ─────────────────────────────────────────────────────────────

/** One server call, on a stream of its own. */
export async function rpcCall(
  method: string,
  args: Record<string, unknown> = {},
  docId?: string,
): Promise<unknown> {
  if (!_transport) throw new Error("No WebTransport connection");

  const bidi = await _transport.createBidirectionalStream();
  const writer = bidi.writable.getWriter();
  const reader = new FrameReader(bidi.readable.getReader());
  try {
    const msg = JSON.stringify({
      method,
      args,
      ...(docId ? { doc_id: docId } : {}),
    });
    await writeMessage(writer, new TextEncoder().encode(msg));
    const response = await reader.readMessage();
    return JSON.parse(new TextDecoder().decode(response));
  } finally {
    writer.close().catch(() => {});
  }
}

// ── The connection ──────────────────────────────────────────────────

async function openTransport(): Promise<WebTransport | null> {
  const port = window.__CADVIEW_WT_PORT;
  const certHash = window.__CADVIEW_CERT_HASH;
  if (!port || !certHash) return null;

  const url = `https://localhost:${port}`;
  console.log(`[CodeCAD] Connecting WebTransport to ${url}...`);
  try {
    const transport = new WebTransport(url, {
      serverCertificateHashes: [
        { algorithm: "sha-256", value: certHash.buffer as ArrayBuffer },
      ],
    });
    // A failed connection rejects both promises; `ready` reports it.
    transport.closed.catch(() => {});
    await transport.ready;
    console.log("[CodeCAD] WebTransport connected");
    return transport;
  } catch (e) {
    console.warn(`[CodeCAD] WebTransport failed: ${(e as Error).message}`);
    return null;
  }
}

/** Sync every open session over `transport` until it closes. */
async function useTransport(transport: WebTransport): Promise<void> {
  _transport = transport;
  for (const s of JSON.parse(session_list()) as { id: string }[]) {
    startSessionSync(s.id);
  }
  try {
    const info = await transport.closed;
    console.log("[CodeCAD] WebTransport closed:", info?.reason || "");
  } catch (e) {
    console.warn(
      "[CodeCAD] WebTransport closed with error:",
      (e as Error).message,
    );
  }
  _transport = null;
  for (const sync of _syncs.values()) sync.stop();
  _syncs.clear();
}

/**
 * Use the connection, and each time it is lost or could not be made, try
 * again. The only place that connects, so there is never a second
 * connection beside the first.
 */
async function stayConnected(transport: WebTransport | null): Promise<never> {
  let current = transport;
  let delay = FIRST_RETRY_MS;
  for (;;) {
    if (current) {
      await useTransport(current);
      delay = FIRST_RETRY_MS;
    }
    console.log(`[CodeCAD] Reconnecting in ${delay}ms...`);
    await sleep(delay);
    delay = nextDelay(delay);
    current = await openTransport();
  }
}

/**
 * Connect to the page's server and keep every open session in sync with it
 * from now on. Resolves after the first attempt: whether it succeeded.
 */
export async function startSync(): Promise<boolean> {
  const transport = await openTransport();
  void stayConnected(transport);
  return transport !== null;
}
