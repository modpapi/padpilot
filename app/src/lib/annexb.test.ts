import { describe, expect, it } from "vitest";
import { avcCodecString, isHevcHeader, isKeyframe, nalUnits, parseAudioHeader } from "./annexb";

const sc = [0, 0, 0, 1];
describe("annexb", () => {
  it("splits NAL units on 3- and 4-byte start codes", () => {
    const b = new Uint8Array([...sc, 0x67, 1, 2, 0, 0, 1, 0x68, 3, ...sc, 0x65, 9]);
    const n = nalUnits(b);
    expect(n.map((u) => u[0])).toEqual([0x67, 0x68, 0x65]);
    expect(Array.from(n[0])).toEqual([0x67, 1, 2]);
  });
  it("finds H.264 IDR and HEVC IRAP keyframes", () => {
    expect(isKeyframe(new Uint8Array([...sc, 0x65, 0]), false)).toBe(true);
    expect(isKeyframe(new Uint8Array([...sc, 0x41, 0]), false)).toBe(false);
    // HEVC IDR_W_RADL = 19 -> header byte 19<<1 = 0x26
    expect(isKeyframe(new Uint8Array([...sc, 0x26, 1, 0]), true)).toBe(true);
    // HEVC TRAIL_R = 1 -> 0x02
    expect(isKeyframe(new Uint8Array([...sc, 0x02, 1, 0]), true)).toBe(false);
  });
  it("tells HEVC headers (VPS first) from H.264 (SPS first)", () => {
    expect(isHevcHeader(new Uint8Array([...sc, 0x40, 1, 0]))).toBe(true);
    expect(isHevcHeader(new Uint8Array([...sc, 0x67, 0x64, 0, 0x28]))).toBe(false);
  });
  it("builds the avc1 codec string from the SPS", () => {
    expect(avcCodecString(new Uint8Array([...sc, 0x67, 0x64, 0x00, 0x28, 0xac]))).toBe("avc1.640028");
  });
  it("reads the audio header", () => {
    const h = new Uint8Array([2, 16, 0, 0, 0xbb, 0x80, 0, 0, 0x01, 0xe0]);
    expect(parseAudioHeader(h)).toEqual({ channels: 2, rate: 48000, frameSamples: 480 });
  });
});
