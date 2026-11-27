import { useState } from "react";
import { Eye, EyeOff, KeyRound, Link2, FileJson } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { CodeBlock, CopyButton } from "@/components/copy-button";
import { PageHeader } from "@/components/page-header";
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
    { icon: Link2, k: "API", v: info.api, copy: info.api, note: "This PC only. GET /v1 lists every route." },
    { icon: KeyRound, k: "Token", v: reveal ? info.token : "•".repeat(16), copy: info.token, note: "Send as Authorization: Bearer …" },
    { icon: FileJson, k: "Config", v: info.config, copy: info.config, note: "The CLI reads the token from here." },
  ];

  return (
    <div className="space-y-6">
      <PageHeader title="Agents & API">
        Scripts and AI agents on this PC can do everything the app does: start the stream, look at the picture, press buttons, run macros, manage displays and
        mods. The loop is look (frame), act (press or input), look again.
      </PageHeader>

      <Card>
        <CardContent className="divide-y">
          {facts.map(({ icon: Icon, k, v, copy, note }) => (
            <div key={k} className="flex items-center gap-4 py-3 first:pt-0 last:pb-0">
              <Icon className="size-4 shrink-0 text-primary" />
              <div className="w-16 shrink-0 text-sm text-muted-foreground">{k}</div>
              <div className="min-w-0 flex-1">
                <code className="block truncate font-mono text-sm">{v}</code>
                <span className="text-xs text-muted-foreground">{note}</span>
              </div>
              {k === "Token" && (
                <Button variant="ghost" size="sm" onClick={() => setReveal((r) => !r)}>
                  {reveal ? <EyeOff /> : <Eye />} {reveal ? "Hide" : "Show"}
                </Button>
              )}
              <CopyButton text={copy} />
            </div>
          ))}
        </CardContent>
      </Card>

      <Tabs defaultValue="mcp">
        <TabsList>
          <TabsTrigger value="mcp">MCP</TabsTrigger>
          <TabsTrigger value="cli">Command line</TabsTrigger>
          <TabsTrigger value="http">HTTP</TabsTrigger>
        </TabsList>
        <TabsContent value="mcp" className="mt-3">
          <CodeBlock title={info.padpilot ? "Claude Code, Claude Desktop or any MCP client" : "Claude Code, Claude Desktop or any MCP client (padpilot.exe not found next to the app)"} code={mcp} />
        </TabsContent>
        <TabsContent value="cli" className="mt-3">
          <CodeBlock title="padpilot: every command answers JSON with --json" code={cli} />
        </TabsContent>
        <TabsContent value="http" className="mt-3">
          <CodeBlock title="Plain HTTP" code={curl} />
        </TabsContent>
      </Tabs>

      <Card>
        <CardHeader>
          <CardTitle className="font-heading text-lg">Live events</CardTitle>
          <CardDescription>GET /v1/events?since=… returns these to agents.</CardDescription>
        </CardHeader>
        <CardContent>
          <ScrollArea className="h-64 pr-3">
            <ul className="divide-y">
              {st.events.slice(0, 80).map((e) => (
                <li key={e.seq} className="flex items-center justify-between gap-4 py-2 text-sm">
                  <span>
                    <span className="mr-2 font-mono text-xs text-muted-foreground">#{e.seq}</span>
                    {describe(e)}
                  </span>
                  <time className="shrink-0 text-xs text-muted-foreground">{ago(e.at_ms)}</time>
                </li>
              ))}
            </ul>
          </ScrollArea>
        </CardContent>
      </Card>
    </div>
  );
}
