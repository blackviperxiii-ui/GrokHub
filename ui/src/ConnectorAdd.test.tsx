import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogRow, ConnectorRow, ConnectorsChanged } from "./api";

const api = vi.hoisted(() => ({
  connectorCatalog: vi.fn(),
  addCatalogConnector: vi.fn<(id: string, includeTools?: string[] | null) => Promise<ConnectorsChanged>>(),
  addConnectorConfig: vi.fn<(text: string) => Promise<ConnectorsChanged>>(),
  saveConnectorKey: vi.fn(),
  signInConnector: vi.fn<(name: string) => Promise<ConnectorsChanged>>(),
}));

vi.mock("./api", () => api);

import { ConnectorAdd } from "./ConnectorAdd";

function entry(over: Partial<CatalogRow>): CatalogRow {
  return {
    id: "brave-search",
    name: "Brave Search",
    publisher: "Brave",
    category: "Search",
    description: "Web search",
    auth: "key",
    keyHint: "Get one at the Brave dashboard.",
    target: "npx brave",
    installed: false,
    source: "https://github.com/brave/brave-search-mcp-server",
    permissions: "Sends search queries to Brave with your API key.",
    tools: [],
    ...over,
  };
}

function row(name: string): ConnectorRow {
  return {
    name,
    status: "not checked",
    tools: 0,
    error: "",
    detail: "",
    account: "",
    needsSignIn: false,
    tokenSignIn: false,
    browserSignIn: true,
    keyHint: null,
    canDisconnect: true,
    enabled: true,
    toolRows: [],
  };
}

function oauthRow(over: Partial<ConnectorRow>): ConnectorRow {
  return { ...row("linear"), needsSignIn: true, ...over };
}

const LINEAR = entry({
  id: "linear",
  name: "Linear",
  auth: "oauth",
  keyHint: "",
  permissions: "Reads and edits your Linear issues.",
});

describe("ConnectorAdd", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("searches the catalog, picks tools, adds one and saves its key at once", async () => {
    api.connectorCatalog.mockResolvedValue({
      rows: [
        entry({}),
        entry({
          id: "deepwiki",
          name: "DeepWiki",
          description: "Repo wiki",
          auth: "none",
          tools: ["ask_wiki_question", "read_wiki_contents", "read_wiki_structure"],
          source: "https://docs.devin.ai/work-with-devin/deepwiki-mcp",
          permissions: "Sends public GitHub repo questions to DeepWiki.",
        }),
      ],
      note: null,
    });
    api.addCatalogConnector.mockResolvedValue({
      status: "Added Brave Search. Paste its key to finish",
      rows: [row("brave-search")],
    });
    api.saveConnectorKey.mockResolvedValue({
      status: "Saved the key for brave-search",
      rows: [row("brave-search")],
    });
    const onChanged = vi.fn();
    render(<ConnectorAdd installed={null} onChanged={onChanged} onClose={() => {}} />);
    expect(api.connectorCatalog).toHaveBeenCalledWith(false);
    await screen.findByRole("listitem", { name: "Brave Search" });
    await userEvent.type(screen.getByRole("textbox", { name: "Search connectors" }), "wiki");
    expect(screen.queryByRole("listitem", { name: "Brave Search" })).not.toBeInTheDocument();
    await userEvent.clear(screen.getByRole("textbox", { name: "Search connectors" }));

    const brave = screen.getByRole("listitem", { name: "Brave Search" });
    expect(brave).toHaveTextContent("Needs an API key");
    await userEvent.click(within(brave).getByRole("button", { name: "Add" }));
    const picker = await screen.findByRole("dialog", { name: "Pick tools for Brave Search" });
    expect(picker).toHaveTextContent("Tools load after connect");
    await userEvent.click(within(picker).getByRole("button", { name: "Add with selected tools" }));
    expect(api.addCatalogConnector).toHaveBeenCalledWith("brave-search", null);
    expect(onChanged).toHaveBeenCalled();
    const field = await within(brave).findByLabelText("Brave Search API key");
    expect(field).toHaveAttribute("type", "password");
    await userEvent.type(field, "sk-test-key");
    await userEvent.click(within(brave).getByRole("button", { name: "Save key" }));
    expect(api.saveConnectorKey).toHaveBeenCalledWith("brave-search", "sk-test-key");
    expect(field).toHaveValue("");

    expect(screen.queryByRole("group", { name: "Save the brave-search key?" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Deny" })).not.toBeInTheDocument();
    expect(await screen.findByRole("status")).toHaveTextContent("Saved the key for brave-search");
  });

  it("writes an include list when a subset of tools is picked", async () => {
    api.connectorCatalog.mockResolvedValue({
      rows: [
        entry({
          id: "deepwiki",
          name: "DeepWiki",
          auth: "none",
          tools: ["ask_wiki_question", "read_wiki_contents", "read_wiki_structure"],
          source: "https://docs.devin.ai/work-with-devin/deepwiki-mcp",
          permissions: "Sends public GitHub repo questions to DeepWiki.",
        }),
      ],
      note: null,
    });
    api.addCatalogConnector.mockResolvedValue({
      status: "Added DeepWiki",
      rows: [row("deepwiki")],
    });
    render(<ConnectorAdd installed={null} onChanged={() => {}} onClose={() => {}} />);
    const deep = await screen.findByRole("listitem", { name: "DeepWiki" });
    await userEvent.click(within(deep).getByRole("button", { name: "Add" }));
    const picker = await screen.findByRole("dialog", { name: "Pick tools for DeepWiki" });
    await userEvent.click(within(picker).getByRole("switch", { name: "DeepWiki read_wiki_contents on" }));
    await userEvent.click(within(picker).getByRole("button", { name: "Add with selected tools" }));
    expect(api.addCatalogConnector).toHaveBeenCalledWith("deepwiki", [
      "ask_wiki_question",
      "read_wiki_structure",
    ]);
  });

  it("refreshes only on click and adds from a pasted config", async () => {
    api.connectorCatalog.mockResolvedValue({ rows: [], note: null });
    api.addConnectorConfig.mockResolvedValue({ status: "Imported one, two", rows: [row("one"), row("two")] });
    render(<ConnectorAdd installed={null} onChanged={() => {}} onClose={() => {}} />);
    expect(api.connectorCatalog).toHaveBeenCalledTimes(1);
    api.connectorCatalog.mockResolvedValue({ rows: [], note: "Updated 2 connectors from the official registry." });
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(api.connectorCatalog).toHaveBeenLastCalledWith(true);
    expect(await screen.findByRole("status")).toHaveTextContent("Updated 2 connectors");

    await userEvent.click(screen.getByRole("tab", { name: "Paste config" }));
    const box = screen.getByRole("textbox", { name: "mcpServers config" });
    await userEvent.click(box);
    await userEvent.paste('{"mcpServers":{"one":{"command":"echo"},"two":{"command":"echo"}}}');
    await userEvent.click(screen.getByRole("button", { name: "Add from config" }));
    expect(api.addConnectorConfig).toHaveBeenCalledWith(
      '{"mcpServers":{"one":{"command":"echo"},"two":{"command":"echo"}}}',
    );
    expect(await screen.findByRole("status")).toHaveTextContent("Imported one, two");
    expect(box).toHaveValue("");
  });

  it("moves How to add tabs with Arrow / Home / End", async () => {
    api.connectorCatalog.mockResolvedValue({ rows: [], note: null });
    render(<ConnectorAdd installed={null} onChanged={() => {}} onClose={() => {}} />);
    const catalog = await screen.findByRole("tab", { name: "Catalog" });
    const paste = screen.getByRole("tab", { name: "Paste config" });
    const list = screen.getByRole("tablist", { name: "How to add" });
    expect(within(list).queryByRole("button", { name: "Close" })).toBeNull();
    catalog.focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(paste).toHaveAttribute("aria-selected", "true");
    expect(paste).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(catalog).toHaveAttribute("aria-selected", "true");
    expect(catalog).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(paste).toHaveAttribute("aria-selected", "true");
  });

  it("distinguishes an empty catalog from a search miss", async () => {
    api.connectorCatalog.mockResolvedValue({ rows: [], note: null });
    render(<ConnectorAdd installed={null} onChanged={() => {}} onClose={() => {}} />);
    expect(await screen.findByText("No connectors in the catalog yet.")).toBeInTheDocument();
    expect(screen.queryByText("No connector matches.")).not.toBeInTheDocument();

    await userEvent.type(screen.getByRole("textbox", { name: "Search connectors" }), "zzz");
    expect(screen.getByText("No connector matches.")).toBeInTheDocument();
    expect(screen.queryByText("No connectors in the catalog yet.")).not.toBeInTheDocument();
  });

  it("dismisses the tool picker first and then closes the dialog on Escape", async () => {
    const onClose = vi.fn();
    api.connectorCatalog.mockResolvedValue({ rows: [entry({ id: "brave-search", name: "Brave Search" })], note: null });
    render(<ConnectorAdd installed={null} onChanged={() => {}} onClose={onClose} />);
    const brave = await screen.findByRole("listitem", { name: "Brave Search" });
    await userEvent.click(within(brave).getByRole("button", { name: "Add" }));
    expect(await screen.findByRole("dialog", { name: "Pick tools for Brave Search" })).toBeInTheDocument();

    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Pick tools for Brave Search" })).toBeNull();
    expect(onClose).not.toHaveBeenCalled();

    await userEvent.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("replaces loading state with Try again on catalog load failure and retries", async () => {
    api.connectorCatalog
      .mockRejectedValueOnce(new Error("catalog unreachable"))
      .mockResolvedValueOnce({ rows: [entry({ id: "brave-search", name: "Brave Search" })], note: null });

    render(<ConnectorAdd installed={null} onChanged={() => {}} onClose={() => {}} />);
    expect(await screen.findByRole("status")).toHaveTextContent("catalog unreachable");
    expect(screen.queryByText("Loading the catalog…")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(api.connectorCatalog).toHaveBeenLastCalledWith(false);
    expect(await screen.findByRole("listitem", { name: "Brave Search" })).toBeInTheDocument();
  });

  it("disables Close while busy and keeps tool picker open with selections on failed add", async () => {
    api.connectorCatalog.mockResolvedValue({
      rows: [
        entry({
          id: "deepwiki",
          name: "DeepWiki",
          auth: "none",
          tools: ["ask_wiki_question", "read_wiki_contents"],
        }),
      ],
      note: null,
    });
    let rejectAdd: (err: Error) => void = () => {};
    api.addCatalogConnector.mockImplementationOnce(
      () => new Promise<ConnectorsChanged>((_, reject) => (rejectAdd = reject)),
    );

    render(<ConnectorAdd installed={null} onChanged={() => {}} onClose={() => {}} />);
    const deep = await screen.findByRole("listitem", { name: "DeepWiki" });
    await userEvent.click(within(deep).getByRole("button", { name: "Add" }));
    const picker = await screen.findByRole("dialog", { name: "Pick tools for DeepWiki" });
    const contentsSwitch = within(picker).getByRole("switch", { name: "DeepWiki read_wiki_contents on" });
    await userEvent.click(contentsSwitch);
    expect(contentsSwitch).not.toBeChecked();

    await userEvent.click(within(picker).getByRole("button", { name: "Add with selected tools" }));
    expect(screen.getByRole("button", { name: "Close" })).toBeDisabled();

    rejectAdd(new Error("install failed"));
    expect(await screen.findByRole("status")).toHaveTextContent("install failed");
    expect(screen.getByRole("button", { name: "Close" })).toBeEnabled();
    const stillOpen = screen.getByRole("dialog", { name: "Pick tools for DeepWiki" });
    expect(within(stillOpen).getByRole("switch", { name: "DeepWiki ask_wiki_question on" })).toBeChecked();
    expect(within(stillOpen).getByRole("switch", { name: "DeepWiki read_wiki_contents on" })).not.toBeChecked();
  });

  it("signs in an added OAuth connector right on its catalog card", async () => {
    api.connectorCatalog.mockResolvedValue({ rows: [LINEAR], note: null });
    const added = { status: "Added Linear. Sign in to finish", rows: [oauthRow({})] };
    api.addCatalogConnector.mockResolvedValue(added);
    let finish: (changed: ConnectorsChanged) => void = () => {};
    api.signInConnector.mockImplementationOnce(
      () => new Promise<ConnectorsChanged>((resolve) => (finish = resolve)),
    );
    const signedIn = {
      status: "Signed in to linear",
      rows: [oauthRow({ needsSignIn: false, account: "Signed in to Linear as user", status: "connected" })],
    };
    const onChanged = vi.fn();

    const { rerender } = render(<ConnectorAdd installed={[]} onChanged={onChanged} onClose={() => {}} />);
    const linear = await screen.findByRole("listitem", { name: "Linear" });
    expect(linear).toHaveTextContent("Signs in through your browser");
    await userEvent.click(within(linear).getByRole("button", { name: "Add" }));
    await userEvent.click(screen.getByRole("button", { name: "Add with selected tools" }));
    expect(onChanged).toHaveBeenLastCalledWith(added);
    rerender(<ConnectorAdd installed={added.rows} onChanged={onChanged} onClose={() => {}} />);

    await userEvent.click(within(linear).getByRole("button", { name: "Sign in" }));
    expect(api.signInConnector).toHaveBeenCalledWith("linear");
    expect(within(linear).getByRole("button", { name: "Waiting for the browser…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Close" })).toBeDisabled();

    finish(signedIn);
    expect(await screen.findByRole("status")).toHaveTextContent("Signed in to linear");
    expect(onChanged).toHaveBeenLastCalledWith(signedIn);
    rerender(<ConnectorAdd installed={signedIn.rows} onChanged={onChanged} onClose={() => {}} />);
    expect(within(linear).queryByRole("button", { name: /Sign in|Waiting/ })).not.toBeInTheDocument();
    expect(within(linear).getByText("Added")).toBeInTheDocument();
  });

  it("names a failed sign-in and keeps Sign in on the card", async () => {
    api.connectorCatalog.mockResolvedValue({ rows: [{ ...LINEAR, installed: true }], note: null });
    const failed = {
      status: "Sign-in for linear didn't finish",
      rows: [oauthRow({ status: "error", error: "The browser sign-in timed out" })],
    };
    api.signInConnector.mockResolvedValueOnce(failed);
    api.signInConnector.mockRejectedValueOnce(new Error("no browser"));
    const onChanged = vi.fn();
    render(<ConnectorAdd installed={[oauthRow({})]} onChanged={onChanged} onClose={() => {}} />);
    const linear = await screen.findByRole("listitem", { name: "Linear" });

    await userEvent.click(within(linear).getByRole("button", { name: "Sign in" }));
    expect(await screen.findByRole("status")).toHaveTextContent("The browser sign-in timed out");
    expect(onChanged).toHaveBeenCalledWith(failed);

    await userEvent.click(within(linear).getByRole("button", { name: "Sign in" }));
    expect(await screen.findByRole("status")).toHaveTextContent("no browser");
    expect(within(linear).getByRole("button", { name: "Sign in" })).toBeEnabled();
  });

  it("shows no Sign in for rows that can't or don't need a browser sign-in", async () => {
    api.connectorCatalog.mockResolvedValue({
      rows: [
        { ...LINEAR, installed: true },
        entry({ id: "notion", name: "Notion", auth: "oauth", installed: true }),
        entry({ id: "github", name: "GitHub", auth: "oauth", installed: true }),
        entry({ id: "sentry", name: "Sentry", auth: "oauth", installed: false }),
      ],
      note: null,
    });
    render(
      <ConnectorAdd
        installed={[
          oauthRow({ needsSignIn: false, account: "Signed in to Linear as user" }),
          oauthRow({ name: "notion", enabled: false }),
          oauthRow({ name: "github", browserSignIn: false }),
          oauthRow({ name: "sentry" }),
        ]}
        onChanged={() => {}}
        onClose={() => {}}
      />,
    );
    await screen.findByRole("listitem", { name: "Linear" });
    expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
    expect(within(screen.getByRole("listitem", { name: "Sentry" })).getByRole("button", { name: "Add" })).toBeInTheDocument();
  });
});
