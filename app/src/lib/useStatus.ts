import { useCallback, useEffect, useRef, useState } from "react";
import { apiInfo, explain, get, type Info } from "./api";

export interface HostEvent {
  seq: number;
  at_ms: number;
  kind: string;
  data: any;
}

export interface StatusHook {
  status: any | null;
  config: any | null;
  events: HostEvent[];
  error: string | null;
  info: Info | null;
  refresh: () => Promise<void>;
}

/** The app's status, config and recent events, kept fresh. */
export function useStatus(): StatusHook {
  const [status, setStatus] = useState<any | null>(null);
  const [config, setConfig] = useState<any | null>(null);
  const [events, setEvents] = useState<HostEvent[]>([]);
  const [error, setError] = useState<string | null>(null);
  const since = useRef(0);
  const [info, setInfo] = useState<Info | null>(null);
  useEffect(() => {
    void apiInfo().then(setInfo).catch(() => {});
  }, []);

  const refresh = useCallback(async () => {
    try {
      const [s, c, e] = await Promise.all([get("/v1/status"), get("/v1/config"), get(`/v1/events?since=${since.current}`)]);
      setStatus(s);
      setConfig(c);
      if (e.events.length) {
        since.current = e.last;
        setEvents((old) => [...e.events.reverse(), ...old].slice(0, 200));
      }
      setError(null);
    } catch (err) {
      setError(explain(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
    const t = window.setInterval(refresh, 1500);
    return () => window.clearInterval(t);
  }, [refresh]);

  return { status, config, events, error, info, refresh };
}

/** "12 s ago" for an event time. */
export function ago(ms: number): string {
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (s < 60) return `${s} s ago`;
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  return `${Math.round(s / 3600)} h ago`;
}

/** An event as a line a person can read. */
export function describe(e: HostEvent): string {
  const d = e.data ?? {};
  switch (e.kind) {
    case "app_started": return `App started${d.unattended ? " in unattended mode" : ""}`;
    case "api_listening": return `Agent API listening on ${d.url}`;
    case "api_failed": return `Agent API could not use port ${d.port}: ${d.error}`;
    case "play": return `Starting the stream from ${d.console}`;
    case "session_started": return `Streaming (session ${d.session ?? "?"})`;
    case "play_failed": return `Start failed: ${d.code}`;
    case "stopped": return "Stream stopped";
    case "player_opened": return `Player opened${d.display ? ` on ${d.display}` : ""}`;
    case "player_attached": return d.attached ? "Player shows the picture" : "Player lost the picture";
    case "unattended": return `Unattended mode ${d.on ? "on" : "off"}`;
    case "unattended_stage": return `Unattended: ${String(d.stage).replace(/_/g, " ")}${d.error ? ` (${d.error.code})` : ""}`;
    case "engine_ensure": return `Engine: ${String(d.outcome).replace(/_/g, " ")}`;
    case "virtual_display_added": return `Virtual display ${d.display ?? d.index} added at ${d.mode}`;
    case "virtual_display_removed": return `Virtual display ${d.index} removed`;
    case "pads": return `${d.pads?.length ?? 0} controller(s) connected`;
    case "headless_started": return "Headless viewer started";
    case "headless_stopped": return "Headless viewer stopped";
    case "ffmpeg_install": return "Installing ffmpeg for headless";
    case "pads_unavailable": return `Controllers unavailable: ${d.error}`;
    case "payload_sent": return `Payload sent: ${d.payload_id ?? d.path}`;
    case "cheat": return `Cheat ${d.index} ${d.on ? "on" : "off"} for ${d.title_id}`;
    case "config": return `Settings changed: ${(d.changed ?? []).join(", ")}`;
    default: return e.kind.replace(/_/g, " ");
  }
}
