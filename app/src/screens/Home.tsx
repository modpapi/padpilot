import { useEffect, useState } from "react";
import { toast } from "sonner";
import { Activity, Bot, CircleStop, Cpu, Loader2, Monitor, MonitorPlay, Play, Radio, Tv } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { LivePreview } from "@/components/live-preview";
import { StatusDot, type Tone } from "@/components/status-dot";
import { cn } from "@/lib/utils";
import { explain, get, patch, post } from "@/lib/api";
import { ago, describe, type StatusHook } from "@/lib/useStatus";
import type { ScreenId } from "@/main";

interface Step {
  name: string;
  icon: typeof Cpu;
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
  const step = (name: string, icon: typeof Cpu, ok: boolean, stage: string, okSays: string, offSays: string): Step => ({
    name,
    icon,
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
    step("Engine", Cpu, !!s?.engine?.up, "ensure_engine", `${s?.engine?.version ?? ""}`, "Not running"),
    headless
      ? { name: "Display", icon: Monitor, tone: "ok", says: "Not needed (headless)" }
      : step("Display", Monitor, ds.length > 0, "ensure_display", shown ? `${vd ? "Virtual" : "Monitor"} ${shown.width}×${shown.height}` : "", "No display"),
    step("Stream", Radio, streaming, "starting", streaming ? `${session.host} · ${session.video?.width ?? "?"}×${session.video?.height ?? "?"}` : "", c?.console ? "Not streaming" : "Choose a console"),
    step(headless ? "Viewer" : "Player", headless ? Bot : Tv, viewing, "ensure_player", headless ? `${h?.width ?? 0}×${h?.height ?? 0}, ${h?.fps ?? 0} fps for agents` : "Showing the picture", streaming ? "Not showing" : "Waiting for the stream"),
  ];
}

const TONE_RING: Record<Tone, string> = {
  ok: "border-success/40 bg-success/[0.06]",
  warn: "border-warning/40 bg-warning/[0.06]",
  bad: "border-destructive/50 bg-destructive/[0.08]",
  busy: "border-primary/50 bg-primary/[0.08]",
  idle: "border-border bg-card/60",
};

export function Home({ st, go }: { st: StatusHook; go: (s: ScreenId) => void }) {
  const [displays, setDisplays] = useState<any>(null);
  const [consoles, setConsoles] = useState<any[]>([]);
  const [busy, setBusy] = useState("");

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
  const steps = chain(st, displays);
  const ps = s?.app?.player?.stats;
  const hs = s?.headless;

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

  const title = streaming ? "Streaming" : u?.enabled ? "Keeping the stream up" : "Ready to play";

  return (
    <div className="space-y-6">
      <header className="flex items-end justify-between gap-6">
        <div>
          <h1 className="font-heading text-[30px] font-semibold leading-tight tracking-tight">{title}</h1>
          <p className="mt-1 text-[15px] text-muted-foreground">
            {u?.enabled
              ? "Unattended mode brings each step up by itself and fixes it when it drops."
              : "Start the stream here or from an agent. Turn on unattended mode for a host nobody sits at."}
          </p>
        </div>
        {streaming && (
          <Badge variant="outline" className="gap-1.5 border-success/40 py-1 text-success">
            <StatusDot tone="ok" pulse /> Live
          </Badge>
        )}
      </header>

      {/* The chain: the one loud element. */}
      <ol aria-label="Host status" className="grid grid-cols-4 gap-3 max-[860px]:grid-cols-2">
        {steps.map((p, i) => (
          <li key={p.name} className={cn("rounded-xl border p-4 transition-colors", TONE_RING[p.tone])}>
            <div className="mb-3 flex items-center justify-between">
              <p.icon className={cn("size-5", p.tone === "ok" ? "text-success" : p.tone === "bad" ? "text-destructive" : p.tone === "busy" ? "text-primary" : "text-muted-foreground")} />
              <span className="font-heading text-xs text-muted-foreground tabular-nums">{i + 1}</span>
            </div>
            <div className="font-heading text-lg font-semibold">{p.name}</div>
            <div className={cn("mt-0.5 line-clamp-2 min-h-[2.5em] text-[13px]", p.tone === "bad" ? "text-destructive" : "text-muted-foreground")}>
              {p.tone === "busy" && <Loader2 className="mr-1 inline size-3 animate-spin" />}
              {p.says}
            </div>
          </li>
        ))}
      </ol>

      <div className="grid grid-cols-[1.15fr_1fr] gap-6 max-[960px]:grid-cols-1">
        <Card>
          <CardHeader>
            <CardTitle className="font-heading text-lg">Console</CardTitle>
            <CardDescription>The PS5 you paired in PS5Upload, and how to show it.</CardDescription>
          </CardHeader>
          <CardContent className="space-y-5">
            <div className="grid grid-cols-[1fr_auto] gap-3">
              <div className="space-y-1.5">
                <Label htmlFor="console">PS5</Label>
                <Select value={c?.console ?? ""} onValueChange={(v) => act("console", () => patch("/v1/config", { console: v }))}>
                  <SelectTrigger id="console" className="w-full">
                    <SelectValue placeholder="Choose your PS5" />
                  </SelectTrigger>
                  <SelectContent>
                    {consoles.map((k) => (
                      <SelectItem key={k.host} value={k.host} disabled={!k.has_rp_credentials}>
                        {k.name}
                        <span className="text-muted-foreground">{k.has_rp_credentials ? ` · ${k.rp_users?.map((x: any) => x.name).join(", ")}` : " · not paired"}</span>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="quality">Picture</Label>
                <Select
                  value={c ? `${c.width}x${c.height}@${c.fps}` : undefined}
                  onValueChange={(v) => {
                    const [res, fps] = v.split("@");
                    const [w, h] = res.split("x").map(Number);
                    void act("quality", () => patch("/v1/config", { width: w, height: h, fps: Number(fps) }), streaming ? "Applies to the next stream" : undefined);
                  }}
                >
                  <SelectTrigger id="quality" className="w-[150px]">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="1920x1080@60">1080p · 60 fps</SelectItem>
                    <SelectItem value="1920x1080@30">1080p · 30 fps</SelectItem>
                    <SelectItem value="1280x720@60">720p · 60 fps</SelectItem>
                    <SelectItem value="1280x720@30">720p · 30 fps</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>

            <div className="space-y-1.5">
              <Label>Show it</Label>
              <Tabs value={headless ? "headless" : "window"} onValueChange={(v) => act("mode", () => patch("/v1/config", { headless: v === "headless" }))}>
                <TabsList className="grid w-full grid-cols-2">
                  <TabsTrigger value="window">
                    <MonitorPlay /> Player window
                  </TabsTrigger>
                  <TabsTrigger value="headless">
                    <Bot /> Headless, for agents
                  </TabsTrigger>
                </TabsList>
              </Tabs>
              <p className="text-[13px] text-muted-foreground">
                {headless
                  ? "No window or display: the picture is decoded for agents only (needs ffmpeg, see Doctor)."
                  : "A fullscreen window on this PC's display, which Parsec shows to whoever connects."}
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-3 border-t pt-5">
              {streaming ? (
                <>
                  {!headless && (
                    <Button size="lg" onClick={() => act("show", () => post("/v1/player", {}))} disabled={!!busy}>
                      <Tv /> Show the player
                    </Button>
                  )}
                  <Button
                    size="lg"
                    variant="outline"
                    disabled={!!busy}
                    onClick={() =>
                      act(
                        "stop",
                        async () => {
                          if (u?.enabled) await post("/v1/unattended", { on: false });
                          await post("/v1/stop");
                        },
                        "Stream stopped",
                      )
                    }
                  >
                    <CircleStop /> {u?.enabled ? "Stop & turn off unattended" : "Stop"}
                  </Button>
                </>
              ) : (
                <Button size="lg" className="min-w-36" disabled={!!busy || !c?.console} onClick={() => act("play", () => post("/v1/play", {}), "Streaming")}>
                  {busy === "play" ? <Loader2 className="animate-spin" /> : <Play />}
                  {busy === "play" ? "Waking the console…" : "Play"}
                </Button>
              )}
              <Tooltip>
                <TooltipTrigger asChild>
                  <Label className="ml-auto flex cursor-pointer items-center gap-2.5 rounded-lg border px-3 py-2">
                    <Switch checked={!!u?.enabled} disabled={!!busy || !c?.console} onCheckedChange={(on) => act("unattended", () => post("/v1/unattended", { on }), on ? "Unattended mode on" : "Unattended mode off")} />
                    Unattended
                  </Label>
                </TooltipTrigger>
                <TooltipContent>Keep the engine, display, stream and player up by themselves</TooltipContent>
              </Tooltip>
            </div>

            {u?.warning === "vdd_not_installed" && !headless && (
              <p className="rounded-lg border border-warning/30 bg-warning/[0.07] px-3 py-2 text-[13px] text-warning">
                No virtual display driver: the player uses a real monitor.{" "}
                <button className="underline underline-offset-2" onClick={() => go("doctor")}>
                  How to add one
                </button>
              </p>
            )}
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <CardTitle className="font-heading text-lg">What agents see</CardTitle>
            <CardDescription>GET /v1/frame, live. Press F1 in the player for its own stats.</CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            <LivePreview active={streaming} />
            <dl className="grid grid-cols-4 gap-2 text-center">
              {[
                ["fps", headless ? hs?.fps : ps?.fps],
                ["Mb/s", headless ? "—" : ps?.mbps],
                ["ms to PS5", ps?.consoleRttMs != null ? Math.round(ps.consoleRttMs) : s?.session?.stats?.console_rtt_ms != null ? Math.round(s.session.stats.console_rtt_ms) : "—"],
                ["loss %", ps?.lossPct != null ? ps.lossPct.toFixed(1) : "—"],
              ].map(([k, v]) => (
                <div key={k as string} className="rounded-lg bg-muted/50 py-2">
                  <dd className="font-heading text-lg tabular-nums">{streaming ? v ?? "—" : "—"}</dd>
                  <dt className="text-xs text-muted-foreground">{k}</dt>
                </div>
              ))}
            </dl>
          </CardContent>
        </Card>
      </div>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2 font-heading text-lg">
            <Activity className="size-4 text-primary" /> Activity
          </CardTitle>
          <CardDescription>The same events agents read from GET /v1/events.</CardDescription>
        </CardHeader>
        <CardContent>
          {st.events.length === 0 ? (
            <p className="text-sm text-muted-foreground">Nothing yet.</p>
          ) : (
            <ScrollArea className="h-56 pr-3">
              <ul className="divide-y">
                {st.events.slice(0, 60).map((e) => (
                  <li key={e.seq} className="flex items-center justify-between gap-4 py-2 text-sm">
                    <span>{describe(e)}</span>
                    <time className="shrink-0 text-xs text-muted-foreground" dateTime={new Date(e.at_ms).toISOString()}>
                      {ago(e.at_ms)}
                    </time>
                  </li>
                ))}
              </ul>
            </ScrollArea>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
