import { describe, expect, it } from "vitest";
import { AudioOrder } from "./audioOrder";

const pkt = (idx: number, byte: number) => new Uint8Array([idx >> 8, idx & 0xff, byte]);
const bytes = (out: { data: Uint8Array }[]) => out.map((o) => o.data[0]);

describe("AudioOrder", () => {
  it("strips the index and passes frames in order", () => {
    const o = new AudioOrder();
    expect(bytes(o.push(pkt(10, 1)))).toEqual([1]);
    expect(bytes(o.push(pkt(11, 2)))).toEqual([2]);
    expect(o.push(pkt(11, 2)).length).toBe(0); // FEC copy
    expect(o.push(pkt(10, 1)).length).toBe(0); // older copy
  });
  it("holds a frame that came early until the gap fills", () => {
    const o = new AudioOrder();
    o.push(pkt(5, 5));
    expect(o.push(pkt(7, 7)).length).toBe(0);
    expect(bytes(o.push(pkt(6, 6)))).toEqual([6, 7]);
  });
  it("gives up on a frame that never comes", () => {
    const o = new AudioOrder(3);
    o.push(pkt(1, 1));
    o.push(pkt(3, 3));
    o.push(pkt(4, 4));
    o.push(pkt(5, 5));
    expect(bytes(o.push(pkt(6, 6)))).toEqual([3, 4, 5, 6]);
  });
  it("wraps at 65535", () => {
    const o = new AudioOrder();
    o.push(pkt(65535, 1));
    expect(bytes(o.push(pkt(0, 2)))).toEqual([2]);
  });
  it("ignores records too short to hold a frame", () => {
    expect(new AudioOrder().push(new Uint8Array([0, 1])).length).toBe(0);
  });
});
