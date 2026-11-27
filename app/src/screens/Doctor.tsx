import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { AlertTriangle, CheckCircle2, Download, RefreshCw, XCircle } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { PageHeader } from "@/components/page-header";
import { cn } from "@/lib/utils";
import { explain, get, post } from "@/lib/api";

const NAMES: Record<string, string> = {
  engine: "Remote Play engine",
  console: "Console pairing",
  vdd: "Virtual display driver",
  displays: "Displays",
  pads: "Controllers",
  autostart: "Start with Windows",
  ffmpeg: "ffmpeg for headless",
};

const LOOK = {
  ok: { icon: CheckCircle2, cls: "text-success", word: "Fine" },
  warn: { icon: AlertTriangle, cls: "text-warning", word: "Check" },
  error: { icon: XCircle, cls: "text-destructive", word: "Fix" },
} as const;

export function Doctor() {
  const [d, setD] = useState<any>(null);
  const [headless, setHeadless] = useState<any>(null);
  const [running, setRunning] = useState(false);
  const run = useCallback(async () => {
    setRunning(true);
    try {
      const [doc, h] = await Promise.all([get("/v1/doctor"), get("/v1/headless")]);
      setD(doc);
      setHeadless(h);
    } catch (e) {
      toast.error(explain(e));
    } finally {
      setRunning(false);
    }
  }, []);
  useEffect(() => {
    void run();
  }, [run]);

  const checks: any[] = [...(d?.checks ?? [])];
  if (headless) {
    checks.push(
      headless.ffmpeg_found
        ? { id: "ffmpeg", level: "ok", message: `Found at ${headless.ffmpeg_found}` }
        : { id: "ffmpeg", level: "warn", message: "Not installed. Only headless mode needs it.", fix: "install" },
    );
  }
  const counts = { ok: 0, warn: 0, error: 0 } as Record<string, number>;
  checks.forEach((c) => (counts[c.level] = (counts[c.level] ?? 0) + 1));

  return (
    <div>
      <PageHeader
        title="Doctor"
        actions={
          <Button variant="outline" onClick={run} disabled={running}>
            <RefreshCw className={cn(running && "animate-spin")} /> Check again
          </Button>
        }
      >
        What this host needs to play by itself, and how to fix what is missing.
      </PageHeader>

      {d && (
        <div className="mb-4 flex gap-2">
          <Badge variant="outline" className="border-success/40 text-success">{counts.ok} fine</Badge>
          {counts.warn > 0 && <Badge variant="outline" className="border-warning/40 text-warning">{counts.warn} to check</Badge>}
          {counts.error > 0 && <Badge variant="outline" className="border-destructive/50 text-destructive">{counts.error} to fix</Badge>}
        </div>
      )}

      <Card className="py-2">
        <CardContent className="divide-y">
          {!d &&
            [0, 1, 2, 3].map((i) => (
              <div key={i} className="py-4">
                <Skeleton className="h-12 w-full" />
              </div>
            ))}
          {checks.map((c) => {
            const look = LOOK[c.level as keyof typeof LOOK] ?? LOOK.warn;
            return (
              <div key={c.id} className="grid grid-cols-[28px_1fr_auto] items-start gap-3 py-4">
                <look.icon className={cn("mt-0.5 size-5", look.cls)} aria-label={look.word} />
                <div>
                  <h2 className="font-medium">{NAMES[c.id] ?? c.id}</h2>
                  <p className="text-sm text-muted-foreground">{c.message}</p>
                  {c.fix && c.fix !== "install" && <p className="mt-1 text-sm">{c.fix}</p>}
                </div>
                {c.fix === "install" && (
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      post("/v1/headless/ffmpeg")
                        .then(() => toast.success("Installing ffmpeg (about 86 MB). Check again in a minute."))
                        .catch((e) => toast.error(explain(e)))
                    }
                  >
                    <Download /> Install
                  </Button>
                )}
              </div>
            );
          })}
        </CardContent>
      </Card>
    </div>
  );
}
