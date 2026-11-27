import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { Bot, Gamepad2, MonitorCog, Puzzle, Stethoscope } from "lucide-react";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";
import { StatusDot } from "@/components/status-dot";
import { cn } from "@/lib/utils";
import { useStatus } from "@/lib/useStatus";
import { Home } from "@/screens/Home";
import { Setup } from "@/screens/Setup";
import { Mods } from "@/screens/Mods";
import { Agents } from "@/screens/Agents";
import { Doctor } from "@/screens/Doctor";
import "./index.css";

const SCREENS = [
  { id: "home", label: "Play", icon: Gamepad2 },
  { id: "setup", label: "Host setup", icon: MonitorCog },
  { id: "mods", label: "Mods", icon: Puzzle },
  { id: "agents", label: "Agents & API", icon: Bot },
  { id: "doctor", label: "Doctor", icon: Stethoscope },
] as const;
export type ScreenId = (typeof SCREENS)[number]["id"];

function App() {
  const [screen, setScreen] = useState<ScreenId>("home");
  const st = useStatus();
  const s = st.status;
  const engineUp = !!s?.engine?.up;
  const streaming = !!s?.session?.host;
  const u = s?.app?.unattended;

  return (
    <TooltipProvider delayDuration={300}>
      <div className="grid h-full grid-cols-[232px_1fr] max-[860px]:grid-cols-1">
        <aside className="flex flex-col gap-1 border-r border-sidebar-border bg-sidebar px-3 py-4 max-[860px]:hidden">
          <div className="mb-5 flex items-center gap-2.5 px-2">
            <img src="/icon.png" alt="" className="size-8 rounded-lg" />
            <div className="leading-tight">
              <div className="font-heading text-[15px] font-semibold tracking-tight text-foreground">Padpilot</div>
              <div className="text-xs text-muted-foreground">v{st.info?.version ?? "…"}</div>
            </div>
          </div>
          <nav aria-label="Screens" className="flex flex-col gap-0.5">
            {SCREENS.map(({ id, label, icon: Icon }) => (
              <button
                key={id}
                onClick={() => setScreen(id)}
                aria-current={screen === id ? "page" : undefined}
                className={cn(
                  "flex items-center gap-3 rounded-lg px-3 py-2 text-sm text-sidebar-foreground/80 transition-colors hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
                  screen === id && "bg-sidebar-accent font-medium text-sidebar-accent-foreground",
                )}
              >
                <Icon className={cn("size-4", screen === id && "text-primary")} />
                {label}
              </button>
            ))}
          </nav>
          <div className="mt-auto space-y-2 rounded-xl border border-sidebar-border bg-sidebar-accent/40 p-3 text-xs">
            <div className="flex items-center gap-2">
              <StatusDot tone={engineUp ? "ok" : "bad"} />
              <span className="text-muted-foreground">{engineUp ? `Engine ${s.engine.version}` : "Engine not running"}</span>
            </div>
            <div className="flex items-center gap-2">
              <StatusDot tone={streaming ? "ok" : "idle"} pulse={streaming} />
              <span className="text-muted-foreground">{streaming ? `Streaming ${s.session.host}` : "Not streaming"}</span>
            </div>
            <div className="flex items-center gap-2">
              <StatusDot tone={u?.enabled ? (u.stage === "backoff" ? "warn" : "ok") : "idle"} />
              <span className="text-muted-foreground">{u?.enabled ? "Unattended on" : "Unattended off"}</span>
            </div>
          </div>
        </aside>

        <main className="overflow-y-auto">
          <div className="mx-auto max-w-[1080px] px-8 py-8 max-[860px]:px-4">
            {st.error && !s && <div className="mb-4 rounded-lg border border-destructive/40 bg-destructive/10 p-3 text-sm text-destructive">{st.error}</div>}
            {screen === "home" && <Home st={st} go={setScreen} />}
            {screen === "setup" && <Setup st={st} />}
            {screen === "mods" && <Mods st={st} />}
            {screen === "agents" && <Agents st={st} />}
            {screen === "doctor" && <Doctor />}
          </div>
        </main>
      </div>
      <Toaster position="bottom-right" richColors />
    </TooltipProvider>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
