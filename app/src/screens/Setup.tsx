import { useEffect, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { Check, Gamepad2, Link2, Monitor, MonitorSmartphone, Plus, Power, ShieldCheck } from "lucide-react";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Slider } from "@/components/ui/slider";
import { Switch } from "@/components/ui/switch";
import { PageHeader } from "@/components/page-header";
import { cn } from "@/lib/utils";
import { explain, get, patch, post } from "@/lib/api";
import type { StatusHook } from "@/lib/useStatus";

const MODES = [
  [1920, 1080],
  [2560, 1440],
  [1280, 720],
  [3840, 2160],
];

/** One step of the setup: a real sequence, so numbered. */
function Step({ n, title, done, icon: Icon, children }: { n: number; title: string; done?: boolean; icon: typeof Monitor; children: ReactNode }) {
  return (
    <li className="relative grid grid-cols-[40px_1fr] gap-4 pb-6 last:pb-0">
      <span className="absolute left-[19px] top-11 bottom-0 w-px bg-border [li:last-child>&]:hidden" aria-hidden />
      <span
        className={cn(
          "z-10 flex size-10 items-center justify-center rounded-full border font-heading text-sm",
          done ? "border-success/50 bg-success/10 text-success" : "border-border bg-card text-muted-foreground",
        )}
      >
        {done ? <Check className="size-4" /> : n}
      </span>
      <Card className="py-5">
        <CardContent className="space-y-3">
          <div className="flex items-center gap-2">
            <Icon className="size-4 text-primary" />
            <h2 className="font-heading text-lg font-semibold">{title}</h2>
          </div>
          {children}
        </CardContent>
      </Card>
    </li>
  );
}

function Choice({ value, title, detail, disabled }: { value: string; title: string; detail: string; disabled?: boolean }) {
  return (
    <Label
      htmlFor={`d-${value}`}
      className={cn(
        "flex cursor-pointer items-start gap-3 rounded-lg border p-3 font-normal transition-colors hover:bg-accent/40 has-[[data-state=checked]]:border-primary has-[[data-state=checked]]:bg-primary/[0.07]",
        disabled && "cursor-not-allowed opacity-50",
      )}
    >
      <RadioGroupItem id={`d-${value}`} value={value} disabled={disabled} className="mt-0.5" />
      <span>
        <span className="block font-medium">{title}</span>
        <span className="block text-[13px] text-muted-foreground">{detail}</span>
      </span>
    </Label>
  );
}

export function Setup({ st }: { st: StatusHook }) {
  const [displays, setDisplays] = useState<any>(null);
  const [pairHost, setPairHost] = useState("");
  const c = st.config;
  const s = st.status;
  const load = () => get("/v1/displays").then(setDisplays).catch(() => {});
  useEffect(() => {
    void load();
  }, []);

  const save = async (p: unknown, done?: string) => {
    try {
      await patch("/v1/config", p);
      if (done) toast.success(done);
      await st.refresh();
    } catch (e) {
      toast.error(explain(e));
    }
  };

  const display = c?.display ?? { kind: "current" };
  const vddOk = displays?.vdd === "ok";
  const pads: any[] = s?.app?.pads ?? [];
  const value = display.kind === "named" ? `named:${display.name}` : display.kind;
  const headless = !!c?.headless;

  return (
    <div>
      <PageHeader title="Host setup">
        Set this PC up to bring the PS5 stream up by itself, so you can connect with Parsec from anywhere and just play, or leave it to agents.
      </PageHeader>

      <ol>
        <Step n={1} title="Console" icon={MonitorSmartphone} done={!!c?.console}>
          <p className="text-sm text-muted-foreground">
            {c?.console ? `Streams from ${c.console}. Change it on the Play screen.` : "Type your PS5's address and pair it."} A jailbroken PS5 pairs with nothing to type: the
            app sends a small helper to its ELF loader, which makes the PIN and reads your account.
          </p>
          <form
            className="flex flex-wrap items-center gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              const t = toast.loading("Pairing…");
              post("/v1/pair", { console: pairHost || undefined })
                .then((v: any) => toast.success(`Paired as ${v.user || "your user"}`, { id: t }))
                .then(() => (pairHost ? patch("/v1/config", { console: pairHost }) : null))
                .then(st.refresh)
                .catch((er) => toast.error(explain(er), { id: t }));
            }}
          >
            <Input aria-label="PS5 address" className="w-48" placeholder={c?.console ?? "192.168.1.x"} value={pairHost} onChange={(e) => setPairHost(e.target.value)} />
            <Button type="submit" variant="outline">
              <Link2 /> Pair this PS5
            </Button>
          </form>
        </Step>

        <Step n={2} title="Where the picture goes" icon={Monitor} done={headless || (displays?.displays?.length ?? 0) > 0}>
          <p className="text-sm text-muted-foreground">
            {headless
              ? "Headless: no window, no display needed. Agents read the picture through the API."
              : "Parsec shows the remote viewer one display of this PC — the main one unless you switch monitor in Parsec's menu. Put the player on the display Parsec shows."}
          </p>
          {!headless && (
            <>
              <RadioGroup
                value={value}
                onValueChange={(v) => {
                  if (v === "current") void save({ display: { kind: "current" } });
                  else if (v === "virtual") void save({ display: { kind: "virtual", width: 1920, height: 1080, hz: 60 } });
                  else void save({ display: { kind: "named", name: v.slice(6) } });
                }}
                className="grid gap-2"
              >
                <Choice value="current" title="Main monitor" detail="Fine with a monitor or a dummy HDMI plug attached." />
                <Choice
                  value="virtual"
                  title="A virtual display"
                  disabled={!vddOk}
                  detail={vddOk ? "For a PC with no monitor: the app makes a Parsec virtual display and keeps it alive." : "Needs the Parsec Virtual Display driver (install Parsec with its virtual display)."}
                />
                {(displays?.displays ?? []).map((d: any) => (
                  <Choice key={d.name} value={`named:${d.name}`} title={d.name.replace("\\\\.\\", "")} detail={`${d.adapter} · ${d.width}×${d.height} at ${d.hz} Hz${d.primary ? " · main" : ""}`} />
                ))}
              </RadioGroup>
              {display.kind === "virtual" && (
                <div className="flex flex-wrap items-center gap-3">
                  <Label htmlFor="vmode">Size</Label>
                  <Select
                    value={`${display.width}x${display.height}`}
                    onValueChange={(v) => {
                      const [w, h] = v.split("x").map(Number);
                      void save({ display: { kind: "virtual", width: w, height: h, hz: display.hz ?? 60 } });
                    }}
                  >
                    <SelectTrigger id="vmode" className="w-36">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {MODES.map(([w, h]) => (
                        <SelectItem key={w} value={`${w}x${h}`}>
                          {w}×{h}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() =>
                      post("/v1/displays/virtual", { width: display.width, height: display.height, hz: display.hz ?? 60 })
                        .then(() => {
                          toast.success("Virtual display added");
                          void load();
                        })
                        .catch((e) => toast.error(explain(e)))
                    }
                  >
                    <Plus /> Add it now
                  </Button>
                </div>
              )}
              <Label className="flex w-fit cursor-pointer items-center gap-2.5 font-normal">
                <Switch checked={!!c?.fullscreen} onCheckedChange={(on) => save({ fullscreen: on })} /> Player fullscreen
              </Label>
            </>
          )}
        </Step>

        <Step n={3} title="Controllers" icon={Gamepad2} done={pads.length > 0}>
          <p className="text-sm text-muted-foreground">
            Connect through Parsec with a controller on the computer you connect from: Parsec gives this PC a virtual controller and the app passes it to the PS5.
            The keyboard works too while the player has focus.
          </p>
          <div className="flex flex-wrap gap-2">
            {pads.length ? (
              pads.map((p) => (
                <Badge key={p.id} variant="secondary" className="gap-1.5 py-1">
                  <Gamepad2 className="size-3.5" /> {p.name}
                  {p.is_virtual && <span className="text-muted-foreground">virtual</span>}
                </Badge>
              ))
            ) : (
              <span className="text-sm text-muted-foreground">No controller seen right now.</span>
            )}
          </div>
          <div className="flex max-w-md items-center gap-4">
            <Label htmlFor="dz" className="shrink-0">
              Stick dead zone
            </Label>
            <Slider id="dz" min={0} max={0.3} step={0.01} value={[c?.deadzone ?? 0.08]} onValueCommit={([v]) => save({ deadzone: v })} />
            <output className="w-10 text-right text-sm tabular-nums text-muted-foreground">{Math.round((c?.deadzone ?? 0.08) * 100)}%</output>
          </div>
        </Step>

        <Step n={4} title="Start with Windows" icon={ShieldCheck} done={!!s?.app?.autostart}>
          <p className="text-sm text-muted-foreground">
            The app starts when you sign in. For a PC nobody sits at, turn on Windows automatic sign-in as well (Settings › Accounts › Sign-in options, or
            Sysinternals Autologon), so it comes back by itself after a power cut or an update.
          </p>
          <Label className="flex w-fit cursor-pointer items-center gap-2.5 font-normal">
            <Switch checked={!!c?.autostart} onCheckedChange={(on) => save({ autostart: on }, on ? "Starts at sign-in" : "No longer starts at sign-in")} /> Start at sign-in
          </Label>
        </Step>

        <Step n={5} title="Turn it on" icon={Power} done={!!s?.app?.unattended?.enabled}>
          <p className="text-sm text-muted-foreground">From now on the app keeps the engine, the display, the stream and the player up, and keeps the PC awake.</p>
          <Label className="flex w-fit cursor-pointer items-center gap-3 rounded-lg border px-4 py-3 font-heading text-base">
            <Switch
              checked={!!s?.app?.unattended?.enabled}
              disabled={!c?.console}
              onCheckedChange={(on) =>
                post("/v1/unattended", { on })
                  .then(() => {
                    toast.success(on ? "Unattended mode on" : "Unattended mode off");
                    void st.refresh();
                  })
                  .catch((e) => toast.error(explain(e)))
              }
            />
            Unattended mode
          </Label>
        </Step>
      </ol>
    </div>
  );
}
