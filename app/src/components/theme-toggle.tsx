import { useEffect } from "react";
import { Moon, Sun } from "lucide-react";
import { useTheme } from "next-themes";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Button } from "@/components/ui/button";

/** Switches between the light and dark themes, and keeps the window's title bar on the same one. */
export function ThemeToggle() {
  const { theme, resolvedTheme, setTheme } = useTheme();
  const dark = resolvedTheme === "dark";

  useEffect(() => {
    if (!resolvedTheme) return;
    // null hands the title bar back to the system setting.
    const want = theme === "system" ? null : dark ? "dark" : "light";
    try {
      void getCurrentWindow().setTheme(want).catch(() => {});
    } catch {
      /* not in the app's window: a plain browser has no title bar to set */
    }
  }, [theme, resolvedTheme, dark]);

  return (
    <Button variant="ghost" size="icon" onClick={() => setTheme(dark ? "light" : "dark")} aria-label={dark ? "Switch to light theme" : "Switch to dark theme"}>
      {dark ? <Sun /> : <Moon />}
    </Button>
  );
}
