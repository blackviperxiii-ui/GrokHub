import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Companions,
  Devices as Shape,
  FleetLink,
  FleetServiceView,
  HubJoin,
  RemoteFleetView,
  Share,
  SyncRecoveryStatus,
  SyncCategoryRow,
} from "./api";
import type { SyncCategoryKey, SyncSettings } from "./features/sync/syncApi";

const api = vi.hoisted(() => ({
  getDevices: vi.fn<() => Promise<Shape>>(),
  forgetAllDevices: vi.fn<() => Promise<Shape>>(),
  forgetDevice: vi.fn<(id: string) => Promise<Shape>>(),
  getShare: vi.fn<() => Promise<Share>>(),
  startShare: vi.fn<() => Promise<Share>>(),
  stopShare: vi.fn<() => Promise<Share>>(),
  newShareCode: vi.fn<() => Promise<Share>>(),
  unpairSharePeer: vi.fn<(peerId: string) => Promise<Share>>(),
  nearbyShares: vi.fn<() => Promise<{ name: string; address: string }[]>>(),
  shareCopyText: (address: string, code: string) => `${address} ${code}`,
  getHubJoin: vi.fn<() => Promise<HubJoin>>(),
  joinHub: vi.fn<(address: string, code: string) => Promise<HubJoin>>(),
  leaveHub: vi.fn<() => Promise<HubJoin>>(),
  getFleetLinks: vi.fn<() => Promise<FleetLink[]>>(),
  getSyncRecoveryStatus: vi.fn<() => Promise<SyncRecoveryStatus>>(() =>
    Promise.resolve({ phase: "healthy", records: [], rebuildFailures: 0, outboundPaused: false }),
  ),
  syncFleetPeer: vi.fn<(hubId: string) => Promise<FleetLink[]>>(),
  unpairFleetPeer: vi.fn<(hubId: string) => Promise<FleetLink[]>>(),
  getFleetService: vi.fn<() => Promise<FleetServiceView>>(),
  setFleetService: vi.fn<(on: boolean) => Promise<FleetServiceView>>(),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
  getSyncPersonalLocations: vi.fn<() => Promise<boolean>>(),
  setSyncPersonalLocations: vi.fn<(on: boolean) => Promise<boolean>>(),
  getRemoteFleetStatus: vi.fn<() => Promise<RemoteFleetView | null>>(() => Promise.resolve(null)),
  setAwayFromHome: vi.fn<(on: boolean) => Promise<RemoteFleetView>>(),
  setCloudflareTunnel: vi.fn<(enabled: boolean, hostname: string | null) => Promise<RemoteFleetView>>(),
  openUrl: vi.fn<(url: string) => Promise<void>>(() => Promise.resolve()),
  getCompanions: vi.fn<() => Promise<Companions>>(),
  startCompanions: vi.fn<() => Promise<Companions>>(),
  stopCompanions: vi.fn<() => Promise<Companions>>(),
  newCompanionCode: vi.fn<() => Promise<Companions>>(),
  approveCompanion: vi.fn<(id: string, allowed: string[]) => Promise<Companions>>(),
  setCompanionAllowed: vi.fn<(id: string, allowed: string[]) => Promise<Companions>>(),
  removeCompanion: vi.fn<(id: string) => Promise<Companions>>(),
  getSyncCategories: vi.fn<() => Promise<SyncCategoryRow[]>>(),
  setSyncCategory: vi.fn<(id: SyncCategoryRow["id"], enabled: boolean) => Promise<SyncCategoryRow[]>>(),
}));

vi.mock("./api", () => api);

const syncApi = vi.hoisted(() => {
  const defaults: SyncSettings = {
    pausedPeers: [],
    categories: {
      chats: true,
      attachments: true,
      memory: true,
      skills: true,
      preferences: true,
      workboard: true,
      notifications: true,
      printLab: true,
      learning: false,
      routines: false,
      savedLocations: false,
    },
    attachmentMaxMb: 8,
    autoDownloadAttachments: true,
  };
  return {
    defaults,
    getSyncStatus: vi.fn(async () => null),
    subscribeSyncStatus: vi.fn(async () => () => {}),
    syncAllFleetPeers: vi.fn(async () => null),
    setFleetPeerPaused: vi.fn(async () => null),
    getSyncSettings: vi.fn<() => Promise<SyncSettings>>(async () => defaults),
    setSyncCategory: vi.fn<(key: SyncCategoryKey, on: boolean) => Promise<SyncSettings>>(
      async (key, on) => ({
        ...defaults,
        categories: { ...defaults.categories, [key]: on },
      }),
    ),
    setSyncAttachmentMaxMb: vi.fn<(mb: number) => Promise<SyncSettings>>(async (mb) => ({
      ...defaults,
      attachmentMaxMb: mb,
    })),
    setSyncAutoDownloadAttachments: vi.fn<(on: boolean) => Promise<SyncSettings>>(async (on) => ({
      ...defaults,
      autoDownloadAttachments: on,
    })),
    getSyncActivity: vi.fn(async () => ({ entries: [], total: 0, hasMore: false })),
    clearSyncActivity: vi.fn(async () => undefined),
    getSyncConflicts: vi.fn(async () => []),
    resolveSyncConflict: vi.fn(async () => []),
    getShareQr: vi.fn(async () => null),
    parsePairQr: vi.fn(async () => null),
    startVerifiedJoin: vi.fn(async () => null),
    confirmVerifiedJoin: vi.fn(async () => null),
    pollVerifiedJoin: vi.fn(async () => null),
    getSharePendingPair: vi.fn(async () => null),
    confirmSharePair: vi.fn(async () => null),
  };
});

vi.mock("./features/sync/syncApi", async (orig) => {
  const actual = await orig<typeof import("./features/sync/syncApi")>();
  return { ...actual, ...syncApi };
});

import {
  ago,
  browserLine,
  COMPANION_REFRESH_MS,
  companionLine,
  COMPANIONS_OFF,
  pairCommand,
  Devices,
  JOIN_OFF,
  joinLine,
  NONE_PAIRED,
  OFF_NOTE,
  PAIR_STEP,
  CODE_GONE,
  PAIRED_NOTE,
  COPY_FAILED,
  COPY_INVITE,
  COPY_INVITE_LABEL,
  COPIED_SHARE,
  LOAD_FAILED,
  TRY_AGAIN,
  NEARBY_EMPTY,
  OTHER_NETWORKS,
  REFRESH_MS,
  RUN_NOTE,
  SHARE_OFF,
  SIGNED_OUT,
} from "./Devices";
import { shareCopyText } from "./api";

const MINUTE = 60_000;
const NOW = Date.now();
const ON: Shape = {
  computer: "desk-1",
  on: true,
  lan: "https://192.168.1.20:4620",
  browsers: [
    { name: "Firefox on Android", firstSeen: NOW - 30 * MINUTE, lastCall: NOW, chats: 2 },
    { name: "Safari on iPhone", firstSeen: NOW - 3 * 60 * MINUTE, lastCall: NOW - 5 * MINUTE, chats: 1 },
  ],
};
const SHARE_OFF_VIEW: Share = {
  on: false,
  port: 18766,
  code: "",
  address: "",
  otherNetworks: [],
  pairedSinceCode: false,
  peers: [],
};
const SHARE_ON_VIEW: Share = {
  on: true,
  port: 18766,
  code: "K7M2QX",
  address: "https://192.168.1.20:18766",
  otherNetworks: [],
  pairedSinceCode: false,
  peers: [],
};
const SIGNED_OUT_VIEW: Shape = { ...ON, browsers: [] };
const OFF: Shape = { computer: "desk-1", on: false, lan: "", browsers: [] };

const NOT_JOINED: HubJoin = { joined: null, lastSentAt: null, lastError: null };
const JOINED: HubJoin = {
  joined: { address: "192.168.1.20:18766", hubId: "d-desk", hubName: "Desk", joinedAt: NOW },
  lastSentAt: NOW - 2 * MINUTE,
  lastError: null,
};

const SYNC_CATEGORIES: SyncCategoryRow[] = [
  { id: "workboard", enabled: true, optIn: false, label: "Workboard & Open Loops", note: "" },
  { id: "chatOrg", enabled: true, optIn: false, label: "Chat pins & folders", note: "" },
  { id: "notices", enabled: true, optIn: false, label: "Notification read state", note: "" },
  { id: "printLab", enabled: true, optIn: false, label: "Print Lab filament & calibration", note: "" },
  {
    id: "learning",
    enabled: false,
    optIn: true,
    label: "Adaptive Learning",
    note: "Shares portable preferences and habits across paired computers. Sensitive, health, and location details stay on this computer.",
  },
  {
    id: "routines",
    enabled: false,
    optIn: true,
    label: "Routines & automations",
    note: "Shares portable definitions. Each routine runs only on its owner device.",
  },
];

const COMPANIONS_OFF_VIEW: Companions = { on: false, port: 18767, code: "", address: "", companions: [] };
const COMPANIONS_ON: Companions = { on: true, port: 18767, code: "ABC-123", address: "192.168.1.20", companions: [] };
const PIXEL_PENDING: Companions["companions"][number] = {
  id: "pixel",
  name: "Pixel",
  platform: "android",
  approved: false,
  offers: ["camera", "sms"],
  allowed: [],
  online: true,
  pairedAt: NOW - 5 * MINUTE,
};
const PIXEL_YES = { ...PIXEL_PENDING, approved: true, allowed: ["camera"] };

describe("companions", () => {
  it("says the command to pair and each companion's state", () => {
    expect(pairCommand(COMPANIONS_ON)).toBe("nyx-agent node pair 192.168.1.20 ABC-123");
    expect(pairCommand({ ...COMPANIONS_ON, address: "" })).toBe(
      "nyx-agent node pair <this computer's address> ABC-123",
    );
    expect(companionLine(PIXEL_PENDING, NOW)).toBe("Android · Waiting for your yes · Paired 5 min ago");
    expect(companionLine(PIXEL_YES, NOW)).toBe("Android · Online · Paired 5 min ago");
    expect(companionLine({ ...PIXEL_YES, online: false, platform: "plan9" }, NOW)).toBe(
      "Other device · Offline · Paired 5 min ago",
    );
  });
});

describe("joinLine", () => {
  it("names the computer, its address and how the last send went", () => {
    expect(joinLine(NOT_JOINED, NOW)).toBe(JOIN_OFF);
    expect(joinLine(JOINED, NOW)).toBe("Paired with Desk (192.168.1.20:18766). Fleet card sent 2 min ago.");
    expect(joinLine({ ...JOINED, lastSentAt: null }, NOW)).toBe("Paired with Desk (192.168.1.20:18766).");
    expect(joinLine({ ...JOINED, lastError: "Desk isn't sharing right now." }, NOW)).toBe(
      "Paired with Desk (192.168.1.20:18766). Desk isn't sharing right now.",
    );
  });
});

describe("ago", () => {
  it("says how long ago in minutes, hours or days", () => {
    expect(ago(NOW, NOW)).toBe("just now");
    expect(ago(NOW + 5_000, NOW)).toBe("just now");
    expect(ago(NOW - 59_999, NOW)).toBe("just now");
    expect(ago(NOW - 5 * MINUTE, NOW)).toBe("5 min ago");
    expect(ago(NOW - 125 * MINUTE, NOW)).toBe("2 h ago");
    expect(ago(NOW - 24 * 60 * MINUTE, NOW)).toBe("1 day ago");
    expect(ago(NOW - 3 * 24 * 60 * MINUTE, NOW)).toBe("3 days ago");
  });

  it("puts a browser's pairing, last use and chats on one line", () => {
    expect(browserLine(ON.browsers[1], NOW)).toBe("Paired 3 h ago · Last used 5 min ago · 1 chat");
  });
});

describe("Devices", () => {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
    Object.defineProperty(document, "hidden", { configurable: true, get: () => false });
  });

  beforeEach(() => {
    api.getDevices.mockReset();
    api.forgetAllDevices.mockReset();
    api.forgetDevice.mockReset();
    api.getShare.mockReset();
    api.startShare.mockReset();
    api.stopShare.mockReset();
    api.newShareCode.mockReset();
    api.unpairSharePeer.mockReset();
    api.nearbyShares.mockReset();
    api.getShare.mockResolvedValue(SHARE_OFF_VIEW);
    api.nearbyShares.mockResolvedValue([]);
    api.getHubJoin.mockReset();
    api.joinHub.mockReset();
    api.leaveHub.mockReset();
    api.getHubJoin.mockResolvedValue(NOT_JOINED);
    api.getFleetLinks.mockReset();
    api.getSyncRecoveryStatus.mockReset();
    api.syncFleetPeer.mockReset();
    api.unpairFleetPeer.mockReset();
    api.getFleetService.mockReset();
    api.setFleetService.mockReset();
    api.onSyncApplied.mockReset();
    api.getFleetLinks.mockResolvedValue([]);
    api.getSyncRecoveryStatus.mockResolvedValue({
      phase: "healthy",
      records: [],
      rebuildFailures: 0,
      outboundPaused: false,
    });
    api.onSyncApplied.mockResolvedValue(() => {});
    api.getFleetService.mockResolvedValue({ serviceInstalled: false, closeToTray: true });
    api.onSyncApplied.mockReset();
    api.onSyncApplied.mockResolvedValue(() => {});
    api.getSyncPersonalLocations.mockReset();
    api.getSyncPersonalLocations.mockResolvedValue(false);
    api.setSyncPersonalLocations.mockReset();
    api.setSyncPersonalLocations.mockImplementation(async (on) => on);
    for (const fn of [
      api.getCompanions,
      api.startCompanions,
      api.stopCompanions,
      api.newCompanionCode,
      api.approveCompanion,
      api.setCompanionAllowed,
      api.removeCompanion,
    ])
      fn.mockReset();
    api.getCompanions.mockResolvedValue(COMPANIONS_OFF_VIEW);
    api.getRemoteFleetStatus.mockReset();
    api.getRemoteFleetStatus.mockResolvedValue(null);
    api.setAwayFromHome.mockReset();
    api.setCloudflareTunnel.mockReset();
    api.getSyncCategories.mockReset();
    api.setSyncCategory.mockReset();
    api.getSyncCategories.mockResolvedValue(SYNC_CATEGORIES);
    api.getSyncPersonalLocations.mockReset();
    api.setSyncPersonalLocations.mockReset();
    api.getSyncPersonalLocations.mockResolvedValue(false);
    api.setSyncPersonalLocations.mockImplementation(async (on) => on);
  });

  it("shows Share and Join first and keeps Companions and Run a task behind closed More until expanded", async () => {
    api.getDevices.mockResolvedValue(OFF);
    render(<Devices onOpenWebAccess={() => {}} onRun={vi.fn()} />);

    const shareSection = await screen.findByRole("region", { name: "Share with another computer" });
    const joinSection = screen.getByRole("region", { name: "Join another computer" });
    const [syncSection] = screen.getAllByRole("region", { name: "What syncs" });
    const moreDetails = screen.getByLabelText("Background service details");

    expect(shareSection.compareDocumentPosition(joinSection) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(joinSection.compareDocumentPosition(syncSection) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(syncSection.compareDocumentPosition(moreDetails) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // Pairing guidance must describe the data sync, not just Fleet telemetry.
    expect(joinSection).toHaveTextContent("sync both ways");
    expect(joinSection).toHaveTextContent("memory, verified skills, supported settings, chats and eligible attachments");
    expect(joinSection).toHaveTextContent("API keys and pairing secrets are not synced.");
    expect(moreDetails).not.toHaveAttribute("open");
    expect(screen.getByRole("generic", { name: "Companions" })).not.toBeVisible();
    expect(screen.getByLabelText("Task for this PC")).not.toBeVisible();

    await userEvent.click(within(moreDetails).getByText("Background service details"));
    expect(moreDetails).toHaveAttribute("open");
    expect(screen.getByRole("generic", { name: "Companions" })).toBeVisible();
    expect(screen.getByLabelText("Task for this PC")).toBeVisible();
  });

  it("loads sync categories off by default for learning and routines, and toggles without confirm", async () => {
    api.getDevices.mockResolvedValue(OFF);
    syncApi.getSyncSettings.mockResolvedValue(syncApi.defaults);
    syncApi.setSyncCategory.mockImplementation(async (key, on) => ({
      ...syncApi.defaults,
      categories: { ...syncApi.defaults.categories, [key]: on },
    }));
    const user = userEvent.setup();
    render(<Devices onOpenWebAccess={() => {}} />);
    const syncCard = await screen.findByRole("group", { name: "Sync categories" });
    const learning = within(syncCard).getByRole("switch", { name: "Sync Learning" });
    const routines = within(syncCard).getByRole("switch", { name: "Sync Routines" });
    expect(learning).toHaveAttribute("aria-checked", "false");
    expect(routines).toHaveAttribute("aria-checked", "false");
    await user.click(learning);
    expect(syncApi.setSyncCategory).toHaveBeenCalledWith("learning", true);
    expect(screen.queryByRole("button", { name: "Confirm" })).toBeNull();
  });

  it("starts companions and shows the code and the command to type on the companion", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.startCompanions.mockResolvedValue(COMPANIONS_ON);
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));
    const card = await screen.findByRole("generic", { name: "Companions" });
    expect(await within(card).findByText(COMPANIONS_OFF)).toBeInTheDocument();
    await userEvent.click(within(card).getByRole("button", { name: "Start companions" }));
    expect(api.startCompanions).toHaveBeenCalledTimes(1);
    expect(within(card).getByLabelText("Companion pairing code")).toHaveTextContent("ABC-123");
    expect(within(card).getByText("nyx-agent node pair 192.168.1.20 ABC-123")).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: "Stop companions" })).toBeEnabled();
  });

  it("describes pairing another computer", async () => {
    api.getDevices.mockResolvedValue(OFF);
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));
    const section = screen.getByRole("region", { name: "Companions section" });
    const card = within(section).getByRole("generic", { name: "Companions" });
    expect(await within(card).findByText("Off. Start companions to pair another computer.")).toBeInTheDocument();
    expect(section).toHaveTextContent("A companion is another computer that lends this app what it has");
    expect(section).not.toHaveTextContent(/phone|location|text messages/i);
  });

  it("switches the pairing command to the other computer's system", async () => {
    const agent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)");
    api.getDevices.mockResolvedValue(OFF);
    api.getCompanions.mockResolvedValue(COMPANIONS_ON);
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));
    const card = within(await screen.findByRole("generic", { name: "Companions" }));
    expect(
      await card.findByText('"/Applications/Nyx Agent.app/Contents/MacOS/nyx-agent" node pair 192.168.1.20 ABC-123'),
    ).toBeInTheDocument();
    agent.mockRestore();
    await userEvent.click(card.getByRole("button", { name: "Windows" }));
    expect(card.getByRole("button", { name: "Windows" })).toHaveAttribute("aria-pressed", "true");
    expect(card.getByText('& "$env:LOCALAPPDATA\\Nyx Agent\\nyx-hub.exe" node pair 192.168.1.20 ABC-123')).toBeInTheDocument();
    await userEvent.click(card.getByRole("button", { name: "Linux" }));
    expect(card.getByText("nyx-agent node pair 192.168.1.20 ABC-123")).toBeInTheDocument();
  });

  it("suggests what a computer can lend when it offers nothing", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getCompanions.mockResolvedValue({
      ...COMPANIONS_ON,
      code: "",
      companions: [{ ...PIXEL_PENDING, id: "box", name: "Box", platform: "linux", offers: [] }],
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));
    const row = await screen.findByRole("listitem", { name: "Box" });
    expect(
      within(row).getByText("It offers nothing yet. On the companion, run nyx-agent node offer screen,skills (or what it should lend)."),
    ).toBeInTheDocument();
  });

  it("allows only what is ticked for a waiting companion, then removes it", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getCompanions.mockResolvedValue({
      ...COMPANIONS_ON,
      code: "",
      companions: [PIXEL_PENDING, { ...PIXEL_PENDING, id: "box", name: "Box", offers: [] }],
    });
    api.approveCompanion.mockResolvedValue({ ...COMPANIONS_ON, code: "", companions: [PIXEL_YES] });
    api.removeCompanion.mockResolvedValue({ ...COMPANIONS_ON, code: "", companions: [] });
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));
    const row = await screen.findByRole("listitem", { name: "Pixel" });
    expect(within(row).getByText("Android · Waiting for your yes · Paired 5 min ago")).toBeInTheDocument();
    expect(within(screen.getByRole("listitem", { name: "Box" })).getByText("It offers nothing yet. On the companion, run nyx-hub node offer camera,location (or what it should lend).")).toBeInTheDocument();
    const camera = within(row).getByRole("checkbox", { name: "Camera" });
    expect(camera).not.toBeChecked();
    expect(within(row).getByRole("checkbox", { name: "Text messages" })).not.toBeChecked();
    await userEvent.click(camera);
    await userEvent.click(within(row).getByRole("button", { name: "Allow" }));
    expect(api.approveCompanion).toHaveBeenCalledWith("pixel", ["camera"]);

    const saved = await screen.findByRole("listitem", { name: "Pixel" });
    expect(within(saved).getByText("Android · Online · Paired 5 min ago")).toBeInTheDocument();
    expect(within(saved).getByRole("checkbox", { name: "Camera" })).toBeChecked();
    expect(within(saved).getByRole("button", { name: "Save" })).toBeDisabled();
    await userEvent.click(within(saved).getByRole("button", { name: "Remove" }));
    expect(api.removeCompanion).not.toHaveBeenCalled();
    await userEvent.click(within(saved).getByRole("button", { name: "Confirm" }));
    expect(api.removeCompanion).toHaveBeenCalledWith("pixel");
    expect(screen.queryByRole("listitem", { name: "Pixel" })).not.toBeInTheDocument();
  });

  it("changing what an approved companion may lend saves the new set", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getCompanions.mockResolvedValue({ ...COMPANIONS_ON, code: "", companions: [PIXEL_YES] });
    api.setCompanionAllowed.mockResolvedValue({
      ...COMPANIONS_ON,
      code: "",
      companions: [{ ...PIXEL_YES, allowed: ["camera", "sms"] }],
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));
    const row = await screen.findByRole("listitem", { name: "Pixel" });
    await userEvent.click(within(row).getByRole("checkbox", { name: "Text messages" }));
    await userEvent.click(within(row).getByRole("button", { name: "Save" }));
    expect(api.setCompanionAllowed).toHaveBeenCalledWith("pixel", ["camera", "sms"]);
    expect(api.approveCompanion).not.toHaveBeenCalled();
  });

  it("joins another computer with its address and code, then leaves it", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.joinHub.mockResolvedValue(JOINED);
    api.leaveHub.mockResolvedValue(NOT_JOINED);
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Join");
    expect(await within(card).findByText(JOIN_OFF)).toBeInTheDocument();
    const join = within(card).getByRole("button", { name: "Join" });
    expect(join).toBeDisabled();

    await userEvent.type(within(card).getByLabelText("Other computer's address"), "https://192.168.1.20:18766");
    await userEvent.type(within(card).getByLabelText("Other computer's code"), "K7M2QX");
    await userEvent.click(join);
    expect(api.joinHub).toHaveBeenCalledWith("https://192.168.1.20:18766", "K7M2QX");
    expect(await within(card).findByText(/^Paired with Desk \(192\.168\.1\.20:18766\)\. Fleet card sent/)).toBeInTheDocument();
    expect(within(card).getByLabelText("Other computer's code")).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: "Pair" })).toBeInTheDocument();

    await userEvent.click(within(card).getByRole("button", { name: "Leave" }));
    expect(api.leaveHub).not.toHaveBeenCalled();
    await userEvent.click(within(card).getByRole("button", { name: "Confirm" }));
    expect(api.leaveHub).toHaveBeenCalledTimes(1);
    expect(await within(card).findByText(JOIN_OFF)).toBeInTheDocument();
  });

  it("shows why joining failed and keeps what was typed", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.joinHub.mockRejectedValue("Pairing code does not match.");
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Join");
    await userEvent.type(await within(card).findByLabelText("Other computer's address"), "192.168.1.20");
    await userEvent.type(within(card).getByLabelText("Other computer's code"), "WRONG1");
    await userEvent.click(within(card).getByRole("button", { name: "Join" }));
    expect(await within(card).findByText("Pairing code does not match.")).toBeInTheDocument();
    expect(within(card).getByLabelText("Other computer's address")).toHaveValue("192.168.1.20");

    api.joinHub.mockResolvedValue(JOINED);
    await userEvent.clear(within(card).getByLabelText("Other computer's code"));
    await userEvent.type(within(card).getByLabelText("Other computer's code"), "K7M2QX");
    await userEvent.click(within(card).getByRole("button", { name: "Join" }));
    expect(await within(card).findByText(/^Paired with Desk/)).toBeInTheDocument();
    expect(within(card).queryByText("Pairing code does not match.")).toBeNull();
  });

  it("shows this computer, web access and the paired browsers", async () => {
    api.getDevices.mockResolvedValue(ON);
    const open = vi.fn();
    render(<Devices onOpenWebAccess={open} />);
    const list = await screen.findByRole("list", { name: "Paired browsers" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows.map((row) => row.querySelector(".card-title")?.textContent)).toEqual([
      "Firefox on Android",
      "Safari on iPhone",
    ]);
    expect(rows[0]).toHaveTextContent("Last used just now · 2 chats");
    expect(screen.getByLabelText("This computer")).toHaveTextContent("desk-1");
    expect(screen.getByText("https://192.168.1.20:4620")).toBeInTheDocument();
    expect(screen.getByLabelText("Web access")).toHaveTextContent("On");

    await userEvent.click(screen.getByRole("button", { name: "Open Web access settings" }));
    expect(open).toHaveBeenCalledTimes(1);
  });

  it("signs out every browser after Confirm", async () => {
    api.getDevices.mockResolvedValue(ON);
    api.forgetAllDevices.mockResolvedValue(SIGNED_OUT_VIEW);
    render(<Devices onOpenWebAccess={() => {}} />);
    await screen.findByRole("list", { name: "Paired browsers" });

    await userEvent.click(screen.getByRole("button", { name: "Sign out all browsers" }));
    expect(api.forgetAllDevices).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(api.forgetAllDevices).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("status")).toHaveTextContent(SIGNED_OUT);
    expect(screen.queryByRole("list", { name: "Paired browsers" })).toBeNull();
    expect(screen.getByText(NONE_PAIRED)).toBeInTheDocument();
  });

  it("says web access is off and keeps the button off", async () => {
    api.getDevices.mockResolvedValue(OFF);
    render(<Devices onOpenWebAccess={() => {}} />);
    expect(await screen.findByText(OFF_NOTE)).toBeInTheDocument();
    expect(screen.getByLabelText("Web access")).toHaveTextContent("Off");
    expect(screen.getByRole("button", { name: "Sign out all browsers" })).toBeDisabled();
    expect(screen.queryByText("https://192.168.1.20:4620")).toBeNull();
  });

  it("shows why the list couldn't be read", async () => {
    api.getDevices.mockRejectedValue("Not on this platform.");
    render(<Devices onOpenWebAccess={() => {}} />);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Not on this platform."));
  });

  it("starts share, shows the code and address, then stops", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.startShare.mockResolvedValue(SHARE_ON_VIEW);
    api.stopShare.mockResolvedValue(SHARE_OFF_VIEW);
    const writeText = vi.fn<(text: string) => Promise<void>>(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Share");
    expect(await within(card).findByText(SHARE_OFF)).toBeInTheDocument();

    await userEvent.click(within(card).getByRole("button", { name: "Start share" }));
    expect(api.startShare).toHaveBeenCalledTimes(1);
    expect(await screen.findByLabelText("Pairing code")).toHaveTextContent("K7M2QX");
    expect(screen.getByLabelText("Join address")).toHaveTextContent("https://192.168.1.20:18766");
    expect(card).toHaveTextContent(PAIR_STEP);
    expect(card).toHaveTextContent("On, port 18766");
    expect(shareCopyText("https://192.168.1.98:18766", "NLB-ZKU")).toBe(
      "https://192.168.1.98:18766 NLB-ZKU",
    );

    const invite = within(card).getByRole("button", { name: COPY_INVITE_LABEL });
    expect(invite).toHaveTextContent(COPY_INVITE);
    await userEvent.click(invite);
    expect(writeText).toHaveBeenCalledWith("https://192.168.1.20:18766 K7M2QX");
    expect(await screen.findByRole("status")).toHaveTextContent(COPIED_SHARE);

    await userEvent.click(within(card).getByRole("button", { name: "Stop share" }));
    expect(api.stopShare).toHaveBeenCalledTimes(1);
    expect(await within(card).findByText(SHARE_OFF)).toBeInTheDocument();
    expect(screen.queryByLabelText("Pairing code")).toBeNull();
  });

  it("lists Tailscale under Other networks", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue({
      ...SHARE_ON_VIEW,
      address: "https://192.168.1.98:18766",
      code: "NLB-ZKU",
      otherNetworks: [{ label: "Tailscale", address: "https://100.104.28.72:18766" }],
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Share");
    expect(await within(card).findByLabelText("Join address")).toHaveTextContent(
      "https://192.168.1.98:18766",
    );
    expect(within(card).getByLabelText(OTHER_NETWORKS)).toHaveTextContent(
      "Tailscale: https://100.104.28.72:18766",
    );
  });

  it("a nearby share fills the join address and leaves only the code", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.nearbyShares.mockResolvedValue([
      { name: "Beast", address: "https://192.168.1.98:18766" },
    ]);
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Join");
    expect(await within(card).findByRole("button", { name: /Beast/ })).toBeInTheDocument();
    await userEvent.click(within(card).getByRole("button", { name: /Beast/ }));
    expect(within(card).getByLabelText("Other computer's address")).toHaveValue(
      "https://192.168.1.98:18766",
    );
    expect(within(card).getByLabelText("Other computer's code")).toHaveValue("");
    expect(within(card).getByLabelText("Other computer's code")).toHaveFocus();
    expect(within(card).queryByText(NEARBY_EMPTY)).toBeNull();
  });

  it("makes a new code and lists a paired computer", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue({
      ...SHARE_ON_VIEW,
      code: "",
      pairedSinceCode: true,
      peers: [{ id: "laptop-1", name: "Laptop", lastSeen: 0 }],
    });
    api.newShareCode.mockResolvedValue({ ...SHARE_ON_VIEW, code: "P4R8TZ" });
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Share");
    expect(await within(card).findByText(PAIRED_NOTE)).toBeInTheDocument();
    const peers = screen.getByRole("list", { name: "Paired computers" });
    expect(peers).toHaveTextContent("Laptop");
    expect(peers).toHaveTextContent("Paired, not used yet");

    await userEvent.click(within(card).getByRole("button", { name: "New code" }));
    expect(await screen.findByLabelText("Pairing code")).toHaveTextContent("P4R8TZ");
  });

  it("a dead code with nobody paired does not say Paired", async () => {
    api.getDevices.mockResolvedValue(OFF);
    // Ten wrong guesses burned the code: sharing is on, no code, nobody joined.
    api.getShare.mockResolvedValue({ ...SHARE_ON_VIEW, code: "", pairedSinceCode: false });
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Share");
    expect(await within(card).findByText("That code stopped working. Make a new one.")).toBeInTheDocument();
    expect(CODE_GONE).toBe("That code stopped working. Make a new one.");
    expect(within(card).queryByText(PAIRED_NOTE)).toBeNull();
    expect(screen.queryByRole("list", { name: "Paired computers" })).toBeNull();
    expect(within(card).getByRole("button", { name: "New code" })).toBeEnabled();
  });

  it("a code that stopped working after an earlier pairing does not say Paired either", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue({
      ...SHARE_ON_VIEW,
      code: "",
      pairedSinceCode: false,
      peers: [{ id: "laptop-1", name: "Laptop", lastSeen: 0 }],
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Share");
    expect(await within(card).findByText(CODE_GONE)).toBeInTheDocument();
    expect(within(card).queryByText(PAIRED_NOTE)).toBeNull();
  });

  it("lists two paired computers with the same name as two rows", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue({
      ...SHARE_ON_VIEW,
      peers: [
        { id: "pc-a", name: "Computer", lastSeen: 0 },
        { id: "pc-b", name: "Computer", lastSeen: NOW - 5 * MINUTE },
      ],
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    const rows = within(await screen.findByRole("list", { name: "Paired computers" })).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual([
      "ComputerOfflinePaired, not used yetUnpair",
      "ComputerOfflineLast used 5 min agoUnpair",
    ]);
    expect(errors).not.toHaveBeenCalled();
    errors.mockRestore();

    api.unpairSharePeer.mockResolvedValue({
      ...SHARE_ON_VIEW,
      peers: [{ id: "pc-b", name: "Computer", lastSeen: NOW - 5 * MINUTE }],
    });
    await userEvent.click(within(rows[0]).getByRole("button", { name: "Unpair" }));
    expect(api.unpairSharePeer).not.toHaveBeenCalled();
    await userEvent.click(within(rows[0]).getByRole("button", { name: "Confirm" }));
    expect(api.unpairSharePeer).toHaveBeenCalledWith("pc-a");
    expect(
      within(await screen.findByRole("list", { name: "Paired computers" })).getAllByRole("listitem"),
    ).toHaveLength(1);
  });

  it("shows why share could not start", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.startShare.mockRejectedValue("Port 18766 is already in use.");
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Start share" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Port 18766 is already in use.");
  });

  it("says the task runs here, under the usual approvals", async () => {
    api.getDevices.mockResolvedValue(OFF);
    render(<Devices onOpenWebAccess={() => {}} onRun={vi.fn()} />);
    await userEvent.click(screen.getByText("Background service details"));
    expect(await screen.findByRole("button", { name: "Run it here" })).toBeInTheDocument();
    expect(screen.getByText(RUN_NOTE)).toBeInTheDocument();
    expect(RUN_NOTE).toBe(
      "Opens a chat with this task, so it runs on this PC with the same approvals as anything else you ask.",
    );
  });

  it("hands a trimmed task to the chat from Run it here", async () => {
    api.getDevices.mockResolvedValue(OFF);
    const run = vi.fn();
    render(<Devices onOpenWebAccess={() => {}} onRun={run} />);
    await userEvent.click(screen.getByText("Background service details"));
    const button = await screen.findByRole("button", { name: "Run it here" });
    expect(button).toBeDisabled();
    await userEvent.type(screen.getByLabelText("Task for this PC"), "  tidy my downloads  ");
    await userEvent.click(button);
    expect(run).toHaveBeenCalledWith("tidy my downloads");
    expect(screen.getByLabelText("Task for this PC")).toHaveValue("");
  });

  it("submits Join another computer when Enter is pressed in the code input", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getHubJoin.mockResolvedValue({ joined: null, lastSentAt: null, lastError: null });
    api.joinHub.mockResolvedValue({
      joined: { hubId: "hub-1", hubName: "Desk", address: "https://192.168.1.20:18766", joinedAt: 1_700_000_000_000 },
      lastSentAt: null,
      lastError: null,
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.type(await screen.findByLabelText("Other computer's address"), "https://192.168.1.20:18766");
    await userEvent.type(screen.getByLabelText("Other computer's code"), "123456{Enter}");
    expect(api.joinHub).toHaveBeenCalledWith("https://192.168.1.20:18766", "123456");
    expect(await screen.findByRole("button", { name: "Leave" })).toBeInTheDocument();
  });

  it("shows Couldn't load and Try again on Join and Companions when their first read fails, then recovers", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getHubJoin.mockReset();
    api.getHubJoin.mockRejectedValueOnce("Join list is down").mockResolvedValue(NOT_JOINED);
    api.getCompanions.mockReset();
    api.getCompanions.mockRejectedValueOnce("Companions are down").mockResolvedValue(COMPANIONS_OFF_VIEW);
    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));

    const join = await screen.findByLabelText("Join");
    await waitFor(() => expect(join).toHaveTextContent(LOAD_FAILED));
    expect(within(join).getByRole("status")).toHaveTextContent("Join list is down");
    expect(within(join).queryByText("Checking…")).toBeNull();
    await userEvent.click(within(join).getByRole("button", { name: TRY_AGAIN }));
    expect(await within(join).findByText(JOIN_OFF)).toBeInTheDocument();
    expect(within(join).queryByRole("button", { name: TRY_AGAIN })).toBeNull();
    expect(api.getHubJoin).toHaveBeenCalledTimes(2);

    const companions = screen.getByLabelText("Companions");
    await waitFor(() => expect(companions).toHaveTextContent(LOAD_FAILED));
    expect(within(companions).queryByRole("button", { name: "Start companions" })).toBeNull();
    await userEvent.click(within(companions).getByRole("button", { name: TRY_AGAIN }));
    expect(await within(companions).findByText(COMPANIONS_OFF)).toBeInTheDocument();
    expect(within(companions).getByRole("button", { name: "Start companions" })).toBeEnabled();
    expect(api.getCompanions).toHaveBeenCalledTimes(2);
  });

  it("reads and polls nothing while the page is hidden, then reads once it shows", async () => {
    vi.useFakeTimers();
    api.getDevices.mockResolvedValue(ON);
    api.getShare.mockResolvedValue(SHARE_ON_VIEW);
    api.getCompanions.mockResolvedValue(COMPANIONS_ON);
    api.getHubJoin.mockResolvedValue(JOINED);
    const all = [api.getDevices, api.getShare, api.getCompanions, api.getHubJoin, api.nearbyShares, api.getFleetLinks];

    const view = render(<Devices shown={false} onOpenWebAccess={() => {}} />);
    await act(async () => {
      vi.advanceTimersByTime(REFRESH_MS * 3);
      await Promise.resolve();
    });
    for (const fn of all) expect(fn).not.toHaveBeenCalled();

    view.rerender(<Devices shown onOpenWebAccess={() => {}} />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.getDevices).toHaveBeenCalledTimes(1);
    expect(api.getShare).toHaveBeenCalledTimes(1);
    expect(api.getCompanions).toHaveBeenCalledTimes(1);
    expect(api.getHubJoin).toHaveBeenCalledTimes(1);
    expect(api.getFleetLinks).toHaveBeenCalledTimes(1);
    await act(async () => {
      vi.advanceTimersByTime(REFRESH_MS);
    });
    expect(api.getDevices).toHaveBeenCalledTimes(2);
    expect(api.getCompanions).toHaveBeenCalledTimes(4);

    view.rerender(<Devices shown={false} onOpenWebAccess={() => {}} />);
    for (const fn of all) fn.mockClear();
    await act(async () => {
      vi.advanceTimersByTime(REFRESH_MS * 4);
      await Promise.resolve();
    });
    for (const fn of all) expect(fn).not.toHaveBeenCalled();
  });

  it("says a remembered phone can reconnect until it is forgotten", async () => {
    const phone = { id: "ph-1", name: "Safari on iPhone", pairedAt: NOW - 60 * MINUTE, lastUsed: NOW - MINUTE };
    api.getDevices.mockResolvedValue({ ...ON, remembered: [phone] });
    render(<Devices onOpenWebAccess={() => {}} />);
    const section = await screen.findByRole("region", { name: "Paired browsers section" });
    const phones = await within(section).findByRole("list", { name: "Remembered phones" });
    expect(within(phones).getByRole("button", { name: "Forget" })).toBeEnabled();
    expect(section).toHaveTextContent("Remembered phones can reconnect until you forget them.");
    expect(section).not.toHaveTextContent("memory only");
  });

  it("says Signing out only while signing out, not while share or Forget runs", async () => {
    const phone = { id: "ph-1", name: "Safari on iPhone", pairedAt: NOW - 60 * MINUTE, lastUsed: NOW - MINUTE };
    api.getDevices.mockResolvedValue({ ...ON, remembered: [phone] });
    api.getShare.mockResolvedValue(SHARE_ON_VIEW);
    let finishCode: (v: Share) => void = () => {};
    api.newShareCode.mockReturnValue(new Promise<Share>((resolve) => (finishCode = resolve)));
    let finishForget: (v: Shape) => void = () => {};
    api.forgetDevice.mockReturnValue(new Promise<Shape>((resolve) => (finishForget = resolve)));
    let finishSignOut: (v: Shape) => void = () => {};
    api.forgetAllDevices.mockReturnValue(new Promise<Shape>((resolve) => (finishSignOut = resolve)));
    render(<Devices onOpenWebAccess={() => {}} />);
    const signOut = await screen.findByRole("button", { name: "Sign out all browsers" });

    const share = screen.getByLabelText("Share");
    await userEvent.click(await within(share).findByRole("button", { name: "New code" }));
    expect(within(share).getByRole("button", { name: "Stop share" })).toBeDisabled();
    expect(signOut).toHaveTextContent("Sign out all browsers");
    expect(signOut).toBeEnabled();
    await act(async () => finishCode(SHARE_ON_VIEW));

    await userEvent.click(screen.getByRole("button", { name: "Forget" }));
    expect(signOut).toHaveTextContent("Sign out all browsers");
    expect(signOut).toBeDisabled();
    expect(within(share).getByRole("button", { name: "Stop share" })).toBeEnabled();
    await act(async () => finishForget(ON));
    expect(signOut).toBeEnabled();

    await userEvent.click(signOut);
    expect(api.forgetAllDevices).not.toHaveBeenCalled();
    const confirm = screen.getByRole("button", { name: "Confirm" });
    await userEvent.click(confirm);
    expect(screen.getByRole("button", { name: "Signing out…" })).toBeDisabled();
    expect(within(share).getByRole("button", { name: "New code" })).toBeEnabled();
    await act(async () => finishSignOut(SIGNED_OUT_VIEW));
    expect(screen.getByRole("button", { name: "Sign out all browsers" })).toHaveTextContent(
      "Sign out all browsers",
    );
  });

  it("ages a paired computer's Last used on each share poll while Web access is off", async () => {
    vi.useFakeTimers();
    const start = Date.now();
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue({ ...SHARE_ON_VIEW, peers: [{ id: "p1", name: "Studio", lastSeen: start, online: true }] });
    render(<Devices onOpenWebAccess={() => {}} />);
    await act(async () => {
      await Promise.resolve();
    });
    const peers = screen.getByRole("list", { name: "Paired computers" });
    expect(peers).toHaveTextContent("Last used just now");

    await act(async () => {
      vi.advanceTimersByTime(REFRESH_MS * 8);
      await Promise.resolve();
    });
    expect(peers).toHaveTextContent("Last used 2 min ago");
  });

  it("shows Couldn't load and Try again on initial getDevices failure and recovers on click", async () => {
    api.getDevices.mockRejectedValueOnce("Cannot reach devices").mockResolvedValueOnce(ON);
    api.getShare.mockResolvedValue(SHARE_OFF_VIEW);
    render(<Devices onOpenWebAccess={() => {}} />);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Cannot reach devices"));
    expect(screen.getByLabelText("Web access")).toHaveTextContent("Couldn't load");

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByLabelText("Web access")).toHaveTextContent("On");
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("keeps a single Web access entry point when Web access is off", async () => {
    api.getDevices.mockResolvedValue(OFF);
    const open = vi.fn();
    render(<Devices onOpenWebAccess={open} />);
    const pairedSection = await screen.findByRole("region", { name: "Paired browsers section" });
    expect(within(pairedSection).getByText(OFF_NOTE)).toBeInTheDocument();
    expect(within(pairedSection).queryByRole("button", { name: "Turn on Web access" })).not.toBeInTheDocument();
    const openButtons = screen.getAllByRole("button", { name: "Open Web access settings" });
    expect(openButtons).toHaveLength(1);
    await userEvent.click(openButtons[0]);
    expect(open).toHaveBeenCalledTimes(1);
  });

  it("copies share address, share pairing code, companion code, and pairing command with fallback and failure feedback", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue(SHARE_ON_VIEW);
    api.getCompanions.mockResolvedValue(COMPANIONS_ON);
    const writeText = vi.fn<(text: string) => Promise<void>>(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });

    render(<Devices onOpenWebAccess={() => {}} />);
    await userEvent.click(screen.getByText("Background service details"));
    const shareCard = await screen.findByLabelText("Share");
    const companionsCard = await screen.findByLabelText("Companions");

    await userEvent.click(await within(shareCard).findByRole("button", { name: "Copy address" }));
    expect(writeText).toHaveBeenLastCalledWith("https://192.168.1.20:18766");
    expect(await screen.findByRole("status")).toHaveTextContent("Copied address.");

    await userEvent.click(within(shareCard).getByRole("button", { name: "Copy pairing code" }));
    expect(writeText).toHaveBeenLastCalledWith("K7M2QX");
    expect(await screen.findByRole("status")).toHaveTextContent("Copied pairing code.");

    await userEvent.click(await within(companionsCard).findByRole("button", { name: "Copy companion pairing code" }));
    expect(writeText).toHaveBeenLastCalledWith("ABC-123");

    await userEvent.click(within(companionsCard).getByRole("button", { name: "Copy pairing command" }));
    expect(writeText).toHaveBeenLastCalledWith("nyx-agent node pair 192.168.1.20 ABC-123");

    // Fallback: when navigator.clipboard.writeText rejects, execCommand("copy") succeeds.
    writeText.mockRejectedValue(new Error("blocked"));
    const execMock = vi.fn(() => true);
    Object.defineProperty(document, "execCommand", { value: execMock, configurable: true });
    await userEvent.click(within(shareCard).getByRole("button", { name: "Copy address" }));
    // The fallback first tries the Tauri clipboard plugin, a dynamic import, so it lands a moment later.
    await waitFor(() => expect(execMock).toHaveBeenCalledWith("copy"));

    // Failure: when both clipboard API and execCommand fail, shows Couldn't copy.
    // The earlier success left "Copied pairing command." in this status, and the
    // failure only lands after the Tauri plugin import rejects, so wait for the new text.
    execMock.mockReturnValue(false);
    await userEvent.click(within(companionsCard).getByRole("button", { name: "Copy pairing command" }));
    await waitFor(() => expect(within(companionsCard).getByRole("status")).toHaveTextContent(COPY_FAILED));
  });

  it("gates pollers when features are off and polls/pauses via usePoll when on", async () => {
    vi.useFakeTimers();
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue(SHARE_OFF_VIEW);
    api.getCompanions.mockResolvedValue(COMPANIONS_OFF_VIEW);
    api.getHubJoin.mockResolvedValue(NOT_JOINED);

    render(<Devices onOpenWebAccess={() => {}} />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(api.getDevices).toHaveBeenCalledTimes(1);
    expect(api.getShare).toHaveBeenCalledTimes(1);
    expect(api.getCompanions).toHaveBeenCalledTimes(1);
    expect(api.getHubJoin).toHaveBeenCalledTimes(1);
    expect(api.nearbyShares).toHaveBeenCalledTimes(1);

    // Off-state cards do not poll; JoinCard still scans nearby shares.
    await act(async () => {
      vi.advanceTimersByTime(REFRESH_MS);
    });
    expect(api.getDevices).toHaveBeenCalledTimes(1);
    expect(api.getShare).toHaveBeenCalledTimes(1);
    expect(api.getCompanions).toHaveBeenCalledTimes(1);
    expect(api.getHubJoin).toHaveBeenCalledTimes(1);
    expect(api.nearbyShares).toHaveBeenCalledTimes(2);

    // Remount with features active: pollers run on interval and pause while hidden.
    cleanup();
    for (const fn of [api.getDevices, api.getShare, api.getCompanions, api.getHubJoin, api.nearbyShares]) {
      fn.mockClear();
    }
    api.getDevices.mockResolvedValue(ON);
    api.getShare.mockResolvedValue(SHARE_ON_VIEW);
    api.getCompanions.mockResolvedValue(COMPANIONS_ON);
    api.getHubJoin.mockResolvedValue(JOINED);

    render(<Devices onOpenWebAccess={() => {}} />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.getCompanions).toHaveBeenCalledTimes(1);
    expect(api.getDevices).toHaveBeenCalledTimes(1);
    expect(api.getShare).toHaveBeenCalledTimes(1);
    expect(api.getHubJoin).toHaveBeenCalledTimes(1);
    expect(api.nearbyShares).toHaveBeenCalledTimes(1);

    await act(async () => {
      vi.advanceTimersByTime(COMPANION_REFRESH_MS);
    });
    expect(api.getCompanions).toHaveBeenCalledTimes(2);

    await act(async () => {
      vi.advanceTimersByTime(REFRESH_MS - COMPANION_REFRESH_MS);
    });
    expect(api.getDevices).toHaveBeenCalledTimes(2);
    expect(api.getShare).toHaveBeenCalledTimes(2);
    expect(api.getHubJoin).toHaveBeenCalledTimes(2);
    // Join stays available after pairing, so nearby shares keep scanning.
    expect(api.nearbyShares).toHaveBeenCalledTimes(2);

    // Hidden document pauses pollers; returning visible flushes once.
    act(() => {
      Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
      Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
      document.dispatchEvent(new Event("visibilitychange"));
      vi.advanceTimersByTime(REFRESH_MS * 2);
    });
    expect(api.getDevices).toHaveBeenCalledTimes(2);
    expect(api.getShare).toHaveBeenCalledTimes(2);
    expect(api.getCompanions).toHaveBeenCalledTimes(4);

    await act(async () => {
      Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
      Object.defineProperty(document, "hidden", { configurable: true, get: () => false });
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
    });
    expect(api.getDevices).toHaveBeenCalledTimes(3);
    expect(api.getShare).toHaveBeenCalledTimes(3);
    expect(api.getCompanions).toHaveBeenCalledTimes(5);
    expect(api.getHubJoin).toHaveBeenCalledTimes(3);
  });

  it("offers Tailscale Nyx peers in nearby shares and sends optional Cloudflare Access headers only for https", async () => {
    vi.useRealTimers();
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue(SHARE_OFF_VIEW);
    api.getCompanions.mockResolvedValue(COMPANIONS_OFF_VIEW);
    api.getHubJoin.mockResolvedValue(NOT_JOINED);
    api.nearbyShares.mockResolvedValue([
      { name: "studio", address: "https://studio.tailnet.ts.net:18766", transport: "tailscale" } as never,
    ]);
    api.joinHub.mockResolvedValue(JOINED);

    render(<Devices onOpenWebAccess={() => {}} />);
    const joinCard = await screen.findByLabelText("Join");
    const tsBtn = await within(joinCard).findByRole("button", { name: /studio/i });
    expect(tsBtn).toHaveTextContent("Tailscale");
    await userEvent.click(tsBtn);

    const addrInput = within(joinCard).getByLabelText("Other computer's address") as HTMLInputElement;
    expect(addrInput.value).toBe("https://studio.tailnet.ts.net:18766");
    expect(within(joinCard).queryByLabelText("Cloudflare Access Client ID")).not.toBeInTheDocument();

    await userEvent.clear(addrInput);
    await userEvent.type(addrInput, "https://hub.example.com");
    await userEvent.type(within(joinCard).getByLabelText("Other computer's code"), "K7M2QX");
    await userEvent.type(within(joinCard).getByLabelText("Cloudflare Access Client ID"), "cid.access");
    await userEvent.type(within(joinCard).getByLabelText("Cloudflare Access Client Secret"), "csec");
    await userEvent.click(within(joinCard).getByRole("button", { name: "Join" }));

    expect(api.joinHub).toHaveBeenCalledWith("https://hub.example.com", "K7M2QX", {
      clientId: "cid.access",
      clientSecret: "csec",
    });
  });

  it("renders a quiet Using Host GPU badge on JoinCard and FleetLinksCard when paired host GPU is active", async () => {
    vi.useRealTimers();
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue(SHARE_OFF_VIEW);
    api.getCompanions.mockResolvedValue(COMPANIONS_OFF_VIEW);
    api.nearbyShares.mockResolvedValue([]);
    api.getHubJoin.mockResolvedValue({
      ...JOINED,
      hostGpu: { hubId: "d-desk", hubName: "Desk GPU", tier: "T3", model: "gemma-4-26b" },
    });
    api.getFleetLinks.mockResolvedValue([
      {
        hubId: "d-desk",
        hubName: "Desk GPU",
        address: "https://192.168.1.20:18766",
        transport: "LAN",
        status: "connected",
        lastSeenAt: NOW - 30_000,
        lastError: null,
        usingHostGpu: true,
      },
    ]);

    render(<Devices onOpenWebAccess={() => {}} />);
    const joinCard = await screen.findByLabelText("Join");
    expect(within(joinCard).getByText("Using Host GPU")).toBeInTheDocument();
    const linksList = await screen.findByLabelText("Paired devices");
    expect(within(linksList).getByText("Using Host GPU")).toBeInTheDocument();
  });

  it("triggers immediate peer sync from Joined computer and shows Fleet links sync and revoke controls", async () => {
    const link: FleetLink = {
      hubId: "d-desk",
      hubName: "Desk",
      address: "192.168.1.20:18766",
      transport: "LAN",
      status: "connected",
      lastSeenAt: NOW - 30_000,
      lastError: null,
      lastSyncAt: null,
      lastSyncError: null,
      syncState: "idle",
      quarantinedSkills: [],
    };
    const syncedLink: FleetLink = {
      ...link,
      lastSyncAt: NOW,
      syncState: "synced",
      quarantinedSkills: ["evil-skill"],
    };
    api.getDevices.mockResolvedValue(OFF);
    api.getHubJoin.mockResolvedValue(JOINED);
    api.getFleetLinks.mockResolvedValueOnce([link]).mockResolvedValue([syncedLink]);
    api.syncFleetPeer.mockResolvedValue([syncedLink]);

    render(<Devices onOpenWebAccess={() => {}} />);

    const joinCard = await screen.findByLabelText("Join");
    expect(within(joinCard).queryByRole("button", { name: "Sync now" })).toBeNull();
    expect(screen.getByRole("button", { name: "Sync all now" })).toBeInTheDocument();
    const fleetList = await screen.findByRole("list", { name: "Paired devices" });
    expect(fleetList).toHaveTextContent("Sync: Waiting to sync");
    expect(within(fleetList).getByRole("button", { name: "Revoke" })).toBeInTheDocument();

    const syncBtn = within(fleetList).getByRole("button", { name: "Sync now" });
    await userEvent.click(syncBtn);
    expect(api.syncFleetPeer).toHaveBeenCalledWith("d-desk");
    expect(await screen.findByRole("list", { name: "Paired devices" })).toHaveTextContent(
      "Quarantined 1 unverified skill: evil-skill",
    );
  });

  it("keeps Pair available after the first computer and pairs a second device", async () => {
    const first: HubJoin = {
      joined: { address: "192.168.1.20:18766", hubId: "d-desk", hubName: "Desk", joinedAt: NOW },
      lastSentAt: NOW,
      lastError: null,
    };
    const second: HubJoin = {
      joined: { address: "100.64.1.5:18766", hubId: "d-studio", hubName: "Studio", joinedAt: NOW },
      lastSentAt: NOW,
      lastError: null,
    };
    const deskLink: FleetLink = {
      hubId: "d-desk",
      hubName: "Desk",
      address: "192.168.1.20:18766",
      transport: "LAN",
      status: "connected",
      lastSeenAt: NOW,
      lastError: null,
      lastSyncAt: NOW,
      lastSyncError: null,
      syncState: "synced",
      quarantinedSkills: [],
    };
    const studioLink: FleetLink = {
      hubId: "d-studio",
      hubName: "Studio",
      address: "100.64.1.5:18766",
      transport: "Tailscale",
      status: "connected",
      lastSeenAt: NOW,
      lastError: null,
      lastSyncAt: NOW,
      lastSyncError: null,
      syncState: "synced",
      quarantinedSkills: [],
    };
    let paired: FleetLink[] = [];
    api.getDevices.mockResolvedValue(OFF);
    api.getHubJoin.mockResolvedValue(NOT_JOINED);
    api.getFleetLinks.mockImplementation(async () => paired);
    api.joinHub.mockImplementation(async (address: string) => {
      if (address.includes("100.64.1.5")) {
        paired = [deskLink, studioLink];
        return second;
      }
      paired = [deskLink];
      return first;
    });

    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Join");
    await userEvent.type(within(card).getByLabelText("Other computer's address"), "https://192.168.1.20:18766");
    await userEvent.type(within(card).getByLabelText("Other computer's code"), "K7M2QX");
    await userEvent.click(within(card).getByRole("button", { name: "Join" }));
    expect(await within(card).findByRole("button", { name: "Pair" })).toBeInTheDocument();
    expect(within(card).getByLabelText("Other computer's address")).toBeInTheDocument();

    await userEvent.clear(within(card).getByLabelText("Other computer's address"));
    await userEvent.type(within(card).getByLabelText("Other computer's address"), "https://100.64.1.5:18766");
    await userEvent.type(within(card).getByLabelText("Other computer's code"), "P9Q2LM");
    await userEvent.click(within(card).getByRole("button", { name: "Pair" }));
    expect(api.joinHub).toHaveBeenNthCalledWith(2, "https://100.64.1.5:18766", "P9Q2LM");
    const list = await screen.findByRole("list", { name: "Paired devices" });
    expect(within(list).getByText("Desk")).toBeInTheDocument();
    expect(within(list).getByText("Studio")).toBeInTheDocument();
  });

  it("shows visible Online/Offline status text on paired computers", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue({
      ...SHARE_ON_VIEW,
      peers: [
        { id: "pc-on", name: "Studio", online: true, lastSeen: NOW - MINUTE },
        { id: "pc-off", name: "Mini", online: false, lastSeen: 0 },
      ],
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    const list = await screen.findByRole("list", { name: "Paired computers" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("Online");
    expect(rows[1]).toHaveTextContent("Offline");
  });

  it("clears sharing busy after a RemoteFleetCard refresh bumps the share generation", async () => {
    api.getDevices.mockResolvedValue(OFF);
    const remote: RemoteFleetView = {
      awayFromHome: false,
      offlineBlocked: false,
      tailscale: {
        installed: false,
        running: false,
        state: "notInstalled",
        selfDnsName: null,
        selfIps: [],
        onlinePeers: 0,
      },
      cloudflareWarp: {
        installed: false,
        connected: false,
        mode: null,
        organization: null,
        privateIps: [],
      },
      cloudflared: { installed: false, version: null },
      tunnelEnabled: false,
      tunnelHostname: null,
      hubIngressPreview: null,
      noToolsHint: null,
      tailscaleUrl: "https://tailscale.com",
      cloudflareUrl: "https://www.cloudflare.com",
    };
    api.getRemoteFleetStatus.mockResolvedValue(remote);
    api.setAwayFromHome.mockResolvedValue({ ...remote, awayFromHome: true });
    let finishShare: (next: Share) => void = () => {};
    api.startShare.mockImplementation(
      () =>
        new Promise<Share>((resolve) => {
          finishShare = resolve;
        }),
    );
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Share");
    const start = await within(card).findByRole("button", { name: "Start share" });
    await userEvent.click(start);
    expect(start).toBeDisabled();
    await userEvent.click(await screen.findByRole("switch", { name: "Connect away from home" }));
    await waitFor(() => expect(api.setAwayFromHome).toHaveBeenCalledWith(true));
    await act(async () => {
      finishShare(SHARE_ON_VIEW);
    });
    expect(await within(card).findByRole("button", { name: "Stop share" })).toBeEnabled();
  });

  it("handles a null nearbyShares response without crashing Devices", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue(SHARE_OFF_VIEW);
    api.nearbyShares.mockResolvedValue(null as unknown as { name: string; address: string }[]);
    render(<Devices onOpenWebAccess={() => {}} />);
    expect(await screen.findByText(NEARBY_EMPTY)).toBeVisible();
  });

  it("cancels Sign out all, Unpair, Leave and Remove without running them", async () => {
    api.getDevices.mockResolvedValue(ON);
    api.getShare.mockResolvedValue({
      ...SHARE_ON_VIEW,
      peers: [{ id: "pc-a", name: "Laptop", lastSeen: 0 }],
    });
    api.getHubJoin.mockResolvedValue(JOINED);
    api.getCompanions.mockResolvedValue({ ...COMPANIONS_ON, code: "", companions: [PIXEL_YES] });
    render(<Devices onOpenWebAccess={() => {}} />);

    await userEvent.click(await screen.findByRole("button", { name: "Sign out all browsers" }));
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(api.forgetAllDevices).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Sign out all browsers" })).toBeInTheDocument();

    const peer = within(await screen.findByRole("list", { name: "Paired computers" })).getByRole(
      "listitem",
    );
    await userEvent.click(within(peer).getByRole("button", { name: "Unpair" }));
    await userEvent.click(within(peer).getByRole("button", { name: "Cancel" }));
    expect(api.unpairSharePeer).not.toHaveBeenCalled();
    expect(within(peer).getByRole("button", { name: "Unpair" })).toBeInTheDocument();

    const join = screen.getByLabelText("Join");
    await userEvent.click(await within(join).findByRole("button", { name: "Leave" }));
    await userEvent.click(within(join).getByRole("button", { name: "Cancel" }));
    expect(api.leaveHub).not.toHaveBeenCalled();
    expect(within(join).getByRole("button", { name: "Leave" })).toBeInTheDocument();

    await userEvent.click(screen.getByText("Background service details"));
    const companion = await screen.findByRole("listitem", { name: "Pixel" });
    await userEvent.click(within(companion).getByRole("button", { name: "Remove" }));
    await userEvent.click(within(companion).getByRole("button", { name: "Cancel" }));
    expect(api.removeCompanion).not.toHaveBeenCalled();
    expect(within(companion).getByRole("button", { name: "Remove" })).toBeInTheDocument();
  });

  it("refreshes JoinCard as soon as FleetLinksCard revokes a link", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getHubJoin.mockResolvedValue(JOINED);
    api.getFleetLinks.mockResolvedValue([
      {
        hubId: "d-desk",
        hubName: "Desk",
        address: "192.168.1.20:18766",
        transport: "LAN",
        status: "connected",
        lastSeenAt: NOW,
        lastError: null,
        lastSyncAt: NOW,
        lastSyncError: null,
        syncState: "synced",
        quarantinedSkills: [],
      },
    ]);
    api.unpairFleetPeer.mockImplementation(async () => {
      api.getHubJoin.mockResolvedValue(NOT_JOINED);
      api.getFleetLinks.mockResolvedValue([]);
      return [];
    });
    render(<Devices onOpenWebAccess={() => {}} />);
    const join = await screen.findByLabelText("Join");
    expect(await within(join).findByText(/^Paired with Desk/)).toBeInTheDocument();
    const reads = api.getHubJoin.mock.calls.length;
    await userEvent.click(await screen.findByRole("button", { name: "Revoke" }));
    expect(api.unpairFleetPeer).toHaveBeenCalledWith("d-desk");
    await waitFor(() => expect(api.getHubJoin.mock.calls.length).toBeGreaterThan(reads));
    expect(await within(join).findByText(JOIN_OFF)).toBeInTheDocument();
  });

  it("copies each other network and the Cloudflare Tunnel URL", async () => {
    api.getDevices.mockResolvedValue(OFF);
    api.getShare.mockResolvedValue({
      ...SHARE_ON_VIEW,
      otherNetworks: [{ label: "Tailscale", address: "https://100.104.28.72:18766" }],
      tunnelUrl: "https://share.example.com",
    });
    const writeText = vi.fn<(text: string) => Promise<void>>(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    render(<Devices onOpenWebAccess={() => {}} />);
    const card = await screen.findByLabelText("Share");
    await userEvent.click(await within(card).findByRole("button", { name: "Copy Tailscale" }));
    expect(writeText).toHaveBeenLastCalledWith("https://100.104.28.72:18766");
    await userEvent.click(within(card).getByRole("button", { name: "Copy Cloudflare Tunnel" }));
    expect(writeText).toHaveBeenLastCalledWith("https://share.example.com");
  });
});
