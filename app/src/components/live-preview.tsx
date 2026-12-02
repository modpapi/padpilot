import { useEffect, useRef, useState, type ReactNode } from "react";
import { Loader2 } from "lucide-react";
import { apiInfo } from "@/lib/api";

/**
 * The stage: what an agent sees through GET /v1/frame, refreshed while the stream runs.
 * `idle` fills it when nothing streams; `children` sit on top of the picture.
 */
export function LivePreview({ active, everyMs = 1500, idle, children }: { active: boolean; everyMs?: number; idle?: ReactNode; children?: ReactNode }) {
  const [url, setUrl] = useState<string | null>(null);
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
    <div className="relative aspect-video overflow-hidden rounded-lg bg-black">
      {!active ? (
        idle
      ) : url ? (
        <img src={url} alt="The console's picture now" className="size-full object-contain" />
      ) : (
        <div className="flex size-full items-center justify-center gap-2 text-sm text-white/70">
          <Loader2 className="size-4 animate-spin motion-reduce:hidden" /> Waiting for the first picture
        </div>
      )}
      {children}
    </div>
  );
}
