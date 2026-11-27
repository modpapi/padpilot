import { useEffect, useRef, useState } from "react";
import { ImageOff } from "lucide-react";
import { apiInfo } from "@/lib/api";

/** What an agent sees: the stream's picture through GET /v1/frame, refreshed while it runs. */
export function LivePreview({ active, everyMs = 1500 }: { active: boolean; everyMs?: number }) {
  const [url, setUrl] = useState<string | null>(null);
  const [age, setAge] = useState<string>("");
  const last = useRef<string | null>(null);

  useEffect(() => {
    if (!active) {
      setUrl(null);
      return;
    }
    let alive = true;
    const load = async () => {
      try {
        const i = await apiInfo();
        const r = await fetch(`${i.api}/v1/frame?format=jpeg&max_width=960`, { headers: { authorization: `Bearer ${i.token}` } });
        if (!r.ok || !alive) return;
        const u = URL.createObjectURL(await r.blob());
        if (last.current) URL.revokeObjectURL(last.current);
        last.current = u;
        setUrl(u);
        setAge(new Date().toLocaleTimeString());
      } catch {
        /* the next tick tries again */
      }
    };
    void load();
    const t = window.setInterval(load, everyMs);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [active, everyMs]);

  return (
    <div className="relative aspect-video overflow-hidden rounded-xl border bg-black">
      {url ? (
        <>
          <img src={url} alt="The console's picture now" className="size-full object-contain" />
          <span className="absolute bottom-2 right-2 rounded-md bg-black/60 px-2 py-0.5 text-xs text-white/80 tabular-nums">{age}</span>
        </>
      ) : (
        <div className="flex size-full flex-col items-center justify-center gap-2 text-muted-foreground">
          <ImageOff className="size-6" />
          <span className="text-sm">{active ? "Waiting for the first picture" : "The picture shows here while streaming"}</span>
        </div>
      )}
    </div>
  );
}
