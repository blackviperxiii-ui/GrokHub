import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ActivityItem } from "../../activity";
import type { HomeDeepLink } from "../home-links/homeDeepLink";
import type { HomeCenterSnapshot } from "./api";

const mocks = vi.hoisted(() => ({
  answerInbox: vi.fn<() => Promise<string>>(() => Promise.resolve("ok")),
  pulseAct: vi.fn<() => Promise<Record<string, never>>>(() => Promise.resolve({})),
  workboardResume: vi.fn<() => Promise<Record<string, never>>>(() => Promise.resolve({})),
  dismissHomeOpenLoop: vi.fn<(key: string) => Promise<void>>(() => Promise.resolve()),
}));

vi.mock("../../api", () => ({
  answerInbox: mocks.answerInbox,
  pulseAct: mocks.pulseAct,
  workboardResume: mocks.workboardResume,
}));

vi.mock("./api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./api")>();
  return {
    ...actual,
    dismissHomeOpenLoop: mocks.dismissHomeOpenLoop,
  };
});

import { HomeCommandCenter } from "./HomeCommandCenter";
import { UNDO_TOAST_MS } from "./triage";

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
              { id: "printer_pause", label: "Pause print", kind: "printerControl", risk: "confirm" },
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
              { id: "resume", label: "Resume run", kind: "resume", risk: "confirm" },
            ],
          },
          {
            id: "open_loop:check-logs",
            source: "open_loop",
            title: "Check gateway logs",
            detail: "Open loop",
            severity: "normal",
            targetView: "chat",
            targetId: "check-logs",
            createdAtMs: 1_750_000_000_000,
            actions: [
              { id: "continue", label: "Continue", kind: "open", risk: "low" },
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
            actions: [{ id: "open_chat", label: "Open in chat", kind: "openChat", risk: "confirm" }],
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
        onReload={vi.fn()}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    const loopRow = within(attention).getByText("Check gateway logs").closest("li")!;
    fireEvent.click(within(loopRow).getByRole("button", { name: "Dismiss" }));

    expect(within(attention).queryByText("Check gateway logs")).toBeNull();
    expect(mocks.dismissHomeOpenLoop).not.toHaveBeenCalled();

    const undoBtn = screen.getByRole("button", { name: "Undo" });
    fireEvent.click(undoBtn);

    expect(within(attention).getByText("Check gateway logs")).toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS + 100);
    });
    expect(mocks.dismissHomeOpenLoop).not.toHaveBeenCalled();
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
        onReload={onReload}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });
    const loopRow = within(attention).getByText("Check gateway logs").closest("li")!;
    fireEvent.click(within(loopRow).getByRole("button", { name: "Dismiss" }));

    expect(mocks.dismissHomeOpenLoop).not.toHaveBeenCalled();
    await act(async () => {
      vi.advanceTimersByTime(UNDO_TOAST_MS);
    });
    expect(mocks.dismissHomeOpenLoop).toHaveBeenCalledWith("check-logs");
    expect(onReload).toHaveBeenCalledTimes(1);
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

  it("opens consequence-labeled confirmation sheet for approve & printer actions without optimistic success", async () => {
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

  it("confirms physical printer actions via onAskNow and shows inline alert on confirm failure", async () => {
    const user = userEvent.setup();
    const onAskNow = vi.fn();
    mocks.workboardResume.mockRejectedValueOnce(new Error("Runner busy"));

    render(
      <HomeCommandCenter
        snapshot={sampleSnapshot()}
        refreshing={false}
        activity={[]}
        remote={false}
        printLab={true}
        onDeepLink={vi.fn()}
        onAskNow={onAskNow}
        onReload={vi.fn()}
      />,
    );

    const attention = screen.getByRole("region", { name: "Needs attention" });

    // Physical printer pause requires confirmation sheet with consequence-labeled buttons.
    const printerRow = within(attention).getByText("K2 Plus filament runout").closest("li")!;
    await user.click(within(printerRow).getByRole("button", { name: "Pause print" }));
    let dialog = screen.getByRole("alertdialog");
    expect(within(dialog).queryByRole("button", { name: /^yes$/i })).toBeNull();
    expect(within(dialog).queryByRole("button", { name: /^no$/i })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Keep printing" })).toBeInTheDocument();
    expect(onAskNow).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "Pause print on printer" }));
    expect(onAskNow).toHaveBeenCalledWith("Pause the current print job on k2-plus.");
    await waitFor(() => expect(within(dialog).getByText("Confirmed")).toBeInTheDocument());
    await user.click(within(dialog).getByRole("button", { name: "Done" }));

    // Failed resume keeps the sheet open with role="alert" and does not remove the item.
    const wbRow = within(attention).getByText("Deploy check paused").closest("li")!;
    await user.click(within(wbRow).getByRole("button", { name: "Resume run" }));
    dialog = screen.getByRole("alertdialog");
    await user.click(within(dialog).getByRole("button", { name: "Resume paused run" }));
    await waitFor(() => {
      expect(within(dialog).getByRole("alert")).toHaveTextContent("Runner busy");
    });
    expect(within(attention).getByText("Deploy check paused")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Keep paused" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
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
