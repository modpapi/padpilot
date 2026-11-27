// The picture for agents: the engine's GET /api/ps5/rp/frame asks the page that shows the stream
// `{"snapshot": {id, format, max_width?, after_seq?, wait_ms?}}`; the page answers with what its
// canvas shows, as binary `[9][u32 BE meta length][meta JSON][image]` (PS5Upload's protocol).

export interface SnapshotRequest {
  id: number;
  format: "png" | "jpeg";
  maxWidth: number | null;
  afterSeq: number | null;
  waitMs: number;
}

const MAX_WAIT_MS = 1500;

export function parseSnapshotRequest(v: unknown): SnapshotRequest | null {
  if (!v || typeof v !== "object") return null;
  const o = v as Record<string, unknown>;
  const int = (x: unknown) => (typeof x === "number" && Number.isInteger(x) && x >= 0 ? x : null);
  const id = int(o.id);
  if (id === null) return null;
  const mw = int(o.max_width);
  return {
    id,
    format: o.format === "jpeg" ? "jpeg" : "png",
    maxWidth: mw && mw > 0 ? mw : null,
    afterSeq: int(o.after_seq),
    waitMs: Math.min(int(o.wait_ms) ?? MAX_WAIT_MS, MAX_WAIT_MS),
  };
}

export function scaledSize(w: number, h: number, maxWidth: number | null): { w: number; h: number } {
  if (!maxWidth || w <= maxWidth || w <= 0) return { w, h };
  return { w: maxWidth, h: Math.max(1, Math.round((h * maxWidth) / w)) };
}

export function encodeSnapshotReply(meta: Record<string, unknown>, image: Uint8Array = new Uint8Array(0)): Uint8Array<ArrayBuffer> {
  const m = new TextEncoder().encode(JSON.stringify(meta));
  const out = new Uint8Array(5 + m.length + image.length);
  out[0] = 9;
  new DataView(out.buffer).setUint32(1, m.length);
  out.set(m, 5);
  out.set(image, 5 + m.length);
  return out;
}

export interface SnapshotSource {
  canvas: HTMLCanvasElement;
  frameSeq(): number;
  frameAt(): number;
}

/** The answer to `req` from what the canvas shows now. */
export async function takeSnapshot(req: SnapshotRequest, src: SnapshotSource): Promise<Uint8Array<ArrayBuffer>> {
  const fail = (error: string) => encodeSnapshotReply({ id: req.id, error });
  if (src.frameSeq() === 0) return fail("no_picture");
  if (req.afterSeq !== null) {
    const until = performance.now() + req.waitMs;
    while (src.frameSeq() <= req.afterSeq) {
      if (performance.now() > until) return fail("no_newer_frame");
      await new Promise((r) => setTimeout(r, 15));
    }
  }
  const cv = src.canvas;
  const { w, h } = scaledSize(cv.width, cv.height, req.maxWidth);
  const frameSeq = src.frameSeq();
  const frameAt = src.frameAt();
  let from = cv;
  if (w !== cv.width || h !== cv.height) {
    from = document.createElement("canvas");
    from.width = w;
    from.height = h;
    from.getContext("2d")?.drawImage(cv, 0, 0, w, h);
  }
  const type = req.format === "jpeg" ? "image/jpeg" : "image/png";
  const blob = await new Promise<Blob | null>((res) => from.toBlob(res, type, req.format === "jpeg" ? 0.9 : undefined));
  if (!blob) return fail("encode_failed");
  return encodeSnapshotReply(
    { id: req.id, format: req.format, width: w, height: h, captured_at_ms: Date.now(), frame_at_ms: frameAt, frame_seq: frameSeq },
    new Uint8Array(await blob.arrayBuffer()),
  );
}
