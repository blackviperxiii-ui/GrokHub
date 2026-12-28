import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Capabilities } from "../../api";

const chatHandlers = vi.hoisted(() => [] as ((envelope: unknown) => void)[]);
const api = vi.hoisted(() => ({
  CORE_ONLY: {
    desktopControl: false,
    pulse: false,
    localAi: false,
    tray: false,
    webAccess: false,
    plugins: false,
    library: false,
  },
  WEB: {
    desktopControl: false,
    pulse: true,
    localAi: false,
    tray: false,
    webAccess: false,
    plugins: false,
    library: false,
    remote: true,
  },
  getCapabilities: vi.fn<() => Promise<Capabilities>>(),
  getSettings: vi.fn(() => Promise.resolve({ theme: "light", desktopControl: false })),
  haltDesktop: vi.fn(() => Promise.resolve([])),
  slashHits: vi.fn(async () => []),
  getWorkboard: vi.fn(() =>
    Promise.resolve({ columns: [], archived: [], stamp: 1 }),
  ),
  onChatEvent: vi.fn((handler: (envelope: unknown) => void) => {
    chatHandlers.push(handler);
    return Promise.resolve(() => {});
  }),
  onHalt: vi.fn(() => Promise.resolve(() => {})),
  onRemoteAlert: vi.fn(() => Promise.resolve(() => {})),
  onAutomationRan: vi.fn(() => Promise.resolve(() => {})),
  onUpdateAvailable: vi.fn(() => Promise.resolve(() => {})),
  onLocalEngineEvent: vi.fn(() => Promise.resolve(() => {})),
  onCompanionEvent: vi.fn(() => Promise.resolve(() => {})),
  takeSkillInstallOffer: vi.fn(() => Promise.resolve(null)),
  onSkillInstallOffer: vi.fn(() => Promise.resolve(() => {})),
  workboardSweepUndo: vi.fn(() => Promise.resolve({})),
  listChats: vi.fn(() => Promise.resolve([])),
  shareSchedulerClock: vi.fn(() => Promise.resolve()),
  quickChips: vi.fn(() => Promise.resolve([])),
  chipOutcome: vi.fn(() => Promise.resolve(true)),
  recordStatus: vi.fn(() =>
    Promise.resolve({ recording: null, listening: null, diagnosing: null, events: [] }),
  ),
  recordStop: vi.fn(() => Promise.resolve(false)),
  getPrivacy: vi.fn(() => Promise.reject(new Error("not mocked"))),
  getPersonalities: vi.fn(() => Promise.reject(new Error("not mocked"))),
  getProfile: vi.fn(() => Promise.reject(new Error("not mocked"))),
}));

vi.mock("../../gameSession", () => ({
  onGameSession: () => Promise.resolve(() => {}),
  onGameCompanionNotice: () => Promise.resolve(() => {}),
}));
vi.mock("../../api", async () => {
  const { chatTabApiStubs } = await import("../../chatTabApiStubs");
  return { ...chatTabApiStubs(), ...api };
});

vi.mock("../../Chat", () => ({
  newConversationId: () => "shell-chat-new",
  Chat: ({ open }: { open?: { id: string; n: number } }) => (
    <p data-testid="chat-open">{open?.id ?? "none"}</p>
  ),
}));

vi.mock("../../Journal", () => ({ Journal: () => null }));
vi.mock("../../History", () => ({
  History: ({ onOpen }: { onOpen: (id: string) => void }) => (
    <div>
      <button type="button" onClick={() => onOpen("shell-bound")}>
        Open chat with a project
      </button>
      <button type="button" onClick={() => onOpen("shell-plain")}>
        Open chat without a project
      </button>
    </div>
  ),
}));
vi.mock("../../Workboard", () => ({ Workboard: () => null }));
vi.mock("../../Automations", () => ({ Automations: () => null, resultLine: () => "" }));
vi.mock("../../Memory", () => ({ Memory: () => null }));
vi.mock("../../Agents", () => ({ Agents: () => null }));
vi.mock("../../Connectors", () => ({ Connectors: () => null }));
vi.mock("../../Devices", () => ({ Devices: () => null }));
vi.mock("../../Skills", () => ({ Skills: () => null }));
vi.mock("../../Home", () => ({ Home: () => null }));
vi.mock("../../Objectives", () => ({ Objectives: () => null }));
vi.mock("../../Pulse", () => ({ Pulse: () => null }));
vi.mock("../../Settings", () => ({ Settings: () => null }));
vi.mock("../../Library", () => ({ Library: () => null }));
vi.mock("../../Mods", () => ({ Mods: () => null }));
vi.mock("../../UpdatesDrivers", () => ({ UpdatesDrivers: () => null }));
vi.mock("../../Fleet", () => ({ Fleet: () => null }));
vi.mock("../../Team", () => ({ Team: () => null }));
vi.mock("../../Marketplace", () => ({ Marketplace: () => null }));
vi.mock("../../ChatSide", () => ({
  ChatLeft: () => null,
  ChatSide: () => null,
  ChatSnapshot: () => null,
}));
vi.mock("../../features/first-run/autoSetupNote", () => ({
  AutoNote: () => null,
  useAutoSetup: () => ({ reply: null }),
}));
vi.mock("../../features/first-run/FirstRun", () => ({ FirstRun: () => null }));
vi.mock("../../AutoSetup", () => ({
  AutoNote: () => null,
  FirstRun: () => null,
  useAutoSetup: () => ({ reply: null }),
}));
vi.mock("../../GetToKnowYou", () => ({ OnboardStage: () => null }));

vi.mock("../../transport", async (original) => ({
  ...(await original()),
  inShell: () => true,
}));

import { App } from "../../App";

const DESKTOP: Capabilities = {
  desktopControl: true,
  pulse: true,
  localAi: true,
  tray: true,
  webAccess: true,
  plugins: true,
  library: true,
  code: true,
};

const ROWS = [
  { id: "shell-bound", title: "Fix the build", created: 1, updated: 3, project: "grokhub" },
  { id: "shell-plain", title: "Plan a trip", created: 1, updated: 2 },
];

async function openHistory() {
  const nav = await screen.findByRole("navigation", { name: "Views" });
  let button = within(nav).queryByRole("button", { name: "History" });
  if (!button) {
    await userEvent.click(within(nav).getByRole("button", { name: "More" }));
    button = await within(nav).findByRole("button", { name: "History" });
  }
  await userEvent.click(button);
}

describe("chats with and without a project", () => {
  const picker = vi.fn();

  beforeEach(() => {
    chatHandlers.length = 0;
    api.getCapabilities.mockReset().mockResolvedValue(DESKTOP);
    api.listChats.mockReset().mockResolvedValue(ROWS as never);
    picker.mockReset();
    window.addEventListener("nyx:open-project-picker", picker);
  });

  afterEach(() => {
    window.removeEventListener("nyx:open-project-picker", picker);
  });

  it("opens a saved chat with a project in Chat, the same as one without", async () => {
    render(<App />);
    await openHistory();
    await userEvent.click(await screen.findByRole("button", { name: "Open chat with a project" }));
    expect(screen.getByTestId("chat-open")).toHaveTextContent("shell-bound");
    expect(screen.getByTestId("chat-open")).toBeVisible();

    await openHistory();
    await userEvent.click(await screen.findByRole("button", { name: "Open chat without a project" }));
    expect(screen.getByTestId("chat-open")).toHaveTextContent("shell-plain");
    expect(screen.getByTestId("chat-open")).toBeVisible();
  });

  it("has no Code page, and the palette's Code row opens Chat's Project menu", async () => {
    render(<App />);
    const nav = await screen.findByRole("navigation", { name: "Views" });
    expect(within(nav).queryByRole("button", { name: "Code" })).toBeNull();
    await openHistory();

    await userEvent.keyboard("{Control>}k{/Control}");
    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    expect(within(palette).queryByRole("option", { name: "Code" })).toBeNull();
    await userEvent.click(within(palette).getByRole("option", { name: "Attach project in Chat" }));
    expect(screen.getByTestId("chat-open")).toBeVisible();
    expect(picker).toHaveBeenCalledTimes(1);
  });
});
