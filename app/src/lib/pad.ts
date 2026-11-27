// The PS5 pad state, as the engine takes it: sticks i16 (down/right positive), triggers 0-255.

export const PadButton = {
  CROSS: 1, CIRCLE: 2, SQUARE: 4, TRIANGLE: 8,
  LEFT: 16, RIGHT: 32, UP: 64, DOWN: 128,
  L1: 256, R1: 512, L3: 1024, R3: 2048,
  OPTIONS: 4096, SHARE: 8192, TOUCHPAD: 16384, PS: 32768,
} as const;

export interface PadState {
  buttons: number;
  l2: number;
  r2: number;
  lx: number;
  ly: number;
  rx: number;
  ry: number;
}

export const IDLE: PadState = { buttons: 0, l2: 0, r2: 0, lx: 0, ly: 0, rx: 0, ry: 0 };

const bigger = (a: number, b: number) => (Math.abs(b) > Math.abs(a) ? b : a);

/** Several controllers as one. */
export function mergePads(pads: PadState[]): PadState {
  return pads.reduce(
    (m, p) => ({
      buttons: m.buttons | p.buttons,
      l2: Math.max(m.l2, p.l2),
      r2: Math.max(m.r2, p.r2),
      lx: bigger(m.lx, p.lx),
      ly: bigger(m.ly, p.ly),
      rx: bigger(m.rx, p.rx),
      ry: bigger(m.ry, p.ry),
    }),
    { ...IDLE },
  );
}

type KeyAction = { button: number } | { stick: "lx" | "ly" | "rx" | "ry"; dir: -1 | 1 } | { trigger: "l2" | "r2" };

/** The keyboard map (KeyboardEvent.code → action), the same as PS5Upload's default. */
export const KEYMAP: Record<string, KeyAction> = {
  ArrowUp: { button: PadButton.UP }, ArrowDown: { button: PadButton.DOWN },
  ArrowLeft: { button: PadButton.LEFT }, ArrowRight: { button: PadButton.RIGHT },
  Enter: { button: PadButton.CROSS }, Space: { button: PadButton.CROSS },
  Backspace: { button: PadButton.CIRCLE },
  KeyQ: { button: PadButton.SQUARE }, KeyE: { button: PadButton.TRIANGLE },
  KeyZ: { button: PadButton.L1 }, KeyC: { button: PadButton.R1 },
  Digit1: { trigger: "l2" }, Digit3: { trigger: "r2" },
  KeyF: { button: PadButton.L3 }, KeyG: { button: PadButton.R3 },
  Tab: { button: PadButton.OPTIONS }, Backquote: { button: PadButton.SHARE },
  KeyH: { button: PadButton.PS }, KeyT: { button: PadButton.TOUCHPAD },
  KeyW: { stick: "ly", dir: -1 }, KeyS: { stick: "ly", dir: 1 },
  KeyA: { stick: "lx", dir: -1 }, KeyD: { stick: "lx", dir: 1 },
  KeyI: { stick: "ry", dir: -1 }, KeyK: { stick: "ry", dir: 1 },
  KeyJ: { stick: "rx", dir: -1 }, KeyL: { stick: "rx", dir: 1 },
};

/** The pad the held keys make. */
export function keyboardPad(held: Set<string>): PadState {
  const p = { ...IDLE };
  for (const code of held) {
    const a = KEYMAP[code];
    if (!a) continue;
    if ("button" in a) p.buttons |= a.button;
    else if ("trigger" in a) p[a.trigger] = 255;
    else p[a.stick] += a.dir * 32767;
  }
  for (const k of ["lx", "ly", "rx", "ry"] as const) p[k] = Math.max(-32767, Math.min(32767, p[k]));
  return p;
}
