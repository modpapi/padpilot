import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { spsVisibleRect, visibleFix } from "./sps";

const fixture = (name: string) => new Uint8Array(readFileSync(`src/lib/__fixtures__/${name}`));

describe("spsVisibleRect", () => {
  it("reads 1080p H.264 coded 1920x1088 as 1920x1080", () => {
    expect(spsVisibleRect(fixture("h264_1920x1080.h264"), false)).toEqual({ x: 0, y: 0, w: 1920, h: 1080 });
  });
  it("reads 720p H.264", () => {
    expect(spsVisibleRect(fixture("h264_1280x720.h264"), false)).toEqual({ x: 0, y: 0, w: 1280, h: 720 });
  });
  it("reads 1080p HEVC", () => {
    expect(spsVisibleRect(fixture("hevc_1920x1080.hevc"), true)).toEqual({ x: 0, y: 0, w: 1920, h: 1080 });
  });
  it("is null without an SPS", () => {
    expect(spsVisibleRect(new Uint8Array([0, 0, 1, 0x65, 1, 2]), false)).toBeNull();
  });
});

describe("visibleFix", () => {
  const sps = { x: 0, y: 0, w: 1920, h: 1080 };
  const frame = (w: number, h: number) => ({ codedWidth: 1920, codedHeight: 1088, visibleRect: { width: w, height: h } });
  it("rebuilds WebView2's too-small HEVC frame (1920x1080 reported as 1280x720)", () => {
    expect(visibleFix(frame(1280, 720), sps)).toEqual(sps);
  });
  it("leaves a correct frame alone and never reaches past the coded size", () => {
    expect(visibleFix(frame(1920, 1080), sps)).toBeNull();
    expect(visibleFix({ codedWidth: 1280, codedHeight: 720, visibleRect: { width: 640, height: 360 } }, sps)).toBeNull();
  });
});
