import type { ReactNode } from "react";

export function PageHeader({ title, children, actions }: { title: string; children?: ReactNode; actions?: ReactNode }) {
  return (
    <header className="mb-7 flex items-start justify-between gap-6">
      <div>
        <h1 className="font-heading text-[28px] font-semibold leading-tight tracking-tight">{title}</h1>
        {children && <p className="mt-1.5 max-w-[62ch] text-[15px] text-muted-foreground">{children}</p>}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-2">{actions}</div>}
    </header>
  );
}
