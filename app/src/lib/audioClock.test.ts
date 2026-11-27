import { describe, expect, it } from "vitest";
import { scheduleAudio, AUDIO_TARGET_S, AUDIO_CATCHUP_RATE } from "./audioClock";

const dur = 0.01; // one 10 ms Opus frame

describe("scheduleAudio", () => {
  it("starts (and restarts after an underrun) at the target lead", () => {
    expect(scheduleAudio(5, NaN, dur)).toEqual({ start: 5 + AUDIO_TARGET_S, rate: 1, next: 5 + AUDIO_TARGET_S + dur });
    expect(scheduleAudio(5, 4.9, dur)!.start).toBeCloseTo(5 + AUDIO_TARGET_S);
  });

  it("plays at normal speed near the target", () => {
    const s = scheduleAudio(5, 5.07, dur)!;
    expect(s.rate).toBe(1);
    expect(s.start).toBe(5.07);
    expect(s.next).toBeCloseTo(5.08);
  });

  it("speeds up a little when the queue grew, instead of keeping the delay", () => {
    const s = scheduleAudio(5, 5.2, dur)!;
    expect(s.rate).toBe(AUDIO_CATCHUP_RATE);
    expect(s.next).toBeCloseTo(5.2 + dur / AUDIO_CATCHUP_RATE);
  });

  it("drains a burst back to the target within a few seconds of steady audio", () => {
    // 250 ms queued after a stall + burst; audio keeps arriving in real time.
    let now = 0;
    let next = 0.25;
    for (let i = 0; i < 600; i++) {
      next = scheduleAudio(now, next, dur)!.next;
      now += dur;
    }
    expect(next - now).toBeLessThan(0.1);
  });

  it("drops a frame only when far too far ahead", () => {
    expect(scheduleAudio(5, 5.5, dur)).toBeNull();
  });
});
