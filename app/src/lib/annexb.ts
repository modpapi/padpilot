// Annex B video (start-code framed NAL units) and the engine's audio header.

/** The NAL units in an Annex B buffer (without their start codes). */
export function nalUnits(b: Uint8Array): Uint8Array[] {
  const starts: number[] = [];
  for (let i = 0; i + 2 < b.length; i++) {
    if (b[i] === 0 && b[i + 1] === 0 && b[i + 2] === 1) {
      starts.push(i + 3);
      i += 2;
    }
  }
  const out: Uint8Array[] = [];
  for (let k = 0; k < starts.length; k++) {
    let end = k + 1 < starts.length ? starts[k + 1] - 3 : b.length;
    // A 4-byte start code leaves its leading zero on the unit before.
    if (k + 1 < starts.length && end > starts[k] && b[end - 1] === 0) end--;
    out.push(b.subarray(starts[k], end));
  }
  return out;
}

const h264Type = (u: Uint8Array) => u[0] & 0x1f;
const hevcType = (u: Uint8Array) => (u[0] >> 1) & 0x3f;

/** An access unit that starts a picture by itself (H.264 IDR, HEVC IRAP). */
export function isKeyframe(au: Uint8Array, hevc: boolean): boolean {
  for (const u of nalUnits(au)) {
    if (!u.length) continue;
    if (hevc) {
      const t = hevcType(u);
      if (t >= 16 && t <= 21) return true;
    } else if (h264Type(u) === 5) return true;
  }
  return false;
}

/** The codec header is HEVC (it starts with a VPS) rather than H.264. */
export function isHevcHeader(header: Uint8Array): boolean {
  const first = nalUnits(header).find((u) => u.length > 0);
  return !!first && hevcType(first) === 32;
}

/** `avc1.PPCCLL` from the SPS in an H.264 header. */
export function avcCodecString(header: Uint8Array): string {
  const sps = nalUnits(header).find((u) => u.length >= 4 && h264Type(u) === 7);
  if (!sps) return "avc1.640033";
  const hex = (v: number) => v.toString(16).padStart(2, "0");
  return `avc1.${hex(sps[1])}${hex(sps[2])}${hex(sps[3])}`;
}

/** HEVC Main 10 (profile_idc 2) rather than Main. */
export function isHevcMain10(header: Uint8Array): boolean {
  const sps = nalUnits(header).find((u) => u.length > 3 && hevcType(u) === 33);
  // 2-byte NAL header, then 1 byte (vps id, max sub layers, nesting), then profile space/tier/idc.
  return !!sps && (sps[3] & 0x1f) === 2;
}

export interface AudioHeader {
  channels: number;
  rate: number;
  frameSamples: number;
}

/** The engine's audio header: [channels][bits][u32 BE rate][u32 BE samples per frame]. */
export function parseAudioHeader(h: Uint8Array): AudioHeader {
  const dv = new DataView(h.buffer, h.byteOffset, h.byteLength);
  return { channels: h[0], rate: dv.getUint32(2), frameSamples: dv.getUint32(6) };
}
