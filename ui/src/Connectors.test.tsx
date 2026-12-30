import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  ConnectorRow,
  ConnectorsChanged,
  GithubReadiness,
  GithubView,
  HooksPage,
} from "./api";

const READY: GithubReadiness = {
  state: "disconnected",
  summary: "Connect GitHub to prepare Git on this computer.",
  git: { state: "disconnected", message: "Not checked yet." },
  gh: { state: "disconnected", message: "Not checked yet." },
  identity: { state: "disconnected", message: "Not checked yet." },
  push: { state: "disconnected", message: "Not checked yet." },
  details: [],
  checking: false,
};

const api = vi.hoisted(() => ({
  listConnectors: vi.fn<() => Promise<ConnectorRow[]>>(),
  checkConnectors: vi.fn<() => Promise<ConnectorRow[]>>(),
  restartConnector: vi.fn<(name: string) => Promise<ConnectorsChanged>>(),
  signOutConnector: vi.fn<(name: string) => Promise<ConnectorsChanged>>(),
  disconnectConnector: vi.fn<(name: string) => Promise<ConnectorsChanged>>(),
  setConnectorEnabled: vi.fn<(name: string, on: boolean) => Promise<ConnectorsChanged>>(),
  setConnectorToolEnabled: vi.fn<(name: string, tool: string, on: boolean) => Promise<ConnectorsChanged>>(),
  signInConnector: vi.fn<(name: string) => Promise<ConnectorsChanged>>(),
  connectGithubToken: vi.fn<(name: string, token: string) => Promise<ConnectorsChanged>>(),
  connectorCatalog: vi.fn(),
  addCatalogConnector: vi.fn(),
  addConnectorConfig: vi.fn(),
  saveConnectorKey: vi.fn(),
  getHooks: vi.fn<() => Promise<HooksPage>>(),
  setHooksTrust: vi.fn<(trusted: boolean) => Promise<HooksPage>>(),
  getGithub: vi.fn<() => Promise<GithubView>>(),
  saveGithubToken: vi.fn(),
  runGithub: vi.fn(),
  getGithubReadiness: vi.fn<() => Promise<GithubReadiness>>(),
  ensureGithubReadiness: vi.fn<() => Promise<GithubReadiness>>(),
}));

vi.mock("./api", () => api);
vi.mock("./transport", () => ({
  subscribe: vi.fn(async () => () => {}),
  inShell: () => false,
}));

const ext = vi.hoisted(() => ({ openExternal: vi.fn<(url: string) => Promise<void>>() }));
vi.mock("./external", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./external")>()),
  ...ext,
}));

import {
  CONNECTOR_FILTER_THRESHOLD,
  Connectors,
  NO_MATCHING_CONNECTORS,
  PAGE_TITLE,
  TOOL_SEARCH_THRESHOLD,
} from "./Connectors";
import { GITHUB_TOKEN_URL } from "./features/connectors/GithubTokenSignIn";

function row(over: Partial<ConnectorRow>): ConnectorRow {
  return {
    name: "box",
    status: "not checked",
    tools: 0,
    error: "",
    detail: "node fake-mcp.mjs",
    account: "",
    needsSignIn: false,
    tokenSignIn: false,
    browserSignIn: true,
    keyHint: null,
    canDisconnect: true,
    enabled: true,
    toolRows: [],
    ...over,
  };
}

describe("Connectors", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    ext.openExternal.mockReset();
    ext.openExternal.mockResolvedValue(undefined);
    api.getHooks.mockResolvedValue({ folder: "/home/user/my-app", trusted: false, projectHooks: 0, rows: [], status: "" });
    api.getGithub.mockResolvedValue({ tokenSet: false, status: "" });
    api.getGithubReadiness.mockResolvedValue(READY);
    api.ensureGithubReadiness.mockResolvedValue(READY);
  });

  it("lists entries without starting them, then Check all connects them", async () => {
    api.listConnectors.mockResolvedValue([row({})]);
    api.checkConnectors.mockResolvedValue([
      row({
        status: "connected",
        tools: 2,
        toolRows: [
          { name: "search", enabled: true },
          { name: "create", enabled: false },
        ],
      }),
    ]);
    render(<Connectors />);

    expect(screen.getByRole("region", { name: PAGE_TITLE })).toBeInTheDocument();
    const box = await screen.findByRole("listitem", { name: "box" });
    expect(box).toHaveTextContent("Not checked");
    expect(box).toHaveTextContent("node fake-mcp.mjs");
    expect(api.checkConnectors).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Check all" }));
    expect(await within(box).findByText("Connected · 2 tools")).toBeInTheDocument();
    expect(api.checkConnectors).toHaveBeenCalledTimes(1);
    const summary = within(box).getByText("Tools (2)");
    expect(summary.closest("details")).not.toHaveAttribute("open");
    await userEvent.click(summary);
    const tools = within(box).getByRole("list", { name: "box tools" });
    expect(within(tools).queryByRole("checkbox")).toBeNull();
    expect(within(tools).getByRole("switch", { name: "box search on" })).toBeChecked();
    expect(within(tools).getByRole("switch", { name: "box create on" })).not.toBeChecked();
  });

  it("keeps a live connected row after remount without calling Check", async () => {
    const live = row({
      status: "connected",
      tools: 1,
      toolRows: [{ name: "echo", enabled: true }],
    });
    api.listConnectors.mockResolvedValue([live]);
    const first = render(<Connectors />);
    expect(await screen.findByText("Connected · 1 tool")).toBeInTheDocument();
    expect(api.checkConnectors).not.toHaveBeenCalled();
    first.unmount();

    api.listConnectors.mockClear();
    api.listConnectors.mockResolvedValue([live]);
    render(<Connectors />);
    expect(await screen.findByText("Connected · 1 tool")).toBeInTheDocument();
    expect(api.listConnectors).toHaveBeenCalledTimes(1);
    expect(api.checkConnectors).not.toHaveBeenCalled();
  });

  it("lists a server whose payload has no tool rows", async () => {
    api.listConnectors.mockResolvedValue([row({ toolRows: undefined } as unknown as Partial<ConnectorRow>)]);
    render(<Connectors />);
    const box = await screen.findByRole("listitem", { name: "box" });
    expect(box).toHaveTextContent("node fake-mcp.mjs");
    expect(within(box).queryByRole("list", { name: "box tools" })).toBeNull();
  });

  it("turns one tool off for chat", async () => {
    api.listConnectors.mockResolvedValue([
      row({
        status: "connected",
        tools: 2,
        toolRows: [
          { name: "search", enabled: true },
          { name: "create", enabled: true },
        ],
      }),
    ]);
    api.setConnectorToolEnabled.mockResolvedValue({
      status: "Turned off box's create",
      rows: [
        row({
          status: "connected",
          tools: 1,
          toolRows: [
            { name: "search", enabled: true },
            { name: "create", enabled: false },
          ],
        }),
      ],
    });
    render(<Connectors />);
    const box = await screen.findByRole("listitem", { name: "box" });
    await userEvent.click(within(box).getByText("Tools (2)"));
    await userEvent.click(within(box).getByRole("switch", { name: "box create on" }));
    expect(api.setConnectorToolEnabled).toHaveBeenCalledWith("box", "create", false);
    expect(await screen.findByRole("status")).toHaveTextContent("Turned off box's create");
    expect(within(box).getByRole("switch", { name: "box create on" })).not.toBeChecked();
  });

  it("shows a server's error and reconnects it", async () => {
    api.listConnectors.mockResolvedValue([
      row({ status: "error", error: "spawn /no/such/binary: not found" }),
    ]);
    api.restartConnector.mockResolvedValue({
      status: "Reconnected box",
      rows: [row({ status: "connected", tools: 1 })],
    });
    render(<Connectors />);

    const box = await screen.findByRole("listitem", { name: "box" });
    expect(box).toHaveTextContent("Not connected");
    expect(box).toHaveTextContent("spawn /no/such/binary: not found");

    await userEvent.click(within(box).getByRole("button", { name: "Reconnect" }));
    expect(api.restartConnector).toHaveBeenCalledWith("box");
    expect(await screen.findByRole("status")).toHaveTextContent("Reconnected box");
    expect(box).toHaveTextContent("Connected · 1 tool");
    expect(box).not.toHaveTextContent("not found");
  });

  it("disconnects only after the question is answered", async () => {
    api.listConnectors.mockResolvedValue([row({}), row({ name: "linear" })]);
    api.disconnectConnector.mockResolvedValue({
      status: "Disconnected box",
      rows: [row({ name: "linear" })],
    });
    render(<Connectors />);

    const box = await screen.findByRole("listitem", { name: "box" });
    await userEvent.click(within(box).getByRole("button", { name: "Disconnect…" }));
    expect(api.disconnectConnector).not.toHaveBeenCalled();
    const question = within(box).getByRole("group", { name: "Disconnect box?" });
    expect(screen.getAllByRole("group")).toHaveLength(1);
    expect(question).toHaveTextContent("its sign-in and saved token are deleted");

    await userEvent.click(within(question).getByRole("button", { name: "Keep" }));
    expect(api.disconnectConnector).not.toHaveBeenCalled();
    expect(within(box).queryByRole("group")).not.toBeInTheDocument();

    await userEvent.click(within(box).getByRole("button", { name: "Disconnect…" }));
    await userEvent.click(within(box).getByRole("button", { name: "Disconnect" }));
    expect(api.disconnectConnector).toHaveBeenCalledWith("box");
    expect(await screen.findByRole("status")).toHaveTextContent("Disconnected box");
    expect(screen.queryByRole("listitem", { name: "box" })).not.toBeInTheDocument();
    expect(screen.getByRole("listitem", { name: "linear" })).toBeInTheDocument();
  });

  it("gives a token server a token box that saves at once instead of a dead Sign in", async () => {
    const hint = "Create a fine-grained personal access token.";
    api.listConnectors.mockResolvedValue([row({ name: "exa", detail: "https://mcp.example.com/exa", keyHint: hint })]);
    api.saveConnectorKey.mockResolvedValue({
      status: "Saved exa's key",
      rows: [row({ name: "exa", detail: "https://mcp.example.com/exa" })],
    });
    render(<Connectors />);

    const exa = await screen.findByRole("listitem", { name: "exa" });
    expect(exa).toHaveTextContent("Needs a token.");
    expect(within(exa).queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
    const field = within(exa).getByLabelText("exa token");
    expect(field).toHaveAttribute("type", "password");
    expect(field).toHaveAttribute("placeholder", hint);
    const save = within(exa).getByRole("button", { name: "Save token" });
    expect(save).toBeDisabled();

    await userEvent.type(field, "fake_token_for_tests");
    await userEvent.click(save);
    expect(api.saveConnectorKey).toHaveBeenCalledWith("exa", "fake_token_for_tests");
    expect(api.saveConnectorKey).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("group", { name: "Save the exa key?" })).not.toBeInTheDocument();
    expect(await screen.findByRole("status")).toHaveTextContent("Saved exa's key");
    const saved = screen.getByRole("listitem", { name: "exa" });
    expect(saved).not.toHaveTextContent("Needs a token.");
    expect(within(saved).queryByLabelText("exa token")).not.toBeInTheDocument();
  });

  it("gives an unsigned GitHub row Sign in that opens the browser sign-in, with no token box", async () => {
    api.listConnectors.mockResolvedValue([
      row({ name: "github", detail: "https://mcp.example.com/gh", needsSignIn: true }),
    ]);
    api.signInConnector.mockResolvedValue({
      status: "Signed in to github",
      rows: [row({ name: "github", detail: "https://mcp.example.com/gh", account: "Signed in to github" })],
    });
    render(<Connectors />);

    const github = await screen.findByRole("listitem", { name: "github" });
    expect(within(github).queryByLabelText("github token")).not.toBeInTheDocument();
    await userEvent.click(within(github).getByRole("button", { name: "Sign in" }));
    expect(api.signInConnector).toHaveBeenCalledTimes(1);
    expect(api.signInConnector).toHaveBeenCalledWith("github");
    expect(await screen.findByRole("status")).toHaveTextContent("Signed in to github");
  });

  const GITHUB_MCP = "http https://api.githubcopilot.com/mcp/";

  function githubRow(over: Partial<ConnectorRow>): ConnectorRow {
    return row({
      name: "github",
      detail: GITHUB_MCP,
      status: "error",
      error: "GitHub needs a token: paste one on its row under MCPs & Connectors",
      needsSignIn: true,
      tokenSignIn: true,
      browserSignIn: false,
      ...over,
    });
  }

  it("gives the GitHub row a token path instead of a Sign in that can only fail", async () => {
    api.listConnectors.mockResolvedValue([githubRow({})]);
    api.connectGithubToken.mockResolvedValue({
      status: "Saved the token and connected github",
      rows: [githubRow({ status: "connected", tools: 3, error: "", needsSignIn: false })],
    });
    render(<Connectors />);

    const github = await screen.findByRole("listitem", { name: "github" });
    expect(within(github).queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
    expect(GITHUB_TOKEN_URL).toBe("https://github.com/settings/tokens/new?description=Nyx%20Agent&scopes=repo,read:org");
    await userEvent.click(within(github).getByRole("button", { name: "Create token" }));
    expect(ext.openExternal).toHaveBeenCalledWith(GITHUB_TOKEN_URL);

    const save = within(github).getByRole("button", { name: "Save and connect" });
    expect(save).toBeDisabled();
    await userEvent.type(within(github).getByLabelText("Paste a GitHub token to connect"), "ghp_FAKE0000");
    await userEvent.click(save);
    expect(api.connectGithubToken).toHaveBeenCalledTimes(1);
    expect(api.connectGithubToken).toHaveBeenCalledWith("github", "ghp_FAKE0000");
    expect(await screen.findByRole("status")).toHaveTextContent("Saved the token and connected github");
    const connected = await screen.findByRole("listitem", { name: "github" });
    expect(connected).toHaveTextContent("Connected · 3 tools");
    expect(within(connected).queryByLabelText("Paste a GitHub token to connect")).not.toBeInTheDocument();
  });

  it("keeps the GitHub token box when GitHub turns the token down", async () => {
    api.listConnectors.mockResolvedValue([githubRow({})]);
    api.connectGithubToken.mockRejectedValue(
      new Error("GitHub turned that token down. Check that it hasn't expired and was made with the repo scope, then paste it again."),
    );
    api.checkConnectors.mockResolvedValue([githubRow({})]);
    render(<Connectors />);

    const github = await screen.findByRole("listitem", { name: "github" });
    await userEvent.type(within(github).getByLabelText("Paste a GitHub token to connect"), "ghp_FAKE0001");
    await userEvent.click(within(github).getByRole("button", { name: "Save and connect" }));
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("GitHub turned that token down.");
    expect(status).toHaveClass("status--error");
    expect(api.checkConnectors).toHaveBeenCalledTimes(1);
    const again = await screen.findByRole("listitem", { name: "github" });
    expect(within(again).getByLabelText("Paste a GitHub token to connect")).toHaveValue("");
  });

  it("a revoked Notion grant shows Sign in again on the row and signs in without a stuck error", async () => {
    const revoked = "notion: sign in again (OAuth grant revoked). Use Sign in on its row under MCPs & Connectors";
    api.listConnectors.mockResolvedValue([
      row({ name: "notion", status: "error", error: revoked, account: "Signed in to notion", needsSignIn: false }),
    ]);
    api.signInConnector.mockResolvedValue({
      status: "Signed in to notion",
      rows: [
        row({
          name: "notion",
          status: "connected",
          tools: 2,
          account: "Signed in to notion",
          toolRows: [{ name: "notion-search", enabled: true }],
        }),
      ],
    });
    render(<Connectors />);

    const notion = await screen.findByRole("listitem", { name: "notion" });
    expect(notion).toHaveTextContent("Not connected");
    expect(notion).toHaveTextContent(revoked);
    expect(notion).toHaveTextContent("Needs a sign-in.");
    await userEvent.click(within(notion).getByRole("button", { name: "Sign in again" }));
    expect(api.signInConnector).toHaveBeenCalledWith("notion");
    const fixed = await screen.findByRole("listitem", { name: "notion" });
    expect(fixed).toHaveTextContent("Connected · 2 tools");
    expect(fixed).not.toHaveTextContent("sign in again");
    expect(within(fixed).queryByRole("button", { name: "Sign in again" })).not.toBeInTheDocument();
  });

  it("offers sign out when signed in and Sign in when it needs one", async () => {
    api.listConnectors.mockResolvedValue([
      row({ name: "linear", account: "Signed in to Linear as ada@example.com" }),
      row({ name: "notion", needsSignIn: true }),
      row({ name: "computer-use", canDisconnect: false }),
      row({ name: "off", status: "disabled", enabled: false }),
    ]);
    api.signOutConnector.mockResolvedValue({
      status: "Signed out of linear",
      rows: [row({ name: "linear", needsSignIn: true })],
    });
    render(<Connectors />);

    const notion = await screen.findByRole("listitem", { name: "notion" });
    expect(notion).toHaveTextContent("Needs a sign-in.");
    expect(within(notion).getByRole("button", { name: "Sign in" })).toBeInTheDocument();
    const desktop = screen.getByRole("listitem", { name: "computer-use" });
    expect(within(desktop).queryByRole("button", { name: "Disconnect…" })).not.toBeInTheDocument();
    const off = screen.getByRole("listitem", { name: "off" });
    expect(off).toHaveTextContent("Off");
    expect(within(off).queryByRole("button", { name: "Reconnect" })).not.toBeInTheDocument();

    const linear = screen.getByRole("listitem", { name: "linear" });
    expect(linear).toHaveTextContent("Signed in to Linear as ada@example.com");
    await userEvent.click(within(linear).getByRole("button", { name: "Sign out" }));
    expect(api.signOutConnector).toHaveBeenCalledWith("linear");
    expect(await screen.findByRole("status")).toHaveTextContent("Signed out of linear");
  });

  it("says when there are none and keeps Check all off", async () => {
    api.listConnectors.mockResolvedValue([]);
    render(<Connectors />);
    expect(await screen.findByText("No connectors yet. Add one from the catalog or paste a config.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Check all" })).toBeDisabled();
  });
  it("the switch turns a connector off and Sign in waits for the browser", async () => {
    api.listConnectors.mockResolvedValue([row({}), row({ name: "notion", needsSignIn: true })]);
    api.setConnectorEnabled.mockResolvedValue({
      status: "Turned off box",
      rows: [row({ status: "disabled", enabled: false }), row({ name: "notion", needsSignIn: true })],
    });
    api.signInConnector.mockResolvedValue({
      status: "Signed in to Notion as ada@example.com",
      rows: [row({}), row({ name: "notion", account: "Signed in to Notion as ada@example.com" })],
    });
    render(<Connectors />);
    const box = await screen.findByRole("listitem", { name: "box" });
    const toggle = within(box).getByRole("switch", { name: "box on" });
    expect(toggle).toBeChecked();
    await userEvent.click(toggle);
    expect(api.setConnectorEnabled).toHaveBeenCalledWith("box", false);
    expect(await screen.findByRole("status")).toHaveTextContent("Turned off box");
    expect(within(screen.getByRole("listitem", { name: "box" })).getByRole("switch")).not.toBeChecked();

    const notion = screen.getByRole("listitem", { name: "notion" });
    expect(within(notion).queryByRole("group")).not.toBeInTheDocument();
    await userEvent.click(within(notion).getByRole("button", { name: "Sign in" }));
    expect(api.signInConnector).toHaveBeenCalledTimes(1);
    expect(api.signInConnector).toHaveBeenCalledWith("notion");
    expect(within(notion).queryByRole("group")).not.toBeInTheDocument();
    expect(await screen.findByRole("status")).toHaveTextContent("Signed in to Notion as ada@example.com");
  });

  it("lists the tools after a sign-in that connects", async () => {
    api.listConnectors.mockResolvedValue([row({ name: "notion", needsSignIn: true })]);
    api.signInConnector.mockResolvedValue({
      status: "Signed in to notion",
      rows: [
        row({
          name: "notion",
          status: "connected",
          tools: 1,
          account: "Signed in to notion",
          needsSignIn: false,
          toolRows: [{ name: "echo", enabled: true }],
        }),
      ],
    });
    render(<Connectors />);
    const notion = await screen.findByRole("listitem", { name: "notion" });
    await userEvent.click(within(notion).getByRole("button", { name: "Sign in" }));
    const connected = await screen.findByRole("listitem", { name: "notion" });
    expect(connected).toHaveTextContent("Connected · 1 tool");
    expect(connected).toHaveTextContent("echo");
    expect(await screen.findByRole("status")).toHaveClass("status--ok");
  });

  it("shows a failed connect on the row, not a success line", async () => {
    api.listConnectors.mockResolvedValue([row({ name: "notion", needsSignIn: true })]);
    api.signInConnector.mockRejectedValue(new Error("HTTP 401"));
    api.checkConnectors.mockResolvedValue([
      row({
        name: "notion",
        status: "error",
        error: "HTTP 401",
        account: "Signed in to notion",
        needsSignIn: false,
      }),
    ]);
    render(<Connectors />);
    const notion = await screen.findByRole("listitem", { name: "notion" });
    await userEvent.click(within(notion).getByRole("button", { name: "Sign in" }));
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("HTTP 401");
    expect(status).toHaveClass("status--error");
    const failed = await screen.findByRole("listitem", { name: "notion" });
    expect(failed).toHaveTextContent("Not connected");
    expect(failed).toHaveTextContent("HTTP 401");
    expect(api.checkConnectors).toHaveBeenCalled();
  });

  it("the web remote lists and checks but adds and switches nothing", async () => {
    api.listConnectors.mockResolvedValue([row({ name: "notion", needsSignIn: true, account: "user@example.com" })]);
    render(<Connectors remote />);
    const notion = await screen.findByRole("listitem", { name: "notion" });
    expect(screen.queryByRole("button", { name: "Add…" })).not.toBeInTheDocument();
    expect(within(notion).queryByRole("switch")).not.toBeInTheDocument();
    expect(within(notion).queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
    expect(within(notion).queryByRole("button", { name: "Sign out" })).not.toBeInTheDocument();
    expect(within(notion).queryByRole("button", { name: "Disconnect…" })).not.toBeInTheDocument();
    expect(screen.getByText(/Add, sign in and switch connectors in Nyx Agent on your computer/)).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Hooks" })).not.toBeInTheDocument();
    expect(api.getHooks).not.toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "GitHub" })).not.toBeInTheDocument();
    expect(api.getGithub).not.toHaveBeenCalled();
  });

  it("shows Try again when initial connector load fails and recovers on retry", async () => {
    api.listConnectors
      .mockRejectedValueOnce("mcp.json is unreadable")
      .mockResolvedValueOnce([row({ name: "notion" })]);
    render(<Connectors />);
    expect(await screen.findByRole("status")).toHaveTextContent("mcp.json is unreadable");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("listitem", { name: "notion" })).toBeInTheDocument();
  });

  it("surfaces error state when connectGithubToken returns an error row", async () => {
    const ghRow = row({
      name: "github",
      status: "error",
      needsSignIn: true,
      tokenSignIn: true,
      browserSignIn: false,
      error: "401 Unauthorized",
    });
    api.listConnectors.mockResolvedValue([ghRow]);
    api.connectGithubToken.mockResolvedValue({ rows: [ghRow], status: "Token saved." });
    render(<Connectors />);
    const input = await screen.findByLabelText("Paste a GitHub token to connect");
    await userEvent.type(input, "ghp_invalidtoken123456{Enter}");
    expect(await screen.findByRole("status")).toHaveTextContent("401 Unauthorized");
    expect(screen.getByRole("status")).toHaveClass("status--error");
  });

  it("shows this folder's hooks under the connectors on the computer", async () => {
    api.listConnectors.mockResolvedValue([]);
    render(<Connectors />);
    const hooks = await screen.findByRole("region", { name: "Hooks" });
    expect(await within(hooks).findByText(/No hooks yet/)).toBeInTheDocument();
    expect(within(hooks).getByRole("button", { name: "Trust this folder's hooks…" })).toBeEnabled();
    expect(api.getHooks).toHaveBeenCalledTimes(1);
    const github = screen.getByRole("region", { name: "GitHub" });
    expect(await within(github).findByText(/Paste a personal access token/)).toBeInTheDocument();
    expect(within(github).getByRole("button", { name: "Who am I" })).toBeDisabled();
  });

  it("preserves saved per-tool state in a closed Tools disclosure without changing defaults", async () => {
    api.listConnectors.mockResolvedValue([
      row({
        status: "connected",
        tools: 2,
        toolRows: [
          { name: "read", enabled: true },
          { name: "write", enabled: false },
          { name: "delete", enabled: false },
          { name: "list", enabled: true },
        ],
      }),
    ]);
    render(<Connectors />);
    const box = await screen.findByRole("listitem", { name: "box" });
    const summary = within(box).getByText("Tools (4)");
    expect(summary.closest("details")).not.toHaveAttribute("open");
    expect(api.setConnectorToolEnabled).not.toHaveBeenCalled();
    expect(within(box).queryByRole("searchbox")).toBeNull();

    await userEvent.click(summary);
    expect(within(box).getByRole("switch", { name: "box read on" })).toBeChecked();
    expect(within(box).getByRole("switch", { name: "box write on" })).not.toBeChecked();
    expect(within(box).getByRole("switch", { name: "box delete on" })).not.toBeChecked();
    expect(within(box).getByRole("switch", { name: "box list on" })).toBeChecked();
    expect(api.setConnectorToolEnabled).not.toHaveBeenCalled();
  });

  it("supports Turn all on, Turn all off, and search when there are many tools", async () => {
    const many = Array.from({ length: TOOL_SEARCH_THRESHOLD + 2 }, (_, i) => ({
      name: i % 2 === 0 ? `issue_${i}` : `repo_${i}`,
      enabled: i < 2,
    }));
    api.listConnectors.mockResolvedValue([
      row({ status: "connected", tools: 2, toolRows: many }),
    ]);
    api.setConnectorToolEnabled.mockImplementation(async (_name, tool, on) => {
      const idx = many.findIndex((t) => t.name === tool);
      if (idx >= 0) many[idx] = { ...many[idx]!, enabled: on };
      return {
        status: `${on ? "Turned on" : "Turned off"} box's ${tool}`,
        rows: [row({ status: "connected", tools: many.filter((t) => t.enabled).length, toolRows: [...many] })],
      };
    });

    render(<Connectors />);
    const box = await screen.findByRole("listitem", { name: "box" });
    await userEvent.click(within(box).getByText(`Tools (${many.length})`));

    const search = within(box).getByRole("searchbox", { name: "Search box tools" });
    await userEvent.type(search, "issue");
    expect(within(box).getByRole("switch", { name: "box issue_0 on" })).toBeInTheDocument();
    expect(within(box).queryByRole("switch", { name: "box repo_1 on" })).toBeNull();
    await userEvent.clear(search);
    expect(within(box).getByRole("switch", { name: "box repo_1 on" })).toBeInTheDocument();

    await userEvent.click(within(box).getByRole("button", { name: "Turn all on" }));
    expect(api.setConnectorToolEnabled).toHaveBeenCalledTimes(many.length - 2);
    expect(await screen.findByRole("status")).toHaveTextContent("Turned on all box tools");

    api.setConnectorToolEnabled.mockClear();
    await userEvent.click(within(box).getByRole("button", { name: "Turn all off" }));
    expect(api.setConnectorToolEnabled).toHaveBeenCalledTimes(many.length);
    expect(await screen.findByRole("status")).toHaveTextContent("Turned off all box tools");
  });

  it("toggles connector and tool Toggle switches from the keyboard", async () => {
    api.listConnectors.mockResolvedValue([
      row({
        status: "connected",
        tools: 1,
        toolRows: [{ name: "search", enabled: true }],
      }),
    ]);
    api.setConnectorToolEnabled.mockResolvedValue({
      status: "Turned off box's search",
      rows: [
        row({
          status: "connected",
          tools: 0,
          toolRows: [{ name: "search", enabled: false }],
        }),
      ],
    });
    render(<Connectors />);
    const box = await screen.findByRole("listitem", { name: "box" });
    await userEvent.click(within(box).getByText("Tools (1)"));

    const toolSwitch = within(box).getByRole("switch", { name: "box search on" });
    toolSwitch.focus();
    await userEvent.keyboard(" ");
    expect(api.setConnectorToolEnabled).toHaveBeenCalledWith("box", "search", false);
    expect(within(box).getByRole("switch", { name: "box search on" })).not.toBeChecked();
  });

  it("shows status feedback from ConnectorAdd on the parent page after closing the sheet", async () => {
    api.listConnectors.mockResolvedValue([]);
    api.connectorCatalog.mockResolvedValue({
      rows: [
        {
          id: "deepwiki",
          name: "DeepWiki",
          publisher: "Devin",
          category: "Docs",
          description: "Repo wiki",
          auth: "none",
          keyHint: "",
          target: "npx deepwiki",
          installed: false,
          source: "https://docs.devin.ai/work-with-devin/deepwiki-mcp",
          permissions: "Reads public repos.",
          tools: [],
        },
      ],
      note: null,
    });
    api.addCatalogConnector.mockResolvedValue({
      status: "Added DeepWiki",
      rows: [row({ name: "deepwiki", status: "not checked" })],
    });

    render(<Connectors />);
    await screen.findByText("Add…");
    await userEvent.click(screen.getByRole("button", { name: "Add…" }));
    const item = await screen.findByRole("listitem", { name: "DeepWiki" });
    await userEvent.click(within(item).getByRole("button", { name: "Add" }));
    const picker = await screen.findByRole("dialog", { name: "Pick tools for DeepWiki" });
    await userEvent.click(within(picker).getByRole("button", { name: "Add with selected tools" }));
    await screen.findByRole("listitem", { name: "deepwiki" });
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.getByRole("status")).toHaveTextContent("Added DeepWiki");
  });

  function sixInstalled(): ConnectorRow[] {
    return [
      row({ name: "github", detail: "https://mcp.example.com/gh", account: "octocat" }),
      row({ name: "notion", detail: "https://mcp.notion.com/mcp", needsSignIn: true }),
      row({ name: "linear", status: "error", error: "timeout" }),
      row({
        name: "slack",
        status: "error",
        error: "slack: sign in again (OAuth grant revoked).",
        account: "Signed in to slack",
      }),
      row({ name: "box", status: "disabled", enabled: false, detail: "node box.mjs" }),
      row({ name: "memory", detail: "npx memory-server" }),
    ];
  }

  function filterPills() {
    return screen.getByRole("group", { name: "Filter connectors" });
  }

  it("hides the installed search and status pills until six connectors are listed", async () => {
    api.listConnectors.mockResolvedValue(sixInstalled().slice(0, CONNECTOR_FILTER_THRESHOLD - 1));
    render(<Connectors />);
    expect(await screen.findByRole("listitem", { name: "github" })).toBeInTheDocument();
    expect(screen.queryByRole("searchbox", { name: "Search installed connectors" })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Filter connectors" })).not.toBeInTheDocument();
  });

  it("filters the installed list by search and status pills, and Clear restores it", async () => {
    api.listConnectors.mockResolvedValue(sixInstalled());
    render(<Connectors />);
    expect(await screen.findByRole("listitem", { name: "memory" })).toBeInTheDocument();
    const search = screen.getByRole("searchbox", { name: "Search installed connectors" });
    const pills = filterPills();
    expect(within(pills).getByRole("button", { name: "All" })).toHaveAttribute("aria-pressed", "true");

    await userEvent.type(search, "notion.com");
    expect(screen.getByRole("listitem", { name: "notion" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "github" })).not.toBeInTheDocument();

    await userEvent.clear(search);
    await userEvent.type(search, "octocat");
    expect(screen.getByRole("listitem", { name: "github" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "notion" })).not.toBeInTheDocument();

    await userEvent.clear(search);
    await userEvent.type(search, "memory-server");
    expect(screen.getByRole("listitem", { name: "memory" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "box" })).not.toBeInTheDocument();

    await userEvent.clear(search);
    await userEvent.click(within(pills).getByRole("button", { name: "Needs attention" }));
    expect(screen.getByRole("listitem", { name: "notion" })).toBeInTheDocument();
    expect(screen.getByRole("listitem", { name: "linear" })).toBeInTheDocument();
    expect(screen.getByRole("listitem", { name: "slack" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "github" })).not.toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "box" })).not.toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "memory" })).not.toBeInTheDocument();

    await userEvent.click(within(pills).getByRole("button", { name: "Off" }));
    expect(screen.getByRole("listitem", { name: "box" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "notion" })).not.toBeInTheDocument();

    await userEvent.click(within(pills).getByRole("button", { name: "Needs attention" }));
    await userEvent.type(search, "notion");
    expect(screen.getByRole("listitem", { name: "notion" })).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "linear" })).not.toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "slack" })).not.toBeInTheDocument();

    await userEvent.clear(search);
    await userEvent.type(search, "no-such-connector");
    expect(screen.getByText(NO_MATCHING_CONNECTORS)).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "notion" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(search).toHaveValue("");
    expect(within(pills).getByRole("button", { name: "All" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByText(NO_MATCHING_CONNECTORS)).not.toBeInTheDocument();
    for (const name of ["github", "notion", "linear", "slack", "box", "memory"]) {
      expect(screen.getByRole("listitem", { name })).toBeInTheDocument();
    }
  });
});
