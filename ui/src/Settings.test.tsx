import { render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Capabilities, CodeProjects, Settings as Shape } from "./api";
import { markCodeTabOpened, resetDeveloperSettingsFlags } from "./features/fleet/detectedTools";
import { PAGE_ERROR_MESSAGE } from "./features/page-boundary/ErrorCard";
import settingsCss from "./features/settings/Settings.css?raw";
import settingsSource from "./Settings.tsx?raw";
import stylesCss from "./styles.css?raw";
import { availableSettingsEntries, searchSettings } from "./features/settings/settingsSearchIndex";
import * as attachApi from "./browserAttachApi";

const api = vi.hoisted(() => ({
  getSettings: vi.fn<() => Promise<Shape>>(),
  saveDefaults: vi.fn<
    (workspace: string, approvals: string, alwaysCollapseThoughts: boolean, showThinking: boolean) => Promise<Shape>
  >(),
  saveSettings:
    vi.fn<
      (
        closeToTray: boolean,
        workspace: string,
        approvals: string,
        desktopControl: boolean,
      ) => Promise<Shape>
    >(),
  setApiKey: vi.fn<(key: string) => Promise<Shape>>(),
  clearApiKey: vi.fn<() => Promise<Shape>>(),
  setTheme: vi.fn<(theme: string) => Promise<Shape>>(),
  getAutostart: vi.fn<() => Promise<boolean>>(),
  setAutostart: vi.fn<(on: boolean) => Promise<boolean>>(),
  setSummonHotkey: vi.fn<(on: boolean) => Promise<Shape>>(),
  setNotifications: vi.fn<(on: boolean) => Promise<Shape>>(),
  setPrintCriticalAlerts: vi.fn<(on: boolean) => Promise<Shape>>(),
  setAlertChime: vi.fn<(on: boolean) => Promise<Shape>>(),
  setDnd: vi.fn<(on: boolean) => Promise<Shape>>(),
  setNotifyImportant: vi.fn<(on: boolean) => Promise<Shape>>(),
  setNotifyReplies: vi.fn<(on: boolean) => Promise<Shape>>(),
  setNotifyPrintLab: vi.fn<(on: boolean) => Promise<Shape>>(),
  setNotifyAutomations: vi.fn<(on: boolean) => Promise<Shape>>(),
  setNotifyUpdates: vi.fn<(on: boolean) => Promise<Shape>>(),
  setNotifyProactive: vi.fn<(on: boolean) => Promise<Shape>>(),
  setGrokCliProxy: vi.fn<(on: boolean) => Promise<Shape>>(),
  setRetryRefusedLocally: vi.fn<(on: boolean) => Promise<Shape>>(),
  getHaltKeys: vi.fn(() => Promise.resolve({ global: true })),
  reportError: vi.fn(() => Promise.resolve({ id: "er-test" })),
  codeProjects: vi.fn<() => Promise<CodeProjects>>(),
  getLibrary: vi.fn(() => Promise.resolve({ steamFound: true, games: [{ appId: 10101, name: "Rift Circuit", installed: true, lastPlayed: 0, playtimeMin: 10 }] })),
  getBattlenet: vi.fn(() => Promise.resolve({ found: false, games: [] })),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("./api", () => api);
const reloadUiMock = vi.hoisted(() => ({ reloadUi: vi.fn() }));
vi.mock("./features/page-boundary/reloadUi", () => reloadUiMock);
// The profile group has its own tests (Profile.test.tsx).
vi.mock("./Profile", () => ({
  ProfileSettings: ({ onProfile }: { onProfile?: (p: unknown) => void }) => (
    <button type="button" onClick={() => onProfile?.({ shownName: "Pat" })}>
      Profile panel
    </button>
  ),
}));
// Local AI has its own tests (LocalAi.test.tsx).
vi.mock("./LocalAi", () => ({
  LocalAi: ({ focus, refusedTasks }: { focus?: { id: string; n: number }; refusedTasks?: ReactNode }) => (
    <>
      <p>Local AI panel{focus && ` on ${focus.id} (${focus.n})`}</p>
      {refusedTasks}
    </>
  ),
}));
// AI models has its own tests (AiModels.test.tsx).
vi.mock("./AiModels", () => ({ AiModels: () => <p>AI models panel</p> }));
vi.mock("./WebAccess", () => ({ WebAccess: () => <p>Web access panel</p> }));
vi.mock("./Labs", () => ({ Labs: () => <p>Labs panel</p> }));
const personality = vi.hoisted(() => ({ throws: false }));
vi.mock("./Personality", () => ({
  Personality: ({ onOpenSoul, onOpenGrowth, getToKnowYou }: { onOpenSoul?: () => void; onOpenGrowth?: () => void; getToKnowYou?: boolean }) => {
    if (personality.throws) throw new Error("personality blew up");
    return <><p>Personality panel</p>{onOpenSoul && <button type="button" onClick={onOpenSoul}>Open SOUL</button>}{onOpenGrowth && <button type="button" onClick={onOpenGrowth}>Open Growth</button>}{getToKnowYou && <p>Can get to know you</p>}</>;
  },
}));
vi.mock("./Playbooks", () => ({ Playbooks: () => <p>Playbooks panel</p> }));
vi.mock("./Workflows", () => ({ Workflows: () => <p>Workflows panel</p> }));
vi.mock("./Interests", () => ({ Interests: () => <p>Interests panel</p> }));
vi.mock("./PulseAuto", () => ({ PulseAuto: () => <p>Pulse fixes panel</p> }));
vi.mock("./features/pulse-weather/PulseWeather", () => ({
  PulseWeather: () => <p>Pulse weather panel</p>,
}));
vi.mock("./PcHealth", () => ({ PcHealth: () => <p>PC health panel</p> }));
vi.mock("./features/slicer-engines/SlicerEngines", () => ({ SlicerEngines: () => <p>Slicer engines panel</p> }));
vi.mock("./features/print-lab/PlateQueueSettings", () => ({ PlateQueueSettings: () => <p>Plate queue settings panel</p> }));
vi.mock("./features/print-lab/LowFilamentSettings", () => ({
  LowFilamentSettings: () => <p>Low filament settings panel</p>,
}));
vi.mock("./PcHelpers", () => ({ PcHelpers: () => <p>PC helpers panel</p> }));
vi.mock("./CodeSettings", () => ({ CodeSettings: () => <p>Code panel</p> }));
vi.mock("./Learned", () => ({ Learned: () => <p>Learned panel</p> }));
vi.mock("./Permissions", () => ({ Permissions: () => <p>Permissions panel</p> }));
// Behavior, Privacy and Background have their own tests.
vi.mock("./WorkboardTidy", () => ({ WorkboardTidy: () => <p>Workboard tidy</p> }));
vi.mock("./MemoryRetention", () => ({ MemoryRetention: () => <p>Memory retention</p> }));
vi.mock("./ChatArchive", () => ({ ChatArchive: () => <p>Chat archive</p> }));
vi.mock("./ScreenshotExplain", () => ({ ScreenshotExplain: () => <p>Screenshot explain row</p> }));
vi.mock("./GameWatch", () => ({ GameWatch: () => <p>Game watcher row</p> }));
vi.mock("./GameCompanionSetting", () => ({
  GameCompanionSetting: ({ notifications }: { notifications: boolean }) => (
    <p>Game companion row{notifications ? " with notifications" : ""}</p>
  ),
}));
vi.mock("./LivingWall", () => ({ LivingWall: () => <p>Living wall row</p> }));
vi.mock("./PriorityServiceTier", () => ({
  PriorityServiceTier: () => <p>Priority service tier row</p>,
}));
vi.mock("./BotDesktop", () => ({
  BotDesktop: () => <p>Bot desktop row</p>,
}));
vi.mock("./SteamPulseSources", () => ({ SteamPulseSources: () => <p>Steam Pulse sources</p> }));
vi.mock("./LocalModelsSource", () => ({ LocalModelsSource: () => <p>Local models source</p> }));
vi.mock("./KnowMe", () => ({ KnowMe: () => <p>Know me panel</p> }));
vi.mock("./Behavior", () => ({
  Behavior: ({
    readOnly,
    onCloseToTray,
    chatExtras,
    notificationExtras,
    housekeepingExtras,
  }: {
    readOnly?: boolean;
    onCloseToTray?: (on: boolean) => void;
    chatExtras?: React.ReactNode;
    notificationExtras?: React.ReactNode;
    housekeepingExtras?: React.ReactNode;
  }) =>
    readOnly ? (
      <p>Behavior read-only</p>
    ) : (
      <>
        <button type="button" onClick={() => onCloseToTray?.(false)}>
          Behavior panel
        </button>
        {chatExtras}
        {notificationExtras}
        <section className="settings-group" aria-label="Housekeeping">
          <button type="button">Tidy switch</button>
          {housekeepingExtras}
          <p className="note settings-loading">Loading self-improvement…</p>
        </section>
      </>
    ),
}));
vi.mock("./features/backups/BackupsPanel", () => ({
  BackupsPanel: () => <p>Action backups panel</p>,
}));
vi.mock("./features/settings/KeepThingsTidy", () => ({
  KeepThingsTidy: () => <p>Keep things tidy: Automatic</p>,
}));
vi.mock("./Privacy", () => ({
  Privacy: ({ readOnly, onOpenLocalAi }: { readOnly?: boolean; onOpenLocalAi?: () => void }) =>
    readOnly ? (
      <p>Privacy read-only</p>
    ) : (
      <section className="settings-group">
        <button type="button">Offline switch</button>
        <p>Privacy panel</p>
        <p>Encrypted memory: on</p>
        {onOpenLocalAi && (
          <button type="button" onClick={onOpenLocalAi}>
            Set up Local AI
          </button>
        )}
      </section>
    ),
}));
vi.mock("./features/error-reports/ErrorReports", () => ({
  ErrorReports: ({ onOpenDiagnostics }: { onOpenDiagnostics?: () => void }) => (
    <div>
      <p>Error reports panel</p>
      {onOpenDiagnostics && (
        <button type="button" onClick={onOpenDiagnostics}>
          Open Diagnostics
        </button>
      )}
    </div>
  ),
}));
vi.mock("./Background", () => ({ Background: () => <p>Background panel</p> }));
// Auto setup has its own tests (AutoSetup.test.tsx); here it stands for a page
// that saves settings on its own.
vi.mock(import("./AutoSetup"), async (importOriginal) => ({
  ...(await importOriginal()),
  AutoSetupPage: () => <p>Auto setup panel</p>,
}));

import {
  ABOUT_STACK,
  DESKTOP_NOTE,
  GENERAL_EMPTY,
  haltKeysLocal,
  haltKeysNote,
  REMOTE_NOTE,
  Settings,
  summonKeys,
} from "./Settings";
import { CATEGORY_LABELS, SECTION_LABELS, categoryOf, type Section } from "./sections";

/** Opens a page the way a person does: its category up top, then the page in
 * the side menu. */
async function openSection(name: string) {
  const section = (Object.keys(SECTION_LABELS) as Section[]).find((s) => SECTION_LABELS[s] === name)!;
  const tabs = await screen.findByRole("navigation", { name: "Settings categories" });
  await userEvent.click(within(tabs).getByRole("button", { name: CATEGORY_LABELS[categoryOf(section)] }));
  await userEvent.click(within(sideMenu()).getByRole("button", { name }));
}

function sideMenu() {
  return screen.getByRole("navigation", { name: "Settings sections" });
}

function labels(nav: HTMLElement) {
  return Array.from(nav.querySelectorAll("button"), (b) => b.textContent);
}

/** Every category's pages, read by clicking through the top row. */
async function everyPage() {
  const tabs = screen.getByRole("navigation", { name: "Settings categories" });
  const pages: Record<string, (string | null)[]> = {};
  for (const tab of Array.from(tabs.querySelectorAll("button"))) {
    await userEvent.click(tab);
    expect(tab).toHaveAttribute("aria-pressed", "true");
    pages[tab.textContent ?? ""] = labels(sideMenu());
  }
  return pages;
}

const DESKTOP: Capabilities = { desktopControl: true, pulse: true, localAi: true, tray: true, webAccess: true, plugins: true, library: true, autoSetup: true, code: true };
const PHONE: Capabilities = { desktopControl: false, pulse: false, localAi: false, tray: false, webAccess: false, plugins: false, library: false };
const WEB: Capabilities = { ...PHONE, remote: true };
/** A desktop with start at login, the summon hotkey and notifications. */
const BASICS: Capabilities = { ...DESKTOP, autostart: true, summonHotkey: true, notifications: true };

function shape(over: Partial<Shape>): Shape {
  return {
    closeToTray: true,
    hasApiKey: false,
    workspace: "",
    workspacePath: "/home/user/GrokHub",
    approvals: "always",
    desktopControl: false,
    theme: "system",
    version: "3.1.0",
    summonHotkey: false,
    notifications: true,
    ...over,
    dockPanels: over.dockPanels ?? false,
    dockLayout: over.dockLayout ?? { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
  };
}

describe("Settings", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    resetDeveloperSettingsFlags();
    api.codeProjects.mockResolvedValue({ bound: "/home/user/GrokHub", projects: [] });
    api.getSettings.mockResolvedValue(shape({}));
    api.getAutostart.mockResolvedValue(false);
    api.reportError.mockResolvedValue({ id: "er-test" });
    api.getLibrary.mockResolvedValue({
      steamFound: true,
      games: [{ appId: 10101, name: "Rift Circuit", installed: true, lastPlayed: 0, playtimeMin: 10 }],
    });
    api.getBattlenet.mockResolvedValue({ found: false, games: [] });
    personality.throws = false;
  });

  it("Account shows this week's plan status, and no plan section when there is none", async () => {
    const planUsage = "In the last 7 days, 6 tasks would have used a model outside your plan.";
    api.getSettings.mockResolvedValue(shape({ planUsage }));
    const { unmount } = render(<Settings caps={DESKTOP} goTo={{ section: "account", n: 1 }} />);
    expect(await screen.findByRole("group", { name: "Your plan" })).toHaveTextContent(planUsage);
    unmount();
    api.getSettings.mockResolvedValue(shape({ planUsage: null }));
    render(<Settings caps={DESKTOP} goTo={{ section: "account", n: 1 }} />);
    await screen.findByLabelText("API key");
    expect(screen.queryByRole("group", { name: "Your plan" })).toBeNull();
  });

  it("a link into Settings while it is already open loads the plan status again", async () => {
    api.getSettings.mockResolvedValue(shape({ planUsage: null }));
    const { rerender } = render(<Settings caps={DESKTOP} goTo={{ section: "account", n: 1 }} />);
    await screen.findByLabelText("API key");
    api.getSettings.mockResolvedValue(shape({ planUsage: "6 tasks would have used a model outside your plan." }));
    rerender(<Settings caps={DESKTOP} goTo={{ section: "account", n: 2, targetText: "Your plan" }} />);
    expect(await screen.findByRole("group", { name: "Your plan" })).toHaveTextContent("6 tasks");
  });

  it("forwards the SOUL and Growth navigation callbacks and indexes only current Personality controls", async () => {
    const onOpenSoul = vi.fn();
    const onOpenGrowth = vi.fn();
    render(<Settings caps={DESKTOP} onOpenSoul={onOpenSoul} onOpenGrowth={onOpenGrowth} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Personality");
    await userEvent.click(screen.getByRole("button", { name: "Open SOUL" }));
    await userEvent.click(screen.getByRole("button", { name: "Open Growth" }));
    expect(onOpenSoul).toHaveBeenCalledOnce();
    expect(onOpenGrowth).toHaveBeenCalledOnce();
    expect(searchSettings(DESKTOP, "soul").some((entry) => entry.id === "personality-nyx")).toBe(true);
    expect(searchSettings(DESKTOP, "growth").some((entry) => entry.id === "personality-growth")).toBe(true);
    expect(searchSettings(DESKTOP, "dynamic chat").some((entry) => entry.section === "personality")).toBe(false);
  });

  it("offers Get to know you in Personality, and in search, only where it can open", async () => {
    const found = (caps: Capabilities) =>
      searchSettings(caps, "get to know").some((entry) => entry.id === "personality-get-to-know");
    const web = { ...DESKTOP, autoSetup: false };
    expect(found(DESKTOP)).toBe(true);
    expect(found(web)).toBe(false);

    const { unmount } = render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Personality");
    expect(await screen.findByText("Can get to know you")).toBeInTheDocument();
    unmount();

    render(<Settings caps={web} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Personality");
    expect(await screen.findByText("Personality panel")).toBeInTheDocument();
    expect(screen.queryByText("Can get to know you")).toBeNull();
  });

  it("a section that throws keeps both menus, and another section still opens", async () => {
    personality.throws = true;
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      render(<Settings caps={DESKTOP} />);
      await screen.findByLabelText("Let Nyx Agent control the desktop");
      await openSection("Personality");
      expect(await screen.findByRole("alert")).toHaveTextContent(PAGE_ERROR_MESSAGE);
      expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
      expect(api.reportError).toHaveBeenCalledWith(
        "ui",
        "personality blew up",
        expect.stringContaining("personality blew up"),
      );
      expect(screen.getByRole("navigation", { name: "Settings categories" })).toBeInTheDocument();
      expect(sideMenu()).toBeInTheDocument();

      personality.throws = false;
      await openSection("Appearance");
      expect(screen.queryByRole("alert")).toBeNull();
      expect(screen.getByRole("region", { name: "Appearance" })).toBeInTheDocument();
    } finally {
      quiet.mockRestore();
    }
  });

  it("General saves desktop control, keeping what Defaults and Behavior saved", async () => {
    api.saveDefaults.mockResolvedValue(
      shape({ workspace: "/work", workspacePath: "/work", approvals: "always" }),
    );
    api.saveSettings.mockResolvedValue(shape({ workspace: "/work", approvals: "always" }));
    render(<Settings caps={DESKTOP} />);

    expect(await screen.findByLabelText("Let Nyx Agent control the desktop")).toBeInTheDocument();
    // The folder, approvals and tray moved out of General.
    expect(screen.queryByLabelText("Work folder")).toBeNull();
    expect(screen.queryByLabelText("When the AI wants to change things")).toBeNull();
    expect(screen.queryByLabelText(/keeps Nyx Agent in the tray/)).toBeNull();

    await openSection("Defaults");
    await userEvent.type(screen.getByLabelText("Work folder"), "/work{Enter}");
    expect(api.saveDefaults).toHaveBeenCalledWith("/work", "always", false, true);
    await openSection("Behavior");
    await userEvent.click(screen.getByRole("button", { name: "Behavior panel" }));

    await openSection("General");
    await userEvent.click(screen.getByLabelText("Let Nyx Agent control the desktop"));
    expect(api.saveSettings).toHaveBeenCalledWith(false, "/work", "always", true);
  });

  it("after Auto setup changes approvals, desktop control saves the new approvals", async () => {
    api.getSettings.mockResolvedValue(shape({ approvals: "auto" }));
    api.saveSettings.mockResolvedValue(shape({ approvals: "always", desktopControl: true }));
    render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");

    await openSection("Auto setup");
    expect(screen.getByText("Auto setup panel")).toBeInTheDocument();
    // Auto setup's Undo puts approvals back to Always on disk.
    api.getSettings.mockResolvedValue(shape({ approvals: "always" }));
    await openSection("General");
    await userEvent.click(screen.getByLabelText("Let Nyx Agent control the desktop"));
    await waitFor(() => expect(api.saveSettings).toHaveBeenCalled());
    expect(api.saveSettings).toHaveBeenCalledWith(true, "", "always", true);
  });

  it("a Pulse model card opens Local AI on its model; the palette opens it plain", async () => {
    const { rerender } = render(
      <Settings caps={DESKTOP} goTo={{ section: "localAi", n: 1, model: "gemma-4-26b-a4b-it-abliterated-q4_k" }} />,
    );
    expect(await screen.findByText("Local AI panel on gemma-4-26b-a4b-it-abliterated-q4_k (1)")).toBeInTheDocument();
    // Another section and back: the card's model isn't shown again.
    await openSection("Pulse");
    await openSection("Local AI");
    expect(screen.getByText("Local AI panel")).toBeInTheDocument();
    // A palette pick opens Local AI plain.
    rerender(<Settings caps={DESKTOP} goTo={{ section: "localAi", n: 2 }} />);
    expect(await screen.findByText("Local AI panel")).toBeInTheDocument();
    // A second card opens on its model again.
    rerender(<Settings caps={DESKTOP} goTo={{ section: "localAi", n: 3, model: "gemma-4-e4b-it-abliterated-q4_k" }} />);
    expect(await screen.findByText("Local AI panel on gemma-4-e4b-it-abliterated-q4_k (3)")).toBeInTheDocument();
  });

  it("Pulse offers the Local models source only where local models run", async () => {
    render(<Settings caps={{ ...DESKTOP, localAi: false }} goTo={{ section: "pulse", n: 1 }} />);
    expect(await screen.findByText("Steam Pulse sources")).toBeInTheDocument();
    expect(screen.queryByText("Local models source")).toBeNull();
  });

  it("desktop control starts off, saves on the flip, and then says what still asks", async () => {
    api.saveSettings.mockResolvedValue(shape({ desktopControl: true }));
    render(<Settings caps={DESKTOP} />);

    const desk = await screen.findByLabelText("Let Nyx Agent control the desktop");
    expect(desk).not.toBeChecked();
    expect(screen.queryByText(DESKTOP_NOTE)).not.toBeInTheDocument();
    await userEvent.click(desk);

    expect(api.saveSettings).toHaveBeenCalledWith(true, "", "always", true);
    expect(await screen.findByText(DESKTOP_NOTE)).toHaveClass("warn");
    expect(DESKTOP_NOTE).toBe(
      "Nyx Agent can see your screen, click and type. Steps it can undo are backed up first. Nothing waits for your OK.",
    );
    expect(screen.getByLabelText("Let Nyx Agent control the desktop")).toBeChecked();
    expect(screen.queryByRole("button", { name: "Save settings" })).toBeNull();
  });

  it("a desktop control save that fails says why and leaves the switch off", async () => {
    api.saveSettings.mockRejectedValue("Couldn't save the settings file");
    render(<Settings caps={DESKTOP} />);

    const desk = await screen.findByLabelText("Let Nyx Agent control the desktop");
    await userEvent.click(desk);

    expect(await screen.findByText("Couldn't save the settings file")).toBeInTheDocument();
    expect(desk).not.toBeChecked();
    expect(screen.queryByText(DESKTOP_NOTE)).not.toBeInTheDocument();
  });

  it("General names the Halt keys, and says when Super+Shift+Esc isn't system-wide", async () => {
    const { unmount } = render(<Settings caps={DESKTOP} />);
    expect(await screen.findByText(haltKeysNote())).toBeInTheDocument();
    expect(screen.queryByText(haltKeysLocal())).toBeNull();
    unmount();

    api.getHaltKeys.mockResolvedValueOnce({ global: false });
    render(<Settings caps={DESKTOP} />);
    expect(await screen.findByText(haltKeysLocal())).toBeInTheDocument();
    expect(screen.queryByText(haltKeysNote())).toBeNull();
  });

  it("formats Halt's global hotkey, local fallback, and summon hotkey for macOS while keeping Ctrl+Alt+H", async () => {
    const spy = vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
    );
    try {
      expect(summonKeys()).toBe("⌘+Shift+Space");
      expect(haltKeysLocal()).toBe(
        "⌘+Shift+Esc isn't available here (another app holds it, or this desktop has no system-wide keys). Ctrl+Alt+H, the button and the tray still halt.",
      );
      const { unmount } = render(<Settings caps={{ ...DESKTOP, summonHotkey: true }} />);
      expect(
        await screen.findByText(
          "Halt stops desktop control and every reply: the Halt button, Ctrl+Alt+H in this window, the tray's Halt, or ⌘+Shift+Esc from any app.",
        ),
      ).toBeInTheDocument();
      expect(screen.getByText("Bring up Nyx Agent from anywhere with ⌘+Shift+Space")).toBeInTheDocument();
      unmount();

      api.getHaltKeys.mockResolvedValueOnce({ global: false });
      render(<Settings caps={DESKTOP} />);
      expect(
        await screen.findByText(
          "⌘+Shift+Esc isn't available here (another app holds it, or this desktop has no system-wide keys). Ctrl+Alt+H, the button and the tray still halt.",
        ),
      ).toBeInTheDocument();
    } finally {
      spy.mockRestore();
    }
  });

  it("a phone has no Halt keys note", async () => {
    api.getHaltKeys.mockClear();
    render(<Settings caps={PHONE} />);
    await screen.findByText(GENERAL_EMPTY);
    expect(screen.queryByText(haltKeysNote())).toBeNull();
    expect(api.getHaltKeys).not.toHaveBeenCalled();
  });

  it("a computer without desktop control keeps the browser setting only", async () => {
    const spy = vi.spyOn(attachApi, "getBrowserAttach").mockResolvedValue({
      endpoint: "http://127.0.0.1:9222",
      origins: [],
      active: false,
      problem: null,
    });
    const caps = { ...BASICS, desktopControl: false, desktopApp: true };
    render(<Settings caps={caps} />);
    expect(await screen.findByRole("group", { name: "Your browser" })).toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: /control the desktop/ })).toBeNull();
    const ids = availableSettingsEntries(caps).map((entry) => entry.id);
    expect(ids).toContain("general-browser-attach");
    expect(ids).not.toContain("general-desktop-control");
    spy.mockRestore();
  });

  it("General has no Save button, and Save key is not a call to action", async () => {
    render(<Settings caps={DESKTOP} />);
    await screen.findByRole("switch", { name: /control the desktop/ });
    expect(screen.queryByRole("button", { name: "Save settings" })).toBeNull();
    await openSection("Account");
    await userEvent.type(await screen.findByLabelText("API key"), "sk-abcdefghijklmnopqrstuv");
    expect(screen.getByRole("button", { name: "Save key" })).not.toHaveClass("cta");
  });

  it("saves a key without echoing it, then removes it", async () => {
    api.setApiKey.mockResolvedValue(shape({ hasApiKey: true }));
    api.clearApiKey.mockResolvedValue(shape({}));
    render(<Settings caps={DESKTOP} />);
    await openSection("Account");

    expect(await screen.findByText("No key saved yet.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Remove key" })).toBeNull();
    await userEvent.type(screen.getByLabelText("API key"), "sk-abcdefghijklmnopqrstuv");
    await userEvent.click(screen.getByRole("button", { name: "Save key" }));

    expect(api.setApiKey).toHaveBeenCalledWith("sk-abcdefghijklmnopqrstuv");
    expect(await screen.findByText("A key is saved.")).toBeInTheDocument();
    expect(screen.getByLabelText("API key")).toHaveValue("");

    await userEvent.click(screen.getByRole("button", { name: "Remove key" }));
    expect(api.clearApiKey).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("No key saved yet.")).toBeInTheDocument();
  });

  it("offers Sign in with Grok above the key where the device has it", async () => {
    render(<Settings caps={{ ...DESKTOP, grokSignIn: true }} />);
    await openSection("Account");
    expect(await screen.findByRole("region", { name: "Sign in with Grok" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Or use an xAI API key" })).toBeInTheDocument();
  });

  it("puts the profile first in Account and passes its changes on", async () => {
    const onProfile = vi.fn();
    render(<Settings caps={{ ...DESKTOP, grokSignIn: true }} onProfile={onProfile} />);
    await openSection("Account");
    const panel = await screen.findByRole("button", { name: "Profile panel" });
    const signIn = screen.getByRole("region", { name: "Sign in with Grok" });
    expect(panel.compareDocumentPosition(signIn) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await userEvent.click(panel);
    expect(onProfile).toHaveBeenCalledWith({ shownName: "Pat" });
  });

  it("Android has no Grok sign-in yet, only the key", async () => {
    render(<Settings caps={PHONE} />);
    await openSection("Account");
    expect(await screen.findByRole("heading", { name: "xAI API key" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Sign in with Grok" })).toBeNull();
  });

  it("start at login starts off and turns on at once", async () => {
    api.setAutostart.mockResolvedValue(true);
    render(<Settings caps={BASICS} />);

    const login = await screen.findByLabelText("Start Nyx Agent when you sign in");
    await waitFor(() => expect(login).toBeEnabled());
    expect(login).not.toBeChecked();
    await userEvent.click(login);

    expect(api.setAutostart).toHaveBeenCalledWith(true);
    await waitFor(() => expect(login).toBeChecked());
    expect(api.saveSettings).not.toHaveBeenCalled();
  });

  it("the hotkey and notifications apply at once", async () => {
    api.setSummonHotkey.mockResolvedValue(shape({ summonHotkey: true }));
    api.setNotifications.mockResolvedValue(shape({ summonHotkey: true, notifications: false }));
    render(<Settings caps={BASICS} />);

    const hotkey = await screen.findByLabelText(/from anywhere with Ctrl\+Shift\+Space/);
    const notify = screen.getByLabelText("Desktop notifications");
    expect(hotkey).not.toBeChecked();
    expect(notify).toBeChecked();

    await userEvent.click(hotkey);
    expect(api.setSummonHotkey).toHaveBeenCalledWith(true);
    await waitFor(() => expect(hotkey).toBeChecked());
    await userEvent.click(notify);
    expect(api.setNotifications).toHaveBeenCalledWith(false);
    await waitFor(() => expect(notify).not.toBeChecked());
    expect(api.saveSettings).not.toHaveBeenCalled();
  });

  it("category, DND and Print Lab switches are plain Yes/No with no confirmation", async () => {
    api.setDnd.mockResolvedValue(shape({ dnd: true }));
    api.setNotifyImportant.mockResolvedValue(shape({ dnd: true, notifyImportant: true }));
    api.setNotifyProactive.mockResolvedValue(shape({ dnd: true, notifyImportant: true, notifyProactive: false }));
    api.setPrintCriticalAlerts.mockResolvedValue(shape({ printCriticalAlerts: false }));
    api.setAlertChime.mockResolvedValue(shape({ printCriticalAlerts: false, alertChime: true }));
    render(<Settings caps={{ ...BASICS, printLab: true }} />);

    const dnd = await screen.findByLabelText("Do Not Disturb");
    const important = screen.getByLabelText("Important only");
    const proactive = screen.getByLabelText("Pulse & proactive");
    const bypass = screen.getByLabelText("Allow critical print alerts during Do Not Disturb");
    const chime = screen.getByLabelText("Play alert chime for critical failures");
    expect(dnd).not.toBeChecked();
    expect(important).not.toBeChecked();
    expect(proactive).toBeChecked();
    expect(bypass).toBeChecked();
    expect(chime).not.toBeChecked();

    await userEvent.click(dnd);
    expect(api.setDnd).toHaveBeenCalledWith(true);
    await waitFor(() => expect(dnd).toBeChecked());
    await userEvent.click(important);
    expect(api.setNotifyImportant).toHaveBeenCalledWith(true);
    await userEvent.click(proactive);
    expect(api.setNotifyProactive).toHaveBeenCalledWith(false);
    await userEvent.click(bypass);
    expect(api.setPrintCriticalAlerts).toHaveBeenCalledWith(false);
    await userEvent.click(chime);
    expect(api.setAlertChime).toHaveBeenCalledWith(true);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("spinbutton")).toBeNull();
    expect(api.saveSettings).not.toHaveBeenCalled();
  });

  it("without Print Lab the critical print switches are not offered", async () => {
    render(<Settings caps={BASICS} />);
    await screen.findByLabelText("Desktop notifications");
    expect(screen.queryByLabelText(/critical print alerts/)).toBeNull();
    expect(screen.queryByLabelText(/alert chime/)).toBeNull();
    expect(screen.getByLabelText("Print Lab alerts")).toBeChecked();
  });

  it("says why the hotkey couldn't be set and leaves it off", async () => {
    api.setSummonHotkey.mockRejectedValue("Couldn't set the hotkey: already registered");
    render(<Settings caps={BASICS} />);
    const hotkey = await screen.findByLabelText(/from anywhere with/);
    await userEvent.click(hotkey);
    expect(await screen.findByText("Couldn't set the hotkey: already registered")).toBeVisible();
    expect(hotkey).not.toBeChecked();
  });

  it("names no OK the agent waits for in its notify label or anywhere else on the page", () => {
    expect(settingsSource).toContain("Desktop notifications");
    expect(settingsSource).not.toContain("needs an OK");
  });

  it("hides each switch its capability leaves off", async () => {
    render(<Settings caps={{ ...BASICS, summonHotkey: false }} />);
    expect(await screen.findByLabelText("Start Nyx Agent when you sign in")).toBeInTheDocument();
    expect(screen.queryByLabelText(/from anywhere with/)).toBeNull();
    expect(screen.getByLabelText("Desktop notifications")).toBeInTheDocument();
  });

  it("shows a keychain error instead of hanging", async () => {
    api.setApiKey.mockRejectedValue("No system keychain is available.");
    render(<Settings caps={DESKTOP} />);
    await openSection("Account");
    await userEvent.type(await screen.findByLabelText("API key"), "sk-abcdefghijklmnopqrstuv");
    await userEvent.click(screen.getByRole("button", { name: "Save key" }));
    expect(await screen.findByText("No system keychain is available.")).toBeInTheDocument();
  });

  it("hides the desktop-only settings on a phone", async () => {
    api.getSettings.mockResolvedValue(shape({ desktopControl: true }));
    api.saveSettings.mockResolvedValue(shape({}));
    render(<Settings caps={PHONE} />);

    expect(await screen.findByText(GENERAL_EMPTY)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Save settings" })).toBeNull();
    expect(screen.queryByLabelText("Let Nyx Agent control the desktop")).toBeNull();
    expect(screen.queryByText(DESKTOP_NOTE)).toBeNull();
    expect(screen.queryByLabelText(/keeps Nyx Agent in the tray/)).toBeNull();
    expect(screen.queryByRole("group", { name: "On this computer" })).toBeNull();
    expect(api.getAutostart).not.toHaveBeenCalled();
    expect(await everyPage()).toEqual({
      Account: ["Account"],
      "Look & feel": ["Appearance"],
      "AI & chat": ["Defaults", "Personality", "Playbooks"],
      "Your PC": ["General", "Behavior", "Background"],
      "Privacy & safety": ["Privacy & data", "Permissions"],
      "Help & updates": ["About", "Error reports"],
    });
  });

  it("shows them on a desktop", async () => {
    render(<Settings caps={DESKTOP} />);
    expect(await screen.findByLabelText("Let Nyx Agent control the desktop")).toBeInTheDocument();
    // General opens first, so Your PC is the lit category.
    expect(screen.getByRole("button", { name: "Your PC" })).toHaveAttribute("aria-pressed", "true");
    expect(await everyPage()).toEqual({
      Account: ["Account"],
      "Look & feel": ["Appearance"],
      "AI & chat": ["Defaults", "Personality", "Playbooks", "Pulse", "Local AI", "AI models"],
      "Your PC": ["General", "Behavior", "Background", "Auto setup", "PC helpers"],
      "Privacy & safety": ["Privacy & data", "Permissions", "Web access"],
      "Help & updates": ["About", "Error reports", "Labs"],
    });
    // A category opens on its first page.
    expect(screen.getByRole("heading", { level: 1, name: "About" })).toBeTruthy();
  });

  it("no page shows or picks a model or an effort", async () => {
    render(<Settings caps={DESKTOP} />);
    expect(await screen.findByLabelText("Let Nyx Agent control the desktop")).toBeInTheDocument();
    const tabs = screen.getByRole("navigation", { name: "Settings categories" });
    const seen: string[] = [];
    for (const tab of Array.from(tabs.querySelectorAll("button"))) {
      await userEvent.click(tab);
      for (const page of Array.from(sideMenu().querySelectorAll("button"))) {
        await userEvent.click(page);
        seen.push(page.textContent ?? "");
        expect(screen.queryByLabelText(/^model$/i), page.textContent ?? "").toBeNull();
        expect(screen.queryByLabelText(/^model id$/i), page.textContent ?? "").toBeNull();
        expect(screen.queryByText(/effort/i), page.textContent ?? "").toBeNull();
        expect(screen.queryByText(/grok-\d/i), page.textContent ?? "").toBeNull();
      }
    }
    expect(seen).toContain("Defaults");
    expect(seen).toContain("Account");
  });

  it("Behavior's game companion row knows whether notifications are on, and stays off a browser, a phone, and PCs with no detected games", async () => {
    const { unmount } = render(<Settings caps={BASICS} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Behavior");
    expect(await screen.findByText("Game companion row with notifications")).toBeInTheDocument();
    expect(screen.getByText("Game watcher row")).toBeInTheDocument();
    unmount();

    api.getSettings.mockResolvedValue(shape({ notifications: false }));
    const off = render(<Settings caps={BASICS} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Behavior");
    expect(await screen.findByText("Game companion row")).toBeInTheDocument();
    off.unmount();

    api.getLibrary.mockResolvedValue({ steamFound: false, games: [] });
    api.getBattlenet.mockResolvedValue({ found: false, games: [] });
    const noGames = render(<Settings caps={BASICS} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Behavior");
    await waitFor(() => expect(api.getLibrary).toHaveBeenCalled());
    expect(screen.queryByText(/^Game companion row/)).toBeNull();
    expect(screen.queryByText("Game watcher row")).toBeNull();
    noGames.unmount();

    api.getLibrary.mockResolvedValue({
      steamFound: true,
      games: [{ appId: 10101, name: "Rift Circuit", installed: true, lastPlayed: 0, playtimeMin: 10 }],
    });
    const noPulse = render(<Settings caps={{ ...BASICS, pulse: false }} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Behavior");
    expect(screen.getByRole("button", { name: "Behavior panel" })).toBeInTheDocument();
    expect(screen.queryByText(/^Game companion row/)).toBeNull();
    noPulse.unmount();

    // A paired browser gets its own short page, with no Behavior at all.
    render(<Settings caps={{ ...BASICS, remote: true }} />);
    expect(await screen.findByText(REMOTE_NOTE)).toBeInTheDocument();
    expect(screen.queryByText(/^Game companion row/)).toBeNull();
    // Each heading travels with its own values, as a card in the shared grid.
    const cards = screen.getAllByRole("region").filter((el) => el.parentElement?.matches(".settings-cards"));
    expect(cards.map((el) => el.getAttribute("aria-label"))).toEqual([
      "Account",
      "Defaults",
      "Behavior",
      "Privacy & data",
      "Background",
    ]);
    const defaults = screen.getByRole("region", { name: "Defaults" });
    expect(within(defaults).getByRole("heading", { name: "Defaults" })).toBeInTheDocument();
    expect(within(defaults).getByText("Work folder")).toBeInTheDocument();
  });

  // Walks ~15 sections. On Windows CI this runs beside a release-profile
  // hub sidecar build (main pushes); keep headroom over the default 5s.
  it("opens every section from the nav, one at a time", async () => {
    render(<Settings caps={DESKTOP} />);
    expect(await screen.findByLabelText("Let Nyx Agent control the desktop")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "General" })).toHaveAttribute("aria-pressed", "true");

    await openSection("Account");
    expect(screen.getByLabelText("API key")).toBeInTheDocument();
    expect(screen.queryByLabelText("Let Nyx Agent control the desktop")).toBeNull();
    expect(within(sideMenu()).getByRole("button", { name: "Account" })).toHaveAttribute("aria-pressed", "true");
    expect(within(sideMenu()).queryByRole("button", { name: "General" })).toBeNull();

    await openSection("Defaults");
    expect(screen.queryByLabelText("Model")).toBeNull();
    expect(screen.getByLabelText("Work folder")).toBeInTheDocument();
    expect(screen.queryByLabelText("API key")).toBeNull();

    await openSection("Behavior");
    expect(screen.getByRole("button", { name: "Behavior panel" })).toBeInTheDocument();
    expect(screen.getByText("Screenshot explain row")).toBeInTheDocument();
    expect(await screen.findByText("Game watcher row")).toBeInTheDocument();
    // DESKTOP has no notifications, so the ping says it stays quiet.
    expect(screen.getByText("Game companion row")).toBeInTheDocument();
    expect(screen.getByText("Keep things tidy: Automatic")).toBeInTheDocument();
    expect(screen.getByText("Living wall row")).toBeInTheDocument();
    expect(screen.queryByText("Action backups panel")).toBeNull();
    expect(screen.queryByLabelText("Work folder")).toBeNull();

    await openSection("Appearance");
    expect(screen.getByRole("button", { name: "System" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: "Behavior panel" })).toBeNull();
    expect(screen.queryByText("Screenshot explain row")).toBeNull();
    expect(screen.queryByText("Game watcher row")).toBeNull();
    expect(screen.queryByText(/^Game companion row/)).toBeNull();
    expect(screen.queryByText("Living wall row")).toBeNull();

    await openSection("Personality");
    expect(screen.getByText("Personality panel")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "System" })).toBeNull();

    await openSection("Playbooks");
    expect(screen.getByText("Playbooks panel")).toBeInTheDocument();
    expect(screen.queryByText("Workflows panel")).toBeNull();
    expect(screen.queryByText("Personality panel")).toBeNull();

    await openSection("Permissions");
    expect(screen.getByText("Permissions panel")).toBeInTheDocument();
    expect(screen.queryByText("Playbooks panel")).toBeNull();

    await openSection("Privacy & data");
    expect(screen.getByText("Privacy panel")).toBeInTheDocument();
    expect(screen.getByText("Learned panel")).toBeInTheDocument();
    expect(screen.queryByText("Permissions panel")).toBeNull();

    await openSection("Background");
    expect(screen.getByText("Background panel")).toBeInTheDocument();
    expect(screen.queryByText("Privacy panel")).toBeNull();
    expect(screen.queryByText("Learned panel")).toBeNull();

    await openSection("General");
    await userEvent.click(screen.getByRole("switch", { name: "Show developer settings" }));

    await openSection("Playbooks");
    expect(screen.getByText("Workflows panel")).toBeInTheDocument();

    await openSection("Code");
    expect(screen.getByText("Code panel")).toBeInTheDocument();
    expect(screen.queryByText("Playbooks panel")).toBeNull();

    await openSection("Pulse");
    expect(screen.getByText("Interests panel")).toBeInTheDocument();
    expect(screen.getByText("Steam Pulse sources")).toBeInTheDocument();
    expect(screen.getByText("Local models source")).toBeInTheDocument();
    expect(screen.getByText("Know me panel")).toBeInTheDocument();
    expect(screen.getByText("Pulse fixes panel")).toBeInTheDocument();
    expect(screen.getByText("PC health panel")).toBeInTheDocument();
    expect(screen.queryByText("Code panel")).toBeNull();

    await openSection("Local AI");
    expect(screen.getByText("Local AI panel")).toBeInTheDocument();
    expect(screen.queryByText("Interests panel")).toBeNull();
    expect(screen.queryByText("Steam Pulse sources")).toBeNull();
    expect(screen.queryByText("Local models source")).toBeNull();
    expect(screen.queryByText("Know me panel")).toBeNull();
    expect(screen.queryByText("Pulse fixes panel")).toBeNull();
    expect(screen.queryByText("PC health panel")).toBeNull();

    await openSection("AI models");
    expect(screen.getByText("AI models panel")).toBeInTheDocument();
    expect(screen.queryByText("Local AI panel")).toBeNull();

    await openSection("Web access");
    expect(screen.getByText("Web access panel")).toBeInTheDocument();
    expect(screen.queryByText("AI models panel")).toBeNull();

    await openSection("Labs");
    expect(screen.getByText("Labs panel")).toBeInTheDocument();
    expect(screen.queryByText("Web access panel")).toBeNull();

    await openSection("About");
    expect(screen.getByText("Version 3.1.0")).toBeInTheDocument();
    expect(screen.getByText(ABOUT_STACK)).toBeInTheDocument();
    // The retired cabin isn't mentioned any more.
    expect(screen.queryByText(/cabin/i)).toBeNull();
    expect(screen.queryByText("Labs panel")).toBeNull();
  }, 15_000);

  it("opens each section at the top and closes from the button or Esc", async () => {
    api.getSettings.mockResolvedValue(shape({}));
    const onClose = vi.fn();
    const { container } = render(<Settings caps={DESKTOP} onClose={onClose} backTo="Chat" />);
    await openSection("Playbooks");
    const pane = container.querySelector<HTMLElement>(".settings-body")!;
    expect(screen.getByRole("heading", { level: 1, name: "Playbooks" })).toBeTruthy();
    pane.scrollTop = 400;
    await openSection("Permissions");
    expect(pane.scrollTop).toBe(0);
    expect(screen.getByRole("heading", { level: 1, name: "Permissions" })).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Back to Chat" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    await userEvent.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("shows the web app the desktop's settings but nothing to change them with", async () => {
    api.getSettings.mockResolvedValue(shape({ hasApiKey: true, approvals: "auto" }));
    render(<Settings caps={WEB} />);

    expect(await screen.findByText(REMOTE_NOTE)).toBeInTheDocument();
    // The web app sees no model or effort either.
    expect(screen.queryByText(/grok-\d/i)).toBeNull();
    expect(screen.queryByText(/effort/i)).toBeNull();
    expect(screen.getByText("/home/user/GrokHub")).toBeInTheDocument();
    expect(screen.getByText("Skip risky steps")).toBeInTheDocument();
    expect(screen.getByText("Saved on your computer.")).toBeInTheDocument();
    expect(screen.queryByLabelText("API key")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByText("Local AI panel")).toBeNull();
    expect(screen.queryByText("Web access panel")).toBeNull();
    // Defaults, Behavior, Privacy & data and Background, read-only.
    for (const head of ["Defaults", "Behavior", "Privacy & data", "Background"]) {
      expect(screen.getByRole("heading", { level: 2, name: head })).toBeInTheDocument();
    }
    expect(screen.getByText("Behavior read-only")).toBeInTheDocument();
    expect(screen.getByText("Privacy read-only")).toBeInTheDocument();
    expect(screen.getByText("Background panel")).toBeInTheDocument();
  });

  it("applies a theme at once and saves it", async () => {
    api.setTheme.mockResolvedValue(shape({ theme: "ops-dark" }));
    render(<Settings caps={DESKTOP} />);
    await openSection("Appearance");
    await userEvent.click(screen.getByRole("button", { name: "Ops Dark" }));
    expect(api.setTheme).toHaveBeenCalledWith("ops-dark");
    expect(document.documentElement.dataset.theme).toBe("ops-dark");
    expect(screen.getByRole("button", { name: "Ops Dark" })).toHaveAttribute("aria-pressed", "true");

    api.setTheme.mockResolvedValue(shape({ theme: "system" }));
    await userEvent.click(screen.getByRole("button", { name: "System" }));
    expect(document.documentElement.dataset.theme).toBeUndefined();
    expect(screen.getByRole("button", { name: "System" })).toHaveAttribute("aria-pressed", "true");
  });

  it("each theme chip previews that theme's colors", async () => {
    render(<Settings caps={DESKTOP} />);
    await openSection("Appearance");
    const swatches = ["System", "Ops Dark", "OLED Black", "Soft Charcoal", "Light"].map(
      (name) => screen.getByRole("button", { name }).querySelector(".theme-swatch")?.getAttribute("data-swatch"),
    );
    expect(swatches).toEqual(["system", "ops-dark", "oled-black", "soft-charcoal", "light"]);
  });

  it("puts the theme back when saving it fails", async () => {
    api.setTheme.mockRejectedValue("disk full");
    render(<Settings caps={DESKTOP} />);
    await openSection("Appearance");
    await userEvent.click(screen.getByRole("button", { name: "Light" }));
    expect(await screen.findByText("disk full")).toBeVisible();
    expect(document.documentElement.dataset.theme).toBeUndefined();
    expect(screen.getByRole("button", { name: "System" })).toHaveAttribute("aria-pressed", "true");
  });

  it("shows Back and Try again when initial settings load fails, and recovers on retry", async () => {
    const onClose = vi.fn();
    api.getSettings.mockRejectedValueOnce("settings file unreadable").mockResolvedValueOnce(shape({}));
    render(<Settings caps={DESKTOP} onClose={onClose} backTo="Chat" />);

    expect(await screen.findByText("settings file unreadable")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Back to Chat" }));
    expect(onClose).toHaveBeenCalledTimes(1);

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByLabelText("Let Nyx Agent control the desktop")).toBeInTheDocument();
    expect(screen.queryByText("settings file unreadable")).toBeNull();
  });

  it("submits the API key when Enter is pressed in the input", async () => {
    api.setApiKey.mockResolvedValue(shape({ hasApiKey: true }));
    render(<Settings caps={DESKTOP} />);
    await openSection("Account");

    const input = await screen.findByLabelText("API key");
    await userEvent.type(input, "sk-enterkey1234567890{Enter}");

    expect(api.setApiKey).toHaveBeenCalledWith("sk-enterkey1234567890");
    expect(await screen.findByText("A key is saved.")).toBeInTheDocument();
  });

  it("falls back to General when goTo targets a section unavailable on this device", async () => {
    render(<Settings caps={PHONE} goTo={{ section: "autoSetup", n: 1 }} />);
    expect(await screen.findByRole("heading", { level: 1, name: "General" })).toBeInTheDocument();
    expect(screen.getByText(GENERAL_EMPTY)).toBeInTheDocument();
  });

  it("RemoteSettings shows desktop version and renders a Back button when onClose is provided", async () => {
    const onClose = vi.fn();
    api.getSettings.mockResolvedValue(shape({ version: "3.10.0" }));
    render(<Settings caps={WEB} onClose={onClose} backTo="Chat" />);

    expect(await screen.findByText("3.10.0")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Back to Chat" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("surfaces errors when toggling the Grok CLI proxy fails", async () => {
    api.getSettings.mockResolvedValue(
      shape({
        signedIn: { name: "User", email: "user@example.com" },
        grokCliProxy: true,
      }),
    );
    api.setGrokCliProxy.mockRejectedValue("proxy toggle failed");
    render(<Settings caps={{ ...DESKTOP, grokSignIn: true }} />);
    await openSection("Account");

    const proxyCheckbox = await screen.findByRole("checkbox", { name: /Use my Grok subscription/i });
    await userEvent.click(proxyCheckbox);
    expect(api.setGrokCliProxy).toHaveBeenCalledWith(false);
    expect(await screen.findByText("proxy toggle failed")).toBeVisible();
  });

  it("Local AI has the refused-task retry switch, on by default, and turning it off saves", async () => {
    api.getSettings.mockResolvedValue(shape({}));
    api.setRetryRefusedLocally.mockResolvedValue(shape({ retryRefusedLocally: false }));
    render(<Settings caps={DESKTOP} />);
    await openSection("Local AI");

    const retry = await screen.findByRole("switch", { name: "Retry refused tasks on my local model" });
    expect(retry).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText("When an online model refuses, your local model does the task instead.")).toBeVisible();
    await userEvent.click(retry);
    expect(api.setRetryRefusedLocally).toHaveBeenCalledWith(false);
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: "Retry refused tasks on my local model" })).toHaveAttribute(
        "aria-checked",
        "false",
      ),
    );
  });

  it("surfaces errors when the refused-task retry switch fails to save", async () => {
    api.getSettings.mockResolvedValue(shape({ retryRefusedLocally: false }));
    api.setRetryRefusedLocally.mockRejectedValue("retry switch failed");
    render(<Settings caps={DESKTOP} />);
    await openSection("Local AI");

    const retry = await screen.findByRole("switch", { name: "Retry refused tasks on my local model" });
    expect(retry).toHaveAttribute("aria-checked", "false");
    await userEvent.click(retry);
    expect(api.setRetryRefusedLocally).toHaveBeenCalledWith(true);
    expect(await screen.findByText("retry switch failed")).toBeVisible();
  });

  it("shows Priority service tier only when an xAI API key is saved", async () => {
    const { unmount } = render(<Settings caps={DESKTOP} />);
    await openSection("Account");
    expect(await screen.findByText("No key saved yet.")).toBeInTheDocument();
    expect(screen.queryByText("Priority service tier row")).toBeNull();
    unmount();

    api.getSettings.mockResolvedValue(shape({ hasApiKey: true }));
    render(<Settings caps={DESKTOP} />);
    await openSection("Account");
    expect(await screen.findByText("A key is saved.")).toBeInTheDocument();
    expect(screen.getByText("Priority service tier row")).toBeInTheDocument();
  });

  it("shows Bot Desktop only when desktop control is on", async () => {
    const { unmount } = render(<Settings caps={DESKTOP} />);
    expect(await screen.findByLabelText("Let Nyx Agent control the desktop")).toBeInTheDocument();
    expect(screen.queryByText("Bot desktop row")).toBeNull();
    unmount();

    api.getSettings.mockResolvedValue(shape({ desktopControl: true }));
    render(<Settings caps={DESKTOP} />);
    expect(await screen.findByText("Bot desktop row")).toBeInTheDocument();
  });

  it("marks single-section categories with data-single while keeping Settings sections nav in the DOM", async () => {
    const { container } = render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    expect(container.querySelector(".settings-body")).not.toHaveAttribute("data-single");
    expect(container.querySelector(".settings-side")).not.toHaveAttribute("data-single");

    await openSection("Account");
    expect(container.querySelector(".settings-body")).toHaveAttribute("data-single", "true");
    expect(container.querySelector(".settings-side")).toHaveAttribute("data-single", "true");
    expect(sideMenu()).toBeInTheDocument();

    await openSection("Appearance");
    expect(container.querySelector(".settings-body")).toHaveAttribute("data-single", "true");
    expect(sideMenu()).toBeInTheDocument();
  });

  it("puts the section list before the page, in reading and Tab order", async () => {
    const { container } = render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    const body = container.querySelector(".settings-body")!;
    expect(Array.from(body.children, (el) => el.classList[0])).toEqual(["settings-side", "settings-pane"]);
  });

  it.each(["General", "Defaults", "Account", "Appearance", "About", "Error reports"])(
    "lays %s out as cards in the shared grid, with no page-width cap",
    async (label) => {
      const { container } = render(<Settings caps={DESKTOP} />);
      await screen.findByLabelText("Let Nyx Agent control the desktop");
      await openSection(label);
      const settings = container.querySelector<HTMLElement>(".settings")!;
      const grid = await waitFor(() => {
        const found = settings.querySelector<HTMLElement>(".settings-cards");
        expect(found?.childElementCount).toBeGreaterThan(0);
        return found!;
      });
      expect(getComputedStyle(grid).display).toBe("grid");
      expect(getComputedStyle(settings).maxWidth).not.toMatch(/px$/);
      expect(getComputedStyle(container.querySelector(".settings-head")!).maxWidth).not.toMatch(/px$/);
      // No option is left loose beside the cards.
      const loose = Array.from(settings.querySelectorAll('[role="switch"], select')).filter(
        (el) => !el.closest(".settings-cards, details"),
      );
      expect(loose).toEqual([]);
    },
  );

  it("sets title tooltips on side-nav buttons and keeps nav within its container without horizontal overflow", async () => {
    const { container } = render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");

    for (const label of ["Local AI", "Privacy & data", "Error reports"]) {
      await openSection(label);
      const side = container.querySelector<HTMLElement>(".settings-side")!;
      const nav = sideMenu();
      const buttons = Array.from(nav.querySelectorAll("button"));
      expect(buttons.length).toBeGreaterThan(1);
      for (const button of buttons) {
        expect(button).toHaveAttribute("title", button.textContent ?? "");
      }
      expect(side.scrollWidth).toBeLessThanOrEqual(side.clientWidth);
      expect(nav.scrollWidth).toBeLessThanOrEqual(nav.clientWidth);
    }

    expect(settingsCss).toMatch(/\.settings-page\.page-shell \.settings-side\s*\{[^}]*overflow-x:\s*hidden;/s);
    expect(settingsCss).toMatch(/\.settings-page\.page-shell \.settings-nav\s*\{[^}]*margin:\s*0;/s);
    expect(settingsCss).toMatch(
      /\.settings-page\.page-shell \.settings-nav button\s*\{[^}]*overflow:\s*hidden;[^}]*text-overflow:\s*ellipsis;[^}]*white-space:\s*nowrap;/s,
    );
    expect(settingsCss).toMatch(
      /\.settings-page\.page-shell \.settings-nav button\[aria-pressed="true"\]\s*\{[^}]*border-color:\s*transparent;[^}]*box-shadow:\s*inset 2px 0 0 var\(--amber\);/s,
    );
    expect(stylesCss).toMatch(/\.settings-side\s*\{[^}]*overflow-x:\s*hidden;/s);
    expect(stylesCss).toMatch(
      /\.settings-nav button\s*\{[^}]*overflow:\s*hidden;[^}]*text-overflow:\s*ellipsis;[^}]*white-space:\s*nowrap;/s,
    );
  });

  it("lands a search on the note it names, not on the first control of that note's card", async () => {
    render(<Settings caps={DESKTOP} />);
    const search = await screen.findByRole("combobox", { name: "Search settings" });
    await userEvent.type(search, "Encrypted memory{Enter}");
    await waitFor(() => expect(screen.getByText("Encrypted memory: on")).toHaveFocus());
    expect(screen.getByText("Encrypted memory: on")).toHaveClass("setting-search-hit");
    expect(screen.getByRole("button", { name: "Offline switch" })).not.toHaveFocus();
  });

  it("lands a search on the card, not on a loading note that will go away", async () => {
    render(<Settings caps={DESKTOP} />);
    const search = await screen.findByRole("combobox", { name: "Search settings" });
    await userEvent.type(search, "Self-improvement{Enter}");
    await waitFor(() => expect(screen.getByRole("region", { name: "Housekeeping" })).toHaveFocus());
    expect(screen.getByRole("region", { name: "Housekeeping" })).toHaveClass("setting-search-hit");
    expect(screen.getByText("Loading self-improvement…")).not.toHaveClass("setting-search-hit");
  });

  it("clears settings search on Escape without closing Settings and shows empty state when unmatched", async () => {
    const onClose = vi.fn();
    render(<Settings caps={DESKTOP} onClose={onClose} backTo="Chat" />);
    const search = await screen.findByRole("combobox", { name: "Search settings" });

    await userEvent.type(search, "zzzzunknown");
    expect(screen.getByText(/No settings match/)).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(search).toHaveValue("");
    expect(screen.queryByText(/No settings match/)).toBeNull();

    await userEvent.type(search, "zzzzunknown");
    await userEvent.keyboard("{Escape}");
    expect(onClose).not.toHaveBeenCalled();
    expect(search).toHaveValue("");

    await userEvent.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("ignores Escape while Settings stays mounted but hidden", async () => {
    const onClose = vi.fn();
    const { rerender } = render(
      <Settings caps={DESKTOP} shown={false} onClose={onClose} backTo="Chat" />,
    );
    await userEvent.keyboard("{Escape}");
    expect(onClose).not.toHaveBeenCalled();

    rerender(<Settings caps={DESKTOP} shown onClose={onClose} backTo="Chat" />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await userEvent.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("reloads settings when shown flips from false to true", async () => {
    api.getSettings.mockResolvedValue(shape({ version: "3.1.0" }));
    const { rerender } = render(<Settings caps={DESKTOP} shown />);
    await openSection("About");
    expect(await screen.findByText("Version 3.1.0")).toBeInTheDocument();

    api.getSettings.mockResolvedValue(shape({ version: "3.2.0" }));
    rerender(<Settings caps={DESKTOP} shown={false} />);
    rerender(<Settings caps={DESKTOP} shown />);
    expect(await screen.findByText("Version 3.2.0")).toBeInTheDocument();
    expect(screen.queryByText("Version 3.1.0")).toBeNull();
  });

  it("places Action backups visibly under Help & updates (About) and preserves the 21 settings section keys", async () => {
    const { SECTION_LABELS } = await import("./sections");
    expect(Object.keys(SECTION_LABELS)).toEqual([
      "general",
      "account",
      "defaults",
      "behavior",
      "appearance",
      "personality",
      "playbooks",
      "permissions",
      "privacy",
      "background",
      "autoSetup",
      "pcHelpers",
      "slicerEngines",
      "code",
      "pulse",
      "localAi",
      "aiModels",
      "webAccess",
      "labs",
      "errorReports",
      "about",
    ]);

    render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("About");
    expect(screen.getByText("Action backups panel")).toBeInTheDocument();
  });

  it("shows Slicer engines only where Print Lab runs on this computer", async () => {
    const { sections } = await import("./sections");
    expect(sections(DESKTOP)).not.toContain("slicerEngines");
    expect(sections({ ...DESKTOP, printLab: true, remote: true })).not.toContain("slicerEngines");

    render(<Settings caps={{ ...DESKTOP, printLab: true }} />);
    await openSection("Slicer engines");
    expect(screen.getByText("Slicer engines panel")).toBeInTheDocument();
  });

  it("shows a named toast via the existing toast stack when saving Settings switches", async () => {
    const onToast = vi.fn();
    api.setRetryRefusedLocally.mockResolvedValueOnce(shape({ retryRefusedLocally: false }));
    render(<Settings caps={DESKTOP} onToast={onToast} />);
    await openSection("Local AI");

    await userEvent.click(await screen.findByRole("switch", { name: "Retry refused tasks on my local model" }));
    expect(onToast).toHaveBeenCalledWith("success", "Refused-task retry saved", undefined, "Settings");
  });

  it("hides Code and Workflows in fresh state and reveals them via toggle, Code project, or project chat opened", async () => {
    const fresh = render(<Settings caps={DESKTOP} />);
    const devToggle = await screen.findByRole("switch", { name: "Show developer settings" });
    expect(devToggle).toHaveAttribute("aria-checked", "false");
    expect(within(sideMenu()).queryByRole("button", { name: "Code" })).toBeNull();

    await openSection("Playbooks");
    expect(screen.getByText("Playbooks panel")).toBeInTheDocument();
    expect(screen.queryByText("Workflows panel")).toBeNull();

    await openSection("General");
    await userEvent.click(screen.getByRole("switch", { name: "Show developer settings" }));
    expect(screen.getByRole("switch", { name: "Show developer settings" })).toHaveAttribute("aria-checked", "true");
    expect(within(sideMenu()).getByRole("button", { name: "Code" })).toBeInTheDocument();

    await openSection("Playbooks");
    expect(screen.getByText("Workflows panel")).toBeInTheDocument();
    await openSection("Code");
    expect(screen.getByText("Code panel")).toBeInTheDocument();

    await openSection("General");
    await userEvent.click(screen.getByRole("switch", { name: "Show developer settings" }));
    expect(within(sideMenu()).queryByRole("button", { name: "Code" })).toBeNull();
    fresh.unmount();

    resetDeveloperSettingsFlags();
    api.codeProjects.mockResolvedValueOnce({
      bound: "/home/user/repo",
      projects: [{ id: "p1", name: "repo", path: "/home/user/repo", current: true, missing: false }],
    });
    const withProject = render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await waitFor(() => expect(within(sideMenu()).getByRole("button", { name: "Code" })).toBeInTheDocument());
    await openSection("Playbooks");
    expect(screen.getByText("Workflows panel")).toBeInTheDocument();
    withProject.unmount();

    resetDeveloperSettingsFlags();
    markCodeTabOpened();
    render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    expect(within(sideMenu()).getByRole("button", { name: "Code" })).toBeInTheDocument();
    await openSection("Playbooks");
    expect(screen.getByText("Workflows panel")).toBeInTheDocument();
  });

  it("flattens nested Local AI library card chrome and defines reduced-motion rules in Settings.css", () => {
    expect(settingsCss).toMatch(/\.local-ai \.local-library\s*\{[^}]*border:\s*0;[^}]*background:\s*transparent;/s);
    expect(settingsCss).toMatch(/@media\s*\(prefers-reduced-motion:\s*reduce\)/);
    expect(settingsCss).toMatch(/:root\[data-reduce-motion="true"\]/);
  });

  it("jumps from Error reports Open Diagnostics shortcut to Labs when plugins capability is enabled", async () => {
    api.getSettings.mockResolvedValue(shape({}));
    render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Error reports");
    expect(screen.getByText("Error reports panel")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Open Diagnostics" }));
    expect(screen.getByText("Labs panel")).toBeInTheDocument();
    expect(screen.queryByText("Error reports panel")).toBeNull();
  });

  it("jumps from Privacy Set up Local AI link to Local AI when localAi capability is enabled", async () => {
    api.getSettings.mockResolvedValue(shape({}));
    const { unmount } = render(<Settings caps={DESKTOP} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Privacy & data");
    expect(screen.getByText("Privacy panel")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(screen.getByText("Local AI panel")).toBeInTheDocument();
    expect(screen.queryByText("Privacy panel")).toBeNull();
    unmount();

    render(<Settings caps={{ ...DESKTOP, localAi: false }} />);
    await screen.findByLabelText("Let Nyx Agent control the desktop");
    await openSection("Privacy & data");
    expect(screen.queryByRole("button", { name: "Set up Local AI" })).toBeNull();
  });
});
