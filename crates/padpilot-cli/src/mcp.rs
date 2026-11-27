//! `padpilot mcp`: the agent API as an MCP server over stdio (JSON-RPC 2.0, one message per line).

use base64::Engine as _;
use serde_json::{json, Value};

/// An answer from the API.
pub struct Reply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| json!({"text": String::from_utf8_lossy(&self.body)}))
    }
}

/// Reaches the API (the app over HTTP, or the router in this process).
#[allow(async_fn_in_trait)]
pub trait Caller {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> anyhow::Result<Reply>;
}

struct Tool {
    name: &'static str,
    about: &'static str,
    method: &'static str,
    path: &'static str,
    /// JSON schema properties.
    props: fn() -> Value,
    required: &'static [&'static str],
}

fn none() -> Value { json!({}) }
fn s(about: &str) -> Value { json!({"type": "string", "description": about}) }
fn n(about: &str) -> Value { json!({"type": "number", "description": about}) }
fn b(about: &str) -> Value { json!({"type": "boolean", "description": about}) }

const BUTTONS: &str = "cross circle square triangle up down left right l1 r1 l3 r3 options create touchpad ps";

const TOOLS: &[Tool] = &[
    Tool { name: "status", about: "Engine, stream session, unattended state, player and controllers.", method: "GET", path: "/v1/status", props: none, required: &[] },
    Tool { name: "doctor", about: "Health checks with fix hints; run it first when something does not work.", method: "GET", path: "/v1/doctor", props: none, required: &[] },
    Tool { name: "pair", about: "Pair a console. A jailbroken PS5 pairs with nothing typed (our helper payload makes the PIN and reads the account); else pass the PIN from its Link Device screen and the PSN account id.", method: "POST", path: "/v1/pair",
        props: || json!({"console": s("Address; default from config."), "pin": s("8 digits (only without a jailbreak)."), "account_id": s("PSN account id (with a PIN).")}), required: &[] },
    Tool { name: "consoles", about: "Consoles the engine knows, with paired Remote Play users.", method: "GET", path: "/v1/consoles", props: none, required: &[] },
    Tool { name: "play", about: "Start (or join) Remote Play and show the player. Waits for the first picture (wait_s, default 25).", method: "POST", path: "/v1/play",
        props: || json!({"console": s("Console address; default from config."), "width": n("Default config."), "height": n("Default config."), "fps": n("30 or 60."), "codec": s("h264, h265 or h265_hdr."), "wait_s": n("Seconds to wait for the picture (max 60)."), "headless": b("No window: decode for agents only (frames stay fast without any display).")}), required: &[] },
    Tool { name: "headless", about: "Headless viewer: decode the running stream for agents with no window or display. on:true starts it, on:false stops it.", method: "POST", path: "/v1/headless",
        props: || json!({"on": b("Start or stop.")}), required: &["on"] },
    Tool { name: "headless_status", about: "Headless viewer state: running, frames, size, age of the newest picture, whether ffmpeg is found.", method: "GET", path: "/v1/headless", props: none, required: &[] },
    Tool { name: "headless_install_ffmpeg", about: "Install PS5Upload's pinned ffmpeg (once, ~86 MB) so headless can run.", method: "POST", path: "/v1/headless/ffmpeg", props: none, required: &[] },
    Tool { name: "stop", about: "End the stream (the console then holds its slot 12–30 s).", method: "POST", path: "/v1/stop", props: none, required: &[] },
    Tool { name: "frame", about: "The stream's picture now, as an image. Take one after input to see what happened.", method: "GET", path: "/v1/frame",
        props: || json!({"max_width": n("Scale down to this width (default 1280).")}), required: &[] },
    Tool { name: "press", about: "Tap a button (held hold_ms, repeated times with gap_ms between).", method: "POST", path: "/v1/press",
        props: || json!({"button": s(BUTTONS), "times": n("Default 1, max 50."), "hold_ms": n("Default 120."), "gap_ms": n("Default 150.")}), required: &["button"] },
    Tool { name: "input", about: "Hold a whole controller state for duration_ms, then let go. Sticks [x, y] in -1..1, down/right positive; triggers 0..1.", method: "POST", path: "/v1/input",
        props: || json!({"buttons": {"type": "array", "items": {"type": "string"}, "description": BUTTONS}, "left": {"type": "array", "items": {"type": "number"}}, "right": {"type": "array", "items": {"type": "number"}}, "l2": n("0..1"), "r2": n("0..1"), "duration_ms": n("1..5000, default 100.")}), required: &[] },
    Tool { name: "sequence", about: "Run a macro: steps of {press, hold_ms?}, {input: {…}} or {wait_ms}. At most 120 s.", method: "POST", path: "/v1/sequence",
        props: || json!({"steps": {"type": "array", "items": {"type": "object"}}}), required: &["steps"] },
    Tool { name: "release", about: "Let go of everything the API holds.", method: "POST", path: "/v1/release", props: none, required: &[] },
    Tool { name: "passcode", about: "Answer the console's sign-in passcode prompt (status.session.passcode true).", method: "POST", path: "/v1/passcode",
        props: || json!({"digits": s("Four digits.")}), required: &["digits"] },
    Tool { name: "unattended", about: "Unattended mode: keep engine, display, stream and player up by themselves.", method: "POST", path: "/v1/unattended",
        props: || json!({"on": b("On or off.")}), required: &["on"] },
    Tool { name: "events", about: "Structured events since a sequence number (watchdog actions, sessions, errors).", method: "GET", path: "/v1/events",
        props: || json!({"since": n("Last seq you saw (0 for all kept).")}), required: &[] },
    Tool { name: "displays", about: "Monitors and whether the Parsec virtual display driver is present.", method: "GET", path: "/v1/displays", props: none, required: &[] },
    Tool { name: "virtual_display_add", about: "Add a Parsec virtual display at this mode (the app keeps it alive).", method: "POST", path: "/v1/displays/virtual",
        props: || json!({"width": n("Pixels."), "height": n("Pixels."), "hz": n("Default 60.")}), required: &["width", "height"] },
    Tool { name: "virtual_display_remove", about: "Remove a virtual display this app added.", method: "DELETE", path: "/v1/displays/virtual/{index}",
        props: || json!({"index": n("From virtual_display_add.")}), required: &["index"] },
    Tool { name: "player", about: "Put the player window on a display, fullscreen or not.", method: "POST", path: "/v1/player",
        props: || json!({"display": s("GDI name like \\\\.\\DISPLAY2 (see displays)."), "fullscreen": b("Fullscreen.")}), required: &[] },
    Tool { name: "pads", about: "Controllers this host sees (Parsec's virtual pads included).", method: "GET", path: "/v1/pads", props: none, required: &[] },
    Tool { name: "config_get", about: "Settings (token hidden).", method: "GET", path: "/v1/config", props: none, required: &[] },
    Tool { name: "config_set", about: "Change settings: pass the keys to change (console, width, height, fps, codec, bitrate_kbps, display, fullscreen, deadzone, low_latency, autostart).", method: "PATCH", path: "/v1/config",
        props: || json!({"console": s("Address."), "fps": n("30 or 60."), "codec": s("h264|h265|h265_hdr")}), required: &[] },
    Tool { name: "payloads", about: "Payload library and what the console's Payload Manager has.", method: "GET", path: "/v1/mods/payloads", props: none, required: &[] },
    Tool { name: "payload_send", about: "Send a payload (library id, or a file path on the host) to the console's ELF loader.", method: "POST", path: "/v1/mods/payloads/send",
        props: || json!({"payload_id": s("From payloads.library."), "path": s("A .elf/.bin on this computer.")}), required: &[] },
    Tool { name: "cheats", about: "Cheats on the console.", method: "GET", path: "/v1/mods/cheats", props: none, required: &[] },
    Tool { name: "cheat_toggle", about: "Turn one cheat on or off.", method: "POST", path: "/v1/mods/cheats/toggle",
        props: || json!({"title_id": s("PPSA…"), "index": n("Cheat index."), "on": b("On.")}), required: &["title_id", "index"] },
];

const INSTRUCTIONS: &str = "Padpilot: play a PS5 over Remote Play on this computer. \
Loop: status → play (if nothing streams) → frame → press/input/sequence → frame again to see the result. \
Input only means it was sent; the game reacts a few frames later. Run doctor when something fails. \
unattended {on:true} keeps everything up by itself (for Parsec hosts). With no window or display, play {headless:true}: frames then come from ffmpeg. Mods: payloads, payload_send, cheats, cheat_toggle.";

fn tool_list() -> Value {
    let tools: Vec<Value> = TOOLS
        .iter()
        .map(|t| json!({"name": t.name, "description": t.about, "inputSchema": {"type": "object", "properties": (t.props)(), "required": t.required}}))
        .collect();
    json!({"tools": tools})
}

fn query_of(args: &Value) -> String {
    let mut q = Vec::new();
    if let Some(o) = args.as_object() {
        for (k, v) in o {
            let v = match v { Value::String(s) => s.clone(), other => other.to_string() };
            q.push(format!("{k}={}", padpilot_core::engine::enc(&v)));
        }
    }
    if q.is_empty() { String::new() } else { format!("?{}", q.join("&")) }
}

async fn call_tool(name: &str, args: Value, c: &impl Caller) -> Value {
    let Some(t) = TOOLS.iter().find(|t| t.name == name) else {
        return json!({"isError": true, "content": [{"type": "text", "text": format!("no tool {name:?}")}]});
    };
    let (path, body) = if name == "frame" {
        let w = args.get("max_width").and_then(Value::as_u64).unwrap_or(1280);
        (format!("/v1/frame?format=jpeg&max_width={w}"), None)
    } else if t.path.contains("{index}") {
        let i = args.get("index").map(|v| v.to_string()).unwrap_or_default();
        (t.path.replace("{index}", &i), None)
    } else if t.method == "GET" {
        (format!("{}{}", t.path, query_of(&args)), None)
    } else {
        (t.path.to_string(), Some(args))
    };
    match c.call(t.method, &path, body).await {
        Err(e) => json!({"isError": true, "content": [{"type": "text", "text": format!("API unreachable: {e}")}]}),
        Ok(r) if r.status < 400 && r.content_type.starts_with("image/") => json!({
            "content": [{"type": "image", "mimeType": "image/jpeg", "data": base64::engine::general_purpose::STANDARD.encode(&r.body)}]
        }),
        Ok(r) => {
            let v = r.json();
            let mut out = json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}], "structuredContent": v});
            if r.status >= 400 {
                out["isError"] = json!(true);
            }
            out
        }
    }
}

/// Answer one JSON-RPC message (None for notifications).
pub async fn handle(msg: &Value, c: &impl Caller) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let id = id?;
    let result = match method {
        "initialize" => {
            let pv = msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
            json!({
                "protocolVersion": pv,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "padpilot", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => tool_list(),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let args = msg["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            call_tool(name, args, c).await
        }
        _ => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("no method {method}")}})),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Serve MCP on stdin/stdout until stdin closes.
pub async fn run(c: &impl Caller) -> anyhow::Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg, c).await,
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(r) = reply {
            out.write_all(serde_json::to_string(&r)?.as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    struct Rec(Mutex<Vec<(String, String, Value)>>);
    impl Caller for Rec {
        async fn call(&self, method: &str, path: &str, body: Option<Value>) -> anyhow::Result<Reply> {
            self.0.lock().unwrap().push((method.into(), path.into(), body.unwrap_or(Value::Null)));
            if path.starts_with("/v1/frame") {
                return Ok(Reply { status: 200, content_type: "image/png".into(), body: vec![1, 2, 3] });
            }
            Ok(Reply { status: 200, content_type: "application/json".into(), body: br#"{"ok":true}"#.to_vec() })
        }
    }
    fn rec() -> Rec { Rec(Mutex::new(Vec::new())) }

    #[tokio::test]
    async fn mcp_initialize_reply() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}), &rec()).await.unwrap();
        assert_eq!(r["id"], 1);
        assert_eq!(r["result"]["serverInfo"]["name"], "padpilot");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        assert!(r["result"]["instructions"].as_str().unwrap().contains("frame"));
        // Notifications get no answer.
        assert!(handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &rec()).await.is_none());
    }

    #[tokio::test]
    async fn mcp_tools_list_has_core_tools() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), &rec()).await.unwrap();
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        for want in ["status", "headless", "play", "stop", "frame", "press", "input", "sequence", "unattended", "doctor", "displays", "virtual_display_add", "payload_send", "cheat_toggle"] {
            assert!(names.contains(&want), "{want} missing from {names:?}");
        }
        for t in r["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
        }
    }

    #[tokio::test]
    async fn mcp_press_maps_to_api() {
        let c = rec();
        let r = handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "press", "arguments": {"button": "cross", "times": 2}}}), &c).await.unwrap();
        assert!(r["result"].get("isError").is_none() || r["result"]["isError"] == false);
        let calls = c.0.lock().unwrap().clone();
        assert_eq!(calls[0].0, "POST");
        assert_eq!(calls[0].1, "/v1/press");
        assert_eq!(calls[0].2, json!({"button": "cross", "times": 2}));
    }

    #[tokio::test]
    async fn mcp_frame_is_an_image() {
        let c = rec();
        let r = handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "frame", "arguments": {"max_width": 640}}}), &c).await.unwrap();
        let content = &r["result"]["content"][0];
        assert_eq!(content["type"], "image");
        assert_eq!(content["mimeType"], "image/jpeg");
        assert_eq!(content["data"], "AQID");
        assert_eq!(c.0.lock().unwrap()[0].1, "/v1/frame?format=jpeg&max_width=640");
    }

    #[tokio::test]
    async fn mcp_unknown_tool_is_error() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "nope", "arguments": {}}}), &rec()).await.unwrap();
        assert_eq!(r["result"]["isError"], true);
        let r = handle(&json!({"jsonrpc": "2.0", "id": 6, "method": "bogus"}), &rec()).await.unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }
}

