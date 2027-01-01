import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ActivityItem } from "../../activity";
import type { HomeDeepLink } from "../home-links/homeDeepLink";
import type { AttentionItem, HomeCenterSnapshot } from "./api";

const mocks = vi.hoisted(() => ({
  answerInbox: vi.fn<() => Promise<string>>(() => Promise.resolve("ok")),
  pulseAct: vi.fn<() => Promise<Record<string, never>>>(() => Promise.resolve({})),
  workboardResume: vi.fn<
    (id: string, chat: string) => Promise<{ conversationId: string; prompt: string; background: boolean }>
  >(),
  actOnAgentRun: vi.fn<(id: number, action: string) => Promise<unknown[]>>(() => Promise.resolve([])),
  call: vi.fn<(command: string, args?: unknown) => Promise<unknown>>(),
  dismissHomeOpenLoop: vi.fn<(key: string) => Promise<void>>(() => Promise.resolve()),
  pinHomeOpenLoop: vi.fn<(key: string, pinned: boolean) => Promise<boolean>>(() =>
    Promise.resolve(true),
  ),
  snoozeHomeOpenLoop: vi.fn<(key: string, untilMs?: number) => Promise<number>>(() =>
    Promise.resolve(0),
  ),
  acceptHomeOpenLoop: vi.fn<(key: string) => Promise<boolean>>(() => Promise.resolve(true)),
}));

vi.mock("../../Chat", () => ({ newConversationId: () => "shell-new" }));

vi.mock("../../transport", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../transport")>()),
  call: mocks.call,
}));

vi.mock("../../api", () => ({
  answerInbox: mocks.answerInbox,
  pulseAct: mocks.pulseAct,
  workboardResume: mocks.workboardResume,
}));

vi.mock("../agent-inbox/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../agent-inbox/api")>();
  return {
    ...actual,
    actOnAgentRun: mocks.actOnAgentRun,
  };
});

vi.mock("./api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./api")>();
  return {
    ...actual,
    dismissHomeOpenLoop: mocks.dismissHomeOpenLoop,
    pinHomeOpenLoop: mocks.pinHomeOpenLoop,
    snoozeHomeOpenLoop: mocks.snoozeHomeOpenLoop,
    acceptHomeOpenLoop: mocks.acceptHomeOpenLoop,
  };
});

import homeCss from "./HomeCommandCenter.css?raw";
import { HomeCommandCenter } from "./HomeCommandCenter";
import { isConfirmAction, UNDO_TOAST_MS } from "./triage";

function sampleSnapshot(overrides?: Partial<HomeCenterSnapshot["payload"]>): HomeCenterSnapshot {
  return {
    version: 1,
    updatedAtMs: 1_750_000_000_000,
    stale: false,
    payload: {
      needsAttention: {
        total: 6,
        counts: {
          decisions: 2,
          workboard: 1,
          openLoops: 1,
          helperQuestions: 1,
          printerAlerts: 1,
        },
        items: [
          {
            id: "decision_inbox:dec-1",
            source: "decision_inbox",
            title: "Allow file write",
            detail: "Approval waiting",
            severity: "normal",
            targetView: "chat",
            targetId: "chat-1",
            createdAtMs: null,
            actions: [
              { id: "allow", label: "Allow", kind: "approve", risk: "confirm" },
              { id: "deny", label: "Deny", kind: "deny", risk: "low" },
            ],
          },
          {
            id: "printer_alert:card-p1",
            source: "printer_alert",
            title: "K2 Plus filament runout",
            detail: "42% done",
            severity: "high",
            targetView: "print-lab",
            targetId: "k2-plus",
            createdAtMs: 1_750_000_000_000,
            actions: [
              { id: "open_print_lab", label: "Open Print Lab", kind: "nav", risk: "low" },
              { id: "dismiss", label: "Dismiss", kind: "dismiss", risk: "low" },
              { id: "printer_pause", label: "Pause print", kind: "printerControl", risk: "low" },
            ],
          },
          {
            id: "workboard:wb-1",
            source: "workboard",
            title: "Deploy check paused",
            detail: "Paused",
            severity: "normal",
            targetView: "chat",
            targetId: "chat-wb",
            createdAtMs: 1_750_000_000_000,
            actions: [
              { id: "review", label: "Review", kind: "open", risk: "low" },
              { id: "resume", label: "Resume run", kind: "resume", risk: "low" },
            ],
          },
          {
            id: "open_loop:check-logs",
            source: "open_loop",
            title: "Check gateway logs",
            detail: "Open loop",
            whyNow: "Timeout seen in last run",
            targetArtifact: "gateway.log",
            pinned: false,
            severity: "normal",
            targetView: "chat",
            targetId: "check-logs",
            createdAtMs: 1_750_000_000_000,
            actions: [
              { id: "continue", label: "Continue", kind: "open", risk: "low" },
              { id: "pin", label: "Pin", kind: "pin", risk: "low" },
              { id: "snooze", label: "Snooze", kind: "snooze", risk: "low" },
              { id: "dismiss", label: "Dismiss", kind: "dismiss", risk: "low" },
            ],
          },
          {
            id: "helper_question:h-1",
            source: "helper_question",
            title: "Choose build target",
            detail: "Question waiting",
            severity: "normal",
            targetView: "chat",
            targetId: "chat-2",
            createdAtMs: null,
            actions: [
              { id: "open_chat", label: "Answer in chat", kind: "openChat", risk: "low" },
              { id: "dismiss", label: "Cancel ask", kind: "cancel", risk: "low" },
            ],
          },
          {
            id: "decision_inbox:dec-2",
            source: "decision_inbox",
            title: "Run cleanup script",
            detail: "Requires review in chat",
            severity: "high",
            targetView: "chat",
            targetId: "chat-3",
            createdAtMs: null,
            actions: [{ id: "open_chat", label: "Open in chat", kind: "openChat", risk: "low" }],
          },
        ],
      },
      live: {
        activeCount: 2,
        printers: [
          {
            name: "K2 Plus",
            link: "lan",
            lan: true,
            k2Plus: true,
            reachable: true,
            active: true,
            state: "printing",
            file: "bracket.3mf",
            progressPct: 42.4,
            etaSecs: 900,
            layer: 42,
            layers: 100,
            error: null,
            targetView: "print-lab",
          },
        ],
        bgRuns: {
          liveCount: 1,
          jobs: [{ id: "bg:job-7", title: "Index repo", kind: "bg", status: "running" }],
        },
        routines: [],
      },
      whatsNew: {
        items: [
          {
            id: "updates:pending",
            badge: "updated",
            source: "app_update",
            title: "Update ready: 3.17.0",
            summary: "Restart when ready.",
            ago: null,
            targetView: "updates",
            targetId: null,
            risk: "low",
          },
          {
            id: "model_drop:md-1",
            badge: "new",
            source: "model_drop",
            title: "New model: bracket.3mf",
            summary: "Ready in Print Lab.",
            ago: null,
            targetView: "print_lab",
            targetId: "bracket.3mf",
            risk: "low",
          },
          {
            id: "pulse:p-1",
            badge: "new",
            source: "pulse",
            title: "Release notes published",
            summary: "Summary of changes.",
            ago: "2h ago",
            targetView: "pulse",
            targetId: "p-1",
            risk: "low",
          },
          {
            id: "idea:i-1",
            badge: "idea",
            source: "idea",
            title: "Tidy Downloads",
            summary: "Sort old archives.",
            ago: null,
            targetView: "pulse",
            targetId: "i-1",
            risk: "low",
          },
        ],
        pulsePosts: [],
        ideas: [],
        appUpdate: {
          version: "3.16.0",
          channel: "beta",
          updatable: true,
          phase: "ready",
          targetVersion: "3.17.0",
          downloadPct: 100,
          note: null,
          checkFailed: null,
        },
        updatesTile: {
          headline: "3 updates",
          caption: "Waiting",
          detail: null,
          tone: "normal",
          checked: true,
          waitingCount: 3,
        },
        modelDrops: [],
      },
      quickActions: [
        {
          id: "new_chat",
          label: "New chat",
          description: "Start a fresh chat.",
          targetView: "chat",
          targetId: null,
          actionKind: "nav",
          risk: "low",
          badgeCount: null,
          enabled: true,
        },
        {
          id: "open_print_lab",
          label: "Print Lab",
          description: "Live printers.",
          targetView: "print_lab",
          targetId: null,
          actionKind: "nav",
          risk: "low",
          badgeCount: 1,
          enabled: true,
        },
        {
          id: "open_updates",
          label: "Updates",
          description: "Check updates.",
          targetView: "updates",
          targetId: null,
          actionKind: "nav",
          risk: "low",
          badgeCount: 3,
          enabled: true,
        },
      ],
      ...overrides,
    },
  };
}

function emptySnapshot(): HomeCenterSnapshot {
  return sampleSnapshot({
    needsAttention: {
      total: 0,
      counts: { decisions: 0, workboard: 0, openLoops: 0, helperQuestions: 0, printerAlerts: 0 },
      items: [],
    },
    live: {
      activeCount: 0,
      printers: [],
      bgRuns: { liveCount: 0, jobs: [] },
      routines: [],
    },
    whatsNew: {
      items: [],
      pulsePosts: [],
      ideas: [],
      appUpdate: {
        version: "3.16.0",
        channel: "beta",
        updatable: true,
        phase: "idle",
        targetVersion: null,
        downloadPct: null,
        note: null,
        checkFailed: null,
      },
      updatesTile: {
        headline: "Up to date",
        caption: "",
        detail: null,
        tone: "normal",
        checked: true,
        waitingCount: 0,
      },
      modelDrops: [],
    },
  });
}

describe("HomeCommandCenter", () => {
  beforeEach(() => {
    window.localStorage.clear();
    vi.clearAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("renders all 4 zones, caps Needs Attention at 4 + '+N more', and emits exact HomeDeepLink jumps", async () => {
    const user = userEvent.setup();
    const onDeepLink = vi.fn<(link: HomeDeepLink) => void>();
    const activity: ActivityItem[] = [
      {
        key: "chat:chat-live",
        kind: "chat",
        title: "Build summary",
        status: "running",
        detail: "Reading files",
        steps: 2,
        at: Date.now(),
      },
    ];

    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={activity}
        remote={false}
        printLab={true}
        onDeepLink={onDeepLink}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={vi.fn()}
      />,
    );

    // Zone 1: 4 rows initially + "+2 more" toggle.
    const attention = screen.getByRole("region", { name: "Needs attention" });
    expect(within(attention).getAllByRole("listitem")).toHaveLength(4);
    await user.click(within(attention).getByRole("button", { name: "+2 more" }));
    expect(within(attention).getAllByRole("listitem")).toHaveLength(6);

    // Zone 2: Live printer (progress + ETA), bg job, and activity.ts item.
    const live = screen.getByRole("region", { name: "Live and in motion" });
    expect(within(live).getByText(/K2 Plus: bracket\.3mf/)).toBeInTheDocument();
    expect(within(live).getByText(/42%/)).toBeInTheDocument();
    expect(within(live).getByText(/15m left/)).toBeInTheDocument();
    expect(within(live).getByText("Index repo")).toBeInTheDocument();
    expect(within(live).getByText("Build summary")).toBeInTheDocument();

    await user.click(within(live).getByRole("button", { name: /K2 Plus: bracket\.3mf/ }));
    expect(onDeepLink).toHaveBeenLastCalledWith({
      tab: "print-lab",
      anchorId: "printers",
      action: "open",
    });

    await user.click(within(live).getByRole("button", { name: /Build summary/ }));
    expect(onDeepLink).toHaveBeenLastCalledWith({
      tab: "chat",
      entityId: "chat-live",
      action: "open",
    });

    // Zone 3: New, Updated, Idea badges + legacy print_lab normalized to print-lab viewport.
    const whatsNew = screen.getByRole("region", { name: "What's new" });
    expect(within(whatsNew).getAllByText("New")).toHaveLength(2);
    expect(within(whatsNew).getByText("Updated")).toBeInTheDocument();
    expect(within(whatsNew).getByText("Idea")).toBeInTheDocument();

    await user.click(within(whatsNew).getByRole("button", { name: /New model: bracket\.3mf/ }));
    expect(onDeepLink).toHaveBeenLastCalledWith({
      tab: "print-lab",
      anchorId: "viewport",
      entityId: "bracket.3mf",
      action: "open",
    });

    // Zone 4: Quick shortcuts labeled section landmark.
    const quick = screen.getByRole("region", { name: "Quick shortcuts" });
    await user.click(within(quick).getByRole("button", { name: "New chat" }));
    expect(onDeepLink).toHaveBeenLastCalledWith({ tab: "chat", action: "newChat" });
    await user.click(within(quick).getByRole("button", { name: /^Print Lab/ }));
    expect(onDeepLink).toHaveBeenLastCalledWith({
      tab: "print-lab",
      anchorId: "printers",
      action: "open",
    });
  });

  it("shows calm 'All clear' in Needs Attention, auto-hides Live when idle, and renders purposeful What's New empty state", () => {
    render(
      <HomeCommandCenter
        snapshot={emptySnapshot()}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={vi.fn()}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={vi.fn()}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    expect(within(attention).getByText(/All clear/i)).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Live and in motion" })).toBeNull();
    const whatsNew = screen.getByRole("region", { name: "What's new" });
    expect(within(whatsNew).getByText(/all caught up/i)).toBeInTheDocument();
    expect(within(whatsNew).getByRole("button", { name: "Open Pulse" })).toBeInTheDocument();
    expect(within(whatsNew).getByRole("button", { name: "Check updates" })).toBeInTheDocument();
  });

  it("optimistically dismisses reversible items with Undo toast and restores without calling backend when undone", async () => {
    vi.useFakeTimers();
    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={vi.fn()}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={vi.fn()}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    const alertRow = within(attention).getByText("K2 Plus filament runout").closest("li")!;
    fireEvent.click(within(alertRow).getByRole("button", { name: "Dismiss" }));

    expect(within(attention).queryByText("K2 Plus filament runout")).toBeNull();
    expect(mocks.pulseAct).not.toHaveBeenCalled();

    const undoBtn = screen.getByRole("button", { name: "Undo" });
    fireEvent.click(undoBtn);

    expect(within(attention).getByText("K2 Plus filament runout")).toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS + 100);
    });
    expect(mocks.pulseAct).not.toHaveBeenCalled();
  });

  it("commits reversible triage after the Undo toast window expires", async () => {
    vi.useFakeTimers();
    const onReload = vi.fn();
    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={vi.fn()}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={onReload}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    const alertRow = within(attention).getByText("K2 Plus filament runout").closest("li")!;
    fireEvent.click(within(alertRow).getByRole("button", { name: "Dismiss" }));

    expect(mocks.pulseAct).not.toHaveBeenCalled();
    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS);
    });
    expect(mocks.pulseAct).toHaveBeenCalledWith("card-p1", "dismiss");
    expect(onReload).toHaveBeenCalledTimes(1);
  });

  it("Resume and Dismiss Agent Inbox rows via agent_inbox_action with Undo, and Open chat deep-links", async () => {
    vi.useFakeTimers();
    const onDeepLink = vi.fn<(link: HomeDeepLink) => void>();
    const onReload = vi.fn();
    const paused: AttentionItem = {
      id: "agent_inbox:7",
      source: "agent_inbox",
      title: "find the ferry time",
      detail: "Paused",
      severity: "high",
      targetView: "chat",
      targetId: "shell-paused",
      createdAtMs: 1_750_000_000_000,
      actions: [
        { id: "resume", label: "Resume", kind: "resume", risk: "low" },
        { id: "open_chat", label: "Open chat", kind: "openChat", risk: "low" },
        { id: "dismiss", label: "Dismiss", kind: "dismiss", risk: "low" },
      ],
    };
    const failed: AttentionItem = {
      id: "agent_inbox:9",
      source: "agent_inbox",
      title: "count the bolts",
      detail: "Failed",
      severity: "normal",
      targetView: "chat",
      targetId: "shell-failed",
      createdAtMs: 1_750_000_000_000,
      actions: [
        { id: "open_chat", label: "Open chat", kind: "openChat", risk: "low" },
        { id: "dismiss", label: "Dismiss", kind: "dismiss", risk: "low" },
      ],
    };
    const snapshot = sampleSnapshot({
      needsAttention: {
        total: 2,
        counts: {
          decisions: 0,
          workboard: 0,
          openLoops: 0,
          helperQuestions: 0,
          printerAlerts: 0,
          agentInbox: 2,
        },
        items: [paused, failed],
      },
    });

    render(
      <HomeCommandCenter
        snapshot={snapshot}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={onDeepLink}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={onReload}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    expect(within(attention).queryByText(/All clear/i)).toBeNull();
    const pausedRow = within(attention).getByText("find the ferry time").closest("li")!;
    expect(pausedRow).toHaveClass("high");

    fireEvent.click(within(pausedRow).getByRole("button", { name: "Open chat" }));
    expect(onDeepLink).toHaveBeenCalledWith({
      tab: "chat",
      entityId: "shell-paused",
      action: "open",
    });
    expect(mocks.actOnAgentRun).not.toHaveBeenCalled();

    fireEvent.click(within(pausedRow).getByRole("button", { name: "Resume" }));
    expect(within(attention).queryByText("find the ferry time")).toBeNull();
    expect(mocks.actOnAgentRun).not.toHaveBeenCalled();
    expect(screen.getByText(/Resumed: find the ferry time/)).toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS);
    });
    expect(mocks.actOnAgentRun).toHaveBeenCalledWith(7, "resume");
    expect(onReload).toHaveBeenCalled();

    const failedRow = within(attention).getByText("count the bolts").closest("li")!;
    fireEvent.click(within(failedRow).getByRole("button", { name: "Dismiss" }));
    expect(within(attention).queryByText("count the bolts")).toBeNull();
    expect(mocks.actOnAgentRun).toHaveBeenCalledTimes(1);
    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS);
    });
    expect(mocks.actOnAgentRun).toHaveBeenCalledWith(9, "review");
  });

  it("open-loop Dismiss, Snooze, Pin/Unpin, and Continue run immediately with zero popups and zero self-action toasts", async () => {
    const user = userEvent.setup();
    const onReload = vi.fn();
    const onDeepLink = vi.fn<(link: HomeDeepLink) => void>();
    const onUndoToast = vi.fn();
    const view = render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={onDeepLink}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={onReload}
        onUndoToast={onUndoToast}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    const loopRow = () => within(attention).getByText("Check gateway logs").closest("li")!;
    expect(within(loopRow()).getByText("Open loop")).toBeInTheDocument();
    expect(within(loopRow()).getByText("Timeout seen in last run")).toBeInTheDocument();
    expect(
      within(loopRow())
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual([
      "Check gateway logsOpen loopTimeout seen in last run",
      "Continue",
      "Pin",
      "Snooze",
      "Dismiss",
    ]);

    // Pin -> Unpin: zero popup, zero toast, toggles aria-pressed.
    const pinBtn = within(loopRow()).getByRole("button", { name: "Pin Check gateway logs" });
    expect(pinBtn).toHaveAttribute("aria-pressed", "false");
    await user.click(pinBtn);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(onUndoToast).not.toHaveBeenCalled();
    expect(mocks.pinHomeOpenLoop).toHaveBeenLastCalledWith("check-logs", true);
    const unpinBtn = within(loopRow()).getByRole("button", { name: "Unpin Check gateway logs" });
    expect(unpinBtn).toHaveAttribute("aria-pressed", "true");
    await user.click(unpinBtn);
    expect(mocks.pinHomeOpenLoop).toHaveBeenLastCalledWith("check-logs", false);

    // Continue: calls acceptHomeOpenLoop and navigates with zero popup/toast.
    await user.click(within(loopRow()).getByRole("button", { name: "Continue" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(onUndoToast).not.toHaveBeenCalled();
    expect(mocks.acceptHomeOpenLoop).toHaveBeenCalledWith("check-logs");
    expect(onDeepLink).toHaveBeenCalledWith({ tab: "chat", action: "open" });

    // Snooze: hides immediately, zero popup, zero toast.
    await user.click(within(loopRow()).getByRole("button", { name: "Snooze" }));
    expect(within(attention).queryByText("Check gateway logs")).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(onUndoToast).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(mocks.snoozeHomeOpenLoop).toHaveBeenCalledWith("check-logs");

    // Fresh mount for Dismiss: hides immediately, zero popup, zero toast.
    view.unmount();
    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={onDeepLink}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={onReload}
        onUndoToast={onUndoToast}
      />,
    );
    const attention2 = screen.getByRole("region", { name: "Needs attention" });
    const loopRow2 = within(attention2).getByText("Check gateway logs").closest("li")!;
    await user.click(within(loopRow2).getByRole("button", { name: "Dismiss" }));
    expect(within(attention2).queryByText("Check gateway logs")).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(onUndoToast).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(mocks.dismissHomeOpenLoop).toHaveBeenCalledWith("check-logs");
  });

  it("keeps the Open loop metadata badge non-truncating and title clamped to two lines in CSS", () => {
    const css = homeCss.replace(/\/\*[\s\S]*?\*\//g, "");
    const detailRule = css.match(/\.home-attention-detail\s*\{[^}]*\}/)?.[0] ?? "";
    expect(detailRule).toMatch(/flex-shrink:\s*0/);
    expect(detailRule).toMatch(/white-space:\s*nowrap/);
    expect(detailRule).not.toMatch(/text-overflow:\s*ellipsis/);
    expect(detailRule).not.toMatch(/overflow:\s*hidden/);

    const titleRule = css.match(/\.home-attention-title\s*\{[^}]*\}/)?.[0] ?? "";
    expect(titleRule).toMatch(/-webkit-line-clamp:\s*2/);
    expect(titleRule).toMatch(/overflow:\s*hidden/);

    const actionsRule = css.match(/\.home-attention-actions\s*\{[^}]*\}/)?.[0] ?? "";
    expect(actionsRule).toMatch(/flex-wrap:\s*wrap/);
    expect(actionsRule).toMatch(/flex-shrink:\s*0/);
  });

  function renderHome(snapshot: HomeCenterSnapshot) {
    return render(
      <HomeCommandCenter
        snapshot={snapshot}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={vi.fn()}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={vi.fn()}
      />,
    );
  }

  it("Mark all seen clears What's new, never touches Pulse, and stays cleared after a remount", async () => {
    vi.useFakeTimers();
    const first = renderHome(sampleSnapshot());

    const whatsNew = screen.getByRole("region", { name: "What's new" });
    fireEvent.click(within(whatsNew).getByRole("button", { name: "Mark all seen" }));
    expect(within(whatsNew).getByText(/all caught up/i)).toBeInTheDocument();
    // Nothing unseen is left, so there is nothing to click again.
    expect(within(whatsNew).queryByRole("button", { name: "Mark all seen" })).toBeNull();

    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS + 100);
    });
    expect(mocks.pulseAct).not.toHaveBeenCalled();

    // The cards are still in the snapshot (Pulse kept them); Home remembers they were seen.
    first.unmount();
    renderHome(sampleSnapshot());
    expect(screen.getByText(/all caught up/i)).toBeInTheDocument();
  });

  it("Mark all seen covers items past the visible six, and a later post still shows", () => {
    const base = sampleSnapshot();
    const post = (n: number) => ({
      ...base.payload.whatsNew.items[2]!,
      id: `pulse:bulk-${n}`,
      title: `Bulk post ${n}`,
    });
    const withPosts = (count: number) =>
      sampleSnapshot({
        whatsNew: {
          ...base.payload.whatsNew,
          items: Array.from({ length: count }, (_, i) => post(i + 1)),
        },
      });
    const first = renderHome(withPosts(9));
    const whatsNew = screen.getByRole("region", { name: "What's new" });
    expect(within(whatsNew).getAllByRole("listitem")).toHaveLength(6);
    fireEvent.click(within(whatsNew).getByRole("button", { name: "Mark all seen" }));
    expect(within(whatsNew).getByText(/all caught up/i)).toBeInTheDocument();
    expect(screen.getByText("Marked 9 items seen")).toBeInTheDocument();

    first.unmount();
    renderHome(withPosts(10));
    const again = screen.getByRole("region", { name: "What's new" });
    expect(within(again).getAllByRole("listitem")).toHaveLength(1);
    expect(within(again).getByText("Bulk post 10")).toBeInTheDocument();
  });

  it("shows a seen card again when the same card reports something new", () => {
    const base = sampleSnapshot();
    const failure = (at: number, title: string) =>
      sampleSnapshot({
        whatsNew: {
          ...base.payload.whatsNew,
          items: [
            {
              ...base.payload.whatsNew.items[2]!,
              id: "pulse:fail-workflow:w1",
              seenKey: `pulse:fail-workflow:w1@${at}`,
              title,
            },
          ],
        },
      });
    const first = renderHome(failure(1, "Nightly blocked"));
    fireEvent.click(screen.getByRole("button", { name: "Mark all seen" }));
    expect(screen.queryByText("Nightly blocked")).toBeNull();

    first.unmount();
    renderHome(failure(2, "Nightly blocked again"));
    expect(screen.getByText("Nightly blocked again")).toBeInTheDocument();
  });

  it("the Pulse shortcut's badge counts what is still unseen on Home", () => {
    const base = sampleSnapshot();
    const openPulse = {
      ...base.payload.quickActions[0]!,
      id: "open_pulse",
      label: "Pulse",
      targetView: "pulse",
      badgeCount: 4,
    };
    renderHome(sampleSnapshot({ quickActions: [openPulse] }));
    const chip = within(screen.getByRole("region", { name: "Quick shortcuts" }))
      .getAllByRole("button")
      .find((b) => b.classList.contains("home-quick-chip") && b.textContent?.startsWith("Pulse"))!;
    expect(chip).toHaveTextContent("Pulse4");
    fireEvent.click(screen.getByRole("button", { name: "Mark all seen" }));
    expect(chip.textContent).toBe("Pulse");
  });

  it("Undo brings back what Mark all seen cleared, also after a remount", () => {
    const first = renderHome(sampleSnapshot());
    const whatsNew = screen.getByRole("region", { name: "What's new" });
    fireEvent.click(within(whatsNew).getByRole("button", { name: "Mark all seen" }));
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(within(whatsNew).getByText("Release notes published")).toBeInTheDocument();

    first.unmount();
    renderHome(sampleSnapshot());
    expect(screen.getByText("Release notes published")).toBeInTheDocument();
  });

  it("Dismiss on a What's new card only marks it seen; Snooze still snoozes it in Pulse", async () => {
    vi.useFakeTimers();
    renderHome(sampleSnapshot());
    const whatsNew = screen.getByRole("region", { name: "What's new" });
    const card = (title: string) => within(whatsNew).getByText(title).closest("li")!;

    fireEvent.click(within(card("Release notes published")).getByRole("button", { name: "Dismiss" }));
    expect(within(whatsNew).queryByText("Release notes published")).toBeNull();
    expect(within(whatsNew).getByText("Tidy Downloads")).toBeInTheDocument();
    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS + 100);
    });
    expect(mocks.pulseAct).not.toHaveBeenCalled();

    fireEvent.click(within(card("Tidy Downloads")).getByRole("button", { name: "Snooze" }));
    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS + 100);
    });
    expect(mocks.pulseAct.mock.calls).toEqual([["i-1", "snooze"]]);
  });

  it("opens consequence-labeled confirmation sheet for approve without optimistic success", async () => {
    const user = userEvent.setup();
    let resolveAllow!: (value: string) => void;
    mocks.answerInbox.mockImplementationOnce(
      () =>
        new Promise<string>((resolve) => {
          resolveAllow = resolve;
        }),
    );

    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={vi.fn()}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={vi.fn()}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    const allowRow = within(attention).getByText("Allow file write").closest("li")!;
    await user.click(within(allowRow).getByRole("button", { name: "Allow" }));

    const dialog = screen.getByRole("alertdialog");
    // Item is NOT optimistically removed.
    expect(within(attention).getByText("Allow file write")).toBeInTheDocument();
    // Consequence-labeled buttons only — never Yes/No.
    expect(within(dialog).queryByRole("button", { name: /^yes$/i })).toBeNull();
    expect(within(dialog).queryByRole("button", { name: /^no$/i })).toBeNull();

    const confirmBtn = within(dialog).getByRole("button", { name: "Allow action" });
    expect(within(dialog).getByRole("button", { name: "Keep waiting" })).toBeInTheDocument();

    await user.click(confirmBtn);
    expect(within(dialog).getByRole("button", { name: "Working…" })).toBeDisabled();
    expect(mocks.answerInbox).toHaveBeenCalledWith("chat-1", "dec-1", "permission", true);

    await act(async () => {
      resolveAllow("allowed");
    });

    await waitFor(() => {
      expect(within(dialog).getByText("Confirmed")).toBeInTheDocument();
    });
    expect(within(dialog).getByText("Allowed: Allow file write")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Done" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  describe("one-click and printer actions", () => {
    const TELEMETRY = {
      name: "Bench",
      reachable: true,
      error: null as string | null,
      state: "printing" as string | null,
      file: "gear.gcode" as string | null,
    };
    let telemetry = TELEMETRY;
    let tier = 1;
    let approve: () => Promise<{ confirmed: boolean }>;

    beforeEach(() => {
      telemetry = TELEMETRY;
      tier = 1;
      approve = () => Promise.resolve({ confirmed: true });
      mocks.call.mockReset().mockImplementation((command, args) => {
        if (command === "print_lab_telemetry") return Promise.resolve(telemetry);
        if (command === "printer_control_prepare") {
          const { control } = (args as { request: { control: { kind: string } } }).request;
          return Promise.resolve({
            id: "card-1",
            tier: control.kind === "cancel" ? 2 : tier,
            printer: "Bench",
            address: "192.168.1.50",
            title: "",
            details: [],
            confirm: `${control.kind[0]!.toUpperCase()}${control.kind.slice(1)} print`,
          });
        }
        if (command === "printer_control_approve") return approve();
        return Promise.resolve(undefined);
      });
    });

    const LIVE: HomeCenterSnapshot["payload"]["live"] = {
      ...emptySnapshot().payload.live,
      printers: [
        {
          name: "Bench",
          link: "192.168.1.50",
          lan: true,
          k2Plus: false,
          reachable: true,
          active: true,
          state: "printing",
          file: "gear.gcode",
          progressPct: 42,
          etaSecs: 900,
          layer: null,
          layers: null,
          error: null,
          targetView: "print-lab",
        },
      ],
    };

    const act3 = (id: string, label: string, kind: string, risk: string) => ({ id, label, kind, risk });
    const item = (over: Partial<AttentionItem>): AttentionItem => ({
      id: "printer_alert:card-p1",
      source: "printer_alert",
      title: "Bench print alert",
      detail: "42%",
      severity: "normal",
      targetView: "print-lab",
      targetId: "192.168.1.50:7125",
      controlPrinter: "Bench",
      createdAtMs: null,
      actions: [
        act3("open_print_lab", "Open Print Lab", "nav", "low"),
        act3("printer_pause", "Pause print", "printerControl", "low"),
        act3("printer_resume", "Resume print", "printerControl", "low"),
        act3("printer_cancel", "Cancel print", "printerControl", "confirm"),
      ],
      ...over,
    });

    function show(attention: AttentionItem, printLab = true) {
      const on = { deepLink: vi.fn(), askNow: vi.fn(), resumeRun: vi.fn(), reload: vi.fn() };
      const base = emptySnapshot();
      render(
        <HomeCommandCenter
          snapshot={{
            ...base,
            payload: {
              ...base.payload,
              needsAttention: { ...base.payload.needsAttention, total: 1, items: [attention] },
              live: LIVE,
            },
          }}
          refreshing={false}
          activity={[]}
          remote={false}
          printLab={printLab}
          onDeepLink={on.deepLink}
          onAskNow={on.askNow}
          onResumeRun={on.resumeRun}
          onReload={on.reload}
        />,
      );
      return on;
    }
    const row = () => within(screen.getByRole("region", { name: "Needs attention" })).getByRole("listitem");
    const press = (name: string) => userEvent.click(within(row()).getByRole("button", { name }));
    const commands = () => mocks.call.mock.calls.map(([command]) => command);

    it.each([
      ["Pause print", "pause", "printing"],
      ["Resume print", "resume", "paused"],
    ])("%s sends the control to the printer on one click", async (label, kind, state) => {
      telemetry = { ...TELEMETRY, state };
      const on = show(item({}));
      await press(label);
      expect(screen.queryByRole("alertdialog")).toBeNull();
      expect(
        await within(row()).findByText(`Bench confirmed: ${label}.`),
      ).toHaveAttribute("role", "status");
      expect(mocks.call.mock.calls).toEqual([
        ["print_lab_telemetry", { name: "Bench" }],
        [
          "printer_control_prepare",
          { request: { printer: "Bench", control: { kind }, state, file: "gear.gcode" } },
        ],
        ["printer_control_approve", { id: "card-1" }],
      ]);
      expect(on.askNow).not.toHaveBeenCalled();
      expect(on.reload).toHaveBeenCalledTimes(1);
    });

    it("stays one click on a snapshot an older version cached as confirm", async () => {
      show(item({ actions: [act3("printer_pause", "Pause print", "printerControl", "confirm")] }));
      await press("Pause print");
      expect(screen.queryByRole("alertdialog")).toBeNull();
      expect(await within(row()).findByText("Bench confirmed: Pause print.")).toBeInTheDocument();
    });

    it("sends one control for a double click", async () => {
      let finish!: (result: { confirmed: boolean }) => void;
      approve = () => new Promise((resolve) => (finish = resolve));
      show(item({}));
      await press("Pause print");
      expect(within(row()).getByText("Pausing the print…")).toBeInTheDocument();
      await press("Pause print");
      await press("Cancel print");
      expect(screen.queryByRole("alertdialog")).toBeNull();
      expect(commands().filter((c) => c === "printer_control_approve")).toHaveLength(1);
      await act(async () => finish({ confirmed: false }));
      expect(within(row()).getByText(/hasn't confirmed it/)).toBeInTheDocument();
    });

    it("shows a printer's refusal on the row, and Try again sends it again", async () => {
      approve = () => Promise.reject(new Error("It did not run: the printer said no"));
      const on = show(item({}));
      await press("Pause print");
      expect(await within(row()).findByRole("alert")).toHaveTextContent("It did not run: the printer said no");
      expect(on.reload).not.toHaveBeenCalled();

      approve = () => Promise.resolve({ confirmed: true });
      await press("Try again");
      expect(await within(row()).findByText("Bench confirmed: Pause print.")).toBeInTheDocument();
      expect(within(row()).queryByRole("alert")).toBeNull();
    });

    it("says an offline printer isn't answering and sends nothing", async () => {
      telemetry = { ...TELEMETRY, reachable: false, error: "os error 113", state: null, file: null };
      show(item({}));
      await press("Pause print");
      expect(await within(row()).findByRole("alert")).toHaveTextContent(
        "Nothing was sent: Bench isn't answering. Check that it's on and connected to your network.",
      );
      expect(commands()).toEqual(["print_lab_telemetry"]);
    });

    it("never approves a one-click control the backend wants confirmed", async () => {
      tier = 2;
      show(item({}));
      await press("Pause print");
      expect(await within(row()).findByRole("alert")).toHaveTextContent("Nothing was sent");
      expect(commands()).toEqual(["print_lab_telemetry", "printer_control_prepare", "printer_control_discard"]);
    });

    it("Cancel print asks once, then says Confirmed only after the printer does", async () => {
      approve = () => Promise.reject(new Error("It did not run: the printer said no"));
      const on = show(item({}));
      await press("Cancel print");
      const dialog = screen.getByRole("alertdialog");
      expect(within(dialog).getByText(/Bench stops gear\.gcode for good/)).toBeInTheDocument();
      expect(mocks.call).not.toHaveBeenCalled();

      await userEvent.click(within(dialog).getByRole("button", { name: "Cancel print job" }));
      expect(await within(dialog).findByRole("alert")).toHaveTextContent("the printer said no");
      expect(within(dialog).queryByText("Confirmed")).toBeNull();

      approve = () => Promise.resolve({ confirmed: true });
      await userEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
      expect(await within(dialog).findByRole("heading", { name: "Confirmed" })).toBeInTheDocument();
      expect(within(dialog).getByText("Bench confirmed: Cancel print.")).toBeInTheDocument();
      expect(mocks.call).toHaveBeenCalledWith("printer_control_prepare", {
        request: { printer: "Bench", control: { kind: "cancel" }, state: "printing", file: "gear.gcode" },
      });
      expect(on.askNow).not.toHaveBeenCalled();
    });

    it("doesn't say Confirmed for a cancel the printer hasn't confirmed", async () => {
      approve = () => Promise.resolve({ confirmed: false });
      show(item({}));
      await press("Cancel print");
      await userEvent.click(screen.getByRole("button", { name: "Cancel print job" }));
      expect(await screen.findByRole("heading", { name: "Sent, not confirmed yet" })).toBeInTheDocument();
    });

    it("never cancels a different print from the one the sheet named", async () => {
      telemetry = { ...TELEMETRY, file: "other.gcode" };
      show(item({}));
      await press("Cancel print");
      await userEvent.click(screen.getByRole("button", { name: "Cancel print job" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Bench is no longer printing gear.gcode");
      expect(commands()).toEqual(["print_lab_telemetry"]);
    });

    it.each([
      ["the printer has no direct control", null, true],
      ["Print Lab is off", "Bench", false],
    ])("asks in Chat when %s", async (_why, controlPrinter, printLab) => {
      const on = show(item({ controlPrinter }), printLab);
      await press("Pause print");
      expect(on.askNow).toHaveBeenCalledWith("Pause the current print job on 192.168.1.50:7125.");
      expect(await within(row()).findByText(/Nothing has gone to the printer yet/)).toBeInTheDocument();

      await press("Cancel print");
      await userEvent.click(screen.getByRole("button", { name: "Ask in Chat to cancel" }));
      expect(on.askNow).toHaveBeenLastCalledWith("Cancel the current print job on 192.168.1.50:7125.");
      expect(await screen.findByRole("heading", { name: "Asked in Chat" })).toBeInTheDocument();
      expect(mocks.call).not.toHaveBeenCalled();
    });

    it("Open in chat opens a hard permission's chat on one click and answers nothing", async () => {
      const on = show(
        item({
          id: "decision_inbox:dec-2",
          source: "decision_inbox",
          targetView: "chat",
          targetId: "chat-3",
          actions: [act3("open_chat", "Open in chat", "openChat", "confirm")],
        }),
      );
      await press("Open in chat");
      expect(screen.queryByRole("alertdialog")).toBeNull();
      expect(on.deepLink).toHaveBeenCalledWith({ tab: "chat", entityId: "chat-3", action: "open" });
      expect(mocks.answerInbox).not.toHaveBeenCalled();
    });

    const RUN = item({
      id: "workboard:wb-1",
      source: "workboard",
      targetView: "workboard",
      targetId: "wb-1",
      actions: [act3("resume", "Resume run", "resume", "low")],
    });

    it("Resume run sends the run's prompt in its chat on one click", async () => {
      mocks.workboardResume.mockResolvedValueOnce({
        conversationId: "shell-run",
        prompt: "Pick up where you left off.",
        background: false,
      });
      const on = show(RUN);
      await press("Resume run");
      expect(screen.queryByRole("alertdialog")).toBeNull();
      await waitFor(() =>
        expect(on.resumeRun).toHaveBeenCalledWith({
          conversationId: "shell-run",
          prompt: "Pick up where you left off.",
        }),
      );
      // A run with no chat in this app needs a new one to resume in.
      expect(mocks.workboardResume).toHaveBeenCalledWith("wb-1", expect.stringMatching(/^shell-/));
    });

    it("Resume run stays on Home for a background run, and shows a failure with Try again", async () => {
      mocks.workboardResume
        .mockRejectedValueOnce(new Error("Runner busy"))
        .mockResolvedValueOnce({ conversationId: "", prompt: "", background: true });
      const on = show(RUN);
      await press("Resume run");
      expect(await within(row()).findByRole("alert")).toHaveTextContent("Runner busy");
      await press("Try again");
      expect(await within(row()).findByText(/Resumed in the background/)).toBeInTheDocument();
      expect(on.resumeRun).not.toHaveBeenCalled();
    });

    it.each(["approve", "destructive", "spend", "externalSend"])("%s still asks first", (kind) => {
      expect(isConfirmAction(act3("x", "Do it", kind, "low"))).toBe(true);
    });
  });

  it("uses aria-labelledby landmarks, ranks shortcuts by frecency with Pin and Reset ranking", async () => {
    const user = userEvent.setup();
    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={[
          {
            key: "chat:chat-live",
            kind: "chat",
            title: "Build summary",
            status: "running",
            detail: "Reading files",
            steps: 1,
            at: Date.now(),
          },
        ]}
        remote={false}
        printLab={true}
        onDeepLink={vi.fn()}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={vi.fn()}
      />,
    );

    // Every zone is a labeled <section aria-labelledby> landmark.
    for (const name of ["Needs attention", "Live and in motion", "What's new", "Quick shortcuts"]) {
      const region = screen.getByRole("region", { name });
      expect(region.tagName).toBe("SECTION");
      expect(region).toHaveAttribute("aria-labelledby");
    }

    const quick = screen.getByRole("region", { name: "Quick shortcuts" });
    // Recent entities included: thread ("Build summary"), model ("bracket.3mf"), objective ("Deploy check paused").
    expect(within(quick).getByRole("button", { name: "Build summary" })).toBeInTheDocument();
    expect(within(quick).getByRole("button", { name: "bracket.3mf" })).toBeInTheDocument();
    expect(within(quick).getByRole("button", { name: "Deploy check paused" })).toBeInTheDocument();

    const firstLabel = () =>
      quick.querySelector<HTMLButtonElement>(".home-quick-chip")?.textContent?.trim();

    expect(firstLabel()).toBe("New chat");
    // Using a shortcut boosts it to the top.
    await user.click(within(quick).getByRole("button", { name: "bracket.3mf" }));
    expect(firstLabel()).toBe("bracket.3mf");

    // Pinning keeps Updates above higher-count shortcuts.
    await user.click(within(quick).getByRole("button", { name: "Pin Updates" }));
    expect(firstLabel()).toContain("Updates");
    expect(within(quick).getByRole("button", { name: "Unpin Updates" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    // Reset ranking restores default order and hides the Reset button.
    await user.click(within(quick).getByRole("button", { name: "Reset ranking" }));
    expect(firstLabel()).toBe("New chat");
    expect(within(quick).queryByRole("button", { name: "Reset ranking" })).toBeNull();
  });

  it("scopes J/K and 1-3 triage hotkeys to Needs attention and ignores editable inputs", async () => {
    const user = userEvent.setup();
    render(
      <div>
        <input aria-label="Search outside" />
        <HomeCommandCenter
          snapshot={sampleSnapshot()}
          refreshing={false}
          activity={[]}
          remote={false}
          printLab={true}
          onDeepLink={vi.fn()}
          onAskNow={vi.fn()}
          onResumeRun={vi.fn()}
          onReload={vi.fn()}
        />
      </div>,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    const rows = within(attention).getAllByRole("listitem");
    const firstJump = rows[0]!.querySelector<HTMLButtonElement>("[data-triage-jump]")!;
    const secondJump = rows[1]!.querySelector<HTMLButtonElement>("[data-triage-jump]")!;

    // Outside focus: typing J/1 does nothing.
    const input = screen.getByLabelText("Search outside");
    input.focus();
    await user.keyboard("j1");
    expect(input).toHaveFocus();
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Inside Needs attention: J moves down, K moves up, 1 triggers first action pill (Allow -> confirm sheet).
    firstJump.focus();
    await user.keyboard("j");
    expect(secondJump).toHaveFocus();
    await user.keyboard("k");
    expect(firstJump).toHaveFocus();
    await user.keyboard("1");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Keep waiting" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Focus on Quick shortcuts (outside Needs attention): J/1 do not trigger triage actions.
    const newChatBtn = within(screen.getByRole("region", { name: "Quick shortcuts" })).getByRole(
      "button",
      { name: "New chat" },
    );
    newChatBtn.focus();
    await user.keyboard("j1");
    expect(newChatBtn).toHaveFocus();
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("shows rows with nowhere to go as plain text and J/K steps past them", async () => {
    const user = userEvent.setup();
    const onDeepLink = vi.fn<(link: HomeDeepLink) => void>();
    const { payload } = sampleSnapshot();
    const [first, , third] = payload.needsAttention.items;
    // A newer backend can send a source and view this window does not know yet.
    const unknown = {
      ...first!,
      id: "future:f-1",
      source: "future",
      title: "Something new",
      targetView: "not_a_view",
      targetId: null,
      actions: [
        { id: "open", label: "Open", kind: "open", risk: "low" },
        { id: "wipe", label: "Wipe", kind: "destructive", risk: "confirm" },
        { id: "dismiss", label: "Dismiss", kind: "dismiss", risk: "low" },
      ],
    } as unknown as (typeof payload.needsAttention.items)[number];
    const news = {
      ...payload.whatsNew.items[0]!,
      id: "future:n-1",
      source: "future",
      title: "Unknown news",
      targetView: "not_a_view",
    } as unknown as (typeof payload.whatsNew.items)[number];
    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot({
          needsAttention: { ...payload.needsAttention, items: [first!, unknown, third!] },
          whatsNew: { ...payload.whatsNew, items: [news] },
        })}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={onDeepLink}
        onAskNow={vi.fn()}
        onResumeRun={vi.fn()}
        onReload={vi.fn()}
      />,
    );

    const row = screen.getByText("Something new").closest("li")!;
    expect(within(row).getAllByRole("button").map((b) => b.textContent)).toEqual(["Dismiss"]);
    const card = screen.getByText("Unknown news").closest("li")!;
    expect(within(card).getAllByRole("button").map((b) => b.textContent)).toEqual(["Dismiss"]);
    await user.click(screen.getByText("Something new"));
    await user.click(screen.getByText("Unknown news"));
    expect(onDeepLink).not.toHaveBeenCalled();

    const attention = within(screen.getByRole("region", { name: "Needs attention" }));
    const above = attention.getByRole("button", { name: /^Allow file write/ });
    const below = attention.getByRole("button", { name: /^Deploy check paused/ });
    above.focus();
    await user.keyboard("j");
    expect(below).toHaveFocus();
    await user.keyboard("k");
    expect(above).toHaveFocus();

    // From an action inside the plain row, J and K go to its neighbours.
    const dismiss = within(row).getByRole("button", { name: "Dismiss" });
    dismiss.focus();
    await user.keyboard("j");
    expect(below).toHaveFocus();
    dismiss.focus();
    await user.keyboard("k");
    expect(above).toHaveFocus();
  });
});
