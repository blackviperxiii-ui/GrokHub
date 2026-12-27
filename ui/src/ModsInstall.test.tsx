import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ModGame, ModRow } from "./api";
import type { ModRequested, ModSheet } from "./modsInstallApi";

const api = vi.hoisted(() => ({ openUrl: vi.fn(() => Promise.resolve()) }));
vi.mock("./api", () => api);

const clip = vi.hoisted(() => ({ copyText: vi.fn(() => Promise.resolve(true)) }));
vi.mock("./features/clipboard/copyText", () => clip);

const inst = vi.hoisted(() => ({
  modsFiles: vi.fn(),
  modsInstalled: vi.fn(),
  modsPlanInstall: vi.fn(),
  modsPlanUninstall: vi.fn(),
  modsPickupDownload: vi.fn(),
  modsWaitForBrowser: vi.fn(() => Promise.resolve()),
  modsConfirm: vi.fn(),
  modsCancel: vi.fn(() => Promise.resolve()),
  onModsJob: vi.fn(() => Promise.resolve(() => {})),
  modsRequested: vi.fn<() => Promise<ModRequested | null>>(() => Promise.resolve(null)),
  modsDropRequest: vi.fn(() => Promise.resolve()),
  onModsRequested: vi.fn((handler: () => void) => {
    asked.handler = handler;
    return Promise.resolve(() => {});
  }),
  onModsPickup: vi.fn((handler: () => void) => {
    asked.pickups.push(handler);
    return Promise.resolve(() => {});
  }),
}));
const asked = vi.hoisted(() => ({ handler: null as (() => void) | null, pickups: [] as (() => void)[] }));
vi.mock("./modsInstallApi", () => inst);

import {
  byline,
  InstalledTab,
  InstallSheet,
  ModDrawerPanel,
  noFiles,
  RequestedCard,
  StepLine,
  useInstall,
} from "./ModsInstall";

const GAME: ModGame = {
  id: "stardew",
  name: "Stardew Valley",
  modeNote: "Singleplayer and your own co-op",
  sources: [{ id: "nexus", label: "Nexus Mods" }],
  lastPlayed: 0,
  playtimeMin: 0,
  newCount: 0,
  suggestionsHidden: false,
};

const MOD: ModRow = {
  id: "2100",
  name: "Better Crops",
  author: "farmer",
  summary: "Crops grow better.",
  downloads: 10,
  likes: 1,
  updated: 0,
  pageUrl: "https://www.nexusmods.com/stardewvalley/mods/2100",
  iconUrl: null,
  categories: [],
};

const INSTALL_SHEET: ModSheet = {
  token: 7,
  title: "Install Better Crops 1.0.0?",
  primary: "Install",
  into: "Into Stardew Valley",
  lists: [{ title: "Adds (2)", rows: ["Mods/BetterCrops/BetterCrops.dll", "Mods/BetterCrops/manifest.json"] }],
  notes: ["Nexus Mods publishes no hash Nyx Agent can check for this file."],
};

function Drawer({ mod = MOD }: { mod?: ModRow }) {
  const install = useInstall();
  return (
    <>
      <StepLine install={install} />
      <ModDrawerPanel
        game={GAME}
        source="nexus"
        sourceLabel="Nexus Mods"
        mod={mod}
        offline={false}
        install={install}
        onClose={() => {}}
      />
      <InstallSheet install={install} />
    </>
  );
}

function Installed() {
  const install = useInstall();
  return (
    <>
      <StepLine install={install} />
      <InstalledTab game={GAME} install={install} />
      <InstallSheet install={install} />
    </>
  );
}

function Switch({ game }: { game: ModGame }) {
  const install = useInstall();
  return <InstalledTab game={game} install={install} />;
}

function Asked({ offline = false }: { offline?: boolean }) {
  const install = useInstall();
  return (
    <>
      <RequestedCard install={install} offline={offline} />
      <StepLine install={install} />
      <InstallSheet install={install} />
    </>
  );
}

const ASKED: ModRequested = {
  ask: 3,
  key: "nexus:2100",
  game: "stardew",
  source: "nexus",
  sourceLabel: "Nexus Mods",
  title: "Install Better Crops for Stardew Valley?",
  line: "BetterCrops.zip · 1.0.0 · 880 KB · from Nexus Mods · asked for in chat",
  risk: "Singleplayer mods only.",
  blocked: null,
  mod: MOD,
  file: { id: "7", name: "Main file", line: "1.0.0 · 880 KB", offer: { kind: "install" }, waiting: false },
};

beforeEach(() => {
  vi.clearAllMocks();
  asked.handler = null;
  asked.pickups = [];
  inst.modsRequested.mockResolvedValue(null);
  inst.modsFiles.mockResolvedValue({
    files: [
      { id: "7", name: "Main file", line: "1.0.0 · 880 KB", offer: { kind: "install" }, waiting: false },
      {
        id: "8",
        name: "Optional",
        line: "1.0.0 · download on the site",
        offer: { kind: "browser", url: "https://www.nexusmods.com/f/8" },
        waiting: false,
      },
    ],
    blocked: null,
    needs: ["SMAPI"],
    about: "Crops grow better.",
    note: null,
  });
  inst.modsPlanInstall.mockResolvedValue(INSTALL_SHEET);
  inst.modsConfirm.mockResolvedValue("Better Crops 1.0.0 is in. Uninstall puts every file back.");
  api.openUrl.mockResolvedValue();
  clip.copyText.mockResolvedValue(true);
});

describe("the install sheet", () => {
  it("lists every file, and only the sheet's own button installs", async () => {
    const user = userEvent.setup();
    render(<Drawer />);
    const files = within(await screen.findByRole("region", { name: "Files" }));
    expect(screen.getByText("SMAPI")).toBeInTheDocument();
    await user.click(files.getByRole("button", { name: "Install" }));
    expect(inst.modsPlanInstall).toHaveBeenCalledWith("stardew", "nexus", "2100", "Better Crops", "7");
    const sheet = within(await screen.findByRole("dialog", { name: "Install Better Crops 1.0.0?" }));
    // The first click only planned.
    expect(inst.modsConfirm).not.toHaveBeenCalled();
    expect(screen.getByText("Waiting for you on the sheet.")).toBeInTheDocument();
    expect(sheet.getByText("Mods/BetterCrops/BetterCrops.dll")).toBeInTheDocument();
    expect(sheet.getByText("Mods/BetterCrops/manifest.json")).toBeInTheDocument();
    expect(sheet.getByText("Adds (2)")).toBeInTheDocument();
    expect(sheet.getByText("Nexus Mods publishes no hash Nyx Agent can check for this file.")).toBeInTheDocument();
    await user.click(sheet.getByRole("button", { name: "Install" }));
    expect(inst.modsConfirm).toHaveBeenCalledWith(7);
    expect(await screen.findByText("Better Crops 1.0.0 is in. Uninstall puts every file back.")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows a click-to-confirm hint when activated from the keyboard, confirms on pointer click, and writes nothing on Cancel", async () => {
    const user = userEvent.setup();
    render(<Drawer />);
    const files = within(await screen.findByRole("region", { name: "Files" }));
    await user.click(files.getByRole("button", { name: "Install" }));
    const sheet = within(await screen.findByRole("dialog"));
    // A key press on the button arrives as a click with no pointer.
    fireEvent.click(sheet.getByRole("button", { name: "Install" }), { detail: 0 });
    expect(inst.modsConfirm).not.toHaveBeenCalled();
    expect(sheet.getByRole("status")).toHaveTextContent(
      "Click or tap this button to confirm. Keys can't approve changes to game files.",
    );
    await user.click(sheet.getByRole("button", { name: "Cancel" }));
    expect(inst.modsCancel).toHaveBeenCalledWith(7);
    expect(inst.modsConfirm).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    inst.modsPlanInstall.mockResolvedValueOnce({ ...INSTALL_SHEET, token: 8 });
    await user.click(files.getByRole("button", { name: "Install" }));
    const nextSheet = within(await screen.findByRole("dialog"));
    expect(nextSheet.queryByRole("status")).not.toBeInTheDocument();
    fireEvent.click(nextSheet.getByRole("button", { name: "Install" }), { detail: 1 });
    await waitFor(() => expect(inst.modsConfirm).toHaveBeenCalledWith(8));
  });

  it("a browser file opens the site and waits for the download", async () => {
    const user = userEvent.setup();
    render(<Drawer />);
    const files = within(await screen.findByRole("region", { name: "Files" }));
    await user.click(files.getByRole("button", { name: "Download on Nexus Mods" }));
    expect(api.openUrl).toHaveBeenCalledWith("https://www.nexusmods.com/f/8");
    expect(inst.modsWaitForBrowser).toHaveBeenCalledWith("stardew", "nexus", "2100", "8");
  });

  it("rejected openUrl on browser download skips the wait, shows the link with Copy, and recovers on retry", async () => {
    const user = userEvent.setup();
    api.openUrl.mockRejectedValueOnce(new Error("No browser"));
    clip.copyText.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    render(<Drawer />);
    const files = within(await screen.findByRole("region", { name: "Files" }));
    await user.click(files.getByRole("button", { name: "Download on Nexus Mods" }));
    expect(api.openUrl).toHaveBeenCalledWith("https://www.nexusmods.com/f/8");
    expect(inst.modsWaitForBrowser).not.toHaveBeenCalled();
    const fallback = await files.findByRole("status");
    expect(within(fallback).getByText("Couldn't open browser.")).toBeInTheDocument();
    expect(within(fallback).getByText("https://www.nexusmods.com/f/8")).toBeInTheDocument();

    await user.click(within(fallback).getByRole("button", { name: "Copy" }));
    expect(clip.copyText).toHaveBeenCalledWith("https://www.nexusmods.com/f/8");
    expect(await within(fallback).findByText("Couldn't copy.")).toBeInTheDocument();

    await user.click(within(fallback).getByRole("button", { name: "Copy" }));
    expect(await within(fallback).findByText("Copied.")).toBeInTheDocument();

    await user.click(files.getByRole("button", { name: "Download on Nexus Mods" }));
    await waitFor(() =>
      expect(inst.modsWaitForBrowser).toHaveBeenCalledWith("stardew", "nexus", "2100", "8"),
    );
    expect(files.queryByText("Couldn't open browser.")).not.toBeInTheDocument();
  });

  it("says when it can't wait for a browser download, and clears that once Download works", async () => {
    const user = userEvent.setup();
    inst.modsWaitForBrowser.mockRejectedValueOnce(new Error("Couldn't reach the source: timed out"));
    render(<Drawer />);
    const files = within(await screen.findByRole("region", { name: "Files" }));
    await user.click(files.getByRole("button", { name: "Download on Nexus Mods" }));
    expect(await files.findByRole("status")).toHaveTextContent(
      /^Couldn't get ready to pick up this download, so use Download on Nexus Mods again\. Couldn't reach the source: timed out$/,
    );
    expect(files.queryByRole("button", { name: "I downloaded it" })).not.toBeInTheDocument();
    expect(inst.modsFiles).toHaveBeenCalledTimes(1);

    await user.click(files.getByRole("button", { name: "Download on Nexus Mods" }));
    await waitFor(() => expect(inst.modsFiles).toHaveBeenCalledTimes(2));
    await screen.findByRole("region", { name: "Files" });
    expect(screen.queryByText(/Couldn't get ready to pick up/)).not.toBeInTheDocument();
  });

  it("unsubscribes onModsJob even when the component unmounts before subscribe resolves", async () => {
    const unlisten = vi.fn();
    let resolveSub: (fn: () => void) => void = () => {};
    inst.onModsJob.mockReturnValueOnce(new Promise<() => void>((r) => (resolveSub = r)));
    const { unmount } = render(<Drawer />);
    await screen.findByRole("region", { name: "Files" });
    unmount();
    expect(unlisten).not.toHaveBeenCalled();
    await act(async () => resolveSub(unlisten));
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("shows why the plan failed", async () => {
    const user = userEvent.setup();
    inst.modsPlanInstall.mockRejectedValue("Close Stardew Valley first.");
    render(<Drawer />);
    const files = within(await screen.findByRole("region", { name: "Files" }));
    await user.click(files.getByRole("button", { name: "Install" }));
    expect(await screen.findByText("Close Stardew Valley first.")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("error lines", () => {
  const why = new Error("Close Stardew Valley first.");

  it("a failed plan and a failed confirm show the plain message", async () => {
    const user = userEvent.setup();
    inst.modsPlanInstall.mockRejectedValueOnce(why);
    render(<Drawer />);
    const files = within(await screen.findByRole("region", { name: "Files" }));
    await user.click(files.getByRole("button", { name: "Install" }));
    await waitFor(() =>
      expect(screen.getByRole("status")).toHaveTextContent(/^Close Stardew Valley first\. OK$/),
    );

    inst.modsConfirm.mockRejectedValueOnce(why);
    await user.click(files.getByRole("button", { name: "Install" }));
    const sheet = within(await screen.findByRole("dialog"));
    await user.click(sheet.getByRole("button", { name: "Install" }));
    await waitFor(() =>
      expect(screen.getByRole("status")).toHaveTextContent(/^Close Stardew Valley first\. OK$/),
    );
  });

  it("a failed file list and a failed Installed read show the plain message", async () => {
    inst.modsFiles.mockRejectedValueOnce(why);
    const { unmount } = render(<Drawer />);
    expect((await screen.findByRole("button", { name: "Retry" })).parentElement).toHaveTextContent(
      /^Close Stardew Valley first\. Retry$/,
    );
    unmount();
    inst.modsInstalled.mockRejectedValueOnce(why);
    render(<Installed />);
    expect(await screen.findByRole("status")).toHaveTextContent(/^Close Stardew Valley first\. Retry$/);
  });
});

describe("the drawer", () => {
  it("names the author only when the source gives one", async () => {
    expect(byline("farmer", "Nexus Mods")).toBe("by farmer on Nexus Mods");
    expect(byline("  ", "Nexus Mods")).toBe("on Nexus Mods");
    render(<Drawer mod={{ ...MOD, author: "" }} />);
    const drawer = within(await screen.findByRole("complementary", { name: "Better Crops details" }));
    expect(drawer.getByText("on Nexus Mods")).toBeInTheDocument();
    expect(drawer.queryByText(/^by /)).not.toBeInTheDocument();
  });

  it("says why it won't install and that no file is listed, even with no files", async () => {
    inst.modsFiles.mockResolvedValue({
      files: [],
      blocked: "Nyx Agent couldn't find Stardew Valley's folder on this PC.",
      needs: [],
      about: "Crops grow better.",
      note: null,
    });
    render(<Drawer />);
    const drawer = within(await screen.findByRole("complementary", { name: "Better Crops details" }));
    expect(
      await drawer.findByText("Nyx Agent couldn't find Stardew Valley's folder on this PC."),
    ).toBeInTheDocument();
    expect(noFiles("Nexus Mods")).toBe("Nexus Mods lists no files for this mod.");
    expect(drawer.getByText("Nexus Mods lists no files for this mod.")).toBeInTheDocument();
    expect(drawer.queryByRole("region", { name: "Files" })).not.toBeInTheDocument();
    expect(drawer.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
  });

  it("shows the blocked line once above the files", async () => {
    inst.modsFiles.mockResolvedValue({
      files: [{ id: "7", name: "Main file", line: "1.0.0 · 880 KB", offer: { kind: "blocked" }, waiting: false }],
      blocked: "Vortex looks after Stardew Valley on this PC, so install its mods there.",
      needs: [],
      about: "",
      note: null,
    });
    render(<Drawer />);
    const drawer = within(await screen.findByRole("complementary", { name: "Better Crops details" }));
    expect(
      await drawer.findAllByText("Vortex looks after Stardew Valley on this PC, so install its mods there."),
    ).toHaveLength(1);
    expect(drawer.getByText("Main file")).toBeInTheDocument();
    expect(drawer.queryByText("Nexus Mods lists no files for this mod.")).not.toBeInTheDocument();
    expect(drawer.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
  });

  it("shows the link with Copy when Open on source or Subscribe in Steam fails", async () => {
    const user = userEvent.setup();
    inst.modsFiles.mockResolvedValue({
      files: [
        {
          id: "9",
          name: "Workshop file",
          line: "1.0.0 · Steam Workshop",
          offer: { kind: "steam", url: "https://steamcommunity.com/sharedfiles/filedetails/?id=999" },
          waiting: false,
        },
      ],
      blocked: null,
      needs: [],
      about: "",
      note: null,
    });
    api.openUrl.mockRejectedValue(new Error("No browser"));
    render(<Drawer />);
    const drawer = within(await screen.findByRole("complementary", { name: "Better Crops details" }));
    await user.click(drawer.getByRole("button", { name: "Open on Nexus Mods" }));
    expect(await drawer.findByText("https://www.nexusmods.com/stardewvalley/mods/2100")).toBeInTheDocument();
    await user.click(drawer.getByRole("button", { name: "Subscribe in Steam" }));
    expect(await drawer.findByText("https://steamcommunity.com/sharedfiles/filedetails/?id=999")).toBeInTheDocument();
    const copyButtons = drawer.getAllByRole("button", { name: "Copy" });
    expect(copyButtons).toHaveLength(2);
    await user.click(copyButtons[1]);
    expect(clip.copyText).toHaveBeenCalledWith("https://steamcommunity.com/sharedfiles/filedetails/?id=999");
  });
});

describe("the chat's Install card", () => {
  it("shows the ask, and its Install plans through the same sheet", async () => {
    const user = userEvent.setup();
    inst.modsRequested.mockResolvedValueOnce(ASKED);
    render(<Asked />);
    const card = within(await screen.findByRole("region", { name: "Asked for in chat" }));
    expect(card.getByText("Install Better Crops for Stardew Valley?")).toBeInTheDocument();
    expect(
      card.getByText("BetterCrops.zip · 1.0.0 · 880 KB · from Nexus Mods · asked for in chat"),
    ).toBeInTheDocument();
    expect(card.getByText("Singleplayer mods only.")).toBeInTheDocument();
    await user.click(card.getByRole("button", { name: "Install" }));
    expect(inst.modsPlanInstall).toHaveBeenCalledWith("stardew", "nexus", "2100", "Better Crops", "7");
    // The plan answered the ask: the card reads it again and goes.
    await screen.findByRole("dialog", { name: "Install Better Crops 1.0.0?" });
    await waitFor(() => expect(screen.queryByRole("region", { name: "Asked for in chat" })).not.toBeInTheDocument());
    expect(inst.modsConfirm).not.toHaveBeenCalled();
  });

  it("Dismiss drops only the ask it shows", async () => {
    const user = userEvent.setup();
    inst.modsRequested.mockResolvedValueOnce(ASKED);
    render(<Asked />);
    const card = within(await screen.findByRole("region", { name: "Asked for in chat" }));
    await user.click(card.getByRole("button", { name: "Dismiss" }));
    expect(inst.modsDropRequest).toHaveBeenCalledWith(3);
    expect(screen.queryByRole("region", { name: "Asked for in chat" })).not.toBeInTheDocument();
    expect(inst.modsPlanInstall).not.toHaveBeenCalled();
  });

  it("a read already on its way when Dismiss is clicked can't bring the card back", async () => {
    const user = userEvent.setup();
    inst.modsRequested.mockResolvedValueOnce(ASKED);
    render(<Asked />);
    const card = within(await screen.findByRole("region", { name: "Asked for in chat" }));
    let answer: (r: ModRequested) => void = () => {};
    inst.modsRequested.mockReturnValueOnce(new Promise<ModRequested>((done) => (answer = done)));
    act(() => asked.handler?.());
    await user.click(card.getByRole("button", { name: "Dismiss" }));
    await act(async () => answer(ASKED));
    expect(screen.queryByRole("region", { name: "Asked for in chat" })).not.toBeInTheDocument();
    // A newer ask still shows.
    inst.modsRequested.mockResolvedValueOnce({ ...ASKED, ask: 4 });
    act(() => asked.handler?.());
    expect(await screen.findByRole("region", { name: "Asked for in chat" })).toBeInTheDocument();
  });

  it("Download on the site in the drawer offers I downloaded it on the card too", async () => {
    const user = userEvent.setup();
    const browser: ModRequested = {
      ...ASKED,
      file: { ...ASKED.file, offer: { kind: "browser", url: "https://www.nexusmods.com/f/7" } },
    };
    inst.modsRequested.mockResolvedValueOnce(browser);
    render(
      <>
        <Asked />
        <Drawer />
      </>,
    );
    const card = within(await screen.findByRole("region", { name: "Asked for in chat" }));
    expect(card.queryByRole("button", { name: "I downloaded it" })).not.toBeInTheDocument();
    const files = within(await screen.findByRole("region", { name: "Files" }));
    await user.click(files.getByRole("button", { name: "Download on Nexus Mods" }));
    await waitFor(() => expect(inst.modsFiles).toHaveBeenCalledTimes(2));
    // The shell then says the page waits for that download; both read again.
    inst.modsRequested.mockResolvedValueOnce({ ...browser, file: { ...browser.file, waiting: true } });
    act(() => asked.pickups.forEach((p) => p()));
    expect(await card.findByRole("button", { name: "I downloaded it" })).toBeInTheDocument();
    await waitFor(() => expect(inst.modsFiles).toHaveBeenCalledTimes(3));
  });

  it("a new ask from the chat shows without reopening the page", async () => {
    render(<Asked />);
    await waitFor(() => expect(inst.modsRequested).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("region", { name: "Asked for in chat" })).not.toBeInTheDocument();
    inst.modsRequested.mockResolvedValueOnce(ASKED);
    await waitFor(() => expect(asked.handler).not.toBeNull());
    act(() => asked.handler?.());
    expect(await screen.findByText("Install Better Crops for Stardew Valley?")).toBeInTheDocument();
  });

  it("a game the app can't write says why and offers no Install", async () => {
    inst.modsRequested.mockResolvedValueOnce({
      ...ASKED,
      blocked: "Vortex looks after Stardew Valley on this PC, so install its mods there.",
      file: { ...ASKED.file, offer: { kind: "blocked" } },
    });
    render(<Asked />);
    const card = within(await screen.findByRole("region", { name: "Asked for in chat" }));
    expect(
      card.getByText("Vortex looks after Stardew Valley on this PC, so install its mods there."),
    ).toBeInTheDocument();
    expect(card.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
    expect(card.getByRole("button", { name: "Dismiss" })).toBeInTheDocument();
  });

  it("Offline only shows the ask with no way to fetch the file", async () => {
    inst.modsRequested.mockResolvedValueOnce(ASKED);
    render(<Asked offline />);
    const card = within(await screen.findByRole("region", { name: "Asked for in chat" }));
    expect(card.getByText("Offline only is on.")).toBeInTheDocument();
    expect(card.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
  });
});

describe("the Installed tab", () => {
  it("Uninstall asks first, with what it deletes and puts back", async () => {
    const user = userEvent.setup();
    inst.modsInstalled.mockResolvedValue({
      ours: [
        {
          key: "nexus:2100",
          source: "nexus",
          sourceLabel: "Nexus Mods",
          modId: "2100",
          name: "Better Crops",
          version: "1.0.0",
          offlineOnly: null,
        },
      ],
      others: [{ name: "Workshop item 5", detail: "1.0 MB, from Steam Workshop", link: null }],
      recovered: null,
    });
    inst.modsPlanUninstall.mockResolvedValue({
      token: 9,
      title: "Uninstall Better Crops?",
      primary: "Uninstall",
      into: null,
      lists: [
        { title: "Deletes (1)", rows: ["Mods/BetterCrops/BetterCrops.dll"] },
        { title: "Puts back (1)", rows: ["Mods/Shared/config.json"] },
      ],
      notes: [],
    });
    inst.modsConfirm.mockResolvedValue("Better Crops is out; the folder is as it was.");
    render(<Installed />);
    const rows = within(await screen.findByRole("list", { name: "Installed mods" }));
    expect(screen.getByText("2 on this PC")).toBeInTheDocument();
    expect(rows.getByText("1.0.0, installed by Nyx Agent")).toBeInTheDocument();
    expect(rows.getByText("Workshop item 5")).toBeInTheDocument();
    await user.click(rows.getByRole("button", { name: "Uninstall" }));
    expect(inst.modsPlanUninstall).toHaveBeenCalledWith("stardew", "nexus:2100");
    const sheet = within(await screen.findByRole("dialog", { name: "Uninstall Better Crops?" }));
    expect(inst.modsConfirm).not.toHaveBeenCalled();
    expect(sheet.getByText("Mods/Shared/config.json")).toBeInTheDocument();
    await user.click(sheet.getByRole("button", { name: "Uninstall" }));
    expect(inst.modsConfirm).toHaveBeenCalledWith(9);
    expect(await screen.findByText("Better Crops is out; the folder is as it was.")).toBeInTheDocument();
    // What is installed is read again after the change.
    expect(inst.modsInstalled).toHaveBeenCalledTimes(2);
  });

  it("says when nothing is installed", async () => {
    inst.modsInstalled.mockResolvedValue({ ours: [], others: [], recovered: null });
    render(<Installed />);
    expect(
      await screen.findByText("No mods found for this game yet. Mods Nyx Agent installs will list here too."),
    ).toBeInTheDocument();
  });

  it("a failed read says why, and Retry reads again", async () => {
    const user = userEvent.setup();
    inst.modsInstalled
      .mockRejectedValueOnce("Mods is off on this device.")
      .mockResolvedValue({ ours: [], others: [{ name: "Workshop item 5", detail: "1.0 MB, from Steam Workshop", link: null }], recovered: null });
    render(<Installed />);
    const line = await screen.findByText("Mods is off on this device.", { exact: false });
    await user.click(within(line).getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("1 on this PC")).toBeInTheDocument();
    expect(screen.queryByText(/Mods is off on this device/)).not.toBeInTheDocument();
    expect(inst.modsInstalled).toHaveBeenCalledTimes(2);
  });

  it("a failed read for one game doesn't stay when another game opens", async () => {
    inst.modsInstalled
      .mockRejectedValueOnce("Stardew Valley's record couldn't be read.")
      .mockResolvedValue({ ours: [], others: [], recovered: null });
    const { rerender } = render(<Switch game={GAME} />);
    expect(await screen.findByText("Stardew Valley's record couldn't be read.", { exact: false })).toBeInTheDocument();
    rerender(<Switch game={{ ...GAME, id: "minecraft", name: "Minecraft: Java Edition" }} />);
    expect(
      await screen.findByText("No mods found for this game yet. Mods Nyx Agent installs will list here too."),
    ).toBeInTheDocument();
    expect(inst.modsInstalled).toHaveBeenLastCalledWith("minecraft");
  });

  it("renders duplicate-name other mods with unique keys and falls back with Copy when Open rejects", async () => {
    const user = userEvent.setup();
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      inst.modsInstalled.mockResolvedValue({
        ours: [],
        others: [
          { name: "Shared Addon", detail: "1.0 MB, from Steam Workshop", link: "https://steamcommunity.com/sharedfiles/filedetails/?id=101" },
          { name: "Shared Addon", detail: "2.0 MB, from Steam Workshop", link: "https://steamcommunity.com/sharedfiles/filedetails/?id=102" },
        ],
        recovered: null,
      });
      api.openUrl.mockRejectedValueOnce(new Error("No browser"));
      render(<Installed />);
      const rows = within(await screen.findByRole("list", { name: "Installed mods" }));
      expect(rows.getAllByText("Shared Addon")).toHaveLength(2);
      expect(errSpy).not.toHaveBeenCalled();

      const openButtons = rows.getAllByRole("button", { name: "Open" });
      await user.click(openButtons[0]);
      expect(await rows.findByText("https://steamcommunity.com/sharedfiles/filedetails/?id=101")).toBeInTheDocument();
      await user.click(rows.getByRole("button", { name: "Copy" }));
      expect(clip.copyText).toHaveBeenCalledWith("https://steamcommunity.com/sharedfiles/filedetails/?id=101");
      expect(await rows.findByText("Copied.")).toBeInTheDocument();
    } finally {
      errSpy.mockRestore();
    }
  });

  it("opens the mod detail drawer from View, supports Update with pointer-only sheet confirmation, and restores focus on Close and Escape", async () => {
    const user = userEvent.setup();
    inst.modsInstalled.mockResolvedValue({
      ours: [
        {
          key: "nexus:2100",
          source: "nexus",
          sourceLabel: "Nexus Mods",
          modId: "2100",
          name: "Better Crops",
          version: "1.0.0",
          offlineOnly: null,
        },
        {
          key: "legacy-only",
          source: null,
          sourceLabel: null,
          modId: null,
          name: "Legacy Mod",
          version: "0.9.0",
          offlineOnly: null,
        },
      ],
      others: [],
      recovered: null,
    });
    inst.modsFiles.mockResolvedValue({
      files: [
        {
          id: "12",
          name: "Main file 1.1.0",
          line: "1.1.0 · 920 KB",
          offer: { kind: "update", was: "1.0.0" },
          waiting: false,
        },
      ],
      blocked: null,
      needs: ["SMAPI"],
      about: "Crops grow even better.",
      author: "farmer",
      pageUrl: "https://www.nexusmods.com/stardewvalley/mods/2100",
      note: null,
    });
    inst.modsPlanInstall.mockResolvedValue({
      token: 15,
      title: "Update Better Crops 1.1.0?",
      primary: "Update",
      into: "Into Stardew Valley",
      lists: [{ title: "The installed version comes out first", rows: [] }],
      notes: [],
    });
    inst.modsConfirm.mockResolvedValue("Better Crops 1.1.0 is in. Uninstall puts every file back.");

    render(<Installed />);
    const rows = within(await screen.findByRole("list", { name: "Installed mods" }));
    const viewButtons = rows.getAllByRole("button", { name: "View" });
    // Legacy row without source/modId omits View while keeping Uninstall.
    expect(viewButtons).toHaveLength(1);
    expect(rows.getAllByRole("button", { name: "Uninstall" })).toHaveLength(2);

    const viewBtn = viewButtons[0];
    await user.click(viewBtn);
    const drawer = within(await screen.findByRole("complementary", { name: "Better Crops details" }));
    expect(document.activeElement).toBe(drawer.getByRole("heading", { name: "Better Crops", level: 3 }));
    expect(inst.modsFiles).toHaveBeenCalledWith("stardew", "nexus", "2100", "");
    expect(await drawer.findByText("by farmer on Nexus Mods")).toBeInTheDocument();
    expect(drawer.getByRole("button", { name: "Open on Nexus Mods" })).toBeInTheDocument();
    expect(drawer.getByText("1.0.0 installed")).toBeInTheDocument();

    // Escape closes the drawer and restores focus to View.
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary", { name: "Better Crops details" })).not.toBeInTheDocument();
    await waitFor(() => expect(document.activeElement).toBe(viewBtn));

    // Reopen, start Update, and verify locked pointer-only confirmation rules stay unchanged.
    await user.click(viewBtn);
    const reopened = within(await screen.findByRole("complementary", { name: "Better Crops details" }));
    await user.click(await reopened.findByRole("button", { name: "Update" }));
    expect(inst.modsPlanInstall).toHaveBeenCalledWith("stardew", "nexus", "2100", "Better Crops", "12");
    const sheet = within(await screen.findByRole("dialog", { name: "Update Better Crops 1.1.0?" }));
    fireEvent.click(sheet.getByRole("button", { name: "Update" }), { detail: 0 });
    expect(inst.modsConfirm).not.toHaveBeenCalled();
    expect(sheet.getByRole("status")).toHaveTextContent(
      "Click or tap this button to confirm. Keys can't approve changes to game files.",
    );
    fireEvent.click(sheet.getByRole("button", { name: "Update" }), { detail: 1 });
    await waitFor(() => expect(inst.modsConfirm).toHaveBeenCalledWith(15));
    expect(await screen.findByText("Better Crops 1.1.0 is in. Uninstall puts every file back.")).toBeInTheDocument();

    // Close button closes the drawer and restores focus to View even after an update reload.
    await user.click(reopened.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("complementary", { name: "Better Crops details" })).not.toBeInTheDocument();
    await waitFor(() => expect(document.activeElement).toBe(viewBtn));
  });
});
