import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardCard, BoardPage, WorkStepView } from "./api";

const api = vi.hoisted(() => ({
  workflowAdvance: vi.fn(),
  getWorkboard: vi.fn<() => Promise<BoardPage>>(),
}));
vi.mock("./api", () => api);

import { WorkflowRail, blockedSentence, gatePill, railState, triesLabel, type WorkflowCard } from "./WorkflowRail";

const PAGE = { columns: [], archived: [], stamp: 3, swept: null, queueNote: null } as BoardPage;

const STEPS: WorkStepView[] = [
  { text: "Plan", status: "done", check: { kind: "reviewer", needsYou: false, attempts: 1, verdict: "pass" } },
  { text: "Build", status: "doing", check: { kind: "reviewer", needsYou: false, attempts: 2, verdict: "fail" } },
  { text: "Test", status: "planned", check: { kind: "command", needsYou: false, attempts: 0, verdict: null } },
  { text: "Done", status: "planned", check: { kind: "human", needsYou: true, attempts: 0, verdict: null } },
];

function card(over: Partial<BoardCard> = {}): WorkflowCard {
  return {
    id: "w-1",
    title: "Fix the tray",
    detail: "",
    notes: "",
    priority: "",
    fresh: false,
    report: "",
    result: "",
    owner: "Agent",
    kind: null,
    leftOff: null,
    steps: STEPS,
    checkpoint: null,
    progress: [1, 4],
    canResume: false,
    running: false,
    chat: null,
    updatedMs: 0,
    archivedMs: 0,
    queued: null,
    flow: null,
    userSteps: false,
    stepsText: "",
    workflow: { name: "Plan, build, test, verify", retryMax: 3 },
    ...over,
  } as WorkflowCard;
}

beforeEach(() => {
  vi.clearAllMocks();
  api.getWorkboard.mockResolvedValue(PAGE);
});

describe("railState", () => {
  it("reads each step status as the rail shows it", () => {
    expect(STEPS.map((s) => railState(s))).toEqual(["passed", "failed", "planned", "planned"]);
    expect(railState({ text: "x", status: "doing" })).toBe("doing");
    expect(railState({ text: "x", status: "doing" }, true)).toBe("checking");
    expect(railState({ text: "x", status: "failed" })).toBe("blocked");
  });
});

describe("gatePill", () => {
  it("shows pass, fail, waiting and needs you", () => {
    expect(STEPS.map(gatePill)).toEqual(["pass", "fail", "waiting", "waiting"]);
    expect(gatePill({ ...STEPS[3], status: "doing" })).toBe("needs you");
    expect(gatePill({ text: "plain", status: "doing" })).toBeNull();
  });
});

describe("triesLabel", () => {
  it("counts tries only once a check ran", () => {
    expect(triesLabel(0, 3)).toBeNull();
    expect(triesLabel(2, 3)).toBe("2/3 tries");
  });
});

describe("WorkflowRail", () => {
  it("renders a segment a step with its literal state and the current step's tries", () => {
    render(<WorkflowRail card={card()} blocked={false} checking={null} busy={false} onPage={vi.fn()} onError={vi.fn()} />);
    const rail = screen.getByRole("list", { name: "Plan, build, test, verify steps" });
    expect(rail.querySelectorAll("li")).toHaveLength(4);
    expect(screen.getByText("Plan: passed")).toBeInTheDocument();
    expect(screen.getByText("Build: failed")).toBeInTheDocument();
    expect(screen.getByText("Test: planned")).toBeInTheDocument();
    expect(screen.getByText("2/3 tries")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("shows doing, and checking while a check runs", () => {
    const steps = [STEPS[0], { ...STEPS[1], check: { ...STEPS[1].check!, verdict: null } }];
    const { rerender } = render(
      <WorkflowRail card={card({ steps })} blocked={false} checking={null} busy={false} onPage={vi.fn()} onError={vi.fn()} />,
    );
    expect(screen.getByText("Build: doing")).toBeInTheDocument();
    rerender(<WorkflowRail card={card({ steps })} blocked={false} checking={1} busy={false} onPage={vi.fn()} onError={vi.fn()} />);
    expect(screen.getByText("Build: checking")).toBeInTheDocument();
  });

  it("says why a blocked card stopped, and Retry starts the step over", async () => {
    const onPage = vi.fn();
    api.workflowAdvance.mockResolvedValue({});
    const blocked = card({
      steps: [STEPS[0], { ...STEPS[1], status: "failed", check: { ...STEPS[1].check!, attempts: 3 } }],
      checkpoint: { goal: "", next: "", blocker: "Build failed its check: tests did not compile", refs: [] },
    });
    render(<WorkflowRail card={blocked} blocked checking={null} busy={false} onPage={onPage} onError={vi.fn()} />);
    expect(screen.getByText("Build failed its check: tests did not compile.")).toBeInTheDocument();
    expect(screen.getByText("Build: blocked")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(api.workflowAdvance).toHaveBeenCalledWith("w-1");
    expect(onPage).toHaveBeenCalledWith(PAGE);
  });

  it("words a blocked card with no reason plainly", () => {
    expect(blockedSentence(card())).toBe("It stopped on a check that ran out of tries.");
  });

  it("shows inline step progress count and surfaces Needs you gate pill on doing or blocked human gates", () => {
    const humanDoing = card({
      progress: [3, 4],
      steps: [
        STEPS[0],
        { ...STEPS[1], status: "done" },
        { ...STEPS[2], status: "done" },
        { ...STEPS[3], status: "doing" },
      ],
    });
    const { rerender } = render(
      <WorkflowRail card={humanDoing} blocked={false} checking={null} busy={false} onPage={vi.fn()} onError={vi.fn()} />,
    );
    expect(screen.getByText("3/4")).toBeInTheDocument();
    const pill = screen.getByText("Needs you");
    expect(pill).toHaveClass("wf-pill", "needs-you");
    expect(pill.tagName).toBe("SPAN");

    const humanBlocked = card({
      progress: [3, 4],
      steps: [
        STEPS[0],
        { ...STEPS[1], status: "done" },
        { ...STEPS[2], status: "done" },
        { ...STEPS[3], status: "failed" },
      ],
    });
    rerender(
      <WorkflowRail card={humanBlocked} blocked checking={null} busy={false} onPage={vi.fn()} onError={vi.fn()} />,
    );
    expect(screen.getByText("Needs you")).toBeInTheDocument();
  });

  it("ignores double-click on Retry and shows Retrying while advance is pending", async () => {
    let resolveAdvance: (v: Record<string, never>) => void = () => {};
    api.workflowAdvance.mockImplementationOnce(
      () => new Promise<Record<string, never>>((resolve) => (resolveAdvance = resolve)),
    );
    const onPage = vi.fn();
    const blocked = card({
      steps: [STEPS[0], { ...STEPS[1], status: "failed", check: { ...STEPS[1].check!, attempts: 3 } }],
      checkpoint: { goal: "", next: "", blocker: "Tests failed", refs: [] },
    });
    render(<WorkflowRail card={blocked} blocked checking={null} busy={false} onPage={onPage} onError={vi.fn()} />);

    const retryBtn = screen.getByRole("button", { name: "Retry" });
    act(() => {
      fireEvent.click(retryBtn);
      fireEvent.click(retryBtn);
    });
    expect(api.workflowAdvance).toHaveBeenCalledTimes(1);
    const busyBtn = screen.getByRole("button", { name: "Retrying…" });
    expect(busyBtn).toBeDisabled();

    resolveAdvance({});
    await screen.findByRole("button", { name: "Retry" });
    expect(onPage).toHaveBeenCalledWith(PAGE);
  });

  it("says why later steps re-opened only while the workflow carries a reset", () => {
    const line = "Test will run again because Build changed the work after it passed.";
    const { rerender } = render(
      <WorkflowRail card={card()} blocked={false} checking={null} busy={false} onPage={vi.fn()} onError={vi.fn()} />,
    );
    expect(screen.queryByText(line)).toBeNull();
    rerender(
      <WorkflowRail
        card={card({ workflow: { name: "Plan, build, test, verify", retryMax: 3, reset: line } })}
        blocked={false}
        checking={null}
        busy={false}
        onPage={vi.fn()}
        onError={vi.fn()}
      />,
    );
    expect(screen.getByText(line)).toHaveClass("wf-reset");
  });
});

