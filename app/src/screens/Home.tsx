import { useEffect, useState } from "react";
import { toast } from "sonner";
import { CircleStop, Loader2, Play, Tv } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { LivePreview } from "@/components/live-preview";
import { Tile } from "@/components/tile";
import type { Tone } from "@/components/status-dot";
import { cn } from "@/lib/utils";
import { explain, get, patch, post } from "@/lib/api";
import { ago, describe, type StatusHook } from "@/lib/useStatus";
import type { ScreenId } from "@/main";

interface Step {
  name: string;
  tone: Tone;
  says: string;
}

/** The chain unattended mode brings up, in its order. */
function chain(st: StatusHook, displays: any): Step[] {
  const s = st.status;
  const c = st.config;
  const u = s?.app?.unattended;
  const failedAt: string | undefined = u?.stage === "backoff" ? u?.failed_at : undefined;
  const working = (stage: string) => !!u?.enabled && u?.stage === stage;
  const step = (name: string, ok: boolean, stage: string, okSays: string, offSays: string): Step => ({
    name,
    tone: failedAt === stage ? "bad" : ok ? "ok" : working(stage) ? "busy" : "idle",
    says: failedAt === stage ? u?.last_error?.message ?? "Failed" : ok ? okSays : working(stage) ? "Working on it…" : offSays,
  });
  const headless = !!c?.headless;
  const ds: any[] = displays?.displays ?? [];
  const vd = ds.find((d) => d.virtual_vdd);
  const shown = vd ?? ds.find((d) => d.primary);
  const session = s?.session;
  const streaming = !!session?.host;
  const h = s?.headless;
  const viewing = headless ? !!h?.running && (h?.age_ms ?? 1e9) < 5000 : !!s?.app?.player?.attached;
  return [
    step("Engine", !!s?.engine?.up, "ensure_engine", `Version ${s?.engine?.version ?? "?"}`, "Not running"),
    headless
      ? { name: "Display", tone: "ok", says: "Not needed when headless" }
      : step("Display", ds.length > 0, "ensure_display", shown ? `${vd ? "Virtual" : "Monitor"}, ${shown.width}×${shown.height}` : "", "No display"),
    step("Stream", streaming, "starting", streaming ? `${session.video?.width ?? "?"}×${session.video?.height ?? "?"} from the PS5` : "", c?.console ? "Not streaming" : "Choose a console"),
    step(headless ? "Viewer" : "Player", viewing, "ensure_player", headless ? `${h?.width ?? 0}×${h?.height ?? 0} at ${h?.fps ?? 0} fps for agents` : "Showing the picture", streaming ? "Not showing" : "Waiting for the stream"),
  ];
}

const DOT: Record<Tone, string> = {
  ok: "bg-success",
  warn: "bg-warning",
  bad: "bg-destructive",
  busy: "bg-primary animate-pulse motion-reduce:animate-none",
  live: "bg-brand-2",
  idle: "bg-transparent ring-2 ring-inset ring-muted-foreground/50",
};

/** Engine → display → stream → player as one line: a wire lights up once both of its ends are up. */
function SignalPath({ steps }: { steps: Step[] }) {
  return (
    <ol aria-label="Host status" className="grid grid-cols-4 gap-x-4 max-[620px]:grid-cols-2 max-[620px]:gap-y-4">
      {steps.map((p, i) => {
        const next = steps[i + 1];
        return (
          <li key={p.name} className="min-w-0">
            <div className="flex h-3 items-center gap-4">
              <span className={cn("size-3 shrink-0 rounded-full", DOT[p.tone])} aria-hidden />
              {next && <span className={cn("h-0.5 flex-1 rounded-full transition-colors max-[620px]:hidden", p.tone === "ok" && next.tone === "ok" ? "bg-success" : "bg-border")} aria-hidden />}
            </div>
            <div className="mt-3 font-medium">{p.name}</div>
            <div className={cn("line-clamp-2 break-words pr-2 text-sm leading-snug", p.tone === "bad" ? "text-destructive" : "text-muted-foreground")}>{p.says}</div>
          </li>
        );
      })}
    </ol>
  );
}

/** The empty stage: one button that starts the stream. */
function IdleStage({ waking, canPlay, onPlay, hint }: { waking: boolean; canPlay: boolean; onPlay: () => void; hint: string }) {
  return (
    <div className="flex size-full flex-col items-center justify-center gap-4">
      <button
        onClick={onPlay}
        disabled={!canPlay || waking}
        aria-label="Play"
        className="flex size-[72px] items-center justify-center rounded-full bg-primary text-primary-foreground transition-[background-color,scale] duration-150 hover:bg-primary/90 active:scale-95 disabled:pointer-events-none disabled:opacity-40 motion-reduce:transition-none"
      >
        {waking ? <Loader2 className="size-7 animate-spin" /> : <Play className="ml-1 size-7 fill-current" />}
      </button>
      <p className="text-white/70">{hint}</p>
    </div>
  );
}

export function Home({ st, go }: { st: StatusHook; go: (s: ScreenId) => void }) {
  const [displays, setDisplays] = useState<any>(null);
  const [consoles, setConsoles] = useState<any[]>([]);
  const [busy, setBusy] = useState("");
  const [allEvents, setAllEvents] = useState(false);

  useEffect(() => {
    const load = () => get("/v1/displays").then(setDisplays).catch(() => {});
    load();
    const t = window.setInterval(load, 5000);
    get("/v1/consoles")
      .then((v) => setConsoles(v.consoles ?? []))
      .catch(() => {});
    return () => window.clearInterval(t);
  }, []);

  const s = st.status;
  const c = st.config;
  const u = s?.app?.unattended;
  const streaming = !!s?.session?.host;
  const headless = !!c?.headless;
  const waking = busy === "play";
  const steps = chain(st, displays);
  const ps = s?.app?.player?.stats;
  const hs = s?.headless;
  const consoleName: string | undefined = consoles.find((k) => k.host === c?.console)?.name ?? c?.console;

  const act = async (label: string, f: () => Promise<unknown>, done?: string) => {
    setBusy(label);
    try {
      await f();
      if (done) toast.success(done);
      await st.refresh();
    } catch (e) {
      toast.error(explain(e));
    } finally {
      setBusy("");
    }
  };
  const play = () => act("play", () => post("/v1/play", {}), "Streaming");
  const stop = () =>
    act(
      "stop",
      async () => {
        if (u?.enabled) await post("/v1/unattended", { on: false });
        await post("/v1/stop");
      },
      u?.enabled ? "Stream stopped and unattended mode turned off" : "Stream stopped",
    );

  const title = streaming ? "Streaming" : waking ? "Waking the console" : u?.enabled ? "Bringing the stream up" : "Ready to play";
  const detail = streaming
    ? `${consoleName ?? s.session.host}, ${s.session.video?.width ?? "?"}×${s.session.video?.height ?? "?"}${u?.enabled ? ". Unattended mode keeps it up." : ""}`
    : !c?.console
      ? "Choose your PS5 to start."
      : u?.enabled
        ? "Unattended mode starts each step by itself and fixes it when it drops."
        : `${consoleName} is one press away, from here or from an agent.`;

  const rtt = ps?.consoleRttMs ?? s?.session?.stats?.console_rtt_ms;
  const stats: [string, unknown][] = [
    ["fps", headless ? hs?.fps : ps?.fps],
    ["Mb/s", headless ? null : ps?.mbps],
    ["ms to PS5", rtt != null ? Math.round(rtt) : null],
    ["% loss", ps?.lossPct != null ? ps.lossPct.toFixed(1) : null],
  ];
  const events = allEvents ? st.events.slice(0, 60) : st.events.slice(0, 4);

  return (
    <div className="grid grid-cols-12 gap-4">
      <Tile className="col-span-8 max-[900px]:col-span-12">
        <LivePreview active={streaming} idle={<IdleStage waking={waking} canPlay={!!c?.console && !busy} onPlay={play} hint={c?.console ? (waking ? "Waking the console…" : `Play on ${consoleName}`) : "Choose your PS5 first"} />}>
          {streaming && (
            <dl className="absolute inset-x-0 bottom-0 flex flex-wrap gap-x-6 gap-y-1 bg-gradient-to-t from-black/80 to-transparent px-4 pb-3 pt-10 text-white">
              {stats
                .filter(([, v]) => v != null)
                .map(([k, v]) => (
                  <div key={k} className="flex items-baseline gap-2">
                    <dd className="text-lg font-semibold tabular-nums">{String(v)}</dd>
                    <dt className="label-caps text-white/70">{k}</dt>
                  </div>
                ))}
            </dl>
          )}
        </LivePreview>

        <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-4">
          <div className="min-w-0 flex-1 basis-64">
            <h1 className="text-2xl font-semibold leading-tight tracking-tight">{title}</h1>
            <p className="mt-1 break-words text-muted-foreground">{detail}</p>
          </div>
          <div className="flex shrink-0 flex-wrap items-center gap-2">
            {streaming ? (
              <>
                {!headless && (
                  <Button variant="secondary" onClick={() => act("show", () => post("/v1/player", {}))} disabled={!!busy}>
                    <Tv /> Show the player
                  </Button>
                )}
                <Button variant="outline" disabled={!!busy} onClick={stop} title={u?.enabled ? "Also turns off unattended mode, so the stream stays stopped" : undefined}>
                  <CircleStop /> Stop
                </Button>
              </>
            ) : (
              <Button className="min-w-28" disabled={!!busy || !c?.console} onClick={play}>
                {waking ? <Loader2 className="animate-spin" /> : <Play className="fill-current" />} Play
              </Button>
            )}
          </div>
        </div>
      </Tile>

      <div className="col-span-4 flex min-w-0 flex-col gap-4 max-[900px]:col-span-12">
        <Tile label="Settings" className="flex-1">
          <div className="space-y-2">
            <Label htmlFor="console">Console</Label>
            <Select value={c?.console ?? ""} onValueChange={(v) => act("console", () => patch("/v1/config", { console: v }))}>
              <SelectTrigger id="console" className="w-full min-w-0">
                <SelectValue placeholder="Choose your PS5" />
              </SelectTrigger>
              <SelectContent>
                {consoles.map((k) => (
                  <SelectItem key={k.host} value={k.host} disabled={!k.has_rp_credentials}>
                    {k.name}
                    {!k.has_rp_credentials && <span className="text-muted-foreground"> (not paired)</span>}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {consoles.length === 0 && (
              <p className="text-sm text-muted-foreground">
                No paired console yet.{" "}
                <button className="text-primary-text underline underline-offset-2" onClick={() => go("setup")}>
                  Pair your PS5
                </button>
              </p>
            )}
          </div>

          <div className="space-y-2">
            <Label htmlFor="quality">Picture</Label>
            <Select
              value={c ? `${c.width}x${c.height}@${c.fps}` : undefined}
              onValueChange={(v) => {
                const [res, fps] = v.split("@");
                const [w, h] = res.split("x").map(Number);
                void act("quality", () => patch("/v1/config", { width: w, height: h, fps: Number(fps) }), streaming ? "Applies to the next stream" : undefined);
              }}
            >
              <SelectTrigger id="quality" className="w-full min-w-0">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="1920x1080@60">1080p at 60 fps</SelectItem>
                <SelectItem value="1920x1080@30">1080p at 30 fps</SelectItem>
                <SelectItem value="1280x720@60">720p at 60 fps</SelectItem>
                <SelectItem value="1280x720@30">720p at 30 fps</SelectItem>
              </SelectContent>
            </Select>
          </div>

          <div className="space-y-2">
            <Label id="show-it">Show it</Label>
            <Tabs value={headless ? "headless" : "window"} onValueChange={(v) => act("mode", () => patch("/v1/config", { headless: v === "headless" }))}>
              <TabsList aria-labelledby="show-it" className="grid w-full grid-cols-2">
                <TabsTrigger value="window">In a window</TabsTrigger>
                <TabsTrigger value="headless">Headless</TabsTrigger>
              </TabsList>
            </Tabs>
            <p className="text-sm leading-snug text-muted-foreground">
              {headless ? "No window or display: the picture is decoded for agents only. Needs ffmpeg, which Doctor installs." : "A fullscreen player on this PC, which Parsec shows to whoever connects."}
            </p>
          </div>
        </Tile>

        <Tile>
          <Label className="flex min-h-8 cursor-pointer items-center justify-between gap-3 text-base font-medium">
            Unattended mode
            <Switch checked={!!u?.enabled} disabled={!!busy || !c?.console} onCheckedChange={(on) => act("unattended", () => post("/v1/unattended", { on }), on ? "Unattended mode on" : "Unattended mode off")} />
          </Label>
          <p className="text-sm leading-snug text-muted-foreground">Keeps the engine, display, stream and player up by themselves, for a PC nobody sits at.</p>
        </Tile>
      </div>

      <Tile label="Status" className="col-span-8 max-[900px]:col-span-12">
        <SignalPath steps={steps} />
        {u?.warning === "vdd_not_installed" && !headless && (
          <p className="rounded-lg bg-warning/10 px-4 py-3 text-sm text-warning-text">
            No virtual display driver, so the player uses a real monitor.{" "}
            <button className="underline underline-offset-2" onClick={() => go("doctor")}>
              See how to add one
            </button>
          </p>
        )}
      </Tile>

      <Tile
        label="Activity"
        className="col-span-4 max-[900px]:col-span-12"
        action={
          st.events.length > 4 && (
            <Button variant="ghost" size="sm" onClick={() => setAllEvents((a) => !a)} aria-expanded={allEvents}>
              {allEvents ? "Show less" : "Show more"}
            </Button>
          )
        }
      >
        {events.length === 0 ? (
          <p className="text-sm text-muted-foreground">Nothing has happened yet. Events show here as the host and agents act.</p>
        ) : (
          <ul className={cn("-my-1", allEvents && "max-h-80 overflow-y-auto")}>
            {events.map((e) => (
              <li key={e.seq} className="flex items-baseline justify-between gap-3 py-1 text-sm leading-snug text-muted-foreground first:text-foreground">
                <span className="line-clamp-2 min-w-0 break-words">{describe(e)}</span>
                <time className="shrink-0 text-sm tabular-nums text-muted-foreground" dateTime={new Date(e.at_ms).toISOString()}>
                  {ago(e.at_ms)}
                </time>
              </li>
            ))}
          </ul>
        )}
      </Tile>
    </div>
  );
}
