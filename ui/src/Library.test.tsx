import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  BattlenetGame,
  BattlenetPage,
  ChatArtifact,
  CompanionFrame,
  CoverShape,
  ImaginePage,
  ImagineTile,
  LibraryGame,
  LibraryPage,
  MissionPage,
  WallNews,
} from "./api";

const api = vi.hoisted(() => ({
  getLibrary: vi.fn<() => Promise<LibraryPage>>(),
  getBattlenet: vi.fn<() => Promise<BattlenetPage>>(),
  getMission: vi.fn<() => Promise<MissionPage>>(),
  libraryCover: vi.fn<(appId: number, shape: CoverShape) => Promise<string | null>>(),
  battlenetCover: vi.fn<(product: string, shape: CoverShape) => Promise<string | null>>(),
  libraryPlay: vi.fn<(appId: number) => Promise<string>>(),
  battlenetPlay: vi.fn<(product: string) => Promise<string>>(),
  battlenetOpenFolder: vi.fn<(product: string) => Promise<string>>(),
  getImagine: vi.fn<() => Promise<ImaginePage>>(),
  imagineImage: vi.fn<(name: string) => Promise<string>>(),
  imagineThumb: vi.fn<(name: string) => Promise<string>>(),
  imagineCancel: vi.fn<() => Promise<boolean>>(),
  removeCreation: vi.fn<(id: string) => Promise<ImaginePage>>(),
  onWallNews: vi.fn<(handler: (news: WallNews) => void) => Promise<() => void>>(),
  listChatArtifacts: vi.fn<() => Promise<ChatArtifact[]>>(),
  chatPicture: vi.fn<(path: string) => Promise<string>>(),
  chatPictureThumb: vi.fn<(path: string) => Promise<string>>(),
  chatMedia: vi.fn<(path: string) => Promise<string>>(),
  openChatArtifact: vi.fn<(path: string) => Promise<void>>(),
  revealChatArtifact: vi.fn<(path: string) => Promise<void>>(),
  saveChatMediaToLibrary: vi.fn<(path: string, prompt: string) => Promise<ImagineTile>>(),
  companionFrame: vi.fn<
    (noteId: number, lastPlayed: number, steamAppId?: number | null) => Promise<CompanionFrame>
  >(),
  companionNote: vi.fn<(appId: number) => Promise<{ game: string; note: string }>>(() =>
    Promise.resolve({ game: "", note: "" }),
  ),
  companionSetNote: vi.fn<(appId: number, text: string) => Promise<string>>(),
  gameWow: vi.fn(),
  gameWowAddon: vi.fn(),
  gameGw2: vi.fn(),
  gameGw2Refresh: vi.fn(),
  gameGw2SaveKey: vi.fn(),
  gameGw2RemoveKey: vi.fn(),
  gameEso: vi.fn(),
  gameEsoAddon: vi.fn(),
  gameOsrs: vi.fn(),
  gameOsrsSave: vi.fn(),
  gameOsrsForget: vi.fn(),
  gameOsrsRefresh: vi.fn(),
  gameDestiny: vi.fn(),
  gameDestinyRefresh: vi.fn(),
  gameDestinySaveKey: vi.fn(),
  gameDestinySaveName: vi.fn(),
  gameDestinyRemove: vi.fn(),
  gamePoe: vi.fn(),
  gameElite: vi.fn(),
  gameFactorio: vi.fn(),
  gameFactorioMod: vi.fn(),
  gameStardew: vi.fn(),
  gameMinecraft: vi.fn(),
  gameRl: vi.fn(),
  getGameWatch: vi.fn<() => Promise<{ on: boolean; note: string }>>(),
  setGameWatch: vi.fn<(on: boolean) => Promise<{ on: boolean; note: string }>>(),
}));

vi.mock("./api", () => api);
vi.mock("./features/print-lab/ModelArtifactPreview", () => ({ ModelArtifactPreview: ({path}: {path: string}) => <div role="img" aria-label={`3D preview for ${path}`} /> }));

import {
  filterGames,
  filterTiles,
  GALLERY_PAGE_SIZE,
  Library,
  NO_MATCH,
  NO_OBJECTIVE,
  NO_STEAM,
  namesGame,
  objectiveText,
  playtimeLabel,
} from "./Library";

function game(over: Partial<LibraryGame> = {}): LibraryGame {
  return {
    appId: 620,
    name: "Portal 2",
    installed: true,
    lastPlayed: 1_700_000_000,
    playtimeMin: 754,
    ...over,
  };
}

function bnet(over: Partial<BattlenetGame> = {}): BattlenetGame {
  return {
    product: "wow",
    name: "World of Warcraft",
    install: "/home/user/Games/wow",
    seed: 42,
    ...over,
  };
}

const GAMES: LibraryGame[] = [
  game(),
  game({ appId: 1145360, name: "Hades", installed: false, lastPlayed: 1_600_000_000, playtimeMin: 90 }),
  game({ appId: 413150, name: "Stardew Valley", lastPlayed: 0, playtimeMin: 0 }),
];

const BNET: BattlenetGame[] = [bnet(), bnet({ product: "fenris", name: "Diablo IV", seed: 7 })];

const EMPTY_XP = {
  level: 1,
  title: "Rookie",
  xp: 0,
  nextLevelXp: 100,
  frac: 0,
  today: 0,
  week: { days: [false, false, false, false, false, false, false], today: 0, active: 0, target: 3, inARow: 0, played: 0, freezes: 0 },
};

function gridNames() {
  const grid = within(screen.getByRole("list", { name: "Games" }));
  return grid.getAllByRole("button").map((b) => b.getAttribute("aria-label"));
}

describe("filterGames / filterTiles", () => {
  it("keeps installed games, never-played games or name matches", () => {
    const names = (gs: LibraryGame[]) => gs.map((g) => g.name);
    expect(names(filterGames(GAMES, "all", ""))).toEqual(["Portal 2", "Hades", "Stardew Valley"]);
    expect(names(filterGames(GAMES, "installed", ""))).toEqual(["Portal 2", "Stardew Valley"]);
    expect(names(filterGames(GAMES, "backlog", ""))).toEqual(["Stardew Valley"]);
    expect(names(filterGames(GAMES, "all", "  hAD "))).toEqual(["Hades"]);
    expect(names(filterGames(GAMES, "backlog", "portal"))).toEqual([]);
  });

  it("On objective keeps Steam and Battle.net games named in the mission", () => {
    const objective = "Finish Portal 2\nLevel a World of Warcraft alt";
    const tiles = filterTiles(GAMES, BNET, "onObjective", "", objective);
    expect(tiles.map((t) => t.game.name)).toEqual(["Portal 2", "World of Warcraft"]);
    expect(filterTiles(GAMES, BNET, "backlog", "", "").map((t) => t.game.name)).toEqual([
      "Stardew Valley",
    ]);
    expect(namesGame(objective, "Portal 2")).toBe(true);
    expect(namesGame(objective, "Diablo IV")).toBe(false);
    expect(objectiveText(null)).toBe("");
  });

  it("says how long a game was played", () => {
    expect(playtimeLabel(0)).toBe("Never played");
    expect(playtimeLabel(45)).toBe("45 min played");
    expect(playtimeLabel(754)).toBe("12.6 h played");
  });
});

describe("Library", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.libraryCover.mockResolvedValue(null);
    api.battlenetCover.mockResolvedValue(null);
    api.getBattlenet.mockResolvedValue({ found: false, games: [] });
    api.getMission.mockResolvedValue({ mission: null, xp: EMPTY_XP });
    api.getImagine.mockResolvedValue({ tiles: [], ready: true, account: null, canSignIn: false });
    api.imagineImage.mockImplementation((name) => Promise.resolve(`data:image/png;base64,full-${name}`));
    api.imagineThumb.mockImplementation((name) => Promise.resolve(`data:image/png;base64,thumb-${name}`));
    api.imagineCancel.mockResolvedValue(true);
    api.onWallNews.mockResolvedValue(() => {});
    api.listChatArtifacts.mockResolvedValue([]);
    api.chatPicture.mockImplementation((path) => Promise.resolve(`data:image/png;base64,full-${path}`));
    api.chatPictureThumb.mockImplementation((path) => Promise.resolve(`data:image/png;base64,thumb-${path}`));
    api.chatMedia.mockResolvedValue("data:video/mp4;base64,AAAA");
    api.openChatArtifact.mockResolvedValue();
    api.revealChatArtifact.mockResolvedValue();
    api.saveChatMediaToLibrary.mockResolvedValue({
      id: "lib-saved",
      name: "saved.png",
      title: "art-0.png",
      prompt: "art-0.png",
      createdMs: 1_700_000_000_000,
      video: false,
      tall: false,
    });
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    api.companionNote.mockResolvedValue({ game: "", note: "" });
    api.getGameWatch.mockResolvedValue({ on: false, note: "" });
    api.gameWow.mockResolvedValue({
      title: "WORLD OF WARCRAFT",
      running: false,
      caption: "Retail · Battle.net",
      logging: null,
      watcherNote: null,
      flavors: [],
      installAll: null,
      note: "",
    });
    api.gameGw2.mockResolvedValue({
      status: "Guild Wars 2: add a read-only API key to read your account through ArenaNet's official API.",
      hasKey: false,
      accountLine: null,
      note: "",
      keyHint: "Make a key at account.arena.net",
    });
    api.gameEso.mockResolvedValue({
      servers: [],
      character: null,
      note: "",
      empty: "No Elder Scrolls Online add-on folders found on this computer.",
    });
    api.gameOsrs.mockResolvedValue({
      status: "Old School RuneScape: add your display name to read Jagex's official hiscores.",
      gains: null,
      hasPlayer: false,
      name: null,
      kind: "Normal",
      kinds: ["Normal", "Ironman", "Hardcore ironman", "Ultimate ironman"],
      note: "",
      nameHint: "Your display name on Jagex's public hiscores. No password or key.",
    });
    api.gameDestiny.mockResolvedValue({
      status:
        "Destiny 2: add your own Bungie.net API key and Bungie Name to read your public profile.",
      hasKey: false,
      hasName: false,
      bungieName: null,
      profileLine: null,
      note: "",
      howTo: "Register an application at bungie.net.",
      keyHint: "From your Bungie.net application page.",
      nameHint: "Your name with its code, like Guardian#1234.",
    });
    api.gamePoe.mockResolvedValue({
      title: "Path of Exile",
      appId: 238960,
      status: "",
      empty: "Play with the game watcher on.",
      note: "",
    });
    api.gameElite.mockResolvedValue({
      title: "Elite Dangerous",
      status: "",
      empty: "Play with the game watcher on.",
      note: "",
    });
    api.gameFactorio.mockResolvedValue({
      status: "",
      warning: null,
      action: null,
      note: "",
      empty: "Factorio hasn't written its user folder yet.",
      userDir: null,
    });
    api.gameStardew.mockResolvedValue({
      title: "Stardew Valley",
      status: "",
      empty: "No farm save read yet.",
      note: "",
    });
    api.gameMinecraft.mockResolvedValue({
      title: "Minecraft: Java Edition",
      status: "",
      empty: "Play with the game watcher on.",
      note: "",
    });
    api.gameRl.mockResolvedValue({
      title: "Rocket League",
      status: "Rocket League's Stats API is off.",
      howTo: true,
      iniLine: "PacketSendRate=30",
      note: "",
    });
  });

  it("filters the grid by tab and search", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES });
    render(<Library />);
    await screen.findByRole("list", { name: "Games" });
    expect(gridNames()).toEqual(["Portal 2", "Hades", "Stardew Valley"]);

    await userEvent.click(screen.getByRole("button", { name: "Installed" }));
    expect(gridNames()).toEqual(["Portal 2", "Stardew Valley"]);

    await userEvent.click(screen.getByRole("button", { name: "Backlog" }));
    expect(gridNames()).toEqual(["Stardew Valley"]);
    expect(within(screen.getByRole("complementary", { name: "Game details" })).getByText("Never played")).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "All" }));
    await userEvent.type(screen.getByRole("searchbox", { name: "Search games" }), "hades");
    expect(gridNames()).toEqual(["Hades"]);
    expect(
      within(screen.getByRole("complementary", { name: "Game details" })).getByText(
        "Steam is still downloading or updating it.",
      ),
    ).toBeVisible();

    await userEvent.clear(screen.getByRole("searchbox", { name: "Search games" }));
    await userEvent.type(screen.getByRole("searchbox", { name: "Search games" }), "zelda");
    expect(screen.getByText(NO_MATCH)).toBeVisible();
    expect(screen.queryByRole("list", { name: "Games" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(gridNames()).toEqual(["Portal 2", "Hades", "Stardew Valley"]);
  });

  it("shows Battle.net tiles beside Steam and opens the companion frame", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES.slice(0, 1) });
    api.getBattlenet.mockResolvedValue({ found: true, games: BNET });
    render(<Library />);
    await screen.findByRole("button", { name: "World of Warcraft" });
    expect(gridNames()).toEqual(["Portal 2", "World of Warcraft", "Diablo IV"]);
    await userEvent.click(screen.getByRole("button", { name: "World of Warcraft" }));
    const detail = within(screen.getByRole("complementary", { name: "Game details" }));
    expect(detail.getByRole("heading", { name: "World of Warcraft" })).toBeVisible();
    expect(detail.getByText("Battle.net")).toBeVisible();
    expect(detail.getByRole("region", { name: "Game companion" })).toBeVisible();
    expect(api.companionFrame).toHaveBeenCalledWith(42, 0, null);
    expect(await detail.findByRole("region", { name: "World of Warcraft" })).toBeVisible();
    expect(api.gameWow).toHaveBeenCalled();
  });

  it("asks about the selected game with a Chat draft and does not send it", async () => {
    const onAsk = vi.fn<(text: string) => void>();
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES.slice(0, 1) });
    api.getBattlenet.mockResolvedValue({ found: true, games: BNET });
    render(<Library onAsk={onAsk} />);
    await userEvent.click(await screen.findByRole("button", { name: "Portal 2" }));
    const steamDetail = within(screen.getByRole("complementary", { name: "Game details" }));
    await userEvent.click(steamDetail.getByRole("button", { name: "Ask about this game" }));
    expect(onAsk).toHaveBeenCalledTimes(1);
    expect(onAsk).toHaveBeenLastCalledWith("About Portal 2: ");

    await userEvent.click(screen.getByRole("button", { name: "World of Warcraft" }));
    const bnetDetail = within(screen.getByRole("complementary", { name: "Game details" }));
    await userEvent.click(bnetDetail.getByRole("button", { name: "Ask about this game" }));
    expect(onAsk).toHaveBeenCalledTimes(2);
    expect(onAsk).toHaveBeenLastCalledWith("About World of Warcraft: ");
  });

  it("mounts GW2, ESO and OSRS screens for their Steam tiles", async () => {
    api.getLibrary.mockResolvedValue({
      steamFound: true,
      games: [
        game({ appId: 1284210, name: "Guild Wars 2" }),
        game({ appId: 306130, name: "The Elder Scrolls Online" }),
        game({ appId: 1343370, name: "Old School RuneScape" }),
      ],
    });
    render(<Library />);
    await screen.findByRole("button", { name: "Guild Wars 2" });
    await userEvent.click(screen.getByRole("button", { name: "Guild Wars 2" }));
    expect(
      await screen.findByRole("region", { name: "Guild Wars 2" }),
    ).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "The Elder Scrolls Online" }));
    expect(
      await screen.findByRole("region", { name: "The Elder Scrolls Online" }),
    ).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Old School RuneScape" }));
    expect(
      await screen.findByRole("region", { name: "Old School RuneScape" }),
    ).toBeVisible();
  });

  it("On objective filters by the open mission", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES });
    api.getBattlenet.mockResolvedValue({ found: true, games: BNET });
    api.getMission.mockResolvedValue({
      mission: {
        conversationId: "c1",
        title: "Finish Portal 2",
        status: "active",
        steps: [{ id: "1", text: "beat the last chamber", status: "planned" }],
        done: 0,
        total: 1,
        canAccept: false,
        accepted: false,
      },
      xp: EMPTY_XP,
    });
    render(<Library />);
    await screen.findByRole("list", { name: "Games" });
    await userEvent.click(screen.getByRole("button", { name: "On objective" }));
    expect(gridNames()).toEqual(["Portal 2"]);
  });

  it("On objective empty state when no mission names a game", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES });
    render(<Library />);
    await screen.findByRole("list", { name: "Games" });
    await userEvent.click(screen.getByRole("button", { name: "On objective" }));
    expect(screen.getByText(NO_OBJECTIVE)).toBeVisible();
  });

  it("Play asks Steam to start the picked game", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES });
    api.libraryPlay.mockResolvedValue("Asked Steam to start Hades.");
    render(<Library />);
    await userEvent.click(await screen.findByRole("button", { name: "Hades" }));
    const detail = within(screen.getByRole("complementary", { name: "Game details" }));
    expect(detail.getByRole("heading", { name: "Hades" })).toBeVisible();
    expect(detail.getByText("1.5 h played")).toBeVisible();
    await userEvent.click(detail.getByRole("button", { name: "Play" }));
    expect(api.libraryPlay).toHaveBeenCalledWith(1145360);
    expect(api.libraryPlay).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("status")).toHaveTextContent("Asked Steam to start Hades.");
  });

  it("drops the last Play message when another game is picked", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES });
    api.libraryPlay.mockResolvedValue("Asked Steam to start Hades.");
    render(<Library />);
    await userEvent.click(await screen.findByRole("button", { name: "Hades" }));
    const detail = within(screen.getByRole("complementary", { name: "Game details" }));
    await userEvent.click(detail.getByRole("button", { name: "Play" }));
    expect(await screen.findByText("Asked Steam to start Hades.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Portal 2" }));
    expect(screen.queryByText("Asked Steam to start Hades.")).not.toBeInTheDocument();
    expect(detail.getByRole("heading", { name: "Portal 2" })).toBeVisible();
  });

  it("Play asks Battle.net to start the picked game", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: [] });
    api.getBattlenet.mockResolvedValue({ found: true, games: BNET });
    api.battlenetPlay.mockResolvedValue("Asked Battle.net to start World of Warcraft.");
    render(<Library />);
    await userEvent.click(await screen.findByRole("button", { name: "World of Warcraft" }));
    const detail = within(screen.getByRole("complementary", { name: "Game details" }));
    await userEvent.click(detail.getByRole("button", { name: "Play" }));
    expect(api.battlenetPlay).toHaveBeenCalledWith("wow");
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Asked Battle.net to start World of Warcraft.",
    );
  });

  it("shows covers it gets and paints the rest", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES.slice(0, 2) });
    api.libraryCover.mockImplementation((appId, shape) =>
      Promise.resolve(appId === 620 && shape === "tall" ? "data:image/jpeg;base64,/9j/" : null),
    );
    const { container } = render(<Library />);
    await waitFor(() => expect(container.querySelector("img.library-art.tall")).not.toBeNull());
    expect(container.querySelector("img.library-art.tall")).toHaveAttribute("src", "data:image/jpeg;base64,/9j/");
    const hades = screen.getByRole("button", { name: "Hades" });
    expect(hades.querySelector(".placeholder")).toHaveTextContent("H");
    expect(api.libraryCover).toHaveBeenCalledWith(620, "tall");
    expect(api.libraryCover).toHaveBeenCalledWith(1145360, "tall");
    expect(api.libraryCover).toHaveBeenCalledWith(620, "wide");
  });

  it("asks for Battle.net covers and shows the art it gets", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: [] });
    api.getBattlenet.mockResolvedValue({ found: true, games: BNET });
    api.battlenetCover.mockImplementation((product, shape) =>
      Promise.resolve(product === "wow" && shape === "tall" ? "data:image/jpeg;base64,wowcover" : null),
    );
    const { container } = render(<Library />);
    await waitFor(() => expect(container.querySelector("img.library-art.tall")).not.toBeNull());
    expect(container.querySelector("img.library-art.tall")).toHaveAttribute(
      "src",
      "data:image/jpeg;base64,wowcover",
    );
    expect(api.battlenetCover).toHaveBeenCalledWith("wow", "tall");
    expect(api.battlenetCover).toHaveBeenCalledWith("fenris", "tall");
    expect(api.battlenetCover).toHaveBeenCalledWith("wow", "wide");
    const diablo = screen.getByRole("button", { name: "Diablo IV" });
    expect(diablo.querySelector(".placeholder")).toHaveTextContent("DI");
  });

  it("says when Steam isn't on this computer", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    render(<Library />);
    expect(await screen.findByText(NO_STEAM)).toBeVisible();
    expect(api.libraryCover).not.toHaveBeenCalled();
  });

  it("gates 300 Creations images by page size (60 + Show more) and IntersectionObserver", async () => {
    const observed: Array<{ el: Element; trigger: (intersecting: boolean) => void }> = [];
    class MockIO {
      private cb: IntersectionObserverCallback;
      constructor(cb: IntersectionObserverCallback) {
        this.cb = cb;
      }
      observe(el: Element) {
        observed.push({
          el,
          trigger: (isIntersecting) =>
            this.cb([{ isIntersecting, target: el } as IntersectionObserverEntry], this as unknown as IntersectionObserver),
        });
      }
      disconnect() {}
      unobserve() {}
      takeRecords() {
        return [];
      }
      root = null;
      rootMargin = "";
      thresholds = [];
    }
    vi.stubGlobal("IntersectionObserver", MockIO);
    try {
      const tiles: ImagineTile[] = Array.from({ length: 300 }, (_, i) => ({
        id: `c-${i}`,
        name: `creation-${i}.png`,
        title: `Creation ${i}`,
        prompt: `Prompt ${i}`,
        createdMs: 1_700_000_000_000 - i,
        video: false,
        tall: false,
      }));
      api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
      api.getImagine.mockResolvedValue({ tiles, ready: true, account: null, canSignIn: false });

      render(<Library />);
      await userEvent.click(screen.getByRole("button", { name: "Creations" }));
      const list = await screen.findByRole("list", { name: "Creations" });

      expect(GALLERY_PAGE_SIZE).toBe(60);
      expect(within(list).getAllByRole("listitem")).toHaveLength(60);
      expect(screen.getByText("Showing 60 of 300")).toBeVisible();
      expect(api.imagineThumb).toHaveBeenCalledTimes(0);
      expect(api.imagineImage).toHaveBeenCalledTimes(0);

      // Reveal only the first 12 visible tiles in the viewport.
      const visibleCount = 12;
      act(() => {
        for (const entry of observed.slice(0, visibleCount)) {
          entry.trigger(true);
        }
      });
      await waitFor(() => expect(api.imagineThumb).toHaveBeenCalledTimes(visibleCount));
      expect(api.imagineThumb.mock.calls.length).toBeLessThanOrEqual(visibleCount);
      expect(api.imagineImage).toHaveBeenCalledTimes(0);

      // Reveal 3 more scrolled tiles.
      act(() => {
        for (const entry of observed.slice(visibleCount, visibleCount + 3)) {
          entry.trigger(true);
        }
      });
      await waitFor(() => expect(api.imagineThumb).toHaveBeenCalledTimes(15));

      // Show more mounts the next 60 tiles without fetching offscreen thumbnails.
      await userEvent.click(screen.getByRole("button", { name: "Show more" }));
      expect(within(list).getAllByRole("listitem")).toHaveLength(120);
      expect(screen.getByText("Showing 120 of 300")).toBeVisible();
      expect(api.imagineThumb).toHaveBeenCalledTimes(15);
      expect(api.imagineImage).toHaveBeenCalledTimes(0);

      // Opening a Creation loads the full-size image only for that single Lightbox.
      await userEvent.click(screen.getByRole("button", { name: "Open Creation 0" }));
      expect(await screen.findByRole("dialog", { name: "Image" })).toBeVisible();
      expect(api.imagineImage).toHaveBeenCalledTimes(1);
      expect(api.imagineImage).toHaveBeenCalledWith("creation-0.png");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("gates 300 Artifacts images by page size (60 + Show more), IntersectionObserver, and search", async () => {
    const observed: Array<{ el: Element; trigger: (intersecting: boolean) => void }> = [];
    class MockIO {
      private cb: IntersectionObserverCallback;
      constructor(cb: IntersectionObserverCallback) {
        this.cb = cb;
      }
      observe(el: Element) {
        observed.push({
          el,
          trigger: (isIntersecting) =>
            this.cb([{ isIntersecting, target: el } as IntersectionObserverEntry], this as unknown as IntersectionObserver),
        });
      }
      disconnect() {}
      unobserve() {}
      takeRecords() {
        return [];
      }
      root = null;
      rootMargin = "";
      thresholds = [];
    }
    vi.stubGlobal("IntersectionObserver", MockIO);
    try {
      const items: ChatArtifact[] = Array.from({ length: 300 }, (_, i) => ({
        id: `shell-1:media:art-${i}.png`,
        kind: "image",
        name: `art-${i}.png`,
        path: `/home/user/.config/NyxAgent/sessions/shell-1/media/art-${i}.png`,
        chatId: "shell-1",
        chatTitle: "Gallery chat",
        created: 1_700_000_000_000 - i,
      }));
      api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
      api.listChatArtifacts.mockResolvedValue(items);

      render(<Library />);
      await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
      const list = await screen.findByRole("list", { name: "Artifacts" });

      expect(within(list).getAllByRole("listitem")).toHaveLength(60);
      expect(screen.getByText("Showing 60 of 300")).toBeVisible();
      expect(api.chatPictureThumb).toHaveBeenCalledTimes(0);
      expect(api.chatPicture).toHaveBeenCalledTimes(0);

      const visibleCount = 10;
      act(() => {
        for (const entry of observed.slice(0, visibleCount)) {
          entry.trigger(true);
        }
      });
      await waitFor(() => expect(api.chatPictureThumb).toHaveBeenCalledTimes(visibleCount));
      expect(api.chatPictureThumb.mock.calls.length).toBeLessThanOrEqual(visibleCount);
      expect(api.chatPicture).toHaveBeenCalledTimes(0);

      // Search finds item #299 across all 300 items.
      await userEvent.type(screen.getByRole("searchbox", { name: "Search artifacts" }), "art-299");
      expect(within(list).getAllByRole("listitem")).toHaveLength(1);
      expect(screen.getByText("art-299.png")).toBeVisible();
      expect(screen.queryByRole("button", { name: "Show more" })).toBeNull();

      await userEvent.clear(screen.getByRole("searchbox", { name: "Search artifacts" }));
      expect(within(list).getAllByRole("listitem")).toHaveLength(60);
      await userEvent.click(screen.getByRole("button", { name: "Show more" }));
      expect(within(list).getAllByRole("listitem")).toHaveLength(120);
      expect(screen.getByText("Showing 120 of 300")).toBeVisible();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("cuts retained image payload and heap across a 300-image fixture", async () => {
    const observed: Array<{ trigger: (intersecting: boolean) => void }> = [];
    class MockIO {
      private cb: IntersectionObserverCallback;
      constructor(cb: IntersectionObserverCallback) {
        this.cb = cb;
      }
      observe(el: Element) {
        observed.push({
          trigger: (isIntersecting) =>
            this.cb([{ isIntersecting, target: el } as IntersectionObserverEntry], this as unknown as IntersectionObserver),
        });
      }
      disconnect() {}
      unobserve() {}
      takeRecords() {
        return [];
      }
      root = null;
      rootMargin = "";
      thresholds = [];
    }
    vi.stubGlobal("IntersectionObserver", MockIO);
    try {
      const gc = (globalThis as { gc?: () => void }).gc;
      const mem = (globalThis as { process?: { memoryUsage: () => { heapUsed: number } } }).process;

      // Baseline ("before"): 300 full-size base64 images eagerly rendered in DOM (128 KiB unique payload each).
      gc?.();
      const heapBaseBefore = mem?.memoryUsage().heapUsed ?? 0;
      const beforeRoot = document.createElement("ul");
      for (let i = 0; i < 300; i += 1) {
        const li = document.createElement("li");
        const img = document.createElement("img");
        const chunk = `i=${String(i).padStart(4, "0")};`;
        img.src = `data:image/png;base64,${chunk.repeat(Math.ceil((128 * 1024) / chunk.length)).slice(0, 128 * 1024)}`;
        li.appendChild(img);
        beforeRoot.appendChild(li);
      }
      document.body.appendChild(beforeRoot);
      const beforePayloadBytes = Array.from(beforeRoot.querySelectorAll("img")).reduce(
        (sum, img) => sum + (img.getAttribute("src")?.length ?? 0),
        0,
      );
      gc?.();
      const beforeHeapDelta = Math.max(0, (mem?.memoryUsage().heapUsed ?? 0) - heapBaseBefore);
      beforeRoot.remove();
      gc?.();

      // "After": 300-image Creations gallery gated to 60/page, IntersectionObserver (12 visible), and ~256px thumbs (6 KiB each).
      const tiles: ImagineTile[] = Array.from({ length: 300 }, (_, i) => ({
        id: `heap-${i}`,
        name: `heap-${i}.png`,
        title: `Heap ${i}`,
        prompt: `Heap ${i}`,
        createdMs: 1_700_000_000_000 - i,
        video: false,
        tall: false,
      }));
      api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
      api.getImagine.mockResolvedValue({ tiles, ready: true, account: null, canSignIn: false });
      api.imagineThumb.mockImplementation((name) => {
        const chunk = `t=${name};`;
        return Promise.resolve(
          `data:image/png;base64,${chunk.repeat(Math.ceil((6 * 1024) / chunk.length)).slice(0, 6 * 1024)}`,
        );
      });

      const heapBaseAfter = mem?.memoryUsage().heapUsed ?? 0;
      const { container, unmount } = render(<Library />);
      await userEvent.click(screen.getByRole("button", { name: "Creations" }));
      await screen.findByRole("list", { name: "Creations" });

      act(() => {
        for (const entry of observed.slice(0, 12)) {
          entry.trigger(true);
        }
      });
      await waitFor(() => expect(container.querySelectorAll(".imagine-gallery img")).toHaveLength(12));

      const imgs = Array.from(container.querySelectorAll(".imagine-gallery img"));
      const afterPayloadBytes = imgs.reduce(
        (sum, img) => sum + (img.getAttribute("src")?.length ?? 0),
        0,
      );
      gc?.();
      const afterHeapDelta = Math.max(0, (mem?.memoryUsage().heapUsed ?? 0) - heapBaseAfter);

      expect(api.imagineThumb).toHaveBeenCalledTimes(12);
      expect(api.imagineImage).toHaveBeenCalledTimes(0);
      expect(beforePayloadBytes).toBe(300 * (22 + 128 * 1024));
      expect(afterPayloadBytes).toBeLessThan(12 * 8 * 1024);
      expect(afterPayloadBytes * 100).toBeLessThan(beforePayloadBytes);
      console.info(
        `HEAP_PROOF_300: beforePayloadBytes=${beforePayloadBytes} afterPayloadBytes=${afterPayloadBytes} beforeHeapDelta=${beforeHeapDelta} afterHeapDelta=${afterHeapDelta}`,
      );
      unmount();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("shows a saved Creation among the wall covers and lets the user remove it on the desktop", async () => {
    const saved = {
      id: "gen-1",
      name: "gen-1_a.png",
      title: "my neon fox",
      prompt: "my neon fox",
      createdMs: 1_700_000_000_000,
      video: false,
      tall: false,
    };
    const cover = { ...saved, id: "c-1", name: "c-1_a.png", title: "Ember night", prompt: "embers" };
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.getImagine.mockResolvedValue({ tiles: [saved, cover], ready: true, account: null, canSignIn: false });
    api.removeCreation.mockResolvedValue({ tiles: [cover], ready: true, account: null, canSignIn: false });
    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    try {
      render(<Library />);
      await userEvent.click(screen.getByRole("button", { name: "Creations" }));
      const list = await screen.findByRole("list", { name: "Creations" });
      expect(within(list).getByRole("button", { name: "Open my neon fox" })).toBeVisible();
      expect(within(list).getByRole("button", { name: "Open Ember night" })).toBeVisible();

      await userEvent.click(within(list).getByRole("button", { name: "Remove my neon fox from Creations" }));
      expect(api.removeCreation).toHaveBeenCalledWith("gen-1");
      await waitFor(() =>
        expect(within(list).queryByRole("button", { name: "Open my neon fox" })).toBeNull(),
      );
      expect(within(list).getByRole("button", { name: "Open Ember night" })).toBeVisible();
    } finally {
      delete win.__TAURI_INTERNALS__;
    }
  });

  it("offers no Remove on Creations in the web app", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.getImagine.mockResolvedValue({
      tiles: [
        {
          id: "gen-1",
          name: "gen-1_a.png",
          title: "my neon fox",
          prompt: "my neon fox",
          createdMs: 1,
          video: false,
          tall: false,
        },
      ],
      ready: true,
      account: null,
      canSignIn: false,
    });
    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Creations" }));
    await screen.findByRole("button", { name: "Open my neon fox" });
    expect(screen.queryByRole("button", { name: /^Remove / })).toBeNull();
  });

  it("opens Creations Lightbox immediately in loading state, clears with a friendly error, and retries on re-click", async () => {
    let rejectFirst: (err: unknown) => void = () => {};
    let resolveSecond: (url: string) => void = () => {};
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.getImagine.mockResolvedValue({
      tiles: [
        {
          id: "c-0",
          name: "creation-0.png",
          title: "Sunset cabin",
          prompt: "Sunset cabin",
          createdMs: 1_700_000_000_000,
          video: false,
          tall: false,
        },
      ],
      ready: true,
      account: null,
      canSignIn: false,
    });
    api.imagineImage
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectFirst = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSecond = resolve;
          }),
      );

    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Creations" }));
    await userEvent.click(await screen.findByRole("button", { name: "Open Sunset cabin" }));

    // Loading state: Lightbox opens immediately with Close and status text, before resolve/reject.
    const loadingBox = await screen.findByRole("dialog", { name: "Image" });
    expect(within(loadingBox).getByRole("status")).toHaveTextContent("Loading creation-0.png…");
    expect(within(loadingBox).getByRole("button", { name: "Close" })).toBeVisible();
    expect(within(loadingBox).queryByRole("link", { name: "Download" })).toBeNull();

    // Error state: Lightbox clears and displays a friendly, dismissible alert.
    act(() => rejectFirst(new Error("That file is gone.")));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Couldn't open Sunset cabin: That file is gone.",
    );

    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("alert")).toBeNull();

    // Retry on re-click: opens loading Lightbox again and succeeds on resolve.
    await userEvent.click(screen.getByRole("button", { name: "Open Sunset cabin" }));
    expect(api.imagineImage).toHaveBeenCalledTimes(2);
    const retryBox = await screen.findByRole("dialog", { name: "Image" });
    expect(within(retryBox).getByRole("status")).toHaveTextContent("Loading creation-0.png…");

    act(() => resolveSecond("data:image/png;base64,SUNSET"));
    await waitFor(() =>
      expect(retryBox.querySelector("img")).toHaveAttribute("src", "data:image/png;base64,SUNSET"),
    );
    expect(within(retryBox).getByRole("link", { name: "Download" })).toHaveAttribute(
      "download",
      "creation-0.png",
    );
  });

  it("opens Artifacts Lightbox in loading state, supports closing while loading, clears on error, and retries on re-click", async () => {
    let rejectFirst: (err: unknown) => void = () => {};
    let rejectSecond: (err: unknown) => void = () => {};
    let resolveThird: (url: string) => void = () => {};
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.listChatArtifacts.mockResolvedValue([
      {
        id: "shell-1:media:art-0.png",
        kind: "image",
        name: "art-0.png",
        path: "/home/user/.config/NyxAgent/sessions/shell-1/media/art-0.png",
        chatId: "shell-1",
        chatTitle: "Sketch chat",
        created: 1_700_000_000_000,
      },
    ]);
    api.chatPicture
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectFirst = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectSecond = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveThird = resolve;
          }),
      );

    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
    await screen.findByRole("list", { name: "Artifacts" });

    // Attempt 1: close while loading; late rejection must not flash an error.
    await userEvent.click(screen.getByRole("button", { name: /^Open$/ }));
    const box1 = await screen.findByRole("dialog", { name: "Image" });
    expect(within(box1).getByRole("status")).toHaveTextContent("Loading art-0.png…");
    await userEvent.click(within(box1).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    act(() => rejectFirst("stale failure"));
    expect(screen.queryByRole("alert")).toBeNull();

    // Attempt 2: fails while open -> closes Lightbox and shows friendly error.
    await userEvent.click(screen.getByRole("button", { name: "Open art-0.png" }));
    await screen.findByRole("dialog", { name: "Image" });
    act(() => rejectSecond("That picture is gone."));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Couldn't open art-0.png: That picture is gone.",
    );

    // Attempt 3: re-clicking the same item clears error, retries chatPicture, and renders full image.
    await userEvent.click(screen.getByRole("button", { name: /^Open$/ }));
    expect(api.chatPicture).toHaveBeenCalledTimes(3);
    expect(screen.queryByRole("alert")).toBeNull();
    const box3 = await screen.findByRole("dialog", { name: "Image" });
    expect(within(box3).getByRole("status")).toHaveTextContent("Loading art-0.png…");

    act(() => resolveThird("data:image/png;base64,ART0"));
    await waitFor(() =>
      expect(box3.querySelector("img")).toHaveAttribute("src", "data:image/png;base64,ART0"),
    );
    expect(within(box3).getByRole("link", { name: "Download" })).toHaveAttribute(
      "download",
      "art-0.png",
    );
  });

  it("blocks javascript: URLs in the link fallback and opens https: with noopener,noreferrer", async () => {
    const savedOpen = api.openChatArtifact;
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    (api as { openChatArtifact?: typeof savedOpen }).openChatArtifact = undefined;
    try {
      api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
      api.listChatArtifacts.mockResolvedValue([
        {
          id: "shell-1:link:bad",
          kind: "link",
          name: "Bad link",
          path: "javascript:alert(1)",
          chatId: "shell-1",
          chatTitle: "Links",
          created: 1_700_000_000_000,
        },
        {
          id: "shell-1:link:good",
          kind: "link",
          name: "Good link",
          path: "https://example.com/docs",
          chatId: "shell-1",
          chatTitle: "Links",
          created: 1_700_000_000_001,
        },
      ]);
      render(<Library />);
      await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
      await screen.findByRole("list", { name: "Artifacts" });

      await userEvent.click(screen.getByRole("button", { name: "Open Bad link" }));
      const badDialog = await screen.findByRole("dialog", { name: "Artifact" });
      expect(badDialog).toHaveTextContent("Bad link");
      await userEvent.click(within(badDialog).getByRole("button", { name: /^Open$/ }));
      expect(openSpy).not.toHaveBeenCalled();
      expect(await screen.findByRole("status")).toHaveTextContent(/Only web links/i);
      await userEvent.click(within(badDialog).getByRole("button", { name: "Close" }));

      await userEvent.click(screen.getByRole("button", { name: "Open Good link" }));
      const goodDialog = await screen.findByRole("dialog", { name: "Artifact" });
      expect(goodDialog).toHaveTextContent("Good link");
      await userEvent.click(within(goodDialog).getByRole("button", { name: /^Open$/ }));
      expect(openSpy).toHaveBeenCalledWith("https://example.com/docs", "_blank", "noopener,noreferrer");
    } finally {
      api.openChatArtifact = savedOpen;
      openSpy.mockRestore();
    }
  });

  it("shows a cleaned Artifacts load error and recovers on Try again", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.listChatArtifacts
      .mockRejectedValueOnce({ message: "Error: artifacts store is locked" })
      .mockResolvedValueOnce([
        {
          id: "shell-1:file:notes.txt",
          kind: "file",
          name: "notes.txt",
          path: "/home/user/.config/NyxAgent/sessions/shell-1/notes.txt",
          chatId: "shell-1",
          chatTitle: "Notes",
          created: 1_700_000_000_000,
        },
      ]);
    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("artifacts store is locked");
    expect(alert).not.toHaveTextContent("Error:");
    expect(alert).not.toHaveTextContent("[object Object]");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("button", { name: "Open notes.txt" })).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("shows a cleaned Creations load error and recovers on Try again", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.getImagine
      .mockRejectedValueOnce(new Error("creations catalog is offline"))
      .mockResolvedValueOnce({
        tiles: [
          {
            id: "c-0",
            name: "creation-0.png",
            title: "Sunset cabin",
            prompt: "Sunset cabin",
            createdMs: 1_700_000_000_000,
            video: false,
            tall: false,
          },
        ],
        ready: true,
        account: null,
        canSignIn: false,
      });
    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Creations" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("creations catalog is offline");
    expect(alert).not.toHaveTextContent("Error:");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("button", { name: "Open Sunset cabin" })).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("shows a cleaned Games load error and recovers on Try again", async () => {
    api.getLibrary
      .mockRejectedValueOnce({ message: "Error: Steam library folder is missing" })
      .mockResolvedValueOnce({ steamFound: true, games: GAMES });
    render(<Library />);
    expect(await screen.findByText("Steam library folder is missing")).toBeVisible();
    expect(screen.queryByText(/Error:/)).not.toBeInTheDocument();
    expect(screen.queryByText("[object Object]")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("list", { name: "Games" })).toBeVisible();
    expect(gridNames()).toEqual(["Portal 2", "Hades", "Stardew Valley"]);
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("cleans Play and artifact action errors with errorText", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: true, games: GAMES });
    api.libraryPlay.mockRejectedValue(new Error("Steam is busy"));
    api.listChatArtifacts.mockResolvedValue([
      {
        id: "shell-1:file:notes.txt",
        kind: "file",
        name: "notes.txt",
        path: "/home/user/.config/NyxAgent/sessions/shell-1/notes.txt",
        chatId: "shell-1",
        chatTitle: "Notes",
        created: 1_700_000_000_000,
      },
    ]);
    api.revealChatArtifact.mockRejectedValue({ message: "Error: folder is gone" });
    render(<Library />);
    await userEvent.click(await screen.findByRole("button", { name: "Hades" }));
    const detail = within(screen.getByRole("complementary", { name: "Game details" }));
    await userEvent.click(detail.getByRole("button", { name: "Play" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Steam is busy");
    expect(screen.getByRole("status")).not.toHaveTextContent("Error:");

    await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
    await screen.findByRole("button", { name: "Open notes.txt" });
    await userEvent.click(screen.getByRole("button", { name: "Show in folder" }));
    expect(await screen.findByRole("status")).toHaveTextContent("folder is gone");
    expect(screen.getByRole("status")).not.toHaveTextContent("[object Object]");
    expect(screen.getByRole("status")).not.toHaveTextContent("Error:");
  });

  it("opens and closes a 3D artifact inline in the desktop gallery", async () => {
    const path = "/home/user/.config/NyxAgent/sessions/model-chat/attach/part.stl";
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.listChatArtifacts.mockResolvedValue([{ id:"model-chat:attach:part.stl", kind:"model3d", name:"part.stl", path, chatId:"model-chat", chatTitle:"Design chat", created:1700000000000 }]);
    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    try {
      render(<Library />);
      await userEvent.click(screen.getByRole("button", {name:"Artifacts"}));
      await screen.findByRole("button", {name:"Open part.stl"});
      expect(screen.queryByRole("img",{name:`3D preview for ${path}`})).toBeNull();
      await userEvent.click(screen.getByRole("button",{name:"Preview 3D model"}));
      expect(screen.getByRole("img",{name:`3D preview for ${path}`})).toBeVisible();
      expect(api.openChatArtifact).not.toHaveBeenCalled();
      await userEvent.click(screen.getByRole("button",{name:"Close preview"}));
      expect(screen.queryByRole("img",{name:`3D preview for ${path}`})).toBeNull();
    } finally { delete win.__TAURI_INTERNALS__; }
  });

  it("opens a 3D artifact in Print Lab from the gallery", async () => {
    const path = "/home/user/.config/NyxAgent/sessions/model-chat/attach/part.stl";
    const onOpenPrintLab = vi.fn();
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.listChatArtifacts.mockResolvedValue([{ id:"model-chat:attach:part.stl", kind:"model3d", name:"part.stl", path, chatId:"model-chat", chatTitle:"Design chat", created:1700000000000 }]);
    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    try {
      render(<Library onOpenPrintLab={onOpenPrintLab} />);
      await userEvent.click(screen.getByRole("button", {name:"Artifacts"}));
      await userEvent.click(await screen.findByRole("button", { name: "Open in Print Lab" }));
      expect(onOpenPrintLab).toHaveBeenCalledExactlyOnceWith(path);
    } finally { delete win.__TAURI_INTERNALS__; }
  });

  it("saves image and video artifacts to Library and hides the button on file and link rows", async () => {
    const imgPath = "/home/user/.config/NyxAgent/sessions/shell-1/media/cabin.png";
    const vidPath = "/home/user/.config/NyxAgent/sessions/shell-1/media/waves.mp4";
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.listChatArtifacts.mockResolvedValue([
      {
        id: "shell-1:cabin.png",
        kind: "image",
        name: "cabin.png",
        path: imgPath,
        chatId: "shell-1",
        chatTitle: "Sketch chat",
        created: 1_700_000_000_000,
      },
      {
        id: "shell-1:waves.mp4",
        kind: "video",
        name: "waves.mp4",
        path: vidPath,
        chatId: "shell-1",
        chatTitle: "ocean clip",
        created: 1_700_000_000_001,
      },
      {
        id: "shell-1:notes.txt",
        kind: "file",
        name: "notes.txt",
        path: "/home/user/.config/NyxAgent/sessions/shell-1/notes.txt",
        chatId: "shell-1",
        chatTitle: "Notes",
        created: 1_700_000_000_002,
      },
      {
        id: "shell-1:link:0",
        kind: "link",
        name: "example.com/docs",
        path: "https://example.com/docs",
        chatId: "shell-1",
        chatTitle: "docs",
        created: 1_700_000_000_003,
      },
    ]);

    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
    const list = await screen.findByRole("list", { name: "Artifacts" });
    const tiles = within(list).getAllByRole("listitem");

    expect(within(tiles[0]).getByRole("button", { name: "Save cabin.png to Library" })).toBeVisible();
    expect(within(tiles[1]).getByRole("button", { name: "Save waves.mp4 to Library" })).toBeVisible();
    expect(within(tiles[2]).queryByRole("button", { name: /Save .* to Library/ })).toBeNull();
    expect(within(tiles[3]).queryByRole("button", { name: /Save .* to Library/ })).toBeNull();

    await userEvent.click(within(tiles[0]).getByRole("button", { name: "Save cabin.png to Library" }));
    expect(api.saveChatMediaToLibrary).toHaveBeenCalledWith(imgPath, "cabin.png");
    const savedImage = await within(tiles[0]).findByRole("button", { name: "Saved cabin.png" });
    expect(savedImage).toBeDisabled();
    expect(savedImage).toHaveTextContent("Saved");

    await userEvent.click(within(tiles[1]).getByRole("button", { name: "Save waves.mp4 to Library" }));
    expect(api.saveChatMediaToLibrary).toHaveBeenCalledWith(vidPath, "waves.mp4");
    const savedVideo = await within(tiles[1]).findByRole("button", { name: "Saved waves.mp4" });
    expect(savedVideo).toBeDisabled();
  });

  it("shows Saving while an artifact save is in flight", async () => {
    let resolveSave: (tile: ImagineTile) => void = () => {};
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.listChatArtifacts.mockResolvedValue([
      {
        id: "shell-1:cabin.png",
        kind: "image",
        name: "cabin.png",
        path: "/home/user/.config/NyxAgent/sessions/shell-1/media/cabin.png",
        chatId: "shell-1",
        chatTitle: "Sketch chat",
        created: 1_700_000_000_000,
      },
    ]);
    api.saveChatMediaToLibrary.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveSave = resolve;
        }),
    );

    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
    await screen.findByRole("list", { name: "Artifacts" });

    await userEvent.click(screen.getByRole("button", { name: "Save cabin.png to Library" }));
    const busy = await screen.findByRole("button", { name: "Saving cabin.png" });
    expect(busy).toBeDisabled();
    expect(busy).toHaveTextContent("Saving…");

    act(() =>
      resolveSave({
        id: "lib-saved",
        name: "saved.png",
        title: "cabin.png",
        prompt: "cabin.png",
        createdMs: 1_700_000_000_000,
        video: false,
        tall: false,
      }),
    );
    expect(await screen.findByRole("button", { name: "Saved cabin.png" })).toBeDisabled();
  });

  it("shows an errorText note when saving an artifact fails", async () => {
    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.listChatArtifacts.mockResolvedValue([
      {
        id: "shell-1:fail.png",
        kind: "image",
        name: "fail.png",
        path: "/home/user/.config/NyxAgent/sessions/shell-1/media/fail.png",
        chatId: "shell-1",
        chatTitle: "Sketch chat",
        created: 1_700_000_000_004,
      },
    ]);
    api.saveChatMediaToLibrary.mockRejectedValueOnce(new Error("That picture is gone."));

    render(<Library />);
    await userEvent.click(screen.getByRole("button", { name: "Artifacts" }));
    await screen.findByText("fail.png");
    await userEvent.click(screen.getByRole("button", { name: "Save fail.png to Library" }));
    expect(await screen.findByRole("status")).toHaveTextContent("That picture is gone.");
    expect(screen.getByRole("button", { name: "Save fail.png to Library" })).toBeEnabled();
  });
});
