import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BehaviorPage, Capabilities, CodeProjects, PrivacyPage, Settings as Shape } from "../../api";
import { resetDeveloperSettingsFlags } from "../fleet/detectedTools";
import { Palette, paletteRows } from "../../Palette";
import { Settings } from "../../Settings";
import { searchSettings } from "./settingsSearchIndex";

const api = vi.hoisted(() => ({
  getSettings: vi.fn<() => Promise<Shape>>(),
  codeProjects: vi.fn<() => Promise<CodeProjects>>(),
  getHaltKeys: vi.fn(() => Promise.resolve({ global: true })),
  getAutostart: vi.fn(() => Promise.resolve(false)),
  getBehavior: vi.fn<() => Promise<BehaviorPage>>(),
  saveBehavior: vi.fn(),
  getPrivacy: vi.fn<() => Promise<PrivacyPage>>(),
  setOfflineOnly: vi.fn(),
  openDataFolder: vi.fn(),
  openFilesFolder: vi.fn(),
  changeFilesFolder: vi.fn(),
  getLibrary: vi.fn(() => Promise.resolve({ steamFound: false, games: [] })),
  getBattlenet: vi.fn(() => Promise.resolve({ found: false, games: [] })),
  decisionInbox: vi.fn(() => Promise.resolve([])),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
  getCustomChips: vi.fn(() => Promise.resolve([])),
  setCustomChips: vi.fn((chips: unknown) => Promise.resolve(chips)),
  reportError: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../api", () => api);
vi.mock("../../ScreenshotExplain", () => ({ ScreenshotExplain: () => null }));
vi.mock("../../GameCompanionSetting", () => ({ GameCompanionSetting: () => null }));
vi.mock("../../GameWatch", () => ({ GameWatch: () => null }));
vi.mock("../../LivingWall", () => ({ LivingWall: () => null }));
vi.mock("../../MemoryRetention", () => ({ MemoryRetention: () => null }));
vi.mock("../../ChatArchive", () => ({ ChatArchive: () => null }));
vi.mock("../../WorkboardTidy", () => ({ WorkboardTidy: () => null }));
vi.mock("../../SelfImprove", () => ({ SelfImprove: () => null }));
vi.mock("../../ChangeRows", () => ({ ChangeRows: () => null }));
vi.mock("../../features/backups/BackupsPanel", () => ({ BackupsPanel: () => null }));
vi.mock("../../Storage", () => ({ Storage: () => null }));
vi.mock("../../Learned", () => ({ Learned: () => null }));
vi.mock("../../features/pulse-weather/PulseWeather", () => ({ PulseWeather: () => null }));

const DESKTOP: Capabilities = {
  desktopControl: true,
  pulse: true,
  localAi: true,
  tray: true,
  webAccess: true,
  plugins: true,
  library: true,
  autoSetup: true,
  autostart: true,
  summonHotkey: true,
  notifications: true,
};

function settingsShape(): Shape {
  return {
    desktopControl: false,
    closeToTray: true,
    workspace: "ws",
    workspacePath: "/home/user/work",
    approvals: "always",
    alwaysCollapseThoughts: false,
    showThinking: false,
    hasApiKey: false,
    theme: "ops-dark",
    summonHotkey: true,
    notifications: true,
    grokCliProxy: false,
    grokCliProxyPaused: false,
    retryRefusedLocally: true,
    dockPanels: false,
    dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
    version: "0.0.0-test",
  };
}

function behaviorShape(): BehaviorPage {
  return {
    closeToTray: true,
    behavior: {
      suggestions: true,
      lane: "coding",
      autocomplete: false,
      composerGlow: false,
      sendReplyChips: false,
      quietStart: "22:00",
      quietEnd: "07:00",
    },
  };
}

function privacyShape(): PrivacyPage {
  return {
    offlineOnly: false,
    localReady: true,
    sent: "Nothing left this computer this week.",
    hosts: [],
    filesFolder: "/home/user/NyxAgent",
    dataFolder: "/home/user/.nyx-agent",
    canOpenFolder: false,
    encrypted: true,
    encryptedNote: "Sealed in keyring.",
  };
}

describe("Settings search & jump", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    resetDeveloperSettingsFlags();
    api.codeProjects.mockResolvedValue({ bound: "/home/user/GrokHub", projects: [] });
    api.getSettings.mockResolvedValue(settingsShape());
    api.getBehavior.mockResolvedValue(behaviorShape());
    api.getPrivacy.mockResolvedValue(privacyShape());
  });

  it("indexes section names, toggle labels, and help text with match-sorter", () => {
    const byHelp = searchSettings(DESKTOP, "System keyring");
    expect(byHelp[0]?.id).toBe("privacy-encrypted-memory");

    const byTray = searchSettings(DESKTOP, "tray");
    expect(byTray[0]?.id).toBe("behavior-close-to-tray");

    const byQuiet = searchSettings(DESKTOP, "quiet hours");
    expect(byQuiet[0]?.id).toBe("behavior-quiet-hours");

    const byOffline = searchSettings(DESKTOP, "offline");
    expect(byOffline[0]?.id).toBe("privacy-offline-only");

    const byTidy = searchSettings(DESKTOP, "tidy");
    expect(byTidy[0]?.id).toBe("behavior-keep-tidy");

    const byBackups = searchSettings(DESKTOP, "backups");
    expect(byBackups[0]?.id).toBe("about-action-backups");
  });

  it('jumps to the Close to tray toggle row for "tray" and highlights it', async () => {
    const { container } = render(<Settings caps={DESKTOP} />);
    const search = await screen.findByRole("combobox", { name: "Search settings" });

    await userEvent.type(search, "tray");
    expect(screen.getByRole("option", { name: /Closing the window keeps/ })).toBeInTheDocument();
    await userEvent.keyboard("{Enter}");

    const heading = await screen.findByRole("heading", { level: 1, name: "Behavior" });
    expect(heading).toBeInTheDocument();
    const trayText = await screen.findByText(/Closing the window keeps .* in the tray/);
    const hitRow = trayText.closest("label.toggle-row");
    expect(hitRow).not.toBeNull();
    await waitFor(() => {
      expect(hitRow).toHaveClass("setting-search-hit");
      expect(hitRow).toHaveAttribute("data-search-hit", "true");
      expect(hitRow?.querySelector('button[role="switch"]')).toHaveFocus();
      expect(container.querySelectorAll(".setting-search-hit")).toHaveLength(1);
    });
  });

  it('jumps to the Quiet hours form row for "quiet hours" and highlights it', async () => {
    render(<Settings caps={DESKTOP} />);
    const search = await screen.findByRole("combobox", { name: "Search settings" });

    await userEvent.type(search, "quiet hours");
    expect(screen.getByRole("option", { name: /Quiet hours/ })).toBeInTheDocument();
    await userEvent.keyboard("{Enter}");

    expect(await screen.findByRole("heading", { level: 1, name: "Behavior" })).toBeInTheDocument();
    const startInput = await screen.findByLabelText("Quiet hours start");
    const hitForm = startInput.closest("form");
    expect(hitForm).not.toBeNull();
    await waitFor(() => {
      expect(hitForm).toHaveClass("setting-search-hit");
      expect(hitForm).toHaveAttribute("data-search-hit", "true");
      expect(startInput).toHaveFocus();
    });
  });

  it('jumps to the Offline only toggle row for "offline" and highlights it', async () => {
    render(<Settings caps={DESKTOP} />);
    const search = await screen.findByRole("combobox", { name: "Search settings" });

    await userEvent.type(search, "offline");
    expect(screen.getByRole("option", { name: /Offline only/ })).toBeInTheDocument();
    await userEvent.keyboard("{Enter}");

    expect(await screen.findByRole("heading", { level: 1, name: "Privacy & data" })).toBeInTheDocument();
    const offlineText = await screen.findByText("Offline only");
    const hitRow = offlineText.closest("label.toggle-row");
    expect(hitRow).not.toBeNull();
    await waitFor(() => {
      expect(hitRow).toHaveClass("setting-search-hit");
      expect(hitRow).toHaveAttribute("data-search-hit", "true");
      expect(hitRow?.querySelector('button[role="switch"]')).toHaveFocus();
    });
  });

  it("feeds the same index to the command palette and jumps directly to the row on pick", async () => {
    const offlineRows = paletteRows(DESKTOP, "offline");
    expect(offlineRows[0]).toEqual({
      label: "Settings: Privacy & data",
      action: { kind: "settings", section: "privacy", targetText: "Offline only" },
    });

    const onPick = vi.fn();
    render(<Palette caps={DESKTOP} onPick={onPick} onClose={vi.fn()} />);
    await userEvent.keyboard("quiet hours");
    const option = await screen.findByRole("option", { name: "Settings: Behavior" });
    expect(option).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{Enter}");
    expect(onPick).toHaveBeenCalledWith({
      kind: "settings",
      section: "behavior",
      targetText: "Quiet hours start",
    });
  });

  it("excludes Code settings and Workflows from search until developer settings are shown", () => {
    const withCode: Capabilities = { ...DESKTOP, code: true };
    expect(searchSettings(withCode, "board watcher").map((e) => e.id)).not.toContain("code-board-watch");
    expect(searchSettings(withCode, "workflows").map((e) => e.id)).not.toContain("playbooks-workflows");
    expect(searchSettings(withCode, "developer")[0]?.id).toBe("general-show-developer");

    expect(searchSettings(withCode, "board watcher", { showDeveloper: true }).map((e) => e.id)).toContain("code-board-watch");
    expect(searchSettings(withCode, "workflows", { showDeveloper: true }).map((e) => e.id)).toContain(
      "playbooks-workflows",
    );
  });

  it("finds Forget learned patterns in Privacy & data search", () => {
    const hits = searchSettings(DESKTOP, "forget learned patterns");
    expect(hits[0]?.id).toBe("privacy-forget-learned-patterns");
    expect(hits[0]?.section).toBe("privacy");
    expect(hits[0]?.label).toBe("Forget learned patterns");
  });
});
