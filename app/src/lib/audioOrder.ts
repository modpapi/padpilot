// Audio records are [u16 BE frame index][one Opus frame]. FEC sends each frame more than once and
// packets can come out of order: pass each frame once, in order, skipping one that never comes.

export interface AudioFrame {
  index: number;
  data: Uint8Array;
}

export class AudioOrder {
  private want = -1;
  private ahead = new Map<number, Uint8Array>();

  /** `hold`: frames kept waiting for a missing one before it is given up on. */
  constructor(private hold = 6) {}

  push(record: Uint8Array): AudioFrame[] {
    if (record.length < 3) return [];
    const idx = (record[0] << 8) | record[1];
    const data = record.subarray(2);
    if (this.want < 0) this.want = idx;
    const d = (idx - this.want) & 0xffff;
    if (d >= 0x8000) return []; // a copy of a frame already passed on
    if (d > 200) {
      // Far ahead (a long stall): start over from here.
      this.ahead.clear();
      this.want = idx;
    } else if (d > 0) {
      if (!this.ahead.has(idx)) this.ahead.set(idx, data.slice());
      if (this.ahead.size <= this.hold) return [];
      // The missing frame is not coming: go on from the oldest one held.
      let oldest = -1;
      let best = 0x10000;
      for (const k of this.ahead.keys()) {
        const dk = (k - this.want) & 0xffff;
        if (dk < best) {
          best = dk;
          oldest = k;
        }
      }
      this.want = oldest;
      return this.drain();
    }
    const out: AudioFrame[] = [{ index: this.want, data }];
    this.want = (this.want + 1) & 0xffff;
    return out.concat(this.drain());
  }

  private drain(): AudioFrame[] {
    const out: AudioFrame[] = [];
    for (;;) {
      const next = this.ahead.get(this.want);
      if (!next) return out;
      this.ahead.delete(this.want);
      out.push({ index: this.want, data: next });
      this.want = (this.want + 1) & 0xffff;
    }
  }

  reset(): void {
    this.want = -1;
    this.ahead.clear();
  }
}
