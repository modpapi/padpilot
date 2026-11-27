import { describe, expect, it } from "vitest";
import { encodeSnapshotReply, parseSnapshotRequest, scaledSize } from "./snapshot";

describe("snapshot", () => {
  it("parses the engine's request", () => {
    expect(parseSnapshotRequest({ id: 3, format: "jpeg", max_width: 640, after_seq: 10, wait_ms: 9000 })).toEqual({ id: 3, format: "jpeg", maxWidth: 640, afterSeq: 10, waitMs: 1500 });
    expect(parseSnapshotRequest({ format: "png" })).toBeNull();
  });
  it("scales down only", () => {
    expect(scaledSize(1280, 720, 640)).toEqual({ w: 640, h: 360 });
    expect(scaledSize(1280, 720, 4000)).toEqual({ w: 1280, h: 720 });
  });
  it("encodes [9][u32 BE meta len][meta][image]", () => {
    const b = encodeSnapshotReply({ id: 1 }, new Uint8Array([7, 8]));
    expect(b[0]).toBe(9);
    const len = new DataView(b.buffer).getUint32(1);
    expect(new TextDecoder().decode(b.subarray(5, 5 + len))).toBe('{"id":1}');
    expect(Array.from(b.subarray(5 + len))).toEqual([7, 8]);
  });
});
