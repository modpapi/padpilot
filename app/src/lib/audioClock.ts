/**
 * When each decoded audio frame plays. Video is drawn the moment it arrives, so every
 * millisecond of queued audio is that much lip-sync delay. Network stalls followed by a
 * burst used to push the play point later for good (up to a 250 ms cap, then dropped
 * packets); here a grown queue is played back slightly faster until it is at the target.
 */

/** Queued audio we aim for: enough to ride out normal jitter. */
export const AUDIO_TARGET_S = 0.06;
/** Above this much queued audio, catch up. */
export const AUDIO_CATCHUP_ABOVE_S = 0.09;
/** Catch-up speed: 4 % faster is hard to hear and drains 100 ms in about 2.5 s. */
export const AUDIO_CATCHUP_RATE = 1.04;
/** Past this, drop the frame: something stalled for a long time. */
export const AUDIO_MAX_S = 0.3;

export interface AudioSlot {
  /** AudioContext time to start the frame. */
  start: number;
  /** Playback rate for the frame's buffer source. */
  rate: number;
  /** Where the following frame starts. */
  next: number;
}

/** `now`: AudioContext time; `next`: where the previous frame ended; `dur`: this frame's length (s). Null: drop it. */
export function scheduleAudio(now: number, next: number, dur: number): AudioSlot | null {
  const start = !Number.isFinite(next) || next < now + 0.01 ? now + AUDIO_TARGET_S : next;
  const lead = start - now;
  if (lead > AUDIO_MAX_S) return null;
  const rate = lead > AUDIO_CATCHUP_ABOVE_S ? AUDIO_CATCHUP_RATE : 1;
  return { start, rate, next: start + dur / rate };
}
