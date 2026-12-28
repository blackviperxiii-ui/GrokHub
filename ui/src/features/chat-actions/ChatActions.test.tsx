import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as appApi from "../../api";
import * as api from "./api";
import { NO_CHANGES } from "./ChangesCard";
import { ChatActionBar, ChatActionCard, type ChatActionItem } from "./ChatActions";
import {
  awaitReview,
  chatActionOf,
  failingTests,
  fixFailingTestsAsk,
  fixReviewBlockersAsk,
  NO_TEST_COMMAND,
  REVIEW_POLL_MS,
  REVIEW_STOPPED,
} from "./actions";

vi.mock("./api", () => ({
  chatTurnMark: vi.fn(),
  chatRangeChanges: vi.fn(),
  chatRangeDiff: vi.fn(),
  chatTurnHunk: vi.fn(),
  chatTurnUndoAll: vi.fn(),
  chatRewindSteps: vi.fn(),
  chatRewindRestore: vi.fn(),
  chatTurnUndo: vi.fn(),
  chatTurnKeep: vi.fn(),
}));

vi.mock("../../api", () => ({
  codeTestPlan: vi.fn(),
  codeTestRun: vi.fn(),
  getQueue: vi.fn(),
  shipStatus: vi.fn(),
  shipCommit: vi.fn(),
  codeShipPlan: vi.fn(),
  codeShipRun: vi.fn(),
  codeNewBranch: vi.fn(),
}));

const CHAT = "chat-1";
let runs = 0;

function card(action: ChatActionItem["action"], at = 1000): ChatActionItem {
  runs += 1;
  return { action, run: `${action}-test-${runs}`, conversationId: CHAT, at };
}

const shipBase: appApi.ShipStatus = {
  blocked: [],
  checks: { branch: "work/one", review: { state: "clean" }, tests: { state: "noCommand" }, secrets: [] },
  commit: {
    tree: "t1",
    head: "h1",
    files: [{ status: "M", path: "src/app.rs" }],
    more: 0,
    commits: [],
    author: "user <user@example.com>",
    message: "Fix the greeting",
    notices: [],
    waived: 0,
    allowed: 0,
    confirm: "commit 1 file to work/one",
  },
  shipped: null,
};

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  vi.useRealTimers();
});

const REVIEW: appApi.Review = {
  findings: [{ severity: "high", text: "The greeting is wrong." }],
  blockers: 1,
  atMs: 2000,
  planGiven: false,
  tree: "t1",
};

function queue(extra: Partial<appApi.Queue> = {}): appApi.Queue {
  return { todos: [], tasks: [], working: true, ...extra };
}

describe("chatActionOf", () => {
  it("takes only the four words typed alone", () => {
    expect(chatActionOf("/changes")).toBe("changes");
    expect(chatActionOf("  /review ")).toBe("review");
    expect(chatActionOf("/test")).toBe("test");
    expect(chatActionOf("/ship")).toBe("ship");
    expect(chatActionOf("/test src/app.rs")).toBeNull();
    expect(chatActionOf("/shipit")).toBeNull();
    expect(chatActionOf("ship")).toBeNull();
  });
});

describe("failingTests", () => {
  it("names failed tests from Rust, Vitest, pytest and Go output", () => {
    const output = [
      "test range::tests::keeps ... ok",
      "test range::tests::undoes ... FAILED",
      " FAIL  src/app.test.ts > greets",
      "FAILED tests/test_app.py::test_greets - AssertionError",
      "--- FAIL: TestGreets (0.00s)",
      "FAIL\texample.com/app\t0.012s",
      "PASS src/other.test.ts",
    ].join("\n");
    expect(failingTests(output)).toEqual([
      "range::tests::undoes",
      "src/app.test.ts > greets",
      "tests/test_app.py::test_greets",
      "TestGreets",
    ]);
  });
});

describe("fix prompts", () => {
  it("names the failed tests and the command that exited", () => {
    expect(fixFailingTestsAsk("cargo test", ["app::greets"], 101)).toBe(
      "Fix the failing tests. Failing: app::greets. cargo test exited 101.",
    );
    expect(fixFailingTestsAsk("npm test", [], 1)).toBe("Fix the failing tests. npm test exited 1.");
  });

  it("names the review blockers", () => {
    expect(
      fixReviewBlockersAsk([
        { severity: "high", text: "The greeting is wrong." },
        { severity: "low", text: "A note." },
      ]),
    ).toBe("Fix the review blockers. The greeting is wrong.");
    expect(fixReviewBlockersAsk([{ severity: "medium", text: "Maybe later." }])).toBe("Fix the review blockers.");
  });
});

describe("ChatActionBar", () => {
  it("offers the four actions and runs the one pressed", async () => {
    const onRun = vi.fn();
    render(<ChatActionBar busy={false} onRun={onRun} />);
    for (const label of ["Changes", "Review", "Test", "Ship"]) {
      expect(screen.getByRole("button", { name: label })).toBeEnabled();
    }
    await userEvent.click(screen.getByRole("button", { name: "Test" }));
    expect(onRun).toHaveBeenCalledWith("test");
  });

  it("waits while a reply runs", () => {
    render(<ChatActionBar busy onRun={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Ship" })).toBeDisabled();
  });
});

describe("Changes", () => {
  it("lists the files the turn changed and undoes one only after a yes", async () => {
    vi.mocked(api.chatRangeChanges)
      .mockResolvedValueOnce({ files: [{ path: "src/app.rs", status: "modified", staged: false }], more: false, base: null })
      .mockResolvedValueOnce({ files: [], more: false, base: null });
    vi.mocked(api.chatTurnUndo).mockResolvedValue();
    render(<ChatActionCard item={card("changes")} />);
    expect(await screen.findByText("src/app.rs")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.chatTurnUndo).not.toHaveBeenCalled();
    expect(screen.getByRole("group", { name: "Put src/app.rs back?" })).toBeInTheDocument();
    await userEvent.click(screen.getAllByRole("button", { name: "Undo" }).at(-1)!);
    expect(api.chatTurnUndo).toHaveBeenCalledWith(CHAT, "src/app.rs");
    expect(await screen.findByText(NO_CHANGES)).toBeInTheDocument();
  });

  it("shows a file's diff on request", async () => {
    vi.mocked(api.chatRangeChanges).mockResolvedValue({
      files: [{ path: "a.txt", status: "modified", staged: false }],
      more: false,
      base: null,
    });
    vi.mocked(api.chatRangeDiff).mockResolvedValue({ path: "a.txt", text: "@@ -1 +1 @@\n-old\n+new\n", cut: false });
    render(<ChatActionCard item={card("changes")} />);
    await userEvent.click(await screen.findByRole("button", { name: "Show" }));
    expect(api.chatRangeDiff).toHaveBeenCalledWith(CHAT, "a.txt", "turn");
    expect(await screen.findByRole("button", { name: "Hide" })).toBeInTheDocument();
  });

  it("drops a file's shown diff once it is kept", async () => {
    vi.mocked(api.chatRangeChanges).mockResolvedValue({
      files: [{ path: "a.txt", status: "modified", staged: false }],
      more: false,
      base: null,
    });
    vi.mocked(api.chatRangeDiff).mockResolvedValue({ path: "a.txt", text: "@@ -1 +1 @@\n-old\n+new\n", cut: false });
    vi.mocked(api.chatTurnKeep).mockResolvedValue();
    render(<ChatActionCard item={card("changes")} />);
    await userEvent.click(await screen.findByRole("button", { name: "Show" }));
    expect(await screen.findByRole("button", { name: "Hide" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Keep" }));
    expect(api.chatTurnKeep).toHaveBeenCalledWith(CHAT, "a.txt");
    expect(await screen.findByRole("button", { name: "Show" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Hide" })).toBeNull();
  });
});

describe("Test", () => {
  it("runs the planned command and names what failed", async () => {
    vi.mocked(appApi.codeTestPlan).mockResolvedValue({ command: "cargo test", remembered: null });
    vi.mocked(appApi.codeTestRun).mockResolvedValue({
      command: "cargo test",
      exit: 101,
      output: "test app::greets ... FAILED\n",
      cut: false,
      changedFiles: false,
    });
    render(<ChatActionCard item={card("test")} />);
    expect(await screen.findByText("Tests failed (exit code 101).")).toBeInTheDocument();
    expect(screen.getByText("app::greets")).toBeInTheDocument();
    expect(appApi.codeTestRun).toHaveBeenCalledWith("cargo test", CHAT);
  });

  it("says so when the project has no test command", async () => {
    vi.mocked(appApi.codeTestPlan).mockResolvedValue({ command: "", remembered: null });
    render(<ChatActionCard item={card("test")} />);
    expect(await screen.findByText(NO_TEST_COMMAND)).toBeInTheDocument();
    expect(appApi.codeTestRun).not.toHaveBeenCalled();
  });

  it("shows a failed run in plain words and runs it again on Retry", async () => {
    vi.mocked(appApi.codeTestPlan)
      .mockRejectedValueOnce({ message: "Error: the project folder is gone" })
      .mockResolvedValueOnce({ command: "cargo test", remembered: null });
    vi.mocked(appApi.codeTestRun).mockResolvedValue({
      command: "cargo test",
      exit: 0,
      output: "",
      cut: false,
      changedFiles: false,
    });
    render(<ChatActionCard item={card("test")} />);
    expect(await screen.findByText("the project folder is gone")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("All tests passed.")).toBeInTheDocument();
    expect(appApi.codeTestPlan).toHaveBeenCalledTimes(2);
  });

  it("sends a fix prompt when tests failed and hides it when they passed", async () => {
    vi.mocked(appApi.codeTestPlan).mockResolvedValue({ command: "cargo test", remembered: null });
    vi.mocked(appApi.codeTestRun).mockResolvedValue({
      command: "cargo test",
      exit: 101,
      output: "test app::greets ... FAILED\n",
      cut: false,
      changedFiles: false,
    });
    const onSend = vi.fn();
    const { rerender } = render(<ChatActionCard item={card("test")} onSend={onSend} />);
    await userEvent.click(await screen.findByRole("button", { name: "Fix failing tests" }));
    expect(onSend).toHaveBeenCalledWith("Fix the failing tests. Failing: app::greets. cargo test exited 101.");

    vi.mocked(appApi.codeTestRun).mockResolvedValue({
      command: "cargo test",
      exit: 0,
      output: "",
      cut: false,
      changedFiles: false,
    });
    rerender(<ChatActionCard item={card("test")} onSend={onSend} />);
    expect(await screen.findByText("All tests passed.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Fix failing tests" })).toBeNull();
  });

  it("disables Fix failing tests while a turn runs", async () => {
    vi.mocked(appApi.codeTestPlan).mockResolvedValue({ command: "cargo test", remembered: null });
    vi.mocked(appApi.codeTestRun).mockResolvedValue({
      command: "cargo test",
      exit: 101,
      output: "test app::greets ... FAILED\n",
      cut: false,
      changedFiles: false,
    });
    render(<ChatActionCard item={card("test")} busy onSend={vi.fn()} />);
    expect(await screen.findByRole("button", { name: "Fix failing tests" })).toBeDisabled();
  });

  it("runs the tests again on the same card", async () => {
    vi.mocked(appApi.codeTestPlan).mockResolvedValue({ command: "cargo test", remembered: null });
    vi.mocked(appApi.codeTestRun)
      .mockResolvedValueOnce({
        command: "cargo test",
        exit: 101,
        output: "test app::greets ... FAILED\n",
        cut: false,
        changedFiles: false,
      })
      .mockResolvedValueOnce({
        command: "cargo test",
        exit: 0,
        output: "",
        cut: false,
        changedFiles: false,
      });
    render(<ChatActionCard item={card("test")} />);
    expect(await screen.findByText("Tests failed (exit code 101).")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Run again" }));
    expect(await screen.findByText("All tests passed.")).toBeInTheDocument();
    expect(screen.getAllByRole("group", { name: "Test" })).toHaveLength(1);
    expect(appApi.codeTestRun).toHaveBeenCalledTimes(2);
  });
});

describe("Review", () => {
  it("stops polling once the card unmounts", async () => {
    vi.useFakeTimers();
    vi.mocked(appApi.getQueue).mockResolvedValue(queue());
    const view = render(<ChatActionCard item={card("review", 1000)} />);
    await act(() => vi.advanceTimersByTimeAsync(REVIEW_POLL_MS * 2));
    expect(appApi.getQueue).toHaveBeenCalledTimes(3);
    view.unmount();
    await act(() => vi.advanceTimersByTimeAsync(REVIEW_POLL_MS * 10));
    expect(appApi.getQueue).toHaveBeenCalledTimes(3);
  });

  it("waits through the last review's error and shows the new review", async () => {
    vi.useFakeTimers();
    vi.mocked(appApi.getQueue)
      .mockResolvedValueOnce(queue({ reviewError: "review.json: EOF while parsing" }))
      .mockResolvedValueOnce(queue({ reviewError: "review.json: EOF while parsing" }))
      .mockResolvedValueOnce(queue({ reviewError: "review.json: EOF while parsing" }))
      .mockResolvedValue(queue({ review: REVIEW }));
    const review = awaitReview(CHAT, 1000, new AbortController().signal);
    await vi.advanceTimersByTimeAsync(REVIEW_POLL_MS * 3);
    await expect(review).resolves.toEqual(REVIEW);
  });

  it("rides out a failed poll and fails only when polls keep failing", async () => {
    vi.useFakeTimers();
    vi.mocked(appApi.getQueue)
      .mockRejectedValueOnce(new Error("busy"))
      .mockResolvedValueOnce(queue())
      .mockRejectedValue(new Error("Error: the chat's folder can't be read"));
    const review = awaitReview(CHAT, 1000, new AbortController().signal);
    const outcome = expect(review).rejects.toThrow("the chat's folder can't be read");
    await vi.advanceTimersByTimeAsync(REVIEW_POLL_MS * 4);
    await outcome;
    expect(appApi.getQueue).toHaveBeenCalledTimes(5);
  });

  it("gives up when the chat stops before a review is written", async () => {
    vi.useFakeTimers();
    vi.mocked(appApi.getQueue)
      .mockResolvedValueOnce(queue())
      .mockResolvedValue(queue({ working: false }));
    const review = awaitReview(CHAT, 1000, new AbortController().signal);
    const outcome = expect(review).rejects.toThrow(REVIEW_STOPPED);
    await vi.advanceTimersByTimeAsync(REVIEW_POLL_MS * 2);
    await outcome;
  });

  it("does not poll while the page is hidden", async () => {
    vi.useFakeTimers();
    let state: DocumentVisibilityState = "hidden";
    const spy = vi.spyOn(document, "visibilityState", "get").mockImplementation(() => state);
    vi.mocked(appApi.getQueue).mockResolvedValue(queue({ review: REVIEW }));
    const review = awaitReview(CHAT, 1000, new AbortController().signal);
    await vi.advanceTimersByTimeAsync(REVIEW_POLL_MS * 5);
    expect(appApi.getQueue).not.toHaveBeenCalled();
    state = "visible";
    document.dispatchEvent(new Event("visibilitychange"));
    await expect(review).resolves.toEqual(REVIEW);
    spy.mockRestore();
  });

  it("stops at once when aborted", async () => {
    vi.useFakeTimers();
    vi.mocked(appApi.getQueue).mockResolvedValue(queue());
    const abort = new AbortController();
    const review = awaitReview(CHAT, 1000, abort.signal);
    const outcome = expect(review).rejects.toHaveProperty("name", "AbortError");
    await vi.advanceTimersByTimeAsync(0);
    abort.abort();
    await outcome;
    await vi.advanceTimersByTimeAsync(REVIEW_POLL_MS * 5);
    expect(appApi.getQueue).toHaveBeenCalledTimes(1);
  });

  it("shows the findings of a review written after it was asked for", async () => {
    vi.mocked(appApi.getQueue).mockResolvedValue(queue({ review: REVIEW }));
    render(<ChatActionCard item={card("review", 1000)} />);
    expect(await screen.findByText("1 blocker to fix before shipping.")).toBeInTheDocument();
    expect(screen.getByText("Blocker")).toBeInTheDocument();
    expect(screen.getByText(/The greeting is wrong\./)).toBeInTheDocument();
  });

  it("sends a fix prompt when the review has blockers and hides it otherwise", async () => {
    vi.mocked(appApi.getQueue).mockResolvedValue(queue({ review: REVIEW }));
    const onSend = vi.fn();
    const { rerender } = render(<ChatActionCard item={card("review", 1000)} onSend={onSend} />);
    await userEvent.click(await screen.findByRole("button", { name: "Fix blockers" }));
    expect(onSend).toHaveBeenCalledWith("Fix the review blockers. The greeting is wrong.");

    vi.mocked(appApi.getQueue).mockResolvedValue(
      queue({ review: { findings: [], blockers: 0, atMs: 2000, planGiven: false, tree: "t1" } }),
    );
    rerender(<ChatActionCard item={card("review", 1000)} onSend={onSend} />);
    expect(await screen.findByText("The review found nothing to fix.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Fix blockers" })).toBeNull();
  });

  it("disables Fix blockers while a turn runs", async () => {
    vi.mocked(appApi.getQueue).mockResolvedValue(queue({ review: REVIEW }));
    render(<ChatActionCard item={card("review", 1000)} busy onSend={vi.fn()} />);
    expect(await screen.findByRole("button", { name: "Fix blockers" })).toBeDisabled();
  });
});

describe("Ship", () => {
  it("puts nothing on the default branch and offers a new branch first", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue({
      ...shipBase,
      blocked: ["main takes no commits from the app."],
      checks: { ...shipBase.checks!, branch: "main", newBranch: true },
      commit: { ...shipBase.commit!, confirm: null },
    });
    render(<ChatActionCard item={card("ship")} />);
    expect(await screen.findByLabelText("New branch name")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Commit" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Push" })).toBeNull();
  });

  it("commits only after a yes to the exact confirm text", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue(shipBase);
    vi.mocked(appApi.shipCommit).mockResolvedValue({
      sha: "abcdef0123",
      said: "Committed abcdef01 to work/one.",
      status: { ...shipBase, shipped: "abcdef0123" },
    });
    render(<ChatActionCard item={card("ship")} />);
    await userEvent.click(await screen.findByRole("button", { name: "Commit" }));
    expect(appApi.shipCommit).not.toHaveBeenCalled();
    expect(screen.getByText("commit 1 file to work/one")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Commit" }));
    expect(appApi.shipCommit).toHaveBeenCalledWith(CHAT, "Fix the greeting", [], "commit 1 file to work/one");
    expect(await screen.findByRole("button", { name: "Push" })).toBeInTheDocument();
  });

  it("pushes only after a yes, with the command it showed", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue({ ...shipBase, shipped: "abcdef0123" });
    vi.mocked(appApi.codeShipPlan).mockResolvedValue({
      action: "push",
      branch: "work/one",
      command: "git push origin abcdef0123:refs/heads/work/one",
      blocked: null,
      autoBase: "beta",
      appMade: true,
      prUrl: null,
      skipsHook: false,
    });
    vi.mocked(appApi.codeShipRun).mockResolvedValue({
      command: "git push origin abcdef0123:refs/heads/work/one",
      exit: 0,
      output: "",
      summary: "Pushed work/one.",
    });
    render(<ChatActionCard item={card("ship")} />);
    await userEvent.click(await screen.findByRole("button", { name: "Push" }));
    expect(await screen.findByRole("group", { name: "Push work/one?" })).toBeInTheDocument();
    expect(appApi.codeShipRun).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Push" }));
    await waitFor(() =>
      expect(appApi.codeShipRun).toHaveBeenCalledWith("push", "git push origin abcdef0123:refs/heads/work/one", CHAT),
    );
    expect(await screen.findByText("Pushed work/one.")).toBeInTheDocument();
  });

  it("checks the ship status again on the same card", async () => {
    vi.mocked(appApi.shipStatus)
      .mockResolvedValueOnce(shipBase)
      .mockResolvedValueOnce({ ...shipBase, commit: null });
    render(<ChatActionCard item={card("ship")} />);
    expect(await screen.findByRole("button", { name: "Commit" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Check again" }));
    expect(await screen.findByText("Nothing to commit.")).toBeInTheDocument();
    expect(screen.getAllByRole("group", { name: "Ship" })).toHaveLength(1);
    expect(appApi.shipStatus).toHaveBeenCalledTimes(2);
  });
});
