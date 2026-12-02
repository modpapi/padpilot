import { useEffect, useState } from "react";
import { toast } from "sonner";
import { FileCode2, Search, Send, Sparkles } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { PageHeader } from "@/components/page-header";
import { cn } from "@/lib/utils";
import { explain, get, post } from "@/lib/api";
import type { StatusHook } from "@/lib/useStatus";

/** The first array in an answer whose shape is not pinned (the engine's cheat lists). */
function firstArray(v: any): any[] {
  if (Array.isArray(v)) return v;
  if (v && typeof v === "object") for (const k of Object.keys(v)) if (Array.isArray(v[k])) return v[k];
  return [];
}

const label = (x: any) => x?.name ?? x?.title ?? x?.title_id ?? x?.description ?? JSON.stringify(x);

export function Mods({ st }: { st: StatusHook }) {
  const [payloads, setPayloads] = useState<any>(null);
  const [cheats, setCheats] = useState<any[] | null>(null);
  const [cheatErr, setCheatErr] = useState("");
  const [cheatUrl, setCheatUrl] = useState<string | null>(null);
  const [cheatTick, setCheatTick] = useState(0);
  const [title, setTitle] = useState<string | null>(null);
  const [titleCheats, setTitleCheats] = useState<any[] | null>(null);
  const [path, setPath] = useState("");
  const [filter, setFilter] = useState("");
  const [sending, setSending] = useState("");
  const console_ = st.config?.console;

  useEffect(() => {
    get("/v1/mods/payloads")
      .then(setPayloads)
      .catch((e) => toast.error(explain(e)));
    setCheats(null);
    setCheatErr("");
    setCheatUrl(null);
    get("/v1/mods/cheats")
      .then((v) => (v?.source === "cheatrunner" ? setCheatUrl(v.url) : setCheats(firstArray(v))))
      .catch(() => setCheatErr("CheatRunner is not running on the console. Send it, and its cheat list and switches show here."));
  }, [console_, cheatTick]);

  const send = async (body: object, name: string) => {
    setSending(name);
    const t = toast.loading(`Sending ${name}…`);
    try {
      await post("/v1/mods/payloads/send", body);
      toast.success(`Sent ${name}`, { id: t });
    } catch (e) {
      toast.error(`${name}: ${explain(e)}`, { id: t });
    } finally {
      setSending("");
    }
  };

  const openTitle = async (t: string) => {
    setTitle(t);
    setTitleCheats(null);
    try {
      setTitleCheats(firstArray(await get(`/v1/mods/cheats/${encodeURIComponent(t)}`)));
    } catch (e) {
      toast.error(explain(e));
      setTitleCheats([]);
    }
  };

  const local: any[] = payloads?.library?.local ?? [];
  const library: any[] = (payloads?.library?.payloads ?? []).filter((p: any) => !filter || `${p.display_name} ${p.role}`.toLowerCase().includes(filter.toLowerCase()));

  return (
    <div>
      <PageHeader title="Mods">Send payloads to the console's ELF loader and switch cheats without leaving the stream.</PageHeader>
      {!console_ && <p className="mb-4 rounded-lg bg-warning/10 px-4 py-3 text-warning-text">Choose a console on the Play screen first.</p>}

      <Tabs defaultValue="payloads">
        <TabsList>
          <TabsTrigger value="payloads">
            <FileCode2 /> Payloads
          </TabsTrigger>
          <TabsTrigger value="cheats">
            <Sparkles /> Cheats
          </TabsTrigger>
        </TabsList>

        <TabsContent value="payloads" className="mt-2 grid grid-cols-12 items-start gap-4 text-base">
          <Card className="col-span-4 max-[900px]:col-span-12">
            <CardHeader>
              <CardTitle>A payload file on this PC</CardTitle>
              <CardDescription>An .elf or .bin; it goes straight to the loader.</CardDescription>
            </CardHeader>
            <CardContent>
              <form
                className="flex flex-col gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  if (path.trim()) void send({ path: path.trim() }, path.trim().split(/[\\/]/).pop()!);
                }}
              >
                <Input aria-label="Payload path" placeholder="C:\payloads\my-mod.elf" value={path} onChange={(e) => setPath(e.target.value)} />
                <Button type="submit" disabled={!path.trim() || !console_ || !!sending}>
                  <Send /> Send
                </Button>
              </form>
            </CardContent>
          </Card>

          <Card className="col-span-8 max-[900px]:col-span-12">
            <CardHeader>
              <CardTitle>Library</CardTitle>
              <CardDescription>{payloads?.library?.source === "builtin" ? `Downloaded from each project's latest release when you send it (${local.length} cached).` : `${local.length} downloaded in PS5Upload. A library payload is sent from that copy.`}</CardDescription>
              <CardAction className="relative w-48 max-[620px]:col-start-1 max-[620px]:row-start-3 max-[620px]:mt-2 max-[620px]:w-full max-[620px]:justify-self-stretch">
                <Search className="absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input aria-label="Filter payloads" className="pl-9" placeholder="Filter" value={filter} onChange={(e) => setFilter(e.target.value)} />
              </CardAction>
            </CardHeader>
            <CardContent>
              {!payloads ? (
                <div className="space-y-2">
                  {[0, 1, 2].map((i) => (
                    <Skeleton key={i} className="h-11 w-full" />
                  ))}
                </div>
              ) : (
                <Table className="table-fixed">
                  <TableHeader>
                    <TableRow>
                      <TableHead className="w-2/5">Payload</TableHead>
                      <TableHead>What it does</TableHead>
                      <TableHead className="w-24" />
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {library.map((p) => (
                      <TableRow key={p.id}>
                        <TableCell className="whitespace-normal break-words font-medium">
                          {p.display_name}
                          {local.some((l: any) => l.id === p.id || l.payload_id === p.id) && (
                            <Badge variant="outline" className="ml-2 border-success/50 text-success-text">
                              downloaded
                            </Badge>
                          )}
                        </TableCell>
                        <TableCell className="whitespace-normal break-words text-muted-foreground">{p.role}</TableCell>
                        <TableCell className="text-right">
                          <Button size="sm" variant="outline" disabled={!console_ || !!sending} onClick={() => send({ payload_id: p.id }, p.display_name)}>
                            Send
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        <TabsContent value="cheats" className="mt-2 text-base">
          <Card>
            <CardContent>
              {cheatUrl ? (
                <div className="space-y-4">
                  <p className="text-muted-foreground">
                    CheatRunner on the console: pick a game, then switch its cheats.{" "}
                    <a className="text-primary-text underline underline-offset-2" href={cheatUrl} target="_blank" rel="noreferrer">
                      Open in a browser
                    </a>
                  </p>
                  <iframe title="CheatRunner" src={cheatUrl} className="h-[560px] w-full rounded-lg border bg-card" />
                </div>
              ) : cheatErr ? (
                <div className="flex flex-wrap items-center gap-3">
                  <p className="text-warning-text">{cheatErr}</p>
                  <Button
                    variant="outline"
                    disabled={!console_ || !!sending}
                    onClick={() => send({ payload_id: "cheatrunner" }, "CheatRunner").then(() => window.setTimeout(() => setCheatTick((t) => t + 1), 4000))}
                  >
                    <Send /> Send CheatRunner
                  </Button>
                </div>
              ) : cheats === null ? (
                <Skeleton className="h-24 w-full" />
              ) : cheats.length === 0 ? (
                <p className="text-muted-foreground">No cheats on the console.</p>
              ) : (
                <div className="grid grid-cols-[minmax(12rem,1fr)_minmax(0,2fr)] gap-6 max-[860px]:grid-cols-1">
                  <ul className="space-y-1">
                    {cheats.map((g, i) => {
                      const t = g.title_id ?? g.id ?? String(g);
                      return (
                        <li key={i}>
                          <button
                            onClick={() => openTitle(t)}
                            aria-current={title === t ? "true" : undefined}
                            className={cn("min-h-11 w-full break-words rounded-lg px-3 py-2 text-left text-muted-foreground transition-colors hover:bg-muted hover:text-foreground", title === t && "bg-primary/10 font-medium text-primary-text hover:bg-primary/10 hover:text-primary-text")}
                          >
                            {label(g)}
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                  <div className="space-y-2">
                    {!title && <p className="text-muted-foreground">Pick a game.</p>}
                    {title && titleCheats === null && <Skeleton className="h-20 w-full" />}
                    {title &&
                      titleCheats?.map((ch, i) => {
                        const idx = typeof ch.index === "number" ? ch.index : i;
                        return (
                          <Label key={idx} className="flex min-h-11 cursor-pointer items-center justify-between gap-4 rounded-lg border px-4 py-2 text-base font-normal">
                            <span className="min-w-0 break-words">{label(ch)}</span>
                            <Switch
                              defaultChecked={!!(ch.enabled ?? ch.on)}
                              onCheckedChange={(on) =>
                                post("/v1/mods/cheats/toggle", { title_id: title, index: idx, on })
                                  .then(() => toast.success(`${label(ch)} ${on ? "on" : "off"}`))
                                  .catch((er) => toast.error(explain(er)))
                              }
                            />
                          </Label>
                        );
                      })}
                  </div>
                </div>
              )}
            </CardContent>
          </Card>
        </TabsContent>
      </Tabs>
    </div>
  );
}
