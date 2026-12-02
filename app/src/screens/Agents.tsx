import { useState } from "react";
import { Eye, EyeOff } from "lucide-react";
import { Button } from "@/components/ui/button";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { CodeBlock, CopyButton } from "@/components/copy-button";
import { PageHeader } from "@/components/page-header";
import { Tile } from "@/components/tile";
import { ago, describe, type StatusHook } from "@/lib/useStatus";

export function Agents({ st }: { st: StatusHook }) {
  const [reveal, setReveal] = useState(false);
  const info = st.info;
  if (!info) return null;
  const padpilot = info.padpilot ?? "padpilot";
  const mcp = JSON.stringify({ mcpServers: { "padpilot": { command: padpilot, args: ["mcp"] } } }, null, 2);
  const cli = [
    "padpilot status",
    "padpilot play                 # or: padpilot play --headless",
    "padpilot press cross -n 2",
    "padpilot frame -o now.png",
    `padpilot seq '[{"press":"down"},{"wait_ms":300},{"press":"cross"}]'`,
    "padpilot unattended on",
    "padpilot serve --unattended   # no app window at all: headless host for agents",
  ].join("\n");
  const curl = [
    `curl -s ${info.api}/v1/status -H "Authorization: Bearer ${info.token}"`,
    `curl -s -X POST ${info.api}/v1/play -H "Authorization: Bearer ${info.token}" -H "content-type: application/json" -d "{}"`,
    `curl -s -X POST ${info.api}/v1/press -H "Authorization: Bearer ${info.token}" -H "content-type: application/json" -d "{\\"button\\":\\"cross\\"}"`,
    `curl -s -o frame.png "${info.api}/v1/frame?max_width=1280" -H "Authorization: Bearer ${info.token}"`,
  ].join("\n");

  const facts = [
    { k: "API", v: info.api, copy: info.api, note: "This PC only. GET /v1 lists every route." },
    { k: "Token", v: reveal ? info.token : "•".repeat(16), copy: info.token, note: "Send as Authorization: Bearer …" },
    { k: "Config", v: info.config, copy: info.config, note: "The CLI reads the token from here." },
  ];

  return (
    <div>
      <PageHeader title="Agents & API">
        Scripts and AI agents on this PC can do everything the app does: start the stream, look at the picture, press buttons, run macros, manage displays and
        mods. The loop is look (frame), act (press or input), look again.
      </PageHeader>

      <div className="grid grid-cols-12 items-start gap-4">
      <Tile title="Connection" className="col-span-5 max-[900px]:col-span-12">
        <dl className="divide-y">
          {facts.map(({ k, v, copy, note }) => (
            <div key={k} className="flex items-center gap-2 py-3 first:pt-0 last:pb-0">
              <div className="min-w-0 flex-1">
                <dt className="label-caps">{k}</dt>
                <dd>
                  <code className="block truncate font-mono text-sm" title={k === "Token" ? undefined : v}>{v}</code>
                  <span className="text-sm text-muted-foreground">{note}</span>
                </dd>
              </div>
              {k === "Token" && (
                <Button variant="ghost" size="icon-sm" onClick={() => setReveal((r) => !r)} aria-label={reveal ? "Hide the token" : "Show the token"} aria-pressed={reveal}>
                  {reveal ? <EyeOff /> : <Eye />}
                </Button>
              )}
              <CopyButton text={copy} />
            </div>
          ))}
        </dl>
      </Tile>

      <Tile title="Connect an agent" className="col-span-7 max-[900px]:col-span-12">
      <Tabs defaultValue="mcp">
        <TabsList>
          <TabsTrigger value="mcp">MCP</TabsTrigger>
          <TabsTrigger value="cli">Command line</TabsTrigger>
          <TabsTrigger value="http">HTTP</TabsTrigger>
        </TabsList>
        <TabsContent value="mcp" className="mt-2">
          <CodeBlock title={info.padpilot ? "Claude Code, Claude Desktop or any MCP client" : "Claude Code, Claude Desktop or any MCP client (padpilot.exe not found next to the app)"} code={mcp} />
        </TabsContent>
        <TabsContent value="cli" className="mt-2">
          <CodeBlock title="padpilot: every command answers JSON with --json" code={cli} />
        </TabsContent>
        <TabsContent value="http" className="mt-2">
          <CodeBlock title="Plain HTTP" code={curl} />
        </TabsContent>
      </Tabs>
      </Tile>

      <Tile title="Live events" className="col-span-12">
          <p className="-mt-3 text-sm text-muted-foreground">GET /v1/events?since=… returns these to agents.</p>
          {st.events.length === 0 && <p className="text-muted-foreground">Nothing has happened yet.</p>}
          <ScrollArea className="h-64 pr-3">
            <ul className="divide-y">
              {st.events.slice(0, 80).map((e) => (
                <li key={e.seq} className="flex items-center justify-between gap-4 py-2 text-sm">
                  <span className="min-w-0 break-words">
                    <span className="mr-2 font-mono text-xs text-muted-foreground">#{e.seq}</span>
                    {describe(e)}
                  </span>
                  <time className="shrink-0 text-sm tabular-nums text-muted-foreground">{ago(e.at_ms)}</time>
                </li>
              ))}
            </ul>
          </ScrollArea>
      </Tile>
      </div>
    </div>
  );
}
