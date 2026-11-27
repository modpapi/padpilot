//! `padpilot`: Padpilot from a terminal or an agent.
//!
//! Talks to the app's API (127.0.0.1:<api_port>, token from the config file). With the app not
//! running, the same API runs inside this process (everything but the player window and the
//! virtual display, which need the app).

mod mcp;

use std::sync::Arc;

use anyhow::{bail, Context};
use http_body_util::BodyExt;
use mcp::{Caller, Reply};
use padpilot_core::api::{self, AppCtl, ApiState};
use padpilot_core::config::{config_path, events_path, Config};
use padpilot_core::events::EventLog;
use serde_json::{json, Value};
use tower::ServiceExt;

const HELP: &str = "padpilot — Padpilot

USAGE: padpilot [--json] <command> [args]

  status                          engine, session, unattended, player
  doctor                          checks with fix hints
  consoles                        consoles the engine knows
  pair [--console IP] [--pin N --account ID]   pair (jailbroken PS5: nothing to type)
  play [--console IP] [--fps N] [--res WxH] [--codec h264|h265|h265_hdr] [--headless]
  stop
  frame [-o FILE] [--max-width N] [--jpeg]     picture now (default frame.png)
  press BUTTON [-n TIMES] [--hold MS] [--gap MS]
  input [--buttons a,b] [--left X,Y] [--right X,Y] [--l2 V] [--r2 V] [--ms N]
  seq JSON|@FILE                  macro: {\"steps\":[{\"press\":\"cross\"},{\"wait_ms\":500}]}
  release                         let go of everything
  passcode DIGITS
  unattended on|off
  events [--since N] [--follow]
  displays
  vdd add WxH[@HZ] | vdd remove INDEX
  player [--display NAME] [--fullscreen|--windowed]
  pads
  headless [on|off|install]       decode the stream for agents with no window (ffmpeg)
  serve [--unattended]            run the API with no app window at all (headless host)
  config | config set KEY=VALUE ...
  mods payloads | mods send ID|PATH | mods cheats [TITLE_ID] | mods toggle TITLE_ID INDEX on|off
  api                             the API's address and token (for scripts)
  mcp                             MCP server on stdio (add to your agent's MCP config)

BUTTONS: cross circle square triangle up down left right l1 r1 l3 r3 options create touchpad ps
";

/// The app over HTTP, else the API router in this process.
struct Client {
    base: String,
    token: String,
    http: reqwest::Client,
    local: tokio::sync::OnceCell<axum::Router>,
    cfg: Config,
}

struct LocalCtl;
impl AppCtl for LocalCtl {
    fn status(&self) -> Value { json!({"app": false, "note": "the desktop app is not running: player, virtual display and unattended need it"}) }
}

impl Client {
    fn new() -> anyhow::Result<Client> {
        let cfg = Config::load_or_default(&config_path())?;
        Ok(Client {
            base: format!("http://127.0.0.1:{}", cfg.api_port),
            token: cfg.token.clone(),
            http: reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(150)).build()?,
            local: tokio::sync::OnceCell::new(),
            cfg,
        })
    }

    async fn local_router(&self) -> axum::Router {
        self.local
            .get_or_init(|| async {
                let events = Arc::new(EventLog::new(Some(events_path()), 500));
                let state = ApiState::with_shared(Arc::new(std::sync::RwLock::new(self.cfg.clone())), Some(config_path()), events, Arc::new(LocalCtl));
                api::router(state)
            })
            .await
            .clone()
    }
}

impl Caller for Client {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> anyhow::Result<Reply> {
        let m = reqwest::Method::from_bytes(method.as_bytes())?;
        let mut rq = self.http.request(m.clone(), format!("{}{}", self.base, path)).bearer_auth(&self.token);
        if let Some(b) = &body {
            rq = rq.json(b);
        }
        match rq.send().await {
            Ok(r) => {
                let status = r.status().as_u16();
                let content_type = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                Ok(Reply { status, content_type, body: r.bytes().await?.to_vec() })
            }
            Err(e) if e.is_connect() => {
                // No app: the same API, here.
                let mut req = axum::http::Request::builder()
                    .method(method)
                    .uri(path)
                    .header("authorization", format!("Bearer {}", self.token));
                let bytes = match body {
                    Some(b) => {
                        req = req.header("content-type", "application/json");
                        serde_json::to_vec(&b)?
                    }
                    None => Vec::new(),
                };
                let resp = self.local_router().await.oneshot(req.body(axum::body::Body::from(bytes))?).await?;
                let status = resp.status().as_u16();
                let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                let body = resp.into_body().collect().await?.to_bytes().to_vec();
                Ok(Reply { status, content_type, body })
            }
            Err(e) => Err(e.into()),
        }
    }
}

fn flag<'a>(args: &'a [String], names: &[&str]) -> Option<&'a str> {
    args.windows(2).find(|w| names.contains(&w[0].as_str())).map(|w| w[1].as_str())
}

fn has(args: &[String], name: &str) -> bool { args.iter().any(|a| a == name) }

fn pair(s: &str) -> anyhow::Result<[f32; 2]> {
    let (a, b) = s.split_once(',').context("expected X,Y")?;
    Ok([a.trim().parse()?, b.trim().parse()?])
}

fn num(s: Option<&str>) -> anyhow::Result<Option<Value>> {
    s.map(|v| match v.parse::<i64>() {
        Ok(i) => Ok(json!(i)),
        Err(_) => v.parse::<f64>().map(|n| json!(n)).context("not a number"),
    })
    .transpose()
}

fn parse_value(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| json!(s))
}

async fn run(args: Vec<String>, json_out: bool) -> anyhow::Result<i32> {
    let c = Client::new()?;
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    let rest = &args[args.len().min(1)..];
    let (method, path, body): (&str, String, Option<Value>) = match cmd {
        "help" | "-h" | "--help" => {
            print!("{HELP}");
            return Ok(0);
        }
        "mcp" => {
            mcp::run(&c).await?;
            return Ok(0);
        }
        "api" => {
            let v = json!({"url": c.base, "token": c.token, "config": config_path()});
            println!("{}", if json_out { v.to_string() } else { serde_json::to_string_pretty(&v)? });
            return Ok(0);
        }
        "status" => ("GET", "/v1/status".into(), None),
        "doctor" => ("GET", "/v1/doctor".into(), None),
        "consoles" => ("GET", "/v1/consoles".into(), None),
        "pair" => {
            let mut b = json!({});
            if let Some(v) = flag(rest, &["--console", "-c"]) { b["console"] = json!(v); }
            if let Some(v) = flag(rest, &["--pin"]) { b["pin"] = json!(v); }
            if let Some(v) = flag(rest, &["--account"]) { b["account_id"] = json!(v); }
            ("POST", "/v1/pair".into(), Some(b))
        }
        "play" => {
            let mut b = json!({});
            if let Some(v) = flag(rest, &["--console", "-c"]) { b["console"] = json!(v); }
            if let Some(v) = num(flag(rest, &["--fps"]))? { b["fps"] = v; }
            if let Some(v) = flag(rest, &["--codec"]) { b["codec"] = json!(v); }
            if has(rest, "--headless") { b["headless"] = json!(true); }
            if let Some(v) = flag(rest, &["--res"]) {
                let (w, h) = v.split_once('x').context("--res WxH")?;
                b["width"] = json!(w.parse::<u32>()?);
                b["height"] = json!(h.parse::<u32>()?);
            }
            ("POST", "/v1/play".into(), Some(b))
        }
        "stop" => ("POST", "/v1/stop".into(), None),
        "release" => ("POST", "/v1/release".into(), None),
        "frame" => {
            let fmt = if has(rest, "--jpeg") { "jpeg" } else { "png" };
            let mut p = format!("/v1/frame?format={fmt}");
            if let Some(w) = flag(rest, &["--max-width"]) { p.push_str(&format!("&max_width={w}")); }
            let r = c.call("GET", &p, None).await?;
            if r.status >= 400 {
                print_reply(&r, json_out);
                return Ok(1);
            }
            let out = flag(rest, &["-o", "--out"]).map(str::to_string).unwrap_or_else(|| format!("frame.{fmt}"));
            std::fs::write(&out, &r.body)?;
            let v = json!({"ok": true, "file": out, "bytes": r.body.len()});
            println!("{}", if json_out { v.to_string() } else { serde_json::to_string_pretty(&v)? });
            return Ok(0);
        }
        "press" => {
            let button = rest.first().filter(|a| !a.starts_with('-')).context("press BUTTON")?;
            let mut b = json!({"button": button});
            if let Some(v) = num(flag(rest, &["-n", "--times"]))? { b["times"] = v; }
            if let Some(v) = num(flag(rest, &["--hold"]))? { b["hold_ms"] = v; }
            if let Some(v) = num(flag(rest, &["--gap"]))? { b["gap_ms"] = v; }
            ("POST", "/v1/press".into(), Some(b))
        }
        "input" => {
            let mut b = json!({});
            if let Some(v) = flag(rest, &["--buttons"]) { b["buttons"] = json!(v.split(',').map(str::trim).collect::<Vec<_>>()); }
            if let Some(v) = flag(rest, &["--left"]) { b["left"] = json!(pair(v)?); }
            if let Some(v) = flag(rest, &["--right"]) { b["right"] = json!(pair(v)?); }
            if let Some(v) = num(flag(rest, &["--l2"]))? { b["l2"] = v; }
            if let Some(v) = num(flag(rest, &["--r2"]))? { b["r2"] = v; }
            if let Some(v) = num(flag(rest, &["--ms"]))? { b["duration_ms"] = v; }
            ("POST", "/v1/input".into(), Some(b))
        }
        "seq" => {
            let src = rest.first().context("seq JSON|@FILE")?;
            let text = match src.strip_prefix('@') { Some(f) => std::fs::read_to_string(f)?, None => src.clone() };
            let mut v: Value = serde_json::from_str(&text).context("seq: not JSON")?;
            if v.is_array() { v = json!({"steps": v}); }
            ("POST", "/v1/sequence".into(), Some(v))
        }
        "passcode" => ("POST", "/v1/passcode".into(), Some(json!({"digits": rest.first().context("passcode DIGITS")?}))),
        "unattended" => {
            let on = match rest.first().map(String::as_str) { Some("on") => true, Some("off") => false, _ => bail!("unattended on|off") };
            ("POST", "/v1/unattended".into(), Some(json!({"on": on})))
        }
        "events" => {
            let mut since: u64 = flag(rest, &["--since"]).map(str::parse).transpose()?.unwrap_or(0);
            if !has(rest, "--follow") {
                ("GET", format!("/v1/events?since={since}"), None)
            } else {
                loop {
                    let r = c.call("GET", &format!("/v1/events?since={since}"), None).await?;
                    let v = r.json();
                    for e in v["events"].as_array().cloned().unwrap_or_default() {
                        println!("{e}");
                        since = since.max(e["seq"].as_u64().unwrap_or(since));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                }
            }
        }
        "displays" => ("GET", "/v1/displays".into(), None),
        "pads" => ("GET", "/v1/pads".into(), None),
        "headless" => match rest.first().map(String::as_str) {
            None | Some("status") => ("GET", "/v1/headless".into(), None),
            Some("on") => ("POST", "/v1/headless".into(), Some(json!({"on": true}))),
            Some("off") => ("POST", "/v1/headless".into(), Some(json!({"on": false}))),
            Some("install") => ("POST", "/v1/headless/ffmpeg".into(), None),
            _ => bail!("headless [on|off|install]"),
        },
        "serve" => {
            padpilot_core::daemon::run(config_path(), events_path(), has(rest, "--unattended")).await?;
            return Ok(0);
        }
        "vdd" => match rest.first().map(String::as_str) {
            Some("add") => {
                let spec = rest.get(1).context("vdd add WxH[@HZ]")?;
                let (res, hz) = spec.split_once('@').unwrap_or((spec, "60"));
                let (w, h) = res.split_once('x').context("WxH")?;
                ("POST", "/v1/displays/virtual".into(), Some(json!({"width": w.parse::<u32>()?, "height": h.parse::<u32>()?, "hz": hz.parse::<u32>()?})))
            }
            Some("remove") => ("DELETE", format!("/v1/displays/virtual/{}", rest.get(1).context("vdd remove INDEX")?), None),
            _ => bail!("vdd add WxH[@HZ] | vdd remove INDEX"),
        },
        "player" => {
            let mut b = json!({});
            if let Some(v) = flag(rest, &["--display"]) { b["display"] = json!(v); }
            if has(rest, "--fullscreen") { b["fullscreen"] = json!(true); }
            if has(rest, "--windowed") { b["fullscreen"] = json!(false); }
            ("POST", "/v1/player".into(), Some(b))
        }
        "config" => match rest.first().map(String::as_str) {
            None | Some("get") => ("GET", "/v1/config".into(), None),
            Some("set") => {
                let mut b = json!({});
                for kv in &rest[1..] {
                    let (k, v) = kv.split_once('=').context("KEY=VALUE")?;
                    b[k] = parse_value(v);
                }
                ("PATCH", "/v1/config".into(), Some(b))
            }
            _ => bail!("config | config set KEY=VALUE"),
        },
        "mods" => match rest.first().map(String::as_str) {
            Some("payloads") => ("GET", "/v1/mods/payloads".into(), None),
            Some("send") => {
                let what = rest.get(1).context("mods send ID|PATH")?;
                let b = if std::path::Path::new(what).exists() {
                    json!({"path": std::fs::canonicalize(what)?.to_string_lossy().trim_start_matches(r"\\?\")})
                } else {
                    json!({"payload_id": what})
                };
                ("POST", "/v1/mods/payloads/send".into(), Some(b))
            }
            Some("cheats") => match rest.get(1) {
                Some(t) => ("GET", format!("/v1/mods/cheats/{t}"), None),
                None => ("GET", "/v1/mods/cheats".into(), None),
            },
            Some("toggle") => {
                let t = rest.get(1).context("mods toggle TITLE_ID INDEX on|off")?;
                let i: i32 = rest.get(2).context("INDEX")?.parse()?;
                let on = rest.get(3).map(|s| s != "off").unwrap_or(true);
                ("POST", "/v1/mods/cheats/toggle".into(), Some(json!({"title_id": t, "index": i, "on": on})))
            }
            _ => bail!("mods payloads | send | cheats | toggle"),
        },
        other => {
            eprintln!("unknown command {other:?}\n\n{HELP}");
            return Ok(2);
        }
    };
    let r = c.call(method, &path, body).await?;
    print_reply(&r, json_out);
    Ok(if r.status >= 400 { 1 } else { 0 })
}

fn print_reply(r: &Reply, json_out: bool) {
    let v = r.json();
    if json_out {
        println!("{v}");
    } else {
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    }
}

#[tokio::main]
async fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let json_out = args.iter().any(|a| a == "--json");
    args.retain(|a| a != "--json");
    let code = match run(args, json_out).await {
        Ok(c) => c,
        Err(e) => {
            let v = json!({"error": "cli", "message": format!("{e:#}")});
            eprintln!("{}", if json_out { v.to_string() } else { format!("error: {e:#}") });
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_numbers_stay_integers() {
        assert_eq!(num(Some("30")).unwrap(), Some(json!(30)));
        assert_eq!(num(Some("0.5")).unwrap(), Some(json!(0.5)));
        assert!(num(Some("x")).is_err());
        assert_eq!(num(None).unwrap(), None);
    }
}
