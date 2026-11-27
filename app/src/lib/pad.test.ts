import { describe, expect, it } from "vitest";
import { IDLE, PadButton, keyboardPad, mergePads } from "./pad";

describe("pad", () => {
  it("merges: buttons OR, largest stick, largest trigger", () => {
    const m = mergePads([
      { ...IDLE, buttons: PadButton.CROSS, lx: 1000, l2: 10 },
      { ...IDLE, buttons: PadButton.R1, lx: -30000, l2: 200 },
    ]);
    expect(m.buttons).toBe(PadButton.CROSS | PadButton.R1);
    expect(m.lx).toBe(-30000);
    expect(m.l2).toBe(200);
  });
  it("maps held keys to a pad", () => {
    const p = keyboardPad(new Set(["Enter", "KeyW", "KeyD", "Digit3"]));
    expect(p.buttons).toBe(PadButton.CROSS);
    expect(p.ly).toBe(-32767);
    expect(p.lx).toBe(32767);
    expect(p.r2).toBe(255);
  });
  it("opposite keys cancel", () => {
    expect(keyboardPad(new Set(["KeyA", "KeyD"])).lx).toBe(0);
  });
});
