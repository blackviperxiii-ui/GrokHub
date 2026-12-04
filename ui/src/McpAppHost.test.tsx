import { render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { McpAppHost, type McpAppPayload } from "./McpAppHost";

const invoke = vi.fn();
const shell = vi.fn(() => true);

vi.mock("./transport", () => ({
  call: (...args: unknown[]) => invoke(...args),
  convertFileSrc: (path: string, protocol: string) => `${protocol}://localhost/${path}`,
  inShell: () => shell(),
}));

vi.mock("./external", () => ({
  externalUrlOk: (url: string) => url.startsWith("https://"),
  openExternal: vi.fn(() => Promise.resolve()),
}));

const APP: McpAppPayload = {
  server: "inventory",
  tool: "show_inventory",
  resourceUri: "ui://inventory/dashboard",
  html: `<!DOCTYPE html><html><body><p>app</p>
<script>
parent.postMessage({jsonrpc:"2.0",id:1,method:"ui/initialize",params:{appInfo:{name:"t",version:"0"},protocolVersion:"2026-01-26"}},"*");
</script></body></html>`,
  prefersBorder: true,
  toolInput: { warehouse: "berlin" },
  toolResult: { content: [{ type: "text", text: "ok" }] },
};

describe("McpAppHost", () => {
  beforeEach(() => {
    shell.mockReturnValue(true);
    invoke.mockReset();
    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "mcp_app_initialize") {
        return {
          protocolVersion: "2026-01-26",
          hostInfo: { name: "GrokHub", version: "0" },
          hostCapabilities: { serverTools: {}, serverResources: {} },
          hostContext: { theme: "system", displayMode: "inline" },
        };
      }
      return {};
    });
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  it("renders a sandboxed iframe for the MCP App HTML", () => {
    const { container } = render(<McpAppHost id="call-1" app={APP} />);
    const frame = container.querySelector("iframe.mcp-app-frame");
    expect(frame).toBeTruthy();
    expect(frame?.getAttribute("sandbox")).toBe("allow-scripts");
    expect(container.querySelector(".mcp-app")?.className).toContain("bordered");
    expect(container.textContent).toContain("show_inventory");
  });

  it("answers ui/initialize through the host bridge", async () => {
    const { container } = render(<McpAppHost id="call-1" app={APP} />);
    const frame = container.querySelector("iframe.mcp-app-frame") as HTMLIFrameElement;
    // jsdom does not run srcDoc scripts; drive the bridge the same way the app would.
    window.dispatchEvent(
      new MessageEvent("message", {
        data: {
          jsonrpc: "2.0",
          id: 1,
          method: "ui/initialize",
          params: {
            appInfo: { name: "t", version: "0" },
            protocolVersion: "2026-01-26",
          },
        },
        source: frame.contentWindow,
      }),
    );
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("mcp_app_initialize"));
  });

  it("loads the app frame from its own page, so the app's inline script runs under that page's CSP", () => {
    const { container } = render(<McpAppHost id="call-1" app={APP} />);
    const frame = container.querySelector("iframe.mcp-app-frame");
    expect(frame?.getAttribute("src")).toBe("mcp-app://localhost/frame");
    expect(frame?.hasAttribute("srcdoc")).toBe(false);
    expect(frame?.getAttribute("sandbox")).toBe("allow-scripts");
  });

  it("loads the app frame from the desktop's web route in a browser", () => {
    shell.mockReturnValue(false);
    const { container } = render(<McpAppHost id="call-1" app={APP} />);
    const frame = container.querySelector("iframe.mcp-app-frame");
    expect(frame?.getAttribute("src")).toBe("/mcp-app-frame");
  });

  it("hands the app HTML to its frame once the frame says it is ready", () => {
    const { container } = render(<McpAppHost id="call-1" app={APP} />);
    const frame = container.querySelector("iframe.mcp-app-frame") as HTMLIFrameElement;
    const win = frame.contentWindow as Window;
    const post = vi.spyOn(win, "postMessage").mockImplementation(() => {});
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { jsonrpc: "2.0", method: "ui/notifications/sandbox-proxy-ready", params: {} },
        source: win,
      }),
    );
    expect(post.mock.calls).toEqual([
      [
        {
          jsonrpc: "2.0",
          method: "ui/notifications/sandbox-resource-ready",
          params: { html: APP.html },
        },
        "*",
      ],
    ]);
  });

  it("rejects unknown and prototype methods with -32601 and ignores other sources", () => {
    const { container } = render(<McpAppHost id="call-1" app={APP} />);
    const frame = container.querySelector("iframe.mcp-app-frame") as HTMLIFrameElement;
    const win = frame.contentWindow as Window;
    const post = vi.spyOn(win, "postMessage").mockImplementation(() => {});

    for (const [idx, method] of ["evil/method", "__proto__", "constructor"].entries()) {
      window.dispatchEvent(
        new MessageEvent("message", {
          data: { jsonrpc: "2.0", id: idx + 10, method, params: {} },
          source: win,
        }),
      );
    }

    // Wrong source must be ignored without replying.
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { jsonrpc: "2.0", id: 99, method: "ui/initialize", params: {} },
        source: window,
      }),
    );

    expect(invoke).not.toHaveBeenCalled();
    expect(post.mock.calls).toEqual([
      [{ jsonrpc: "2.0", id: 10, error: { code: -32601, message: "method not supported: evil/method" } }, "*"],
      [{ jsonrpc: "2.0", id: 11, error: { code: -32601, message: "method not supported: __proto__" } }, "*"],
      [{ jsonrpc: "2.0", id: 12, error: { code: -32601, message: "method not supported: constructor" } }, "*"],
    ]);
  });

  it("ignores stale tools/call failures after switching to another app", async () => {
    let rejectCall!: (err: Error) => void;
    invoke.mockImplementation((cmd: string) => {
      if (cmd === "mcp_app_call_tool") {
        return new Promise((_resolve, reject) => {
          rejectCall = reject;
        });
      }
      return Promise.resolve({});
    });
    const { container, rerender } = render(<McpAppHost id="call-1" app={APP} />);
    const frame = container.querySelector("iframe.mcp-app-frame") as HTMLIFrameElement;
    const oldWin = frame.contentWindow as Window;
    const post = vi.spyOn(oldWin, "postMessage").mockImplementation(() => {});

    window.dispatchEvent(
      new MessageEvent("message", {
        data: { jsonrpc: "2.0", id: 7, method: "tools/call", params: { name: "refresh", arguments: {} } },
        source: oldWin,
      }),
    );
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("mcp_app_call_tool", expect.anything()));

    rerender(<McpAppHost id="call-2" app={{ ...APP, resourceUri: "ui://inventory/other", tool: "other_tool" }} />);
    rejectCall(new Error("old app failed"));
    await Promise.resolve();
    await Promise.resolve();

    expect(container.querySelector(".mcp-app-status")).toBeNull();
    expect(post).not.toHaveBeenCalled();
  });

  it("registers the window message listener once across rerenders", () => {
    const addSpy = vi.spyOn(window, "addEventListener");
    const { rerender } = render(<McpAppHost id="call-1" app={APP} />);
    const callsAfterMount = addSpy.mock.calls.filter(([type]) => type === "message").length;
    expect(callsAfterMount).toBe(1);

    rerender(<McpAppHost id="call-1" app={{ ...APP, toolInput: { warehouse: "munich" } }} />);
    const callsAfterRerender = addSpy.mock.calls.filter(([type]) => type === "message").length;
    expect(callsAfterRerender).toBe(1);
    addSpy.mockRestore();
  });
});
