import "@testing-library/jest-dom/vitest";
import { useEffect, useState } from "react";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Capabilities } from "./api";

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

vi.mock("./gameSession", () => ({
  onGameSession: () => Promise.resolve(() => {}),
  onGameCompanionNotice: () => Promise.resolve(() => {}),
}));
vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return { ...chatTabApiStubs(), ...api };
});

let chatIds = 0;
let codeIds = 0;

vi.mock("./Chat", () => ({
  newConversationId: () => `shell-chat-${++chatIds}`,
  Chat: ({
    prefill,
    onConversation,
  }: {
    prefill?: { text: string; n: number; conversationId?: string };
    onConversation?: (id: string) => void;
  }) => {
    const [id, setId] = useState(() => `shell-chat-start`);
    useEffect(() => {
      onConversation?.(id);
    }, [id, onConversation]);
    useEffect(() => {
      if (prefill?.conversationId && prefill.conversationId !== id) {
        setId(prefill.conversationId);
      }
    }, [prefill, id]);
    return (
      <div>
        <p data-testid="hangout-session">{id}</p>
        <button type="button" onClick={() => setId(`shell-chat-${++chatIds}`)}>
          New chat
        </button>
      </div>
    );
  },
}));

vi.mock("./Code", () => ({
  Code: ({
    shown,
    onSession,
  }: {
    shown: boolean;
    onSession?: (id: string) => void;
  }) => {
    const [id, setId] = useState(() => `shell-code-start`);
    useEffect(() => {
      onSession?.(id);
    }, [id, onSession]);
    return (
      <div hidden={!shown}>
        <p data-testid="code-session">{id}</p>
        <button type="button" onClick={() => setId(`shell-code-${++codeIds}`)}>
          New session
        </button>
        <button type="button" onClick={() => setId("shell-chat-start")}>
          Open Hangout id in Code
        </button>
      </div>
    );
  },
}));

vi.mock("./Journal", () => ({ Journal: () => null }));
vi.mock("./History", () => ({ History: () => null }));
vi.mock("./Workboard", () => ({ Workboard: () => null }));
vi.mock("./Automations", () => ({ Automations: () => null, resultLine: () => "" }));
vi.mock("./Memory", () => ({ Memory: () => null }));
vi.mock("./Agents", () => ({ Agents: () => null }));
vi.mock("./Connectors", () => ({ Connectors: () => null }));
vi.mock("./Devices", () => ({ Devices: () => null }));
vi.mock("./Skills", () => ({ Skills: () => null }));
vi.mock("./Home", () => ({ Home: () => null }));
vi.mock("./Objectives", () => ({ Objectives: () => null }));
vi.mock("./Pulse", () => ({ Pulse: () => null }));
vi.mock("./Settings", () => ({ Settings: () => null }));
vi.mock("./Library", () => ({ Library: () => null }));
vi.mock("./Mods", () => ({ Mods: () => null }));
vi.mock("./UpdatesDrivers", () => ({ UpdatesDrivers: () => null }));
vi.mock("./CommandBox", () => ({ CommandBox: () => null }));
vi.mock("./Fleet", () => ({ Fleet: () => null }));
vi.mock("./Team", () => ({ Team: () => null }));
vi.mock("./Meetings", () => ({ Meetings: () => null }));
vi.mock("./Marketplace", () => ({ Marketplace: () => null }));
vi.mock("./ChatSide", () => ({
  ChatLeft: () => null,
  ChatSide: () => null,
  ChatSnapshot: () => null,
}));
vi.mock("./features/first-run/autoSetupNote", () => ({
  AutoNote: () => null,
  useAutoSetup: () => ({ reply: null }),
}));
vi.mock("./features/first-run/FirstRun", () => ({ FirstRun: () => null }));
vi.mock("./AutoSetup", () => ({
  AutoNote: () => null,
  FirstRun: () => null,
  useAutoSetup: () => ({ reply: null }),
}));
vi.mock("./GetToKnowYou", () => ({ OnboardStage: () => null }));

vi.mock("./transport", async (original) => ({
  ...(await original()),
  inShell: () => true,
}));

import { App } from "./App";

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

describe("Chat and Code session isolation (Order 0.116)", () => {
  beforeEach(() => {
    chatHandlers.length = 0;
    chatIds = 0;
    codeIds = 0;
    api.getCapabilities.mockReset().mockResolvedValue(DESKTOP);
    api.getSettings.mockClear();
  });

  it("New Chat in Chat leaves the Code session id unchanged", async () => {
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Code" }));
    const codeBefore = (await screen.findByTestId("code-session")).textContent;
    expect(codeBefore).toBe("shell-code-start");

    await userEvent.click(screen.getByRole("button", { name: "Chat" }));
    const chatBefore = (await screen.findByTestId("hangout-session")).textContent;
    expect(chatBefore).toBe("shell-chat-start");

    await userEvent.click(screen.getByRole("button", { name: "New chat" }));
    await waitFor(() =>
      expect(screen.getByTestId("hangout-session").textContent).not.toBe(chatBefore),
    );
    const chatAfter = screen.getByTestId("hangout-session").textContent;
    expect(chatAfter).toMatch(/^shell-chat-\d+$/);
    expect(chatAfter).not.toBe(chatBefore);

    await userEvent.click(screen.getByRole("button", { name: "Code" }));
    expect(screen.getByTestId("code-session").textContent).toBe(codeBefore);
  });

  it("New Session in Code leaves the Chat thread id unchanged", async () => {
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    const chatBefore = (await screen.findByTestId("hangout-session")).textContent;
    expect(chatBefore).toBe("shell-chat-start");

    await userEvent.click(screen.getByRole("button", { name: "Code" }));
    const codeBefore = (await screen.findByTestId("code-session")).textContent;
    expect(codeBefore).toBe("shell-code-start");

    await userEvent.click(screen.getByRole("button", { name: "New session" }));
    await waitFor(() =>
      expect(screen.getByTestId("code-session").textContent).not.toBe(codeBefore),
    );
    const codeAfter = screen.getByTestId("code-session").textContent;
    expect(codeAfter).toMatch(/^shell-code-\d+$/);
    expect(codeAfter).not.toBe(codeBefore);

    // Code New Session must not vacate Hangout even when ids could collide.
    await userEvent.click(screen.getByRole("button", { name: "Chat" }));
    expect(screen.getByTestId("hangout-session").textContent).toBe(chatBefore);
  });

  it("Code taking Hangout's open id does not force a fresh Chat thread", async () => {
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Chat" }));
    const chatBefore = (await screen.findByTestId("hangout-session")).textContent!;
    expect(chatBefore).toBe("shell-chat-start");

    await userEvent.click(screen.getByRole("button", { name: "Code" }));
    await userEvent.click(screen.getByRole("button", { name: "Open Hangout id in Code" }));
    await waitFor(() =>
      expect(screen.getByTestId("code-session").textContent).toBe("shell-chat-start"),
    );

    await userEvent.click(screen.getByRole("button", { name: "Chat" }));
    expect(screen.getByTestId("hangout-session").textContent).toBe(chatBefore);
    expect(screen.queryByText(/in shell-chat-/)).toBeNull();
  });
});
