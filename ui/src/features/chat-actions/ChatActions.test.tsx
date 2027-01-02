import { act, render, screen, waitFor, within } from "@testing-library/react";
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
  chatConflicts: vi.fn(),
  chatConflictPick: vi.fn(),
  chatConflictResolved: vi.fn(),
  chatRevertList: vi.fn(),
  chatRevertPlan: vi.fn(),
  chatRevertRun: vi.fn(),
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

function shipPlan(action: appApi.CodeShipAction, over: Partial<appApi.CodeShipPlan> = {}): appApi.CodeShipPlan {
  return {
    action,
    branch: "work/one",
    command: action === "push" ? "git push origin abcdef0123:refs/heads/work/one" : "gh pr create --base beta",
    blocked: null,
    autoBase: "beta",
    appMade: true,
    prUrl: null,
    skipsHook: false,
    ...over,
  };
}

const NONE: api.Conflicts = { operation: null, finish: null, files: [] };

function inConflict(path: string, over: Partial<api.ConflictFile> = {}): api.ConflictFile {
  return { path, holds: "markers", oursDeleted: false, theirsDeleted: false, blocked: null, ...over };
}

function merge(...files: api.ConflictFile[]): api.Conflicts {
  return { operation: "merge", finish: "git merge --continue", files };
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.chatConflicts).mockReset().mockResolvedValue(NONE);
  vi.mocked(appApi.codeShipPlan)
    .mockReset()
    .mockImplementation((action) => Promise.resolve(shipPlan(action)));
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
  it("takes only the four words and /diff, /commit aliases typed alone", () => {
    expect(chatActionOf("/changes")).toBe("changes");
    expect(chatActionOf("/diff")).toBe("changes");
    expect(chatActionOf("  /review ")).toBe("review");
    expect(chatActionOf("/test")).toBe("test");
    expect(chatActionOf("/ship")).toBe("ship");
    expect(chatActionOf("/commit")).toBe("ship");
    expect(chatActionOf("/diff src/app.rs")).toBeNull();
    expect(chatActionOf("/commit -m hi")).toBeNull();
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
    render(<ChatActionBar conversationId={CHAT} busy={false} onRun={onRun} />);
    for (const label of ["Changes", "Review", "Test", "Ship"]) {
      expect(screen.getByRole("button", { name: label })).toBeEnabled();
    }
    await userEvent.click(screen.getByRole("button", { name: "Test" }));
    expect(onRun).toHaveBeenCalledWith("test");
  });

  it("counts the files in conflict on Ship, and reads them again after a reply", async () => {
    vi.mocked(api.chatConflicts).mockResolvedValueOnce(merge(inConflict("a.txt"), inConflict("b.txt")));
    const { rerender } = render(<ChatActionBar conversationId={CHAT} busy={false} onRun={vi.fn()} />);
    expect(await screen.findByRole("button", { name: "Ship 2 conflicts" })).toBeInTheDocument();
    rerender(<ChatActionBar conversationId={CHAT} busy onRun={vi.fn()} />);
    rerender(<ChatActionBar conversationId={CHAT} busy={false} onRun={vi.fn()} />);
    expect(await screen.findByRole("button", { name: "Ship" })).toBeInTheDocument();
    expect(api.chatConflicts).toHaveBeenCalledTimes(2);
  });

  it("waits while a reply runs", () => {
    render(<ChatActionBar conversationId={CHAT} busy onRun={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Ship" })).toBeDisabled();
  });

  it("offers Changes without git-only Ship when the project is not a git repo", () => {
    render(<ChatActionBar conversationId={CHAT} busy={false} isRepo={false} onRun={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Changes" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Ship" })).toBeNull();
    expect(api.chatConflicts).not.toHaveBeenCalled();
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

    await userEvent.click(screen.getByRole("button", { name: "Undo changes to src/app.rs" }));
    expect(api.chatTurnUndo).not.toHaveBeenCalled();
    expect(screen.getByRole("group", { name: "Put src/app.rs back?" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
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
    await userEvent.click(await screen.findByRole("button", { name: "Show changes to a.txt" }));
    expect(api.chatRangeDiff).toHaveBeenCalledWith(CHAT, "a.txt", "turn");
    expect(await screen.findByRole("button", { name: "Hide changes to a.txt" })).toBeInTheDocument();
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
    await userEvent.click(await screen.findByRole("button", { name: "Show changes to a.txt" }));
    expect(await screen.findByRole("button", { name: "Hide changes to a.txt" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Keep changes to a.txt" }));
    expect(api.chatTurnKeep).toHaveBeenCalledWith(CHAT, "a.txt");
    expect(await screen.findByRole("button", { name: "Show changes to a.txt" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Hide changes to a.txt" })).toBeNull();
  });

  it("recovers from a failed load inside the card", async () => {
    vi.mocked(api.chatRangeChanges)
      .mockRejectedValueOnce(new Error("The folder is busy."))
      .mockResolvedValueOnce({ files: [{ path: "src/app.rs", status: "modified", staged: false }], more: false, base: null });
    render(<ChatActionCard item={card("changes")} />);
    const changes = within(screen.getByRole("group", { name: "Changes" }));
    expect(await changes.findByRole("alert")).toHaveTextContent("Couldn't read the changes. The folder is busy.");
    await userEvent.click(changes.getByRole("button", { name: "Try again" }));
    expect(await changes.findByRole("button", { name: "Keep changes to src/app.rs" })).toBeEnabled();
    expect(changes.queryByRole("alert")).toBeNull();
  });

  it("starts over when the card moves to another chat", async () => {
    vi.mocked(api.chatRangeChanges).mockImplementation(async (chat) => ({
      files: [{ path: `${chat}.txt`, status: "modified", staged: false }],
      more: false,
      base: null,
    }));
    vi.mocked(api.chatRangeDiff).mockResolvedValue({ path: "chat-1.txt", text: "@@ -1 +1 @@\n-old\n+new\n", cut: false });
    const item = card("changes");
    const { rerender } = render(<ChatActionCard item={item} />);
    await userEvent.click(await screen.findByRole("button", { name: "Show changes to chat-1.txt" }));
    await screen.findByRole("region", { name: "Diff of chat-1.txt" });
    rerender(<ChatActionCard item={{ ...item, conversationId: "chat-2" }} />);
    expect(await screen.findByRole("button", { name: "Show changes to chat-2.txt" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("region", { name: "Diff of chat-1.txt" })).toBeNull();
    expect(api.chatRangeChanges).toHaveBeenLastCalledWith("chat-2", "turn");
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

  it("says why a push and a pull request won't run before either is clicked", async () => {
    const dirty = "Files changed since the commit. Commit them, or put them back, before a push.";
    const first = "Push the commit first: the pull request is opened for it.";
    vi.mocked(appApi.shipStatus).mockResolvedValue({ ...shipBase, shipped: "abcdef0123" });
    vi.mocked(appApi.codeShipPlan).mockImplementation((action) =>
      Promise.resolve(shipPlan(action, { blocked: action === "push" ? dirty : first })),
    );
    render(<ChatActionCard item={card("ship")} />);
    expect(await screen.findByText(`Push: ${dirty}`)).toBeInTheDocument();
    expect(screen.getByText(`Open PR: ${first}`)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Push" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Open PR" })).toBeDisabled();
    expect(appApi.codeShipRun).not.toHaveBeenCalled();
  });

  it("says a reason both share once", async () => {
    const why = "main is the main or default branch. The app never pushes to it; make a branch first.";
    vi.mocked(appApi.shipStatus).mockResolvedValue({ ...shipBase, shipped: "abcdef0123" });
    vi.mocked(appApi.codeShipPlan).mockImplementation((action) => Promise.resolve(shipPlan(action, { blocked: why })));
    render(<ChatActionCard item={card("ship")} />);
    expect(await screen.findByText(why)).toBeInTheDocument();
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
  });

  it("shows a protected branch and a missing review together, with the way out", async () => {
    const protectedBranch = "main is the main or default branch. The app never commits to it; make a branch first.";
    vi.mocked(appApi.shipStatus).mockResolvedValue({
      ...shipBase,
      blocked: [protectedBranch, "The change has not been reviewed."],
      checks: { ...shipBase.checks!, branch: "main", newBranch: true },
      commit: { ...shipBase.commit!, confirm: null },
    });
    render(<ChatActionCard item={card("ship")} />);
    expect(await screen.findByText(protectedBranch)).toBeInTheDocument();
    expect(screen.getByText("The change has not been reviewed.")).toBeInTheDocument();
    expect(screen.getByLabelText("New branch name")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Commit" })).toBeNull();
  });

  it("shows a block that appears between the read and the click, and asks nothing", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue({ ...shipBase, shipped: "abcdef0123" });
    render(<ChatActionCard item={card("ship")} />);
    const push = await screen.findByRole("button", { name: "Push" });
    vi.mocked(appApi.codeShipPlan).mockResolvedValue(shipPlan("push", { blocked: "HEAD moved." }));
    await userEvent.click(push);
    expect(await screen.findByText("Push: HEAD moved.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Push work/one?" })).toBeNull();
  });
});

describe("Conflicts on Ship", () => {
  const busyMerge: appApi.ShipStatus = {
    ...shipBase,
    blocked: ["The project is in the middle of a merge or rebase."],
    commit: { ...shipBase.commit!, confirm: null },
  };

  it("takes the badge off the Ship button once the card settles the last file", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue(busyMerge);
    const one = merge(inConflict("a.txt", { holds: "ours" }));
    vi.mocked(api.chatConflicts).mockResolvedValueOnce(one).mockResolvedValueOnce(one).mockResolvedValue(merge());
    vi.mocked(api.chatConflictResolved).mockResolvedValue(merge());
    render(
      <>
        <ChatActionBar conversationId={CHAT} busy={false} onRun={vi.fn()} />
        <ChatActionCard item={card("ship")} />
      </>,
    );
    expect(await screen.findByRole("button", { name: "Ship 1 conflict" })).toBeInTheDocument();
    await userEvent.click(await screen.findByRole("button", { name: "Mark a.txt resolved" }));
    expect(await screen.findByRole("button", { name: "Ship" })).toBeInTheDocument();
  });

  it("picks a side with one click, then marks the file resolved", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue(busyMerge);
    vi.mocked(api.chatConflicts).mockResolvedValueOnce(merge(inConflict("a.txt")));
    vi.mocked(api.chatConflictPick).mockResolvedValue({
      conflicts: merge(inConflict("a.txt", { holds: "theirs" })),
      kept: null,
    });
    vi.mocked(api.chatConflictResolved).mockResolvedValue(merge());
    vi.mocked(api.chatConflicts).mockResolvedValue(merge());
    render(<ChatActionCard item={card("ship")} />);
    expect(await screen.findByText("1 conflict")).toBeInTheDocument();
    // Markers are still in the file, so it can't be marked yet.
    expect(screen.getByRole("button", { name: "Mark a.txt resolved" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Manual" })).toHaveAttribute("aria-pressed", "true");

    await userEvent.click(screen.getByRole("button", { name: "Theirs" }));
    expect(api.chatConflictPick).toHaveBeenCalledWith(CHAT, "a.txt", "theirs");
    expect(await screen.findByText("holds theirs")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Not now" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Mark a.txt resolved" }));
    expect(api.chatConflictResolved).toHaveBeenCalledWith(CHAT, "a.txt");
    expect(await screen.findByText("git merge --continue")).toBeInTheDocument();
    expect(screen.queryByText("1 conflict")).toBeNull();
  });

  it("names a deleted side and says where hand edits were kept", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue(busyMerge);
    const file = inConflict("a.txt", { holds: "edited", theirsDeleted: true });
    vi.mocked(api.chatConflicts).mockResolvedValue({ ...merge(file), operation: "rebase" });
    vi.mocked(api.chatConflictPick).mockResolvedValue({ conflicts: merge(file), kept: "/data/code-undone/1" });
    render(<ChatActionCard item={card("ship")} />);
    expect(await screen.findByText(/Ours is the branch you are rebasing onto/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Mark a.txt resolved" })).toBeEnabled();
    await userEvent.click(screen.getByRole("button", { name: "Theirs (deleted)" }));
    expect(await screen.findByText("Your edited version is kept in /data/code-undone/1.")).toBeInTheDocument();
  });

  it("waits while a reply runs", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue(busyMerge);
    vi.mocked(api.chatConflicts).mockResolvedValue(merge(inConflict("a.txt", { holds: "ours" })));
    render(<ChatActionCard item={card("ship")} busy />);
    expect(await screen.findByRole("button", { name: "Ours" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Mark a.txt resolved" })).toBeDisabled();
  });
});

describe("Revert on Ship", () => {
  const SHA = "0123456789abcdef0123456789abcdef01234567";
  const plan: api.RevertPlan = {
    sha: SHA,
    short: "0123456",
    subject: "Break the greeting",
    branch: "work/one",
    revertCommand: `git revert --no-edit ${SHA}`,
    pushCommand: "git push --porcelain origin HEAD:refs/heads/work/one",
    backup: "nyx-backup/work/one-abcdef012345",
    blocked: null,
  };

  async function open() {
    vi.mocked(appApi.shipStatus).mockResolvedValue({ ...shipBase, commit: null });
    vi.mocked(api.chatRevertList).mockResolvedValue([
      { sha: SHA, short: "0123456", subject: "Break the greeting", merge: false },
      { sha: "f".repeat(40), short: "fffffff", subject: "Merge side", merge: true },
    ]);
    render(<ChatActionCard item={card("ship")} />);
    await userEvent.click(await screen.findByRole("button", { name: "Revert a commit" }));
    await userEvent.click(await screen.findByRole("button", { name: "Revert 0123456" }));
  }

  it("runs only after a yes that names both commands and the backup", async () => {
    vi.mocked(api.chatRevertPlan).mockResolvedValue(plan);
    vi.mocked(api.chatRevertRun).mockResolvedValue({
      commit: "abc1234",
      backup: plan.backup,
      summary: "Reverted 0123456 as new commit abc1234. Pushed work/one to origin.",
      output: "",
    });
    await open();
    expect(api.chatRevertPlan).toHaveBeenCalledWith(CHAT, SHA);
    const ask = await screen.findByRole("group", { name: "Revert “Break the greeting” on work/one?" });
    expect(ask).toHaveTextContent(plan.revertCommand);
    expect(ask).toHaveTextContent(plan.pushCommand!);
    expect(ask).toHaveTextContent("kept as nyx-backup/work/one-abcdef012345");
    expect(api.chatRevertRun).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Revert fffffff" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Revert" }));
    expect(api.chatRevertRun).toHaveBeenCalledWith(CHAT, plan);
    expect(
      await screen.findByText(
        "Reverted 0123456 as new commit abc1234. Pushed work/one to origin. The branch from before is kept as nyx-backup/work/one-abcdef012345.",
      ),
    ).toBeInTheDocument();
  });

  it("says when the revert stays on this computer", async () => {
    vi.mocked(api.chatRevertPlan).mockResolvedValue({ ...plan, pushCommand: null });
    await open();
    expect(await screen.findByText(/It isn't pushed, because this branch has other commits/)).toBeInTheDocument();
  });

  it("shows why it is blocked and offers no yes", async () => {
    const why = "Commit or stash your changes first; a revert needs a clean working tree.";
    vi.mocked(api.chatRevertPlan).mockResolvedValue({ ...plan, blocked: why });
    await open();
    expect(await screen.findByText(why)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Revert" })).toBeNull();
  });
});
