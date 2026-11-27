import { StrictMode, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { apiInfo, explain, get, post } from "./lib/api";
import { IDLE, keyboardPad, mergePads, type PadState } from "./lib/pad";
import { Player, type Phase } from "./lib/player";
import "./player.css";

const PHASE_TEXT: Record<Phase, string> = {
  connecting: "Connecting to the stream",
  starting: "The console is starting the stream",
  playing: "",
  reconnecting: "Connection dropped, rejoining",
  ended: "The stream ended",
  error: "The stream stopped",
};

function PlayerPage() {
  const canvas = useRef<HTMLCanvasElement>(null);
  const player = useRef<Player | null>(null);
  const [phase, setPhase] = useState<Phase | "idle">("idle");
  const [detail, setDetail] = useState("");
  const [overlay, setOverlay] = useState(false);
  const [stats, setStats] = useState(player.current?.stats);
  const [passcode, setPasscode] = useState(false);
  const [digits, setDigits] = useState("");
  const [cursorHidden, setCursorHidden] = useState(false);
  const hostPad = useRef<PadState>(IDLE);
  const held = useRef(new Set<string>());

  // Attach to whatever the engine streams; re-attach when a new session appears.
  useEffect(() => {
    let alive = true;
    let session: number | null = null;
    const check = async () => {
      if (!alive) return;
      try {
        const info = await apiInfo();
        const s = await get("/v1/status");
        const ses = s.session;
        const p = player.current;
        if (ses?.host && ses.session !== session) {
          p?.detach();
          session = ses.session;
          const np = new Player(canvas.current!, {
            engineUrl: info.engine,
            host: ses.host,
            width: s.stream.width,
            height: s.stream.height,
            fps: s.stream.fps,
            codec: s.stream.codec,
            onPhase: (ph, d) => {
              setPhase(ph);
              setDetail(d ?? "");
            },
            onPasscode: setPasscode,
          });
          player.current = np;
          np.start();
        } else if (!ses?.host && p) {
          p.detach();
          player.current = null;
          session = null;
          setPhase("idle");
        }
      } catch {
        /* the next check tries again */
      }
    };
    void check();
    const t = window.setInterval(check, 2000);
    return () => {
      alive = false;
      window.clearInterval(t);
      player.current?.detach();
    };
  }, []);

  // Controllers from the app (Parsec's virtual pads included) + this window's keyboard.
  useEffect(() => {
    const w = getCurrentWebviewWindow();
    const un = w.listen<PadState>("pad", (e) => {
      hostPad.current = e.payload;
    });
    let raf = 0;
    const tick = () => {
      player.current?.sendPad(mergePads([hostPad.current, keyboardPad(held.current)]));
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    // Hidden windows get no animation frames: keep the pad flowing anyway.
    const t = window.setInterval(() => player.current?.sendPad(mergePads([hostPad.current, keyboardPad(held.current)])), 16);
    return () => {
      cancelAnimationFrame(raf);
      window.clearInterval(t);
      void un.then((f) => f());
    };
  }, []);

  // Heartbeat to the app: unattended mode watches it.
  useEffect(() => {
    const t = window.setInterval(() => {
      const p = player.current;
      setStats(p ? { ...p.stats } : undefined);
      void invoke("player_state", { attached: !!p?.attached, stats: p?.stats ?? null }).catch(() => {});
    }, 1000);
    return () => window.clearInterval(t);
  }, []);

  // Keys: F1 stats, F11 fullscreen, F10 the main window; everything else plays.
  useEffect(() => {
    const w = getCurrentWebviewWindow();
    const down = (e: KeyboardEvent) => {
      if (passcode) return;
      if (e.code === "F1") {
        setOverlay((o) => !o);
      } else if (e.code === "F11") {
        void w.isFullscreen().then((f) => w.setFullscreen(!f));
      } else if (e.code === "F10") {
        void invoke("open_main");
      } else {
        held.current.add(e.code);
      }
      e.preventDefault();
    };
    const up = (e: KeyboardEvent) => {
      held.current.delete(e.code);
      e.preventDefault();
    };
    const blur = () => held.current.clear();
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", blur);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", blur);
    };
  }, [passcode]);

  // The mouse pointer hides while playing.
  useEffect(() => {
    let t = 0;
    const move = () => {
      setCursorHidden(false);
      window.clearTimeout(t);
      t = window.setTimeout(() => setCursorHidden(true), 2500);
    };
    window.addEventListener("mousemove", move);
    move();
    return () => window.removeEventListener("mousemove", move);
  }, []);

  const message = phase === "idle" ? "Nothing is streaming" : PHASE_TEXT[phase];

  return (
    <div className={`stage ${cursorHidden && phase === "playing" ? "no-cursor" : ""}`}>
      <canvas ref={canvas} className="picture" />
      {message && (
        <div className="notice" role="status">
          <p className="notice-title">{message}</p>
          {detail && <p className="notice-detail">{detail}</p>}
          {phase === "idle" && (
            <button className="notice-btn" onClick={() => post("/v1/play").catch((e) => setDetail(explain(e)))}>
              Start the stream
            </button>
          )}
          <p className="notice-keys">F10 opens the control window</p>
        </div>
      )}
      {passcode && (
        <form
          className="passcode"
          onSubmit={(e) => {
            e.preventDefault();
            player.current?.passcode(digits);
            setDigits("");
          }}
        >
          <label htmlFor="pc">The console asks for its sign-in passcode</label>
          <input id="pc" autoFocus inputMode="numeric" maxLength={4} value={digits} onChange={(e) => setDigits(e.target.value.replace(/\D/g, ""))} />
          <button type="submit" disabled={digits.length !== 4}>
            Send passcode
          </button>
        </form>
      )}
      {overlay && stats && (
        <dl className="hud">
          <dt>Picture</dt>
          <dd>
            {stats.width}×{stats.height} at {stats.fps} fps
          </dd>
          <dt>Data</dt>
          <dd>{stats.mbps} Mb/s</dd>
          <dt>Decoder</dt>
          <dd>
            {stats.codec} ({stats.hw}), queue {stats.decodeQueue}
          </dd>
          <dt>Loss</dt>
          <dd>{stats.lossPct.toFixed(1)}%</dd>
          <dt>Console round trip</dt>
          <dd>{stats.consoleRttMs === null ? "?" : `${Math.round(stats.consoleRttMs)} ms`}</dd>
          <dt>Sound buffer</dt>
          <dd>{stats.audioMs} ms</dd>
          <dt>Skipped to keyframe</dt>
          <dd>{stats.dropped}</dd>
        </dl>
      )}
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <PlayerPage />
  </StrictMode>,
);
