import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardCard, BoardPage, WorkflowPipeline, WorkflowProof, WorkStepView } from "./api";

const api = vi.hoisted(() => ({
  getWorkboard: vi.fn<() => Promise<BoardPage>>(),
  workflowPipeline: vi.fn<(id: string) => Promise<WorkflowPipeline>>(),
  workflowRunGate: vi.fn(),
  workflowRedo: vi.fn<(id: string, step: number) => Promise<WorkflowPipeline>>(),
  workflowEvidenceImage: vi.fn<(id: string, path: string) => Promise<string>>(),
}));
vi.mock("./api", () => api);

import { WorkflowDetail, classify } from "./ProofDrawer";
import type { WorkflowCard } from "./WorkflowRail";

const PAGE = { columns: [], archived: [], stamp: 3, swept: null, queueNote: null } as BoardPage;
const SHOT = "/home/me/shots/after.png";

const REVIEW: WorkflowProof = {
  kind: "reviewer",
  verdict: "pass",
  reason: "The plan covers every ask.",
  evidence: ["Plan: rail, pills, drawer"],
  by: "reviewer",
  atMs: Date.UTC(2026, 10, 30, 17, 0),
};
const PIXELS: WorkflowProof = {
  kind: "screenshot_diff",
  verdict: "fail",
  reason: "3.1% of pixels differ (at most 1%)",
  evidence: [SHOT, "3100 of 100000 pixels"],
  by: "pixels",
  atMs: Date.UTC(2026, 10, 30, 18, 0),
};

const STEPS: WorkStepView[] = [
  { text: "Plan", status: "done", check: { kind: "reviewer", needsYou: false, attempts: 1, verdict: "pass" } },
  { text: "Verify", status: "done", check: { kind: "screenshot_diff", needsYou: false, attempts: 1, verdict: "pass" } },
  { text: "Done", status: "doing", check: { kind: "human", needsYou: true, attempts: 0, verdict: null } },
];

const PIPE: WorkflowPipeline = {
  id: "w-1",
  workflow: { id: "default", name: "Plan, build, test, verify", retryMax: 3, backoffS: 30 },
  steps: [
    { text: "Plan", status: "done", proof: [REVIEW] },
    { text: "Verify", status: "done", proof: [PIXELS] },
    { text: "Done", status: "doing", doneWhen: "You say it is done." },
  ],
  current: 2,
};

function card(): WorkflowCard {
  return {
    id: "w-1",
    title: "Fix the tray",
    steps: STEPS,
    updatedMs: 1,
    workflow: { name: "Plan, build, test, verify", retryMax: 3 },
  } as BoardCard as WorkflowCard;
}

function detail(over: Partial<Parameters<typeof WorkflowDetail>[0]> = {}) {
  return (
    <WorkflowDetail
      card={card()}
      busy={false}
      checking={null}
      onChecking={vi.fn()}
      onPage={vi.fn()}
      onError={vi.fn()}
      {...over}
    />
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  api.getWorkboard.mockResolvedValue(PAGE);
  api.workflowPipeline.mockResolvedValue(PIPE);
  api.workflowEvidenceImage.mockResolvedValue("data:image/png;base64,iVBORw0KGgo=");
});

describe("classify", () => {
  it("tells links, screenshots, diffs and log tails apart", () => {
    expect(classify(PIXELS, SHOT)).toEqual({ kind: "screenshot", path: SHOT });
    expect(classify(REVIEW, "https://github.com/o/r/pull/1")).toEqual({
      kind: "link",
      href: "https://github.com/o/r/pull/1",
    });
    expect(classify(REVIEW, "3 files changed, 40 insertions(+)").kind).toBe("diff");
    expect(classify({ ...REVIEW, kind: "command" }, "ok").kind).toBe("log");
    expect(classify(REVIEW, "javascript:alert(1)").kind).toBe("text");
  });
});

describe("WorkflowDetail", () => {
  it("shows each step's pill and a waiting human check as Needs you", async () => {
    render(detail());
    expect(screen.getAllByText("Pass")).not.toHaveLength(0);
    const needs = screen.getByRole("button", { name: "Needs you" });
    expect(needs).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Check this step" })).toBeNull();
    await waitFor(() => expect(api.workflowPipeline).toHaveBeenCalledWith("w-1"));
  });

  it("Needs you opens the approval card, and Allow once answers the check", async () => {
    const onPage = vi.fn();
    const onChecking = vi.fn();
    api.workflowRunGate.mockResolvedValue({ end: "finished", message: "All steps passed.", pipeline: PIPE });
    render(detail({ onPage, onChecking }));
    await userEvent.click(screen.getByRole("button", { name: "Needs you" }));
    const ask = screen.getByRole("group", { name: "Approve Done" });
    expect(ask).toHaveClass("card", "permission");
    await waitFor(() => expect(within(ask).getByText("You say it is done.")).toBeInTheDocument());
    await userEvent.click(within(ask).getByRole("button", { name: "Allow once" }));
    expect(api.workflowRunGate).toHaveBeenCalledWith("w-1", true);
    expect(onChecking).toHaveBeenNthCalledWith(1, 2);
    expect(onChecking).toHaveBeenLastCalledWith(null);
    expect(await screen.findByText("All steps passed.")).toBeInTheDocument();
    expect(onPage).toHaveBeenCalledWith(PAGE);
    expect(screen.queryByRole("group", { name: "Approve Done" })).toBeNull();
  });

  it("quotes the reviewer's reason and shows the screenshot proof", async () => {
    render(detail());
    const proofs = await screen.findAllByText("Proof");
    expect(proofs[0].querySelector('svg[aria-hidden="true"]')).not.toBeNull();
    await userEvent.click(proofs[0]);
    expect(screen.getByText("The plan covers every ask.").tagName).toBe("BLOCKQUOTE");
    await userEvent.click(proofs[1]);
    expect(await screen.findByRole("img", { name: `Screenshot ${SHOT}` })).toHaveAttribute(
      "src",
      "data:image/png;base64,iVBORw0KGgo=",
    );
    expect(api.workflowEvidenceImage).toHaveBeenCalledWith("w-1", SHOT);
    expect(screen.getByText("3100 of 100000 pixels")).toBeInTheDocument();
  });

  it("lists the checks newest first with who checked", async () => {
    render(detail());
    const checks = await screen.findByRole("region", { name: "Checks" });
    const rows = within(checks).getAllByRole("listitem");
    expect(rows.map((r) => r.textContent)).toEqual([
      expect.stringContaining("Verify"),
      expect.stringContaining("Plan"),
    ]);
    expect(rows[0]).toHaveTextContent("pixels");
    expect(rows[1]).toHaveTextContent("reviewer");
  });

  it("Check this step runs the current step's check", async () => {
    const steps: WorkStepView[] = [{ text: "Test", status: "doing", check: { kind: "command", needsYou: false, attempts: 0, verdict: null } }];
    api.workflowRunGate.mockResolvedValue({ end: "retry", message: "Test failed; trying again.", pipeline: PIPE });
    render(detail({ card: { ...card(), steps } }));
    await userEvent.click(screen.getByRole("button", { name: "Check this step" }));
    expect(api.workflowRunGate).toHaveBeenCalledWith("w-1", undefined);
    expect(await screen.findByText("Test failed; trying again.")).toBeInTheDocument();
  });

  it("reports a separate refresh error instead of failing the check when getWorkboard rejects", async () => {
    const steps: WorkStepView[] = [
      { text: "Test", status: "doing", check: { kind: "command", needsYou: false, attempts: 0, verdict: null } },
    ];
    api.workflowRunGate.mockResolvedValue({
      end: "pass",
      message: "Test passed.",
      pipeline: PIPE,
    });
    api.getWorkboard.mockRejectedValueOnce(new Error("workboard offline"));
    const onError = vi.fn();
    render(detail({ card: { ...card(), steps }, onError }));

    await userEvent.click(screen.getByRole("button", { name: "Check this step" }));
    expect(await screen.findByText("Test passed.")).toBeInTheDocument();
    const refreshAlert = await screen.findByText(
      "Step checked, but the board couldn't refresh: workboard offline",
    );
    expect(refreshAlert).toHaveAttribute("role", "alert");
    expect(onError).toHaveBeenCalledTimes(0);
  });

  it("Run this step again re-opens only a finished step, once per click burst", async () => {
    let done: (p: WorkflowPipeline) => void = () => {};
    api.workflowRedo.mockImplementationOnce(() => new Promise<WorkflowPipeline>((r) => (done = r)));
    const onPage = vi.fn();
    render(detail({ onPage }));

    const again = screen.getAllByRole("button", { name: "Run this step again" });
    expect(again).toHaveLength(STEPS.filter((s) => s.status === "done").length);
    act(() => {
      fireEvent.click(again[1]);
      fireEvent.click(again[1]);
    });
    expect(api.workflowRedo).toHaveBeenCalledTimes(1);
    expect(api.workflowRedo).toHaveBeenCalledWith("w-1", 1);
    expect(screen.getByRole("button", { name: "Starting…" })).toBeDisabled();

    done(PIPE);
    await waitFor(() => expect(onPage).toHaveBeenCalledWith(PAGE));
    expect(screen.queryByRole("button", { name: "Starting…" })).toBeNull();
  });

  it("Run this step again hands a refusal to onError and can be tried again", async () => {
    const refused = new Error("That step is gone.");
    api.workflowRedo.mockRejectedValueOnce(refused);
    const onError = vi.fn();
    render(detail({ onError }));

    await userEvent.click(screen.getAllByRole("button", { name: "Run this step again" })[0]);
    await waitFor(() => expect(onError).toHaveBeenCalledWith(refused));
    expect(screen.getAllByRole("button", { name: "Run this step again" })[0]).toBeEnabled();
  });

  it("offers no Run this step again while a check runs", () => {
    render(detail({ checking: 2 }));
    for (const b of screen.getAllByRole("button", { name: "Run this step again" })) expect(b).toBeDisabled();
  });
});
