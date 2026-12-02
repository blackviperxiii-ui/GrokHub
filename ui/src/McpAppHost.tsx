/** In-chat host for an MCP App (`text/html;profile=mcp-app`). The HTML runs
 * in a sandboxed iframe and talks to this page over postMessage JSON-RPC:
 * ui/initialize, tool-input / tool-result, tools/call, ui/open-link. */
import { useEffect, useRef, useState } from "react";
import { convertFileSrc, call as invoke, inShell } from "./transport";
import { PRODUCT_NAME } from "./brand";
import { openExternal, externalUrlOk } from "./external";

export type McpAppPayload = {
  server: string;
  tool: string;
  resourceUri: string;
  html: string;
  prefersBorder?: boolean;
  toolInput: unknown;
  toolResult: unknown;
};

type JsonRpc =
  | { jsonrpc: "2.0"; id?: string | number | null; method: string; params?: unknown }
  | { jsonrpc: "2.0"; id: string | number | null; result?: unknown; error?: { code: number; message: string } };

const PROTOCOL = "2026-01-26";

/** The frame's page, served with a CSP of its own (src-tauri
 * mcp_app_frame.rs): a `srcdoc` frame would inherit this page's CSP, which
 * blocks the app's inline script. It asks for the app's HTML when it loads. */
function frameUrl(): string {
  return inShell() ? convertFileSrc("frame", "mcp-app") : "/mcp-app-frame";
}

export function McpAppHost({ id, app }: { id: string; app: McpAppPayload }) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [ready, setReady] = useState(false);
  const [status, setStatus] = useState("");
  const initialized = useRef(false);
  const aliveRef = useRef(true);

  // A new app starts over: not ready, no status. Adjusted while rendering, so
  // the old app's state never paints under the new one.
  const source = `${id}\n${app.resourceUri}\n${app.html}`;
  const sourceRef = useRef(source);
  const [shown, setShown] = useState(source);
  if (shown !== source) {
    setShown(source);
    setReady(false);
    setStatus("");
  }
  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);
  useEffect(() => {
    initialized.current = false;
    sourceRef.current = source;
  }, [source]);

  async function handleRequest(msg: Extract<JsonRpc, { method: string }>) {
    const win = frame.current?.contentWindow;
    if (!win) return;
    const reqSource = source;
    const stillHere = () => aliveRef.current && sourceRef.current === reqSource;
    const reply = (payload: Omit<Extract<JsonRpc, { id: string | number | null }>, "jsonrpc">) => {
      win.postMessage({ jsonrpc: "2.0", ...payload }, "*");
    };
    const ackIfId = () => {
      if ("id" in msg && msg.id != null) reply({ id: msg.id, result: {} });
    };

    const handlers = new Map<string, () => Promise<void> | void>([
      [
        "ui/notifications/sandbox-proxy-ready",
        () => {
          win.postMessage(
            {
              jsonrpc: "2.0",
              method: "ui/notifications/sandbox-resource-ready",
              params: { html: app.html },
            },
            "*",
          );
        },
      ],
      [
        "ui/initialize",
        async () => {
          let hostInfo = { name: PRODUCT_NAME, version: "0" };
          let hostCapabilities = { serverTools: {}, serverResources: {} };
          try {
            const init = await invoke<{
              protocolVersion: string;
              hostInfo: { name: string; version: string };
              hostCapabilities: { serverTools: object; serverResources: object };
              hostContext: object;
            }>("mcp_app_initialize");
            if (!stillHere()) return;
            hostInfo = init.hostInfo;
            hostCapabilities = init.hostCapabilities;
            reply({
              id: msg.id ?? null,
              result: {
                protocolVersion: init.protocolVersion ?? PROTOCOL,
                hostInfo,
                hostCapabilities,
                hostContext: init.hostContext,
              },
            });
          } catch {
            if (!stillHere()) return;
            reply({
              id: msg.id ?? null,
              result: {
                protocolVersion: PROTOCOL,
                hostInfo,
                hostCapabilities,
                hostContext: { theme: "system", displayMode: "inline" },
              },
            });
          }
        },
      ],
      [
        "ui/notifications/initialized",
        () => {
          if (initialized.current) return;
          initialized.current = true;
          setReady(true);
          win.postMessage(
            {
              jsonrpc: "2.0",
              method: "ui/notifications/tool-input",
              params: { arguments: app.toolInput },
            },
            "*",
          );
          win.postMessage(
            {
              jsonrpc: "2.0",
              method: "ui/notifications/tool-result",
              params: app.toolResult,
            },
            "*",
          );
        },
      ],
      [
        "tools/call",
        async () => {
          const params = (msg.params ?? {}) as { name?: string; arguments?: unknown };
          const name = typeof params.name === "string" ? params.name : "";
          try {
            const result = await invoke<unknown>("mcp_app_call_tool", {
              server: app.server,
              name,
              arguments: params.arguments ?? {},
            });
            if (!stillHere()) return;
            reply({ id: msg.id ?? null, result });
            setStatus("");
          } catch (err) {
            if (!stillHere()) return;
            const message = err instanceof Error ? err.message : String(err);
            reply({
              id: msg.id ?? null,
              error: { code: -32000, message },
            });
            setStatus(message);
          }
        },
      ],
      [
        "ui/open-link",
        () => {
          const params = (msg.params ?? {}) as { url?: string };
          const url = typeof params.url === "string" ? params.url : "";
          if (externalUrlOk(url)) {
            void openExternal(url).catch(() => {});
            reply({ id: msg.id ?? null, result: {} });
          } else {
            reply({
              id: msg.id ?? null,
              error: { code: -32602, message: "That link can't be opened." },
            });
          }
        },
      ],
      ["ui/update-model-context", ackIfId],
      ["ui/message", ackIfId],
      ["ui/notifications/size-changed", ackIfId],
      ["notifications/message", ackIfId],
    ]);

    const handler = Object.hasOwn({
      "ui/notifications/sandbox-proxy-ready": true,
      "ui/initialize": true,
      "ui/notifications/initialized": true,
      "tools/call": true,
      "ui/open-link": true,
      "ui/update-model-context": true,
      "ui/message": true,
      "ui/notifications/size-changed": true,
      "notifications/message": true,
    }, msg.method)
      ? handlers.get(msg.method)
      : undefined;

    if (handler) {
      await handler();
    } else if ("id" in msg && msg.id != null) {
      reply({
        id: msg.id,
        error: { code: -32601, message: `method not supported: ${msg.method}` },
      });
    }
  }

  useEffect(() => {
    function onMessage(ev: MessageEvent) {
      const win = frame.current?.contentWindow;
      if (!win || ev.source !== win) return;
      if (ev.origin && ev.origin !== "null" && ev.origin !== window.location.origin) return;
      if (!ev.data || typeof ev.data !== "object") return;
      const msg = ev.data as JsonRpc;
      if (msg.jsonrpc !== "2.0") return;
      if ("method" in msg && typeof msg.method === "string" && msg.method) {
        void handleRequest(msg);
      }
    }
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  });

  return (
    <div
      className={app.prefersBorder ? "mcp-app bordered" : "mcp-app"}
      data-mcp-app={id}
      data-ready={ready ? "1" : "0"}
    >
      <div className="mcp-app-head">
        <span className="mcp-app-title">{app.tool}</span>
        <span className="mcp-app-server">{app.server}</span>
      </div>
      <iframe
        key={source}
        ref={frame}
        className="mcp-app-frame"
        title={`MCP App ${app.tool}`}
        sandbox="allow-scripts"
        src={frameUrl()}
        referrerPolicy="no-referrer"
      />
      {status && <p className="mcp-app-status">{status}</p>}
    </div>
  );
}
