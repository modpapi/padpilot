import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { ThemeProvider } from "next-themes";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";
import { StatusDot, type Tone } from "@/components/status-dot";
import { ThemeToggle } from "@/components/theme-toggle";
import { cn } from "@/lib/utils";
import { useStatus, type StatusHook } from "@/lib/useStatus";
import { Home } from "@/screens/Home";
import { Setup } from "@/screens/Setup";
import { Mods } from "@/screens/Mods";
import { Agents } from "@/screens/Agents";
import { Doctor } from "@/screens/Doctor";
import "./index.css";

const SCREENS = [
  { id: "home", label: "Play" },
  { id: "setup", label: "Host setup" },
  { id: "mods", label: "Mods" },
  { id: "agents", label: "Agents & API" },
  { id: "doctor", label: "Doctor" },
] as const;
export type ScreenId = (typeof SCREENS)[number]["id"];

/** The whole host in one line: the worst thing that is true wins. */
function summary(st: StatusHook): { tone: Tone; pulse?: boolean; text: string } {
  const s = st.status;
  const u = s?.app?.unattended;
  if (!s) return { tone: st.error ? "bad" : "idle", text: st.error ? "App not answering" : "Starting" };
  if (!s.engine?.up) return { tone: "bad", text: "Engine not running" };
  if (u?.enabled && u.stage === "backoff") return { tone: "warn", text: "Retrying" };
  if (s.session?.host) return { tone: "live", pulse: true, text: `Live from ${s.session.host}` };
  if (u?.enabled) return { tone: "busy", text: "Bringing the stream up" };
  return { tone: "idle", text: "Not streaming" };
}

function App() {
  const [screen, setScreen] = useState<ScreenId>("home");
  const st = useStatus();
  const sum = summary(st);

  return (
    <ThemeProvider attribute="class" defaultTheme="system" enableSystem disableTransitionOnChange>
    <TooltipProvider delayDuration={300}>
      <div className="grid h-full grid-rows-[auto_1fr]">
        <header className="flex h-16 items-center gap-6 border-b bg-card px-6 max-[700px]:gap-3 max-[700px]:px-3">
          <div className="flex items-center gap-2.5">
            <img src="/icon.png" alt="" className="size-8 rounded-lg" />
            <span className="text-lg font-semibold tracking-tight max-[860px]:hidden">Padpilot</span>
          </div>
          <nav aria-label="Screens" className="flex min-w-0 items-center gap-1 overflow-x-auto p-1">
            {SCREENS.map(({ id, label }) => (
              <button
                key={id}
                onClick={() => setScreen(id)}
                aria-current={screen === id ? "page" : undefined}
                className={cn(
                  "h-11 shrink-0 rounded-lg px-4 text-base text-muted-foreground transition-colors hover:bg-muted hover:text-foreground max-[700px]:px-3",
                  screen === id && "bg-primary/10 font-medium text-primary-text hover:bg-primary/10 hover:text-primary-text",
                )}
              >
                {label}
              </button>
            ))}
          </nav>
          <div className="ml-auto flex shrink-0 items-center gap-2 text-sm text-muted-foreground" role="status" title={st.info ? `Padpilot ${st.info.version}` : undefined}>
            <StatusDot tone={sum.tone} pulse={sum.pulse} />
            <span className="max-[1000px]:sr-only">{sum.text}</span>
          </div>
          <ThemeToggle />
        </header>

        <main className="overflow-y-auto">
          <div className="mx-auto max-w-[1120px] px-8 py-8 max-[860px]:p-4">
            {st.error && !st.status && <div role="alert" className="mb-4 rounded-lg bg-destructive/10 px-4 py-3 text-destructive">{st.error}</div>}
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
    </ThemeProvider>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
