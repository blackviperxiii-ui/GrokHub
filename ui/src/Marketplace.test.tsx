import "@testing-library/jest-dom/vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  PluginAct,
  PluginActionResult,
  PluginEntry,
  PluginMarket,
  PluginPage,
  PluginRow,
} from "./api";

const api = vi.hoisted(() => ({
  getPlugins: vi.fn<() => Promise<PluginPage>>(),
  pluginAct: vi.fn<(name: string, act: PluginAct) => Promise<PluginPage>>(),
  installPlugin: vi.fn<(source: string, sha?: string) => Promise<PluginPage>>(),
  fetchPluginMarket: vi.fn<(url: string) => Promise<PluginMarket>>(),
}));

vi.mock("./api", () => api);
// The Skills and Connectors tabs are those pages' own lists, tested there.
vi.mock("./Skills", () => ({
  Skills: ({ onOpenConnectors }: { onOpenConnectors?: () => void }) => (
    <div>
      Skills list
      <button type="button" onClick={onOpenConnectors}>
        Skill connectors
      </button>
    </div>
  ),
}));
vi.mock("./Connectors", () => ({ Connectors: () => <div>Connectors list</div> }));

import {
  CATALOG_FAILED,
  MARKET_EMPTY,
  MARKET_HINT,
  OFFICIAL_CATALOG_HINT,
  OTHER_CATALOG_HINT,
  OTHER_CATALOGS,
  REMOVE_DETAIL,
  MARKET_NONE_MATCHED,
  OFFICIAL_CATALOG_LABEL,
  XAI_OFFICIAL_PRESET_ID,
  Marketplace,
  PLUGINS_EMPTY,
  PLUGINS_MCP_NOTE,
  PLUGINS_TIP,
  PluginsTab,
  UPDATE_HINT,
  compareVersions,
  entryStatus,
  forgetCatalog,
  filterEntries,
  pageOutcome,
} from "./Marketplace";

function row(over: Partial<PluginRow> = {}): PluginRow {
  return {
    name: "ship-kit",
    version: "1.2.0",
    summary: "ship-kit 1.2.0\nskills: skills/ship",
    description: "",
    parts: [{ label: "Skills", text: "skills/ship", warn: false }],
    trusted: false,
    enabled: false,
    installed: true,
    ...over,
  };
}

function page(
  rows: PluginRow[],
  note: string | PluginActionResult = "",
  marketUrl = "",
): PluginPage {
  if (typeof note === "string") {
    return {
      rows,
      marketUrl,
      note,
      result: note ? { ok: true, note } : null,
    };
  }
  return { rows, marketUrl, note: note.note, result: note };
}

function entry(over: Partial<PluginEntry> = {}): PluginEntry {
  return {
    name: "ship-kit",
    version: "1.2.0",
    description: "Ship helpers",
    source: "https://example.com/ship-kit.git",
    ...over,
  };
}

function emptyMarket(): PluginMarket {
  return { entries: [], page: page([]), read: false };
}

const SHA = "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f";

function card(name: string) {
  const list = within(screen.getByRole("list", { name: "Installed plugins" }));
  return within(list.getByRole("listitem", { name }));
}

function marketCard(name: string) {
  const list = within(screen.getByRole("list", { name: "Marketplace" }));
  return within(list.getByRole("listitem", { name }));
}

beforeEach(() => {
  for (const fn of Object.values(api)) fn.mockReset();
  forgetCatalog();
  // The catalog loads by itself once the installed list is up.
  api.fetchPluginMarket.mockResolvedValue(emptyMarket());
});

describe("Marketplace", () => {
  it("opens on Plugins and moves between tabs by click, arrow key and the MCP note", async () => {
    api.getPlugins.mockResolvedValue(page([]));
    render(<Marketplace onUse={vi.fn()} />);
    expect(screen.getByRole("heading", { name: "Marketplace" })).toBeVisible();
    expect(screen.getByRole("tab", { name: "Plugins" })).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByText(PLUGINS_EMPTY)).toBeVisible();

    await userEvent.click(screen.getByRole("tab", { name: "Skills" }));
    expect(screen.getByText("Skills list")).toBeVisible();
    expect(screen.queryByText(PLUGINS_EMPTY)).toBeNull();

    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Connectors" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "Connectors" })).toHaveFocus();
    expect(screen.getByText("Connectors list")).toBeVisible();

    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Plugins" })).toHaveAttribute("aria-selected", "true");
    await screen.findByText(PLUGINS_EMPTY);
    await userEvent.keyboard("{End}");
    expect(screen.getByRole("tab", { name: "Connectors" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "Connectors" })).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(screen.getByRole("tab", { name: "Plugins" })).toHaveAttribute("aria-selected", "true");
    await userEvent.click(screen.getByRole("button", { name: "Connectors" }));
    expect(screen.getByText("Connectors list")).toBeVisible();

    await userEvent.click(screen.getByRole("tab", { name: "Skills" }));
    await userEvent.click(screen.getByRole("button", { name: "Skill connectors" }));
    expect(screen.getByText("Connectors list")).toBeVisible();
  });
});

describe("Marketplace plugins", () => {
  it("marks what is installed or newer, and offers Install only for new entries", async () => {
    api.getPlugins.mockResolvedValue(
      page([row(), row({ name: "home-kit", version: "1.9.0" })], "", "https://example.com/index.json"),
    );
    api.fetchPluginMarket.mockResolvedValue({
      entries: [
        entry(),
        entry({ name: "home-kit", version: "1.10.0", source: "https://example.com/home-kit.git" }),
        entry({
          name: "deploy-kit",
          version: "0.1.0",
          description: "Deploy steps",
          source: "https://example.com/deploy-kit.git",
          author: "Ana",
          category: "Ops",
          keywords: ["release"],
        }),
      ],
      page: page([row(), row({ name: "home-kit", version: "1.9.0" })], "3 entries. Nothing was installed.", "https://example.com/index.json"),
      read: true,
    });
    render(<PluginsTab />);
    await screen.findByRole("list", { name: "Installed plugins" });
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));

    expect(marketCard("ship-kit").getByText("Installed")).toBeVisible();
    expect(marketCard("ship-kit").queryByRole("button")).toBeNull();
    expect(marketCard("home-kit").getByText("Update", { selector: ".badge" })).toBeVisible();
    expect(marketCard("home-kit").getByText(UPDATE_HINT)).toBeVisible();
    expect(marketCard("home-kit").getByRole("button", { name: "Update home-kit" })).toBeEnabled();
    expect(marketCard("deploy-kit").getByText("by Ana")).toBeVisible();
    expect(marketCard("deploy-kit").getByText("Ops")).toBeVisible();
    expect(marketCard("deploy-kit").getByRole("button", { name: "Install deploy-kit" })).toBeEnabled();
  });

  it("filters the index by search words and by category", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [
        entry({ category: "Dev" }),
        entry({
          name: "deploy-kit",
          description: "Deploy steps",
          source: "https://example.com/deploy-kit.git",
          category: "Ops",
          keywords: ["release"],
        }),
      ],
      page: page([], "2 entries. Nothing was installed.", "https://example.com/index.json"),
      read: true,
    });
    render(<PluginsTab />);
    await screen.findByText(PLUGINS_EMPTY);
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    const names = () =>
      within(screen.getByRole("list", { name: "Marketplace" }))
        .getAllByRole("listitem")
        .map((li) => li.getAttribute("aria-label"));
    expect(names()).toEqual(["ship-kit", "deploy-kit"]);

    const search = screen.getByRole("searchbox", { name: "Search catalog" });
    await userEvent.type(search, "release");
    expect(names()).toEqual(["deploy-kit"]);
    await userEvent.clear(search);

    await userEvent.selectOptions(screen.getByLabelText("Category"), "Dev");
    expect(names()).toEqual(["ship-kit"]);

    await userEvent.type(search, "deploy");
    expect(screen.getByText(MARKET_NONE_MATCHED)).toBeVisible();
    expect(screen.queryByRole("list", { name: "Marketplace" })).toBeNull();
    expect(screen.queryByText(MARKET_EMPTY)).toBeNull();
  });

  it("labels plugins a preview, says what to do when empty, and loads featured plugins by itself", async () => {
    api.getPlugins.mockResolvedValue(page([]));
    render(<PluginsTab />);
    expect(await screen.findByText("No plugins installed")).toBeVisible();
    expect(screen.getByText(PLUGINS_EMPTY)).toBeVisible();
    expect(api.fetchPluginMarket).toHaveBeenCalledTimes(1);
    expect(api.fetchPluginMarket).toHaveBeenCalledWith(XAI_OFFICIAL_PRESET_ID);
    expect(screen.queryByText(/cabin/)).toBeNull();
    expect(
      screen.getByRole("heading", { name: "Plugins Preview" }),
    ).toBeVisible();
    expect(screen.getByText("Preview")).toHaveAttribute(
      "title",
      "Preview: plugins work, though how they install and get trusted may change.",
    );
    expect(PLUGINS_TIP).not.toMatch(/cabin/i);
    expect(screen.getByText(PLUGINS_MCP_NOTE)).toBeVisible();
    expect(
      screen.getByText(
        "Nothing runs on install. New plugins stay off and untrusted until you review them.",
      ),
    ).toBeVisible();
    // The catalog link box waits under Other catalogs.
    expect(screen.getByText(MARKET_HINT)).not.toBeVisible();
    await userEvent.click(screen.getByText(OTHER_CATALOGS));
    expect(screen.getByText(MARKET_HINT)).toBeVisible();
    expect(screen.getByLabelText("Plugin catalog")).toBeVisible();
    expect(screen.queryByText(MARKET_EMPTY)).toBeNull();
  });

  it("lists a bundle's parts under labels, shows its description once, and flags a refused part", async () => {
    api.getPlugins.mockResolvedValue(
      page([
        row({
          description: "Ship helpers",
          parts: [
            { label: "Skills", text: "skills/ship", warn: false },
            { label: "Refused", text: "hooks: path escapes the bundle", warn: true },
          ],
        }),
      ]),
    );
    render(<PluginsTab />);
    await screen.findByRole("list", { name: "Installed plugins" });
    expect(card("ship-kit").getByText("Ship helpers")).toBeVisible();
    // Its own line breaks show (white-space: pre-wrap).
    expect(card("ship-kit").getByText("Ship helpers")).toHaveClass("plugin-desc");
    expect(card("ship-kit").getAllByText("ship-kit 1.2.0")).toHaveLength(1);
    const terms = card("ship-kit").getAllByRole("term").map((t) => t.textContent);
    const defs = card("ship-kit").getAllByRole("definition").map((d) => d.textContent);
    expect(terms).toEqual(["Skills", "Refused"]);
    expect(defs).toEqual(["skills/ship", "hooks: path escapes the bundle"]);
    expect(card("ship-kit").getByText("hooks: path escapes the bundle")).toHaveClass("warn");
    expect(card("ship-kit").getByText("skills/ship")).not.toHaveClass("warn");
    expect(card("ship-kit").getByText("Not trusted · off · has refused parts")).toBeVisible();
    expect(card("ship-kit").getByText("Remove this plugin from your computer.")).toBeVisible();
  });

  it("says when a bundle can't be trusted, and shows an unlabelled summary whole", async () => {
    api.getPlugins.mockResolvedValue(
      page([
        row({ parts: [{ label: "Can't be trusted", text: "hash mismatch", warn: true }] }),
        row({
          name: "odd-kit",
          installed: false,
          parts: [{ label: "", text: "odd-kit 9\nfree text", warn: false }],
        }),
      ]),
    );
    render(<PluginsTab />);
    await screen.findByRole("list", { name: "Installed plugins" });
    expect(card("ship-kit").getByText("Not trusted · off · can't be trusted")).toBeVisible();
    // No list of terms without a term: the whole summary is a paragraph.
    expect(card("odd-kit").queryByRole("term")).toBeNull();
    expect(card("odd-kit").queryByRole("definition")).toBeNull();
    const whole = card("odd-kit").getByText(/^odd-kit 9/);
    expect(whole.textContent).toBe("odd-kit 9\nfree text");
    expect(whole).toHaveClass("plugin-whole");
    expect(card("odd-kit").queryByText("Remove this plugin from your computer.")).toBeNull();
  });

  it("opens the Connectors tab from the MCP note", async () => {
    api.getPlugins.mockResolvedValue(page([]));
    const open = vi.fn();
    render(<PluginsTab onOpenConnectors={open} />);
    await screen.findByText(PLUGINS_EMPTY);
    await userEvent.click(screen.getByRole("button", { name: "Connectors" }));
    expect(open).toHaveBeenCalledTimes(1);
  });

  it("says the index has no entries only after a fetch that found none", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    api.fetchPluginMarket.mockResolvedValueOnce(emptyMarket()).mockResolvedValueOnce({
      entries: [],
      page: page([], "0 entries. Nothing was installed.", "https://example.com/index.json"),
      read: true,
    });
    render(<PluginsTab />);
    await screen.findByText(PLUGINS_EMPTY);
    expect(screen.queryByText(MARKET_EMPTY)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    expect(await screen.findByText("This catalog has no plugins.")).toBeVisible();
  });

  it("a fetch that fails says why and never calls the index empty", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [],
      page: page([], { ok: false, note: "marketplace fetch failed: 404" }, "https://example.com/index.json"),
      read: false,
    });
    render(<PluginsTab />);
    await screen.findByText(PLUGINS_EMPTY);
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    expect(await screen.findByText("marketplace fetch failed: 404")).toBeVisible();
    expect(screen.getByRole("status")).toHaveClass("status--error");
    expect(screen.queryByText(MARKET_EMPTY)).toBeNull();
  });

  it("a fetch that is refused after an empty one drops the empty note", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    api.fetchPluginMarket
      .mockResolvedValueOnce(emptyMarket())
      .mockResolvedValueOnce({
        entries: [],
        page: page([], "0 plugins listed. Nothing was installed.", "https://example.com/index.json"),
        read: true,
      })
      .mockRejectedValueOnce(new Error("Can't reach your computer."));
    render(<PluginsTab />);
    await screen.findByText(PLUGINS_EMPTY);
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    expect(await screen.findByText(MARKET_EMPTY)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    expect(await screen.findByText(/Can't reach your computer\./)).toBeVisible();
    expect(screen.queryByText(MARKET_EMPTY)).toBeNull();
  });

  it("keeps the list up while a refetch runs and drops it when that fetch fails", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    let refuse: (err: Error) => void = () => {};
    api.fetchPluginMarket
      .mockResolvedValueOnce(emptyMarket())
      .mockResolvedValueOnce({
        entries: [
          {
            name: "ship-kit",
            version: "1.2.0",
            description: "Ship helpers",
            source: "https://example.com/ship-kit.git",
          },
        ],
        page: page([], "1 plugin listed. Nothing was installed.", "https://example.com/index.json"),
        read: true,
      })
      .mockReturnValueOnce(new Promise((_, reject) => (refuse = reject)));
    render(<PluginsTab />);
    await screen.findByText(PLUGINS_EMPTY);
    const loadCatalog = screen.getByRole("button", { name: "Load catalog" });
    await userEvent.click(loadCatalog);
    expect(await screen.findByText("Ship helpers")).toBeVisible();
    await userEvent.click(loadCatalog);
    expect(api.fetchPluginMarket).toHaveBeenCalledTimes(3);
    expect(screen.getByRole("list", { name: "Marketplace" })).toBeVisible();
    await act(async () => refuse(new Error("Can't reach your computer.")));
    expect(await screen.findByText(/Can't reach your computer\./)).toBeVisible();
    expect(screen.queryByRole("list", { name: "Marketplace" })).toBeNull();
    expect(screen.queryByText(MARKET_EMPTY)).toBeNull();
  });

  it("installs a plugin off, then trusts it, turns it on and off, and removes it", async () => {
    api.getPlugins.mockResolvedValue(page([]));
    api.installPlugin.mockResolvedValue(
      page([row()], "Installed ship-kit. It stays off until you trust it."),
    );
    api.pluginAct
      .mockResolvedValueOnce(
        page(
          [row({ trusted: true })],
          "Trusted ship-kit. It stays off until you turn it on.",
        ),
      )
      .mockResolvedValueOnce(
        page([row({ trusted: true, enabled: true })], "Turned on ship-kit."),
      )
      .mockResolvedValueOnce(
        page([row({ trusted: true })], "Turned off ship-kit."),
      )
      .mockResolvedValueOnce(page([], "Removed ship-kit."));
    render(<PluginsTab />);

    const box = await screen.findByLabelText("Install a plugin");
    await userEvent.type(box, "https://example.com/ship-kit.git{Enter}");
    expect(api.installPlugin).toHaveBeenCalledWith(
      "https://example.com/ship-kit.git",
    );
    expect(box).toHaveValue("");
    expect(screen.getByRole("status")).toHaveTextContent(
      "Installed ship-kit. It stays off until you trust it.",
    );
    expect(card("ship-kit").getByText("Not trusted · off")).toBeVisible();
    expect(card("ship-kit").getByText("ship-kit 1.2.0")).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Trust" }));
    expect(api.pluginAct).toHaveBeenLastCalledWith("ship-kit", "trust");
    expect(card("ship-kit").getByText("Trusted · off")).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Turn on" }));
    expect(api.pluginAct).toHaveBeenLastCalledWith("ship-kit", "enable");
    expect(card("ship-kit").getByText("Trusted · on")).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Turn off" }));
    expect(api.pluginAct).toHaveBeenLastCalledWith("ship-kit", "disable");
    expect(screen.getByRole("status")).toHaveTextContent("Turned off ship-kit.");

    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(api.pluginAct).toHaveBeenCalledTimes(3);
    const ask = within(screen.getByRole("group", { name: "Remove ship-kit?" }));
    await userEvent.click(ask.getByRole("button", { name: "Remove" }));
    expect(api.pluginAct).toHaveBeenLastCalledWith("ship-kit", "remove");
    expect(screen.getByText(PLUGINS_EMPTY)).toBeVisible();
  });

  it("keeps the typed source when the install fails, and offers no Remove for a found plugin", async () => {
    api.getPlugins.mockResolvedValue(
      page([row({ name: "home-kit", installed: false })]),
    );
    api.installPlugin.mockResolvedValue(
      page(
        [row({ name: "home-kit", installed: false })],
        { ok: false, note: "marketplace entry is not an https, ssh, or file URL, or an absolute path" },
      ),
    );
    render(<PluginsTab />);
    expect(await screen.findByText("home-kit 1.2.0")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Remove" })).toBeNull();

    const box = screen.getByLabelText("Install a plugin");
    await userEvent.type(box, "relative/path{Enter}");
    expect(box).toHaveValue("relative/path");
    expect(screen.getByRole("status")).toHaveTextContent(
      "marketplace entry is not an https, ssh, or file URL, or an absolute path",
    );
    expect(screen.getByRole("status")).toHaveClass("status--error");
  });

  it("fetches a marketplace list and installs an entry from it", async () => {
    api.getPlugins.mockResolvedValue(
      page([], "", "https://example.com/index.json"),
    );
    api.fetchPluginMarket.mockResolvedValue({
      entries: [
        {
          name: "ship-kit",
          version: "1.2.0",
          description: "Ship helpers",
          source: "https://example.com/ship-kit.git",
        },
      ],
      page: page(
        [],
        "1 plugin listed. Nothing was installed.",
        "https://example.com/index.json",
      ),
      read: true,
    });
    api.installPlugin.mockResolvedValue(
      page([row()], "Installed ship-kit. It stays off until you trust it."),
    );
    render(<PluginsTab />);
    expect(await screen.findByLabelText("Plugin catalog")).toHaveValue(
      "https://example.com/index.json",
    );
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    expect(api.fetchPluginMarket).toHaveBeenCalledWith(
      "https://example.com/index.json",
    );
    expect(api.installPlugin).not.toHaveBeenCalled();
    expect(screen.getByRole("status")).toHaveTextContent(
      "1 plugin listed. Nothing was installed.",
    );

    const market = within(screen.getByRole("list", { name: "Marketplace" }));
    expect(market.getByText("Ship helpers")).toBeVisible();
    await userEvent.click(market.getByRole("button", { name: "Install ship-kit" }));
    expect(api.installPlugin).toHaveBeenCalledWith(
      "https://example.com/ship-kit.git",
    );
    expect(card("ship-kit").getByText("Not trusted · off")).toBeVisible();
  });

  it("loads the official xAI catalog in one click without installing", async () => {
    api.getPlugins.mockResolvedValue(page([]));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [
        entry({
          name: "vercel",
          category: "deployment",
          source: "https://github.com/vercel/vercel-plugin.git",
          sha: "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f",
          keywords: ["vercel"],
        }),
      ],
      page: page([], "1 entries. Nothing was installed.", "https://raw.githubusercontent.com/xai-org/plugin-marketplace/main/.grok-plugin/marketplace.json"),
      read: true,
    });
    render(<PluginsTab />);
    await screen.findByRole("listitem", { name: "vercel" });
    expect(OFFICIAL_CATALOG_LABEL).toBe("Browse featured");
    await userEvent.click(screen.getByRole("button", { name: "Browse featured" }));
    expect(api.fetchPluginMarket).toHaveBeenCalledTimes(2);
    expect(api.fetchPluginMarket).toHaveBeenLastCalledWith(XAI_OFFICIAL_PRESET_ID);
    expect(api.installPlugin).not.toHaveBeenCalled();
    const card = within(screen.getByRole("listitem", { name: "vercel" }));
    expect(card.getByText("deployment")).toBeVisible();
  });

  it("installs a catalog entry at its pinned sha", async () => {
    api.getPlugins.mockResolvedValue(page([]));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [
        entry({
          sha: "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f",
        }),
      ],
      page: page([]),
      read: true,
    });
    api.installPlugin.mockResolvedValue(
      page([row({ installedSha: "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f" })], "Installed ship-kit. It stays off until you trust it."),
    );
    render(<PluginsTab />);
    await screen.findByText(PLUGINS_EMPTY);
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    await userEvent.click(screen.getByRole("button", { name: "Install ship-kit" }));
    expect(api.installPlugin).toHaveBeenCalledWith(
      "https://example.com/ship-kit.git",
      "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f",
    );
  });
});

describe("Marketplace plugin notes", () => {
  it("shows a backend failure as an error and a success as ok", async () => {
    api.getPlugins.mockResolvedValue(page([row()]));
    api.pluginAct
      .mockResolvedValueOnce(page([row()], { ok: false, note: "trust ship-kit 1.2.0 before enabling" }))
      .mockResolvedValueOnce(page([row({ trusted: true })], { ok: true, note: "Trusted ship-kit. It stays off until you turn it on." }));
    render(<PluginsTab />);
    await screen.findByRole("list", { name: "Installed plugins" });
    await userEvent.click(screen.getByRole("button", { name: "Trust" }));
    expect(screen.getByRole("status")).toHaveTextContent("trust ship-kit 1.2.0 before enabling");
    expect(screen.getByRole("status")).toHaveClass("status--error");
    await userEvent.click(screen.getByRole("button", { name: "Trust" }));
    expect(screen.getByRole("status")).toHaveClass("status--ok");
  });

  it("treats a reworded success as success and a failed result starting with Installed as error", async () => {
    expect(pageOutcome(page([], { ok: true, note: "Added demo-kit and saved its files." }))).toEqual({
      ok: true,
      note: "Added demo-kit and saved its files.",
    });
    expect(pageOutcome(page([], { ok: false, note: "Installed copy could not be verified." }))).toEqual({
      ok: false,
      note: "Installed copy could not be verified.",
    });

    api.getPlugins.mockResolvedValue(page([]));
    api.installPlugin
      .mockResolvedValueOnce(
        page([row()], { ok: true, note: "Added ship-kit and saved its files." }),
      )
      .mockResolvedValueOnce(
        page([row()], { ok: false, note: "Installed copy could not be verified." }),
      );
    api.pluginAct.mockResolvedValueOnce(
      page([row({ trusted: true })], { ok: true, note: "Ready to roll." }),
    );
    render(<PluginsTab />);

    const box = await screen.findByLabelText("Install a plugin");
    await userEvent.type(box, "https://example.com/ship-kit.git{Enter}");
    expect(box).toHaveValue("");
    expect(screen.getByRole("status")).toHaveTextContent("Added ship-kit and saved its files.");
    expect(screen.getByRole("status")).toHaveClass("status--ok");

    await userEvent.click(screen.getByRole("button", { name: "Trust" }));
    expect(screen.getByRole("status")).toHaveTextContent("Ready to roll.");
    expect(screen.getByRole("status")).toHaveClass("status--ok");

    await userEvent.type(box, "https://example.com/bad-kit.git{Enter}");
    expect(box).toHaveValue("https://example.com/bad-kit.git");
    expect(screen.getByRole("status")).toHaveTextContent("Installed copy could not be verified.");
    expect(screen.getByRole("status")).toHaveClass("status--error");
  });

  it("leaves a typed plugin source alone when an entry from the list installs", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [entry()],
      page: page([], "1 plugin listed. Nothing was installed.", "https://example.com/index.json"),
      read: true,
    });
    api.installPlugin.mockResolvedValue(page([row()], "Installed ship-kit. It stays off until you trust it."));
    render(<PluginsTab />);
    const box = await screen.findByLabelText("Install a plugin");
    await userEvent.type(box, "/home/user/my-bundle");
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));
    await userEvent.click(await screen.findByRole("button", { name: "Install ship-kit" }));
    expect(api.installPlugin).toHaveBeenCalledWith("https://example.com/ship-kit.git");
    expect(box).toHaveValue("/home/user/my-bundle");
  });

  it("says what a slow install is doing, then reports the result", async () => {
    api.getPlugins.mockResolvedValue(page([]));
    let done: (p: PluginPage) => void = () => {};
    api.installPlugin.mockReturnValue(new Promise((resolve) => (done = resolve)));
    render(<PluginsTab />);
    await userEvent.type(await screen.findByLabelText("Install a plugin"), "https://example.com/ship-kit.git{Enter}");
    expect(screen.getByRole("status")).toHaveTextContent("Installing plugin…");
    await act(async () => done(page([row()], "Installed ship-kit. It stays off until you trust it.")));
    expect(screen.getByRole("status")).toHaveTextContent("Installed ship-kit. It stays off until you trust it.");
  });

  it("offers Try again when the plugin list fails to load", async () => {
    api.getPlugins.mockRejectedValueOnce("Can't read the plugin list.").mockResolvedValueOnce(page([row()]));
    render(<PluginsTab />);
    expect(await screen.findByText("Can't read the plugin list.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("list", { name: "Installed plugins" })).toBeVisible();
    expect(screen.queryByText("Can't read the plugin list.")).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });
});

describe("Marketplace featured catalog, Update and Remove", () => {
  const deployKit = entry({ name: "deploy-kit", description: "Deploy steps", source: "https://example.com/deploy-kit.git" });

  it("shows featured plugins without a click and keeps them for the session", async () => {
    api.getPlugins.mockResolvedValue(page([row()]));
    api.fetchPluginMarket.mockResolvedValue({ entries: [deployKit], page: page([row()]), read: true });
    const first = render(<PluginsTab />);
    expect(await screen.findByRole("listitem", { name: "deploy-kit" })).toBeVisible();
    expect(api.fetchPluginMarket).toHaveBeenCalledExactlyOnceWith(XAI_OFFICIAL_PRESET_ID);
    expect(screen.getByText(OFFICIAL_CATALOG_HINT)).toBeVisible();
    expect(api.installPlugin).not.toHaveBeenCalled();
    first.unmount();

    render(<PluginsTab />);
    await screen.findByRole("list", { name: "Installed plugins" });
    expect(marketCard("deploy-kit").getByText("Deploy steps")).toBeVisible();
    expect(api.fetchPluginMarket).toHaveBeenCalledTimes(1);
  });

  it("loads the catalog the user saved instead of the featured one", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [deployKit],
      page: page([], "", "https://example.com/index.json"),
      read: true,
    });
    render(<PluginsTab />);
    expect(await screen.findByRole("listitem", { name: "deploy-kit" })).toBeVisible();
    expect(api.fetchPluginMarket).toHaveBeenCalledExactlyOnceWith("https://example.com/index.json");
    expect(screen.getByText(OTHER_CATALOG_HINT)).toBeVisible();
  });

  it("says when featured plugins can't load, keeps the installed list usable, and tries again", async () => {
    api.getPlugins.mockResolvedValue(page([row()]));
    api.fetchPluginMarket
      .mockRejectedValueOnce(new Error("Can't reach the internet."))
      .mockResolvedValueOnce({ entries: [deployKit], page: page([row()]), read: true });
    render(<PluginsTab />);
    const alert = within(await screen.findByRole("alert"));
    expect(alert.getByText(CATALOG_FAILED)).toBeVisible();
    expect(alert.getByText(/Can't reach the internet\./)).toBeVisible();
    expect(card("ship-kit").getByRole("button", { name: "Trust" })).toBeEnabled();
    expect(screen.queryByRole("list", { name: "Marketplace" })).toBeNull();

    await userEvent.click(alert.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("listitem", { name: "deploy-kit" })).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.fetchPluginMarket).toHaveBeenCalledTimes(2);
  });

  it("updates a plugin in one step: remove, then install the pinned version, back untrusted and off", async () => {
    api.getPlugins.mockResolvedValue(page([row({ trusted: true, enabled: true })]));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [entry({ version: "1.3.0", sha: SHA })],
      page: page([row({ trusted: true, enabled: true })]),
      read: true,
    });
    api.pluginAct.mockResolvedValue(page([], "Removed ship-kit."));
    api.installPlugin.mockResolvedValue(
      page([row({ version: "1.3.0" })], "Installed ship-kit. It stays off until you trust it."),
    );
    render(<PluginsTab />);
    expect(await screen.findByText(UPDATE_HINT)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Update ship-kit" }));

    expect(api.pluginAct).toHaveBeenCalledExactlyOnceWith("ship-kit", "remove");
    expect(api.installPlugin).toHaveBeenCalledExactlyOnceWith("https://example.com/ship-kit.git", SHA);
    expect(api.pluginAct.mock.invocationCallOrder[0]).toBeLessThan(api.installPlugin.mock.invocationCallOrder[0]);
    expect(card("ship-kit").getByText("Not trusted · off")).toBeVisible();
    expect(card("ship-kit").getByText("ship-kit 1.3.0")).toBeVisible();
    expect(screen.getByRole("status")).toHaveTextContent(
      "Updated ship-kit to 1.3.0. It stays off until you trust it again.",
    );
    expect(screen.getByRole("status")).toHaveClass("status--ok");
    expect(marketCard("ship-kit").getByText("Installed")).toBeVisible();
  });

  it("says the old version is gone and offers Install when the new one fails", async () => {
    api.getPlugins.mockResolvedValue(page([row()]));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [entry({ version: "1.3.0" })],
      page: page([row()]),
      read: true,
    });
    api.pluginAct.mockResolvedValue(page([], "Removed ship-kit."));
    api.installPlugin.mockResolvedValue(page([], { ok: false, note: "Clone failed." }));
    render(<PluginsTab />);
    await userEvent.click(await screen.findByRole("button", { name: "Update ship-kit" }));
    expect(screen.getByRole("status")).toHaveTextContent(
      "ship-kit was removed, but the new version didn't install: Clone failed. Press Install to try again.",
    );
    expect(screen.getByRole("status")).toHaveClass("status--error");
    expect(marketCard("ship-kit").getByRole("button", { name: "Install ship-kit" })).toBeEnabled();
  });

  it("asks before Remove, and Keep sends nothing", async () => {
    api.getPlugins.mockResolvedValue(page([row({ trusted: true })]));
    render(<PluginsTab />);
    await userEvent.click(await screen.findByRole("button", { name: "Remove" }));
    const ask = within(screen.getByRole("group", { name: "Remove ship-kit?" }));
    expect(screen.getByRole("group", { name: "Remove ship-kit?" })).toHaveTextContent(REMOVE_DETAIL);
    await userEvent.click(ask.getByRole("button", { name: "Keep" }));
    expect(api.pluginAct).not.toHaveBeenCalled();
    expect(screen.queryByRole("group", { name: "Remove ship-kit?" })).toBeNull();
    expect(card("ship-kit").getByText("Trusted · off")).toBeVisible();
    expect(screen.getByRole("button", { name: "Remove" })).toBeEnabled();
  });

  it("drops catalog without clobbering marketUrl on typed fetchList failure", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/good.json"));
    api.fetchPluginMarket
      .mockResolvedValueOnce({
        entries: [entry({ name: "ship-kit" })],
        page: page([], "1 entry.", "https://example.com/good.json"),
        read: true,
      })
      .mockResolvedValueOnce({
        entries: [],
        page: page([], { ok: false, note: "Bad catalog index." }, "https://example.com/bad.json"),
        read: false,
      });

    render(<PluginsTab />);
    expect(await screen.findByRole("listitem", { name: "ship-kit" })).toBeVisible();

    await userEvent.click(screen.getByText(OTHER_CATALOGS));
    const urlInput = screen.getByRole("textbox", { name: "Plugin catalog" });
    await userEvent.clear(urlInput);
    await userEvent.type(urlInput, "https://example.com/typed.json");
    await userEvent.click(screen.getByRole("button", { name: "Load catalog" }));

    expect(await screen.findByRole("status")).toHaveTextContent("Bad catalog index.");
    expect(screen.queryByRole("listitem", { name: "ship-kit" })).toBeNull();
    expect(urlInput).toHaveValue("https://example.com/typed.json");
  });

  it("disables Load catalog when the catalog URL is empty or whitespace", async () => {
    api.getPlugins.mockResolvedValue(page([], "", ""));
    render(<PluginsTab />);
    await screen.findByRole("list", { name: "Installed plugins" }).catch(() => screen.findByText(PLUGINS_EMPTY));

    await userEvent.click(screen.getByText(OTHER_CATALOGS));
    const loadBtn = screen.getByRole("button", { name: "Load catalog" });
    const urlInput = screen.getByRole("textbox", { name: "Plugin catalog" });
    expect(loadBtn).toBeDisabled();

    await userEvent.type(urlInput, "   ");
    expect(loadBtn).toBeDisabled();

    await userEvent.type(urlInput, "https://example.com/index.json");
    expect(loadBtn).toBeEnabled();
  });

  it("shows a Clear button on filtered-empty search that resets query and category", async () => {
    api.getPlugins.mockResolvedValue(page([], "", "https://example.com/index.json"));
    api.fetchPluginMarket.mockResolvedValue({
      entries: [
        entry({ name: "ship-kit", category: "Dev" }),
        entry({
          name: "deploy-kit",
          description: "Deploy steps",
          source: "https://example.com/deploy-kit.git",
          category: "Ops",
        }),
      ],
      page: page([], "2 entries.", "https://example.com/index.json"),
      read: true,
    });

    render(<PluginsTab />);
    expect(await screen.findByRole("listitem", { name: "ship-kit" })).toBeVisible();

    const search = screen.getByRole("searchbox", { name: /Search catalog/i });
    const category = screen.getByRole("combobox", { name: /Category/i });
    await userEvent.selectOptions(category, "Ops");
    await userEvent.type(search, "ship");

    expect(screen.getByText(MARKET_NONE_MATCHED)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));

    expect(search).toHaveValue("");
    expect(category).toHaveValue("");
    expect(screen.getByRole("listitem", { name: "ship-kit" })).toBeVisible();
    expect(screen.getByRole("listitem", { name: "deploy-kit" })).toBeVisible();
  });
});

describe("index helpers", () => {
  it("compares dotted versions as numbers", () => {
    expect(compareVersions("1.10.0", "1.9.0")).toBe(1);
    expect(compareVersions("v2.0", "2.0.0")).toBe(0);
    expect(compareVersions("1.2", "1.2.1")).toBe(-1);
  });

  it("says whether an entry is new, installed or an update", () => {
    const rows = [row({ version: "1.2.0" })];
    expect(entryStatus(entry({ name: "other" }), rows)).toBe("new");
    expect(entryStatus(entry({ version: "1.2.0" }), rows)).toBe("installed");
    expect(entryStatus(entry({ version: "1.1.0" }), rows)).toBe("installed");
    expect(entryStatus(entry({ version: "1.3.0" }), rows)).toBe("update");
    const pin = "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f";
    const other = "3b4ec482aa94a964b210d004c817bdce15cda8f7";
    expect(
      entryStatus(entry({ version: "1.2.0", sha: other }), [row({ installedSha: pin })]),
    ).toBe("update");
    expect(
      entryStatus(entry({ version: "9.0.0", sha: pin }), [row({ version: "1.2.0", installedSha: pin })]),
    ).toBe("installed");
  });

  it("matches every search word across name, description, author, category and keywords", () => {
    const all = [entry({ author: "Ana", keywords: ["release"] }), entry({ name: "deploy-kit", category: "Ops" })];
    expect(filterEntries(all, "ana release", "").map((e) => e.name)).toEqual(["ship-kit"]);
    expect(filterEntries(all, "", "Ops").map((e) => e.name)).toEqual(["deploy-kit"]);
    expect(filterEntries(all, "  ", "").length).toBe(2);
  });
});
