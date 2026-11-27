// The app's own agent API (the UI uses the same API agents do).
import { invoke } from "@tauri-apps/api/core";

export interface Info {
  api: string;
  token: string;
  engine: string;
  config: string;
  version: string;
  padpilot: string | null;
}

let info: Promise<Info> | null = null;
export const apiInfo = () => (info ??= invoke<Info>("api_info"));

export class ApiErr extends Error {
  constructor(public status: number, public code: string, message: string, public detail?: unknown) {
    super(message);
  }
}

export async function call<T = any>(method: string, path: string, body?: unknown): Promise<T> {
  const i = await apiInfo();
  let r: Response;
  try {
    r = await fetch(i.api + path, {
      method,
      headers: { authorization: `Bearer ${i.token}`, ...(body !== undefined ? { "content-type": "application/json" } : {}) },
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
  } catch (e) {
    throw new ApiErr(0, "api_unreachable", `The app's API does not answer (${String(e)})`);
  }
  const text = await r.text();
  let v: any = null;
  try {
    v = text ? JSON.parse(text) : null;
  } catch {
    v = { message: text };
  }
  if (!r.ok) throw new ApiErr(r.status, v?.error ?? "error", v?.message ?? r.statusText, v?.detail);
  return v as T;
}

export const get = <T = any>(p: string) => call<T>("GET", p);
export const post = <T = any>(p: string, b: unknown = {}) => call<T>("POST", p, b);
export const patch = <T = any>(p: string, b: unknown) => call<T>("PATCH", p, b);

/** A message a person can act on. */
export function explain(e: unknown): string {
  if (e instanceof ApiErr) {
    const hints: Record<string, string> = {
      no_credentials: "This console is not paired. Pair it once in PS5Upload › Accounts.",
      busy: "The console still holds its last Remote Play slot. Try again in a few seconds.",
      busy_other: "Another console is streaming. Stop it first.",
      engine_down: "The PS5Upload engine is not running. Unattended mode starts it; or open PS5Upload.",
      no_console: "Pick your console first.",
      vdd_not_installed: "No virtual display driver. Install Parsec with its virtual display (see Doctor).",
      start_failed: "The console did not start streaming. Is it on the network and Remote Play enabled?",
    };
    return hints[e.code] ?? `${e.message} (${e.code})`;
  }
  return String(e);
}
