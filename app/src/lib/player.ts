// The stream from the engine's /api/ps5/rp/ws, decoded with WebCodecs, onto a canvas, with sound.
//
// Records in: [kind][payload]. 0 video header (Annex B parameter sets), 1 access unit,
// 7 access unit after a u64 BE engine time, 3 audio header, 4 Opus packet, 6 haptics.
// JSON lines in: {stage: …}. Out: the start/attach message, {pad}, {keyframe}, {passcode}.

import { avcCodecString, isHevcHeader, isHevcMain10, isKeyframe, parseAudioHeader } from "./annexb";
import type { PadState } from "./pad";
import { parseSnapshotRequest, takeSnapshot } from "./snapshot";
import { AudioOrder } from "./audioOrder";
import { scheduleAudio } from "./audioClock";
import { spsVisibleRect, visibleFix, type VisibleRect } from "./sps";

export type Phase = "connecting" | "starting" | "playing" | "reconnecting" | "ended" | "error";

export interface PlayerStats {
  fps: number;
  mbps: number;
  decodeQueue: number;
  width: number;
  height: number;
  codec: string;
  hw: string;
  dropped: number;
  audioMs: number;
  audioFrames: number;
  audioPackets: number;
  audioState: string;
  audioError: string;
  visibleFixed: boolean;
  lossPct: number;
  consoleRttMs: number | null;
}

export interface PlayerOptions {
  engineUrl: string;
  host: string;
  width: number;
  height: number;
  fps: number;
  codec: string;
  onPhase: (p: Phase, detail?: string) => void;
  onPasscode: (asked: boolean) => void;
}

const BACKLOG = 3;

function concat(a: Uint8Array, b: Uint8Array): Uint8Array {
  const out = new Uint8Array(a.length + b.length);
  out.set(a);
  out.set(b, a.length);
  return out;
}

export class Player {
  private ws: WebSocket | null = null;
  private video: VideoDecoder | null = null;
  private header: Uint8Array | null = null;
  private hevc = false;
  private spsRect: VisibleRect | null = null;
  private sawKey = false;
  private ts = 0;
  private ctx: CanvasRenderingContext2D;
  private audioCtx: AudioContext | null = null;
  private audio: AudioDecoder | null = null;
  private audioNext = 0;
  private audioTs = 0;
  private audioHeader: Uint8Array | null = null;
  private audioFailures = 0;
  private audioOrder = new AudioOrder();
  private audioFrameUs = 10000;
  private lastPad = "";
  private stopping = false;
  private retry = 0;
  private reconnectTimer = 0;
  // Stats over the last second.
  private frames = 0;
  private bytes = 0;
  private statWindow = performance.now();
  private lastFrameAt = 0;
  private frameSeq = 0;
  private frameWall = 0;
  stats: PlayerStats = { fps: 0, mbps: 0, decodeQueue: 0, width: 0, height: 0, codec: "", hw: "", dropped: 0, audioMs: 0, audioFrames: 0, audioPackets: 0, audioState: "none", audioError: "", visibleFixed: false, lossPct: 0, consoleRttMs: null };
  phase: Phase = "connecting";

  constructor(private canvas: HTMLCanvasElement, private o: PlayerOptions) {
    this.ctx = canvas.getContext("2d", { alpha: false, desynchronized: true })!;
  }

  /** Attach to the session the engine runs for `host`. */
  start(): void {
    this.stopping = false;
    this.connect();
  }

  /** Leave the stream (the session goes on in the engine). */
  detach(): void {
    this.stopping = true;
    window.clearTimeout(this.reconnectTimer);
    this.ws?.close();
    this.ws = null;
    this.resetMedia();
  }

  /** A picture came within the last 3 s on an open socket. */
  get attached(): boolean {
    return !!this.ws && this.ws.readyState === WebSocket.OPEN && performance.now() - this.lastFrameAt < 3000;
  }

  sendPad(p: PadState): void {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    const s = JSON.stringify(p);
    if (s === this.lastPad) return;
    this.lastPad = s;
    ws.send(JSON.stringify({ pad: p }));
  }

  passcode(digits: string): void {
    this.ws?.send(JSON.stringify({ passcode: digits }));
  }

  private setPhase(p: Phase, detail?: string): void {
    this.phase = p;
    this.o.onPhase(p, detail);
  }

  private connect(): void {
    const ws = new WebSocket(this.o.engineUrl.replace(/^http/, "ws") + "/api/ps5/rp/ws");
    ws.binaryType = "arraybuffer";
    this.ws = ws;
    this.lastPad = "";
    this.setPhase(this.retry ? "reconnecting" : "connecting");
    ws.onopen = () => {
      ws.send(
        JSON.stringify({
          host: this.o.host,
          regist_key: "",
          rp_key: "",
          width: this.o.width,
          height: this.o.height,
          fps: this.o.fps,
          codec: this.o.codec,
          keep_alive_s: 600,
          attach_only: true,
          low_latency: true,
          timing: true,
        }),
      );
    };
    ws.onmessage = (m) => {
      if (ws !== this.ws) return;
      if (typeof m.data === "string") return this.onStatus(m.data);
      const b = new Uint8Array(m.data as ArrayBuffer);
      const kind = b[0];
      if (kind === 0) this.onHeader(b.subarray(1).slice());
      else if (kind === 1) this.onAccessUnit(b.subarray(1));
      else if (kind === 7 && b.length > 9) this.onAccessUnit(b.subarray(9));
      else if (kind === 3) this.onAudioHeader(b.subarray(1));
      else if (kind === 4) this.onAudioPacket(b.subarray(1));
    };
    ws.onclose = () => {
      if (ws !== this.ws) return;
      this.ws = null;
      if (this.stopping || this.phase === "ended") return;
      const waits = [500, 1000, 2000, 5000];
      this.setPhase("reconnecting");
      this.reconnectTimer = window.setTimeout(() => {
        this.resetMedia();
        this.connect();
      }, waits[Math.min(this.retry++, waits.length - 1)]);
    };
  }

  private onStatus(text: string): void {
    let s: any;
    try {
      s = JSON.parse(text);
    } catch {
      return;
    }
    if (s && s.snapshot !== undefined) {
      void this.answerSnapshot(s.snapshot);
      return;
    }
    switch (s.stage) {
      case "waking":
      case "nonce":
      case "session":
      case "takion":
      case "bang":
      case "streaminfo":
        this.setPhase("starting", s.stage);
        break;
      case "first_frame":
        this.setPhase("playing");
        break;
      case "passcode":
        this.o.onPasscode(true);
        break;
      case "stats": {
        const st = s.stats ?? {};
        const units = Number(st.units) || 0;
        this.stats.lossPct = units ? ((Number(st.units_lost) || 0) * 100) / units : 0;
        this.stats.consoleRttMs = typeof st.console_rtt_ms === "number" ? st.console_rtt_ms : null;
        this.o.onPasscode(false);
        break;
      }
      case "moved":
        // Another page took the stream.
        this.stopping = true;
        this.setPhase("ended", "another window took the stream");
        break;
      case "ended":
        this.setPhase("ended", typeof s.reason === "string" ? s.reason : "");
        break;
      case "error":
        this.setPhase("error", `${s.code ?? "error"}${s.error ? `: ${s.error}` : ""}`);
        break;
    }
  }

  private async answerSnapshot(v: unknown): Promise<void> {
    const req = parseSnapshotRequest(v);
    const ws = this.ws;
    if (!req || !ws) return;
    const reply = await takeSnapshot(req, { canvas: this.canvas, frameSeq: () => this.frameSeq, frameAt: () => this.frameWall });
    if (ws === this.ws && ws.readyState === WebSocket.OPEN) ws.send(reply);
  }

  private keyframe(): void {
    if (this.ws?.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify({ keyframe: true }));
  }

  private onHeader(h: Uint8Array): void {
    const same = this.header && this.header.length === h.length && this.header.every((v, i) => v === h[i]);
    this.header = h;
    if (same && this.video) return;
    this.hevc = isHevcHeader(h);
    this.spsRect = spsVisibleRect(h, this.hevc);
    void this.openVideo();
  }

  private async openVideo(): Promise<void> {
    try {
      this.video?.close();
    } catch {
      /* already closed */
    }
    this.sawKey = false;
    const header = this.header!;
    const codecs = this.hevc
      ? isHevcMain10(header)
        ? ["hev1.2.4.L153.B0", "hvc1.2.4.L153.B0"]
        : ["hev1.1.6.L153.B0", "hvc1.1.6.L153.B0", "hev1.1.6.L120.90"]
      : [avcCodecString(header), "avc1.640033"];
    const dec = new VideoDecoder({
      output: (f) => this.draw(f),
      error: (e) => {
        if (dec !== this.video) return;
        console.warn("decoder error", e);
        this.video = null;
        if (this.header) void this.openVideo();
        this.keyframe();
      },
    });
    this.video = dec;
    for (const hw of ["prefer-hardware", "no-preference"] as const) {
      for (const codec of codecs) {
        const cfg: VideoDecoderConfig = { codec, hardwareAcceleration: hw, optimizeForLatency: true };
        try {
          if (!(await VideoDecoder.isConfigSupported(cfg)).supported) continue;
        } catch {
          continue;
        }
        if (dec !== this.video) return;
        dec.configure(cfg);
        this.stats.codec = codec;
        this.stats.hw = hw === "prefer-hardware" ? "hardware" : "default";
        this.keyframe();
        return;
      }
    }
    this.setPhase("error", "this PC cannot decode the stream's codec; try h264 in Setup");
  }

  private onAccessUnit(au: Uint8Array): void {
    this.bytes += au.length;
    const v = this.video;
    if (!v || v.state !== "configured" || !this.header) return;
    const key = isKeyframe(au, this.hevc);
    if (!key && v.decodeQueueSize > BACKLOG) {
      // Behind: old pictures are no use to a player. Skip to the next keyframe.
      this.sawKey = false;
      this.stats.dropped++;
      this.keyframe();
    }
    if (!this.sawKey && !key) return;
    this.sawKey = true;
    this.ts += 16667;
    try {
      v.decode(new EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: this.ts, data: key ? concat(this.header, au) : au }));
    } catch (e) {
      console.warn("decode", e);
      this.sawKey = false;
      this.keyframe();
    }
  }

  private draw(frame: VideoFrame): void {
    // WebView2's hardware HEVC decoder can report a visibleRect smaller than the picture
    // (1920x1080 as 1280x720): rebuild the frame with the SPS's own (see sps.ts).
    let f = frame;
    const fix = visibleFix(frame, this.spsRect);
    if (fix) {
      try {
        f = new VideoFrame(frame, { visibleRect: { x: fix.x, y: fix.y, width: fix.w, height: fix.h }, displayWidth: fix.w, displayHeight: fix.h });
        frame.close();
        this.stats.visibleFixed = true;
      } catch {
        f = frame;
      }
    }
    const w = f.displayWidth;
    const h = f.displayHeight;
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
    this.ctx.drawImage(f, 0, 0, w, h);
    f.close();
    this.frames++;
    this.lastFrameAt = performance.now();
    this.frameSeq++;
    this.frameWall = Date.now();
    if (this.phase !== "playing") this.setPhase("playing");
    this.retry = 0;
    const now = performance.now();
    if (now - this.statWindow >= 1000) {
      const s = (now - this.statWindow) / 1000;
      this.stats.fps = Math.round(this.frames / s);
      this.stats.mbps = Math.round(((this.bytes * 8) / s / 1e6) * 10) / 10;
      this.stats.decodeQueue = this.video?.decodeQueueSize ?? 0;
      this.stats.width = w;
      this.stats.height = h;
      this.stats.audioMs = this.audioCtx && Number.isFinite(this.audioNext) && this.audioNext > 0 ? Math.max(0, Math.round((this.audioNext - this.audioCtx.currentTime) * 1000)) : 0;
      this.frames = 0;
      this.bytes = 0;
      this.statWindow = now;
    }
  }

  private onAudioHeader(h: Uint8Array): void {
    this.audioHeader = h.slice();
    const a = parseAudioHeader(h);
    this.audioFrameUs = a.rate ? (a.frameSamples / a.rate) * 1e6 : 10000;
    this.audioOrder.reset();
    try {
      this.audio?.close();
    } catch {
      /* closed */
    }
    this.audioCtx ??= new AudioContext({ latencyHint: "interactive", sampleRate: a.rate });
    void this.audioCtx.resume();
    const actx = this.audioCtx;
    const dec: AudioDecoder = new AudioDecoder({
      output: (d) => {
        this.stats.audioFrames++;
        this.audioFailures = 0;
        try {
        const n = d.numberOfFrames;
        // Read before close(): a closed AudioData reports 0 for everything.
        const rate = d.sampleRate;
        const buf = actx.createBuffer(d.numberOfChannels, n, rate);
        for (let c = 0; c < d.numberOfChannels; c++) {
          const plane = new Float32Array(n);
          d.copyTo(plane, { planeIndex: c, format: "f32-planar" });
          buf.copyToChannel(plane, c);
        }
        d.close();
        const slot = scheduleAudio(actx.currentTime, this.audioNext, n / rate);
        if (!slot) return; // far too far ahead: drop rather than lag
        const src = actx.createBufferSource();
        src.buffer = buf;
        src.playbackRate.value = slot.rate;
        src.connect(actx.destination);
        src.start(slot.start);
        this.audioNext = slot.next;
        } catch (e) {
          this.stats.audioError = "play: " + String(e);
        }
      },
      error: (e) => {
        this.stats.audioError = String(e);
        // One bad packet closes a WebCodecs decoder: a new one for the same stream, unless they
        // keep failing with nothing decoded in between.
        if (dec === this.audio && this.audioHeader && ++this.audioFailures <= 5) this.onAudioHeader(this.audioHeader);
      },
    });
    this.audio = dec;
    try {
      this.audio.configure({ codec: "opus", sampleRate: a.rate, numberOfChannels: a.channels });
    } catch (e) {
      this.stats.audioError = `configure: ${String(e)}`;
      this.audio = null;
    }
  }

  private onAudioPacket(p: Uint8Array): void {
    this.stats.audioPackets++;
    const a = this.audio;
    this.stats.audioState = `${a ? a.state : "none"}/${this.audioCtx?.state ?? "no-ctx"}`;
    if (!a || a.state !== "configured") return;
    for (const f of this.audioOrder.push(p)) {
      this.audioTs += this.audioFrameUs;
      try {
        a.decode(new EncodedAudioChunk({ type: "key", timestamp: Math.round(this.audioTs), data: f.data }));
      } catch (e) {
        this.stats.audioError = "decode: " + String(e);
      }
    }
  }

  private resetMedia(): void {
    try {
      this.video?.close();
    } catch {
      /* closed */
    }
    try {
      this.audio?.close();
    } catch {
      /* closed */
    }
    this.video = null;
    this.audio = null;
    this.header = null;
    this.sawKey = false;
  }
}
