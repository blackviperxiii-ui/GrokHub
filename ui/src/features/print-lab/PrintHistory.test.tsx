import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as ledgerApi from "./ledgerApi";
import type { Outcome, PastPrint, PrintHistoryView } from "./ledgerApi";
import { PrintHistory } from "./PrintHistory";

vi.mock("./ledgerApi", async (original) => ({
  ...(await original<typeof ledgerApi>()),
  ratePrint: vi.fn(),
  countPrint: vi.fn(),
  cloneSlice: vi.fn(),
}));

const CUBE: PastPrint = {
  key: "moonraker:5:5", name: "cube", end: "stopped", cause: null, started: 1_790_000_000, ended: 1_790_003_600,
  printSecs: 3600, fileKept: false,
  spent: [{
    tool: 0, material: "PLA", color: "#ff0000", grams: 12.5, from: "slicer",
    taken: { spool: "red", grams: 12.5, atMs: 1 }, byHand: false,
  }],
};
const SEEN: PastPrint = { ...CUBE, rating: { outcome: "spaghetti", atMs: 4, source: "vision" } };
const VASE: PastPrint = {
  ...CUBE, key: "moonraker:6:6", name: "vase", end: "running", ended: null,
  rating: { outcome: "layerShift", atMs: 6, source: "vision" },
};

/** The history of one printer, kept as the page keeps it. */
function History({ jobs }: { jobs: PastPrint[] }) {
  const [view, setView] = useState<PrintHistoryView>({ jobs, totals: null, untracked: [], error: null });
  return (
    <PrintHistory
      printer="Shop"
      printers={["Shop"]}
      state={{ kind: "ready", value: view }}
      spools={[]}
      onPrinter={vi.fn()}
      onReload={vi.fn()}
      onJobs={(next) => setView({ ...view, jobs: next })}
      onOpenClone={vi.fn()}
    />
  );
}

/** Answers like the ledger: the same answer as Vision Guard's becomes the person's. */
function answerLikeTheLedger(jobs: PastPrint[]) {
  let saved = jobs;
  vi.mocked(ledgerApi.ratePrint).mockImplementation((_printer, key, outcome: Outcome | null) => {
    saved = saved.map((job) => (job.key !== key ? job : {
      ...job,
      rating: outcome === null ? null : { outcome, atMs: job.rating?.outcome === outcome ? job.rating.atMs : 9, source: "user" },
    }));
    return Promise.resolve(saved);
  });
}

describe("PrintHistory", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("offers every way a print can go as one press, with no dialog", async () => {
    answerLikeTheLedger([CUBE]);
    const user = userEvent.setup();
    render(<History jobs={[CUBE]} />);
    const asked = screen.getByRole("group", { name: "How did cube turn out?" });
    expect(within(asked).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Great", "Stringing", "Adhesion issue", "Support marks", "Warping", "Fused joints",
      "Rough overhangs", "Under-extrusion", "Over-extrusion", "Layer shift", "Spaghetti",
    ]);
    expect(within(asked).queryByText("Vision Guard")).not.toBeInTheDocument();

    const pressed: [string, Outcome][] = [
      ["Fused joints", "fusedJoints"], ["Rough overhangs", "poorOverhangs"], ["Under-extrusion", "underExtrusion"],
      ["Over-extrusion", "overExtrusion"], ["Layer shift", "layerShift"], ["Spaghetti", "spaghetti"],
    ];
    for (const [label, outcome] of pressed) {
      await user.click(within(asked).getByRole("button", { name: label }));
      expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("Shop", "moonraker:5:5", outcome);
      await waitFor(() => expect(within(asked).getByRole("button", { name: label })).toHaveAttribute("aria-pressed", "true"));
    }
    expect(ledgerApi.ratePrint).toHaveBeenCalledTimes(pressed.length);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("shows what Vision Guard saw with its badge, and one press agrees with it", async () => {
    answerLikeTheLedger([SEEN]);
    const user = userEvent.setup();
    render(<History jobs={[SEEN]} />);
    const asked = screen.getByRole("group", { name: "How did cube turn out?" });
    expect(within(asked).getByText("Vision Guard")).toBeVisible();
    expect(asked).toHaveTextContent("Saw spaghetti on camera. Press it to agree, or pick what happened.");
    const seen = within(asked).getByRole("button", { name: "Spaghetti" });
    expect(seen).toHaveAttribute("aria-pressed", "true");
    expect(seen).toHaveAccessibleDescription("Saw spaghetti on camera. Press it to agree, or pick what happened.");
    expect(within(asked).getAllByRole("button", { pressed: true })).toEqual([seen]);

    await user.click(seen);
    // Agreeing keeps the answer. It doesn't take it back.
    expect(ledgerApi.ratePrint).toHaveBeenCalledTimes(1);
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("Shop", "moonraker:5:5", "spaghetti");
    await waitFor(() => expect(within(asked).queryByText("Vision Guard")).not.toBeInTheDocument());
    expect(within(asked).getByRole("button", { name: "Spaghetti" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: "Clear what Vision Guard saw on cube" })).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("replaces what Vision Guard saw with one press on what happened", async () => {
    answerLikeTheLedger([SEEN]);
    const user = userEvent.setup();
    render(<History jobs={[SEEN]} />);
    const asked = screen.getByRole("group", { name: "How did cube turn out?" });
    await user.click(within(asked).getByRole("button", { name: "Adhesion issue" }));
    expect(ledgerApi.ratePrint).toHaveBeenCalledTimes(1);
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("Shop", "moonraker:5:5", "adhesion");
    await waitFor(() => expect(within(asked).getByRole("button", { name: "Adhesion issue" })).toHaveAttribute("aria-pressed", "true"));
    expect(within(asked).getByRole("button", { name: "Spaghetti" })).toHaveAttribute("aria-pressed", "false");
    expect(within(asked).queryByText("Vision Guard")).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("clears what Vision Guard saw with one press, also while the print still runs", async () => {
    answerLikeTheLedger([VASE, SEEN]);
    const user = userEvent.setup();
    render(<History jobs={[VASE, SEEN]} />);
    // A running print isn't asked how it went yet.
    expect(screen.queryByRole("group", { name: "How did vase turn out?" })).not.toBeInTheDocument();
    const running = screen.getByRole("group", { name: "What Vision Guard saw on vase" });
    expect(running).toHaveTextContent("Saw layer shift on camera. Say how it went once the print ends.");
    expect(within(running).getAllByRole("button").map((b) => b.textContent)).toEqual(["Clear"]);

    await user.click(screen.getByRole("button", { name: "Clear what Vision Guard saw on vase" }));
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("Shop", "moonraker:6:6", null);
    await waitFor(() => expect(screen.queryByRole("group", { name: "What Vision Guard saw on vase" })).not.toBeInTheDocument());

    await user.click(screen.getByRole("button", { name: "Clear what Vision Guard saw on cube" }));
    expect(ledgerApi.ratePrint).toHaveBeenLastCalledWith("Shop", "moonraker:5:5", null);
    const asked = screen.getByRole("group", { name: "How did cube turn out?" });
    await waitFor(() => expect(within(asked).queryByText("Vision Guard")).not.toBeInTheDocument());
    expect(within(asked).queryAllByRole("button", { pressed: true })).toEqual([]);
    expect(ledgerApi.ratePrint).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});
