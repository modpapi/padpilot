# Padpilot

**A console streaming host that agents and remote players can drive.**

Padpilot sits on a PC next to your console and keeps a Remote Play session running —
**unattended**, with no monitor and nobody at the PC. Then something else takes the pad:

- **an AI agent**, through a local HTTP API, a CLI or MCP: look at the screen, press buttons, run macros;
- **a person far away**, through **Parsec**: connect to the PC, plug in a controller, play.

It has its own Remote Play engine written in Rust (`crates/padpilot-rp`): discovery and wake, the session
handshake, Takion over UDP with ECDH/GKCrypt/GMAC, FEC, video and audio frames and controller input.
It works with PS5 consoles.

> Not affiliated with or endorsed by Sony Interactive Entertainment. "PS5" is used only to say which
> console this software works with; it is a trademark of its owner.

## For agents

```sh
padpilot status                       # engine, session, unattended, headless
padpilot play --headless              # stream without any window (needs ffmpeg once: padpilot headless install)
padpilot frame -o now.png             # look
padpilot press cross -n 2             # act
padpilot seq '[{"press":"down"},{"wait_ms":300},{"press":"cross"}]'
padpilot frame -o after.png           # look again
padpilot serve --unattended           # a headless host: API + unattended, no app window
```

MCP (Claude Code, Claude Desktop, …):

```json
{ "mcpServers": { "padpilot": { "command": "C:\\Users\\<you>\\AppData\\Local\\Padpilot\\padpilot.exe", "args": ["mcp"] } } }
```

HTTP: `127.0.0.1:19210/v1/*`, send `Authorization: Bearer <token>` (Agents & API screen, or `padpilot api`).
`GET /v1` lists every route. Frames: `GET /v1/frame?format=png|jpeg&max_width=&after=<frame_id>&json=1`;
`after` waits up to 1.5 s for a newer picture, so look → act → look never reads a stale one. Errors are
`{"error": "<code>", "message": "..."}`; decide by HTTP status, then code.

## What you get

| | |
|---|---|
| **Player** | A fullscreen window, hardware decoded (WebCodecs H.264/HEVC), Opus sound kept in sync with the picture, sign-in passcode prompt. F1 stats, F11 fullscreen, F10 the control window. |
| **Controllers** | Every controller the PC sees is passed to the console — including the virtual pad **Parsec** creates for whoever is connected — merged with the keyboard. |
| **Virtual display** | Drives the **Parsec Virtual Display** driver to make a monitor on a headless PC, sets its mode and puts the player on it. (Windows) |
| **Unattended mode** | Engine → display → stream → player, checked every 2 s and fixed when broken, with backoff that honours the console's "busy, retry in N s". Keeps the PC awake, starts at sign-in. (Windows) |
| **Headless** | No window or display at all: the live feed is decoded by ffmpeg and the newest picture is kept in memory for agents (~10 fps, ~100 ms to a new frame). |
| **Agent API / CLI / MCP** | Every action, `--json` output, stable error codes. The CLI works without the app (same API in-process). |
| **Daemon** | `padpilot serve [--unattended]` — API + unattended + headless with no app at all. |
| **Pairing** | On a console running an ELF loader, `padpilot pair` sends a small helper (`payload/padpilot-pair.c`) that turns Remote Play on and returns the PIN and account: nothing to type. A PIN from the console's Link Device screen works too. |
| **Payloads** | Send a local .elf/.bin, or one from the built-in library (downloaded from each project's latest GitHub release), to the console's ELF loader. |

## Install

Download the installer for your system from [Releases](../../releases):

| System | File | Notes |
|---|---|---|
| Windows 10/11 | `Padpilot_x.y.z_x64-setup.exe` | Full feature set. |
| Linux | `.deb` or `.AppImage` | Streaming and agents (Parsec cannot host on Linux); no virtual display or autostart yet. |
| macOS (Apple Silicon) | `.dmg` | Streaming, agents and Parsec; no virtual display or autostart yet. Unsigned: right-click › Open the first time. |

The `padpilot` CLI is installed with the app; standalone CLI archives are attached to each release too.

1. Open Padpilot, go to **Host setup**, enter your console's address and **Pair**.
2. On **Play**, choose the console and press **Play**.

### Host for Parsec (play from another computer)

1. Install **Parsec** on this PC. For a PC with no monitor, install its **Virtual Display** driver
   (or use a dummy HDMI plug).
2. **Host setup**: pick where the player goes (main monitor, a virtual display at the size you
   want, or a named monitor), turn on **Start at sign-in**, then **Unattended mode**.
3. Turn on Windows automatic sign-in so the PC comes back by itself after an update or a power cut.
4. From the other computer, connect with Parsec and plug in a controller there. Parsec presents it
   here as a virtual pad; Padpilot forwards it to the console. The keyboard works too.

Tips: a wired console streams more smoothly than one on Wi-Fi (Wi-Fi pauses cost whole frames). If
you also host with Sunshine/Moonlight, Parsec can keep capturing the audio device Sunshine switched to;
reconnect Parsec, or turn on "Play audio on host" in Moonlight.

## Build

```sh
cargo test --workspace             # engine, core, CLI, MCP
cd app && npm ci && npx vitest run && npx tauri build
```

Linux needs `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libudev-dev`.
Pushing a `v*` tag runs `.github/workflows/release.yml`, which builds every installer into a draft release.

Layout: `crates/padpilot-rp` (the Remote Play engine), `crates/padpilot-core` (config, events, engine
client + supervisor, unattended state machine, pad mapping, virtual displays, keep-awake, autostart,
agent API, headless viewer, daemon), `crates/padpilot-cli` (`padpilot`, MCP), `app/` (Tauri 2 + React +
shadcn/ui + Tailwind v4), `payload/` (the console-side pairing helper).

## Licence

The app is GPL-3.0-or-later; the Remote Play engine `crates/padpilot-rp` is AGPL-3.0-or-later (its protocol
behaviour follows chiaki-ng; `src/tables.rs` is playactor's ISC data, `src/testdata` chiaki-ng's FEC vectors).
`app/src/lib/sps.ts` is ported from PS5Upload (GPL-3.0-or-later). The Parsec VDD control codes follow
nomi-san/parsec-vdd (BSD). Headless mode runs an ffmpeg build as a separate process.
