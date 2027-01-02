import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ModGame, ModGamesView, ModList, ModPage, ModRow, ModSuggestion } from "./api";

const api = vi.hoisted(() => ({
  modsGames: vi.fn<(refresh?: boolean) => Promise<ModGamesView>>(),
  modsBrowse: vi.fn<(game: string, source: string, list: ModList, page: number) => Promise<ModPage>>(),
  modsSearch: vi.fn<(game: string, source: string, text: string, page: number) => Promise<ModPage>>(),
  modsNewFinds: vi.fn<(game: string, source: string, page: number) => Promise<ModPage>>(),
  modsForYou: vi.fn<() => Promise<ModSuggestion[]>>(),
  modsNotForMe: vi.fn<(source: string, id: string) => Promise<void>>(),
  modsHideGame: vi.fn<(game: string, hidden: boolean) => Promise<void>>(),
  modsIcon: vi.fn<(url: string) => Promise<string | null>>(),
  openUrl: vi.fn<(url: string) => Promise<void>>(),
}));

vi.mock("./api", () => api);

const install = vi.hoisted(() => ({
  modsFiles: vi.fn(),
  modsInstalled: vi.fn(),
  modsPlanInstall: vi.fn(),
  modsPlanUninstall: vi.fn(),
  modsPickupDownload: vi.fn(),
  modsWaitForBrowser: vi.fn(),
  modsConfirm: vi.fn(),
  modsCancel: vi.fn(),
  onModsJob: vi.fn(() => Promise.resolve(() => {})),
  modsRequested: vi.fn(() => Promise.resolve(null)),
  modsDropRequest: vi.fn(() => Promise.resolve()),
  onModsRequested: vi.fn(() => Promise.resolve(() => {})),
  onModsPickup: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("./modsInstallApi", () => install);

const clip = vi.hoisted(() => ({ copyText: vi.fn(() => Promise.resolve(true)) }));
vi.mock("./features/clipboard/copyText", () => clip);

const keysApi = vi.hoisted(() => ({ modsKeys: vi.fn(), modsSaveKey: vi.fn(), modsForgetKey: vi.fn() }));
vi.mock(import("./features/mod-keys/modKeysApi"), async (importOriginal) => ({
  ...(await importOriginal()),
  ...keysApi,
}));

import { Mods, NO_GAMES, NOTHING, RAIL_FAILED, shortCount, SUBTITLE } from "./Mods";

function game(over: Partial<ModGame> = {}): ModGame {
  return {
    id: "stardew",
    name: "Stardew Valley",
    modeNote: "Singleplayer and your own co-op",
    sources: [{ id: "nexus", label: "Nexus Mods" }],
    lastPlayed: 1_800_000_000,
    playtimeMin: 2400,
    newCount: 0,
    suggestionsHidden: false,
    ...over,
  };
}

function mod(over: Partial<ModRow> = {}): ModRow {
  return {
    id: "1",
    name: "Sodium",
    author: "jellysquid3",
    summary: "The fastest rendering optimization mod.",
    downloads: 90_000_000,
    likes: 30_000,
    updated: 1_790_000_000,
    pageUrl: "https://modrinth.com/mod/sodium",
    iconUrl: null,
    categories: ["optimization"],
    ...over,
  };
}

const page = (mods: ModRow[], over: Partial<ModPage> = {}): ModPage => ({ mods, page: 0, more: false, note: null, cached: false, ...over });

const RAIL: ModGamesView = {
  games: [
    game({
      id: "minecraft",
      name: "Minecraft: Java Edition",
      sources: [
        { id: "modrinth", label: "Modrinth" },
        { id: "curseforge", label: "CurseForge" },
      ],
      newCount: 3,
    }),
    game(),
  ],
  cant: [{ key: "apex", name: "Apex Legends", reason: "Easy Anti-Cheat. Mods there can get accounts banned." }],
  status: "Watching 2 games for new mods.",
  offline: false,
};

const DRAWER = {
  files: [{ id: "f1", name: "Main file", line: "1.0.0 · 2.0 MB", offer: { kind: "install" }, waiting: false }],
  blocked: null,
  needs: [],
  about: "About it.",
  note: null,
};

const NO_KEYS = { workshop: false, nexus: false, workshopPages: { rimworld: "https://steamcommunity.com/app/294100/workshop/" } };

beforeEach(() => {
  vi.clearAllMocks();
  api.modsGames.mockResolvedValue(RAIL);
  api.modsBrowse.mockResolvedValue(page([mod(), mod({ id: "2", name: "Fabric API" })]));
  api.modsSearch.mockResolvedValue(page([mod({ id: "9", name: "Iris Shaders" })]));
  api.modsNewFinds.mockResolvedValue(page([]));
  api.modsForYou.mockResolvedValue([]);
  api.modsNotForMe.mockResolvedValue();
  api.modsHideGame.mockResolvedValue();
  api.modsIcon.mockResolvedValue(null);
  api.openUrl.mockResolvedValue();
  clip.copyText.mockResolvedValue(true);
  keysApi.modsKeys.mockResolvedValue(NO_KEYS);
});

describe("shortCount", () => {
  it("shortens big counts", () => {
    expect(shortCount(512)).toBe("512");
    expect(shortCount(34_200)).toBe("34.2K");
    expect(shortCount(90_000_000)).toBe("90M");
  });
});

describe("Mods", () => {
  it("shows the rail most recently played first, with Can't mod collapsed", async () => {
    const user = userEvent.setup();
    render(<Mods />);
    const rail = within(await screen.findByRole("navigation", { name: "Moddable games" }));
    const games = rail.getAllByRole("listitem").map((li) => li.textContent);
    expect(games.slice(0, 2)).toEqual(["Minecraft: Java Edition3 new", "Stardew Valley"]);
    expect(screen.getByText(`${SUBTITLE} Watching 2 games for new mods.`)).toBeInTheDocument();
    expect(screen.queryByText("Apex Legends")).not.toBeInTheDocument();
    await user.click(rail.getByRole("button", { name: "Can't mod (1)" }));
    expect(screen.getByText("Apex Legends")).toBeInTheDocument();
    expect(screen.getByText(/Easy Anti-Cheat/)).toBeInTheDocument();
  });

  it("browses the first game's preferred source and opens a mod's files from View", async () => {
    const user = userEvent.setup();
    install.modsFiles.mockResolvedValue({
      files: [{ id: "f1", name: "Sodium 0.6.0", line: "0.6.0 · 1.2 MB", offer: { kind: "install" }, waiting: false }],
      blocked: null,
      needs: [],
      about: "Renders faster.",
      note: null,
    });
    render(<Mods />);
    const list = within(await screen.findByRole("list", { name: "Mods" }));
    expect(list.getByText("Sodium")).toBeInTheDocument();
    expect(api.modsBrowse).toHaveBeenCalledWith("minecraft", "modrinth", "popular", 0);
    expect(list.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Source" })).toBeInTheDocument();
    await user.click(list.getAllByRole("button", { name: "View" })[0]);
    const drawer = within(await screen.findByRole("complementary", { name: "Sodium details" }));
    expect(await drawer.findByText("0.6.0 · 1.2 MB")).toBeInTheDocument();
    expect(install.modsFiles).toHaveBeenCalledWith("minecraft", "modrinth", "1", "The fastest rendering optimization mod.");
    expect(drawer.getByRole("button", { name: "Install" })).toBeEnabled();
  });

  it("lists what is installed on the Installed tab without asking a source and opens its drawer from View", async () => {
    const user = userEvent.setup();
    install.modsInstalled.mockResolvedValue({
      ours: [
        {
          key: "modrinth:AANobbMI",
          source: "modrinth",
          sourceLabel: "Modrinth",
          modId: "AANobbMI",
          name: "Sodium",
          version: "0.6.0",
          offlineOnly: null,
        },
      ],
      others: [],
      recovered: null,
    });
    install.modsFiles.mockResolvedValue({
      files: [{ id: "f2", name: "Sodium 0.6.1", line: "0.6.1 · 1.2 MB", offer: { kind: "update", was: "0.6.0" }, waiting: false }],
      blocked: null,
      needs: [],
      about: "Renders faster.",
      author: "jellysquid3",
      pageUrl: "https://modrinth.com/mod/sodium",
      note: null,
    });
    render(<Mods />);
    await screen.findByRole("list", { name: "Mods" });
    api.modsBrowse.mockClear();
    await user.click(screen.getByRole("button", { name: "Installed" }));
    const rows = within(await screen.findByRole("list", { name: "Installed mods" }));
    expect(rows.getByText("Sodium")).toBeInTheDocument();
    expect(install.modsInstalled).toHaveBeenCalledWith("minecraft");
    expect(api.modsBrowse).not.toHaveBeenCalled();
    await user.click(rows.getByRole("button", { name: "View" }));
    const drawer = within(await screen.findByRole("complementary", { name: "Sodium details" }));
    expect(install.modsFiles).toHaveBeenCalledWith("minecraft", "modrinth", "AANobbMI", "");
    expect(await drawer.findByText("by jellysquid3 on Modrinth")).toBeInTheDocument();
    expect(drawer.getByRole("button", { name: "Open on Modrinth" })).toBeInTheDocument();
    expect(drawer.getByRole("button", { name: "Update" })).toBeEnabled();
  });

  it("searches after typing pauses", async () => {
    const user = userEvent.setup();
    render(<Mods />);
    await screen.findByRole("list", { name: "Mods" });
    await user.type(screen.getByRole("searchbox", { name: "Search Minecraft: Java Edition mods" }), "iris");
    await waitFor(() => expect(api.modsSearch).toHaveBeenCalledWith("minecraft", "modrinth", "iris", 0));
    expect(api.modsSearch).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("Iris Shaders")).toBeInTheDocument();
  });

  it("says when a list is empty and when New finds has nothing yet", async () => {
    const user = userEvent.setup();
    api.modsNewFinds.mockResolvedValue(page([], { note: "No new finds yet. Nyx Agent checks for new mods every day and lists them here." }));
    render(<Mods />);
    await screen.findByRole("list", { name: "Mods" });
    await user.click(screen.getByRole("button", { name: "New finds" }));
    expect(await screen.findByText(/No new finds yet/)).toBeInTheDocument();
    // Nothing failed, so there is nothing to retry.
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(api.modsNewFinds).toHaveBeenCalledWith("minecraft", "modrinth", 0);
    api.modsBrowse.mockResolvedValue(page([]));
    await user.click(screen.getByRole("button", { name: "Updated" }));
    expect(await screen.findByText(NOTHING)).toBeInTheDocument();
  });

  it("shows For you, opens a card's game and drops one marked Not for me", async () => {
    const user = userEvent.setup();
    const s: ModSuggestion = { game: "stardew", gameName: "Stardew Valley", source: "nexus", tab: "trending", why: "Trending now", mod: mod({ id: "77", name: "SpaceCore" }) };
    api.modsForYou.mockResolvedValueOnce([s]).mockResolvedValue([]);
    render(<Mods />);
    const row = within(await screen.findByRole("region", { name: "For you" }));
    expect(row.getByText("SpaceCore")).toBeInTheDocument();
    expect(row.getByText("Trending now")).toBeInTheDocument();
    install.modsFiles.mockResolvedValue(DRAWER);
    await user.click(row.getByRole("button", { name: "View" }));
    await waitFor(() => expect(api.modsBrowse).toHaveBeenCalledWith("stardew", "nexus", "trending", 0));
    // View opens the card's own mod, though Trending's first page doesn't list it.
    const drawer = within(await screen.findByRole("complementary", { name: "SpaceCore details" }));
    expect(await drawer.findByText("1.0.0 · 2.0 MB")).toBeInTheDocument();
    expect(install.modsFiles).toHaveBeenCalledWith("stardew", "nexus", "77", "The fastest rendering optimization mod.");
    await user.click(row.getByRole("button", { name: "Not for me" }));
    expect(api.modsNotForMe).toHaveBeenCalledWith("nexus", "77");
    await waitFor(() => expect(screen.queryByRole("region", { name: "For you" })).not.toBeInTheDocument());
  });

  it("retries a list, a New finds page and a search that failed, with the same query", async () => {
    const user = userEvent.setup();
    const down = new Error("The source answered 503.");
    api.modsBrowse.mockRejectedValueOnce(down);
    render(<Mods />);
    expect(await screen.findByRole("status")).toHaveTextContent(/^The source answered 503\. Retry$/);
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Fabric API")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(api.modsBrowse.mock.calls).toEqual([
      ["minecraft", "modrinth", "popular", 0],
      ["minecraft", "modrinth", "popular", 0],
    ]);

    api.modsNewFinds.mockRejectedValueOnce(down).mockResolvedValue(page([mod({ id: "5", name: "Lithium" })]));
    await user.click(screen.getByRole("button", { name: "New finds" }));
    await user.click(await screen.findByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Lithium")).toBeInTheDocument();
    expect(api.modsNewFinds.mock.calls).toEqual([
      ["minecraft", "modrinth", 0],
      ["minecraft", "modrinth", 0],
    ]);

    api.modsSearch.mockRejectedValueOnce(down);
    await user.type(screen.getByRole("searchbox", { name: "Search Minecraft: Java Edition mods" }), "iris");
    await user.click(await screen.findByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Iris Shaders")).toBeInTheDocument();
    expect(api.modsSearch.mock.calls).toEqual([
      ["minecraft", "modrinth", "iris", 0],
      ["minecraft", "modrinth", "iris", 0],
    ]);
  });

  it("offers Retry over the cached rows when the source fails, but not while Offline only is on", async () => {
    const user = userEvent.setup();
    api.modsBrowse.mockResolvedValueOnce(page([mod()], { note: "Couldn't reach the source: timed out", cached: true }));
    const { unmount } = render(<Mods />);
    expect(await screen.findByText("Sodium")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Fabric API")).toBeInTheDocument();
    expect(screen.queryByText(/Couldn't reach the source/)).not.toBeInTheDocument();
    unmount();

    api.modsGames.mockResolvedValue({ ...RAIL, offline: true });
    api.modsBrowse.mockResolvedValue(page([mod()], { note: "Offline only is on, so this is what Nyx Agent saw last.", cached: true }));
    render(<Mods />);
    expect(await screen.findByText(/Offline only is on, so this is/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
  });

  it("returns focus to a For you card's View when its drawer closes", async () => {
    const user = userEvent.setup();
    install.modsFiles.mockResolvedValue(DRAWER);
    api.modsForYou.mockResolvedValue([
      { game: "stardew", gameName: "Stardew Valley", source: "nexus", tab: "trending", why: "Trending now", mod: mod({ id: "77", name: "SpaceCore" }) },
    ]);
    render(<Mods />);
    const viewBtn = within(await screen.findByRole("region", { name: "For you" })).getByRole("button", { name: "View" });
    await user.click(viewBtn);
    const drawer = within(await screen.findByRole("complementary", { name: "SpaceCore details" }));
    await user.click(drawer.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("complementary", { name: "SpaceCore details" })).not.toBeInTheDocument();
    await waitFor(() => expect(document.activeElement).toBe(viewBtn));
  });

  it("a double click on Not for me drops one card, and a later success clears the error", async () => {
    const user = userEvent.setup();
    const card = (id: string, name: string): ModSuggestion => ({
      game: "stardew",
      gameName: "Stardew Valley",
      source: "nexus",
      tab: "trending",
      why: "Trending now",
      mod: mod({ id, name }),
    });
    const a = card("77", "SpaceCore");
    const b = card("78", "Content Patcher");
    api.modsForYou.mockResolvedValueOnce([a, b]).mockResolvedValue([b]);
    let fail: (err: Error) => void = () => {};
    api.modsNotForMe.mockReturnValueOnce(new Promise<void>((_, reject) => (fail = reject)));
    render(<Mods />);
    const row = within(await screen.findByRole("region", { name: "For you" }));
    await user.click(row.getAllByRole("button", { name: "Not for me" })[0]);
    // The next card is under the pointer now.
    await user.click(row.getAllByRole("button", { name: "Not for me" })[0]);
    expect(api.modsNotForMe.mock.calls).toEqual([["nexus", "77"]]);
    expect(row.getByText("Content Patcher")).toBeInTheDocument();

    fail(new Error("Couldn't save that."));
    expect(await screen.findByRole("status")).toHaveTextContent(/^Couldn't save that\.$/);
    await waitFor(() => expect(api.modsForYou).toHaveBeenCalledTimes(2));
    api.modsForYou.mockResolvedValue([]);
    await user.click(row.getByRole("button", { name: "Not for me" }));
    await waitFor(() => expect(screen.queryByRole("status")).not.toBeInTheDocument());
    expect(api.modsNotForMe).toHaveBeenLastCalledWith("nexus", "78");
  });

  it("a double click on Hide suggestions saves once, and a later success clears the error", async () => {
    const user = userEvent.setup();
    let fail: (err: Error) => void = () => {};
    api.modsHideGame.mockReturnValueOnce(new Promise<void>((_, reject) => (fail = reject)));
    render(<Mods />);
    const hide = await screen.findByRole("button", { name: "Hide suggestions for this game" });
    await user.dblClick(hide);
    expect(api.modsHideGame.mock.calls).toEqual([["minecraft", true]]);

    fail(new Error("Couldn't save that."));
    expect(await screen.findByRole("status")).toHaveTextContent(/^Couldn't save that\.$/);
    await waitFor(() => expect(api.modsGames).toHaveBeenCalledTimes(2));
    await user.click(hide);
    await waitFor(() => expect(screen.queryByRole("status")).not.toBeInTheDocument());
    expect(api.modsHideGame).toHaveBeenCalledTimes(2);
  });

  it("says when no game here can be modded and lets Refresh rescan installed games", async () => {
    const user = userEvent.setup();
    api.modsGames
      .mockResolvedValueOnce({ games: [], cant: [], status: "", offline: false })
      .mockResolvedValueOnce(RAIL);
    render(<Mods />);
    expect(await screen.findByText(NO_GAMES)).toBeInTheDocument();
    expect(api.modsBrowse).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Refresh" }));
    expect(api.modsGames).toHaveBeenLastCalledWith(true);
    expect(await screen.findByRole("navigation", { name: "Moddable games" })).toBeInTheDocument();
  });

  it("lets Refresh on the games rail rescan installed games on demand", async () => {
    const user = userEvent.setup();
    render(<Mods />);
    const rail = within(await screen.findByRole("navigation", { name: "Moddable games" }));
    await user.click(rail.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(api.modsGames).toHaveBeenCalledTimes(2));
    expect(api.modsGames).toHaveBeenLastCalledWith(true);
    expect(api.modsForYou).toHaveBeenCalledTimes(2);
  });

  it("fetches and renders CSP-safe data thumbnails, keeps blanks as placeholders, and falls back on error", async () => {
    const thumbUrl = "https://staticdelivery.nexusmods.com/mods/1704/images/thumbnails/12604/x.jpg";
    const failUrl = "https://staticdelivery.nexusmods.com/mods/1704/images/thumbnails/99999/broken.jpg";
    // Literal JPEG data URL (not a letter-tile canvas) that modsIcon returns for SkyUI.
    const dataImg =
      "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCAABAAEDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAn/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFQEBAQAAAAAAAAAAAAAAAAAAAAX/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIQAxAAAAGcP//EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAQUCf//EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQMBAT8Bf//EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQIBAT8Bf//Z";
    api.modsBrowse.mockResolvedValue(
      page([
        mod({ id: "12604", name: "SkyUI", iconUrl: thumbUrl }),
        mod({ id: "2", name: "No Art", iconUrl: null }),
        mod({ id: "3", name: "Blank Art", iconUrl: "   " }),
        mod({ id: "4", name: "Broken Art", iconUrl: failUrl }),
      ]),
    );
    api.modsIcon.mockImplementation(async (u) => (u === thumbUrl ? dataImg : u === failUrl ? dataImg : null));

    const { container } = render(<Mods />);
    const list = await screen.findByRole("list", { name: "Mods" });
    await waitFor(() => {
      const imgs = list.querySelectorAll("img.mods-icon");
      expect(imgs).toHaveLength(2);
      expect(imgs[0]).toHaveAttribute("src", dataImg);
      expect(imgs[0].getAttribute("src")).toMatch(/^data:image\/jpeg;base64,/);
      expect(imgs[0].getAttribute("src")).not.toBe(thumbUrl);
      expect(imgs[0]).toBeVisible();
    });
    // Guard: the literal Nexus thumbnail URL was resolved (not left as https / not skipped).
    expect(api.modsIcon).toHaveBeenCalledWith(thumbUrl);
    expect(api.modsIcon).toHaveBeenCalledTimes(2);
    expect(api.modsIcon).not.toHaveBeenCalledWith("");
    expect(api.modsIcon).not.toHaveBeenCalledWith("   ");
    expect(container.querySelectorAll("div.mods-icon.placeholder")).toHaveLength(2);
    // Rows stay full-width classed cards (CSS keeps them equal and stretched).
    const rows = list.querySelectorAll("li.mods-row.card");
    expect(rows).toHaveLength(4);
    for (const row of rows) {
      expect(row.className).toContain("mods-row");
      expect(row.className).toContain("card");
    }

    // Firing an image load error replaces the broken image cleanly with the placeholder.
    const imgs = list.querySelectorAll("img.mods-icon");
    imgs[1].dispatchEvent(new Event("error", { bubbles: true }));
    await waitFor(() => {
      expect(list.querySelectorAll("img.mods-icon")).toHaveLength(1);
      expect(list.querySelectorAll("div.mods-icon.placeholder")).toHaveLength(3);
    });
  });

  it("says when the games can't be read, and Retry reads them again", async () => {
    const user = userEvent.setup();
    api.modsGames.mockRejectedValueOnce(new Error("Mods is off on this device."));
    render(<Mods />);
    const line = await screen.findByText(`${RAIL_FAILED} Mods is off on this device.`, { exact: false });
    expect(screen.queryByText("Loading your games…")).not.toBeInTheDocument();
    await user.click(within(line).getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("navigation", { name: "Moddable games" })).toBeInTheDocument();
    expect(api.modsGames).toHaveBeenCalledTimes(2);
    expect(api.modsForYou).toHaveBeenCalledTimes(2);
    expect(screen.queryByText(/Couldn't read the games/)).not.toBeInTheDocument();
  });

  it("puts the drawer beside the list, focuses its heading, restores focus on Escape and Close, and closes when the source changes", async () => {
    const user = userEvent.setup();
    install.modsFiles.mockResolvedValue(DRAWER);
    const { container } = render(<Mods />);
    const list = within(await screen.findByRole("list", { name: "Mods" }));
    expect(container.querySelector(".mods-browse")?.className).toBe("mods-browse");
    const viewBtn = list.getAllByRole("button", { name: "View" })[0];
    await user.click(viewBtn);
    const drawer = await screen.findByRole("complementary", { name: "Sodium details" });
    expect(document.activeElement).toBe(within(drawer).getByRole("heading", { name: "Sodium", level: 3 }));
    expect(container.querySelector(".mods-browse")?.className).toBe("mods-browse has-drawer");
    expect(container.querySelector(".mods-browse")?.getAttribute("style")).toBeNull();
    expect(viewBtn).toHaveAttribute("aria-expanded", "true");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary", { name: "Sodium details" })).not.toBeInTheDocument();
    expect(container.querySelector(".mods-browse")?.className).toBe("mods-browse");
    await waitFor(() => expect(document.activeElement).toBe(viewBtn));
    await user.click(viewBtn);
    const reopened = await screen.findByRole("complementary", { name: "Sodium details" });
    await user.click(within(reopened).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("complementary", { name: "Sodium details" })).not.toBeInTheDocument();
    await waitFor(() => expect(document.activeElement).toBe(viewBtn));
    await user.click(viewBtn);
    await screen.findByRole("complementary", { name: "Sodium details" });
    await user.click(within(screen.getByRole("group", { name: "Source" })).getByRole("button", { name: "CurseForge" }));
    expect(screen.queryByRole("complementary", { name: "Sodium details" })).not.toBeInTheDocument();
    await waitFor(() => expect(api.modsBrowse).toHaveBeenCalledWith("minecraft", "curseforge", "popular", 0));
  });

  it("shows the link with Copy when Open page fails to open a browser", async () => {
    const user = userEvent.setup();
    api.openUrl.mockRejectedValueOnce(new Error("No browser"));
    render(<Mods />);
    const list = within(await screen.findByRole("list", { name: "Mods" }));
    await user.click(list.getAllByRole("button", { name: "Open page" })[0]);
    expect(api.openUrl).toHaveBeenCalledWith("https://modrinth.com/mod/sodium");
    expect(await list.findByText("Couldn't open browser.")).toBeInTheDocument();
    expect(list.getByText("https://modrinth.com/mod/sodium")).toBeInTheDocument();
    await user.click(list.getByRole("button", { name: "Copy" }));
    expect(clip.copyText).toHaveBeenCalledWith("https://modrinth.com/mod/sodium");
    expect(await list.findByText("Copied.")).toBeInTheDocument();
  });

  it("saves a Steam key, lists the Workshop at once, and forgets the key again", async () => {
    const user = userEvent.setup();
    let saved = false;
    api.modsGames.mockResolvedValue({ ...RAIL, games: [game({ id: "rimworld", name: "RimWorld", sources: [{ id: "workshop", label: "Steam Workshop" }] })] });
    api.modsBrowse.mockImplementation(async () =>
      saved ? page([mod({ name: "HugsLib" })]) : page([], { note: "Workshop search needs a Steam Web API key.", cached: true }),
    );
    keysApi.modsSaveKey.mockImplementation(async () => {
      saved = true;
      return { ...NO_KEYS, workshop: true };
    });
    keysApi.modsForgetKey.mockImplementation(async () => {
      saved = false;
      return NO_KEYS;
    });
    const { container } = render(<Mods />);
    const panel = within(await screen.findByRole("region", { name: "Steam Web API key" }));
    await waitFor(() => expect(screen.queryByText("Looking…")).not.toBeInTheDocument());
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(panel.getByRole("button", { name: "Save key" })).toBeDisabled();
    await user.click(panel.getByRole("button", { name: "Open Workshop" }));
    expect(api.openUrl).toHaveBeenCalledWith("https://steamcommunity.com/app/294100/workshop/");

    const field = panel.getByLabelText("Steam Web API key", { selector: "input" });
    expect(field).toHaveAttribute("type", "password");
    await user.type(field, " sk-abcdefghijklmnopqrstuv{Enter}");
    expect(await screen.findByText("HugsLib")).toBeInTheDocument();
    expect(keysApi.modsSaveKey).toHaveBeenCalledWith("workshop", "sk-abcdefghijklmnopqrstuv");
    expect(panel.getByText("Saved on this computer")).toBeInTheDocument();
    expect(container.innerHTML).not.toContain("sk-abcdefghijklmnopqrstuv");
    expect(api.modsGames).toHaveBeenCalledTimes(2);

    await user.click(panel.getByRole("button", { name: "Forget key" }));
    expect(await panel.findByLabelText("Steam Web API key", { selector: "input" })).toHaveValue("");
    expect(keysApi.modsForgetKey).toHaveBeenCalledWith("workshop");
    await waitFor(() => expect(api.modsBrowse).toHaveBeenCalledTimes(3));
    expect(screen.queryByText("HugsLib")).not.toBeInTheDocument();
  });

  it("offers an optional Nexus key only on Nexus and keeps the draft when saving fails", async () => {
    const user = userEvent.setup();
    keysApi.modsSaveKey.mockRejectedValueOnce("Couldn't save the key.");
    render(<Mods />);
    await screen.findByRole("list", { name: "Mods" });
    expect(screen.queryByRole("region", { name: /API key/ })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Stardew Valley" }));
    const panel = within(await screen.findByRole("region", { name: "Nexus Mods API key" }));
    expect(panel.queryByLabelText("Nexus Mods API key", { selector: "input" })).not.toBeInTheDocument();
    await user.click(panel.getByRole("button", { name: "Add key" }));
    const field = panel.getByLabelText("Nexus Mods API key", { selector: "input" });
    await user.type(field, "sk-abcdefghijklmnopqrstuv");
    await user.click(panel.getByRole("button", { name: "Save key" }));
    expect(await panel.findByRole("alert")).toHaveTextContent("Couldn't save the key.");
    expect(field).toHaveValue("sk-abcdefghijklmnopqrstuv");
    expect(keysApi.modsSaveKey).toHaveBeenCalledWith("nexus", "sk-abcdefghijklmnopqrstuv");
  });
});
