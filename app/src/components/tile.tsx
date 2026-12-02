import { useId, type ReactNode } from "react";
import { Card } from "@/components/ui/card";
import { StatusDot, type Tone } from "@/components/status-dot";
import { cn } from "@/lib/utils";

/**
 * One cell of a screen's bento grid. `label` is the small mono eyebrow, `title` a heading;
 * either one names the tile for assistive tech. `action` sits at the right of that row.
 */
export function Tile({ label, title, action, className, children }: { label?: string; title?: string; action?: ReactNode; className?: string; children: ReactNode }) {
  const id = useId();
  const named = !!(label || title);
  return (
    <Card className={cn("gap-4 px-(--card-spacing)", className)} {...(named ? { role: "region", "aria-labelledby": id } : {})}>
      {(named || action) && (
        <div className="flex min-h-8 items-center justify-between gap-3">
          <div id={id} className="min-w-0">
            {label && <div className="label-caps">{label}</div>}
            {title && <h2 className="truncate text-lg font-semibold leading-snug">{title}</h2>}
          </div>
          {action && <div className="shrink-0">{action}</div>}
        </div>
      )}
      {children}
    </Card>
  );
}

/** A single number with its label: the small tiles that summarise a screen. */
export function StatTile({ label, value, tone }: { label: string; value: ReactNode; tone?: Tone }) {
  return (
    <Card className="gap-1 px-(--card-spacing)">
      <div className="flex items-center gap-2">
        {tone && <StatusDot tone={tone} />}
        <span className="label-caps">{label}</span>
      </div>
      <div className="text-4xl font-semibold tabular-nums leading-none">{value}</div>
    </Card>
  );
}
