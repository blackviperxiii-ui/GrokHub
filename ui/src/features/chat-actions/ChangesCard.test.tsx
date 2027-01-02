import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CodeDiff, CodeRangeChanges } from "../../api";
import * as api from "./api";
import { ChangesCard, NO_CHANGES, NO_STEPS } from "./ChangesCard";

vi.mock("./api", () => ({
  chatTurnMark: vi.fn(),
  chatRangeChanges: vi.fn(),
  chatRangeDiff: vi.fn(),
  chatTurnHunk: vi.fn(),
  chatTurnUndo: vi.fn(),
  chatTurnUndoAll: vi.fn(),
  chatTurnKeep: vi.fn(),
  chatRewindSteps: vi.fn(),
  chatRewindRestore: vi.fn(),
}));

const CHAT = "chat-1";
const HUNKS = [
  "@@ -1,2 +1,2 @@\n-first old\n+first new\n same",
  "@@ -20,2 +20,2 @@\n-second old\n+second new\n same",
  "@@ -40,2 +40,2 @@\n-third old\n+third new\n same",
];

/** The project as the backend holds it: each changed file's hunks. */
let files: Record<string, string[]>;

beforeEach(() => {
  vi.resetAllMocks();
  localStorage.clear();
  files = { "a.txt": [...HUNKS], "b.txt": ["@@ -1 +1 @@\n-b old\n+b new"] };
  vi.mocked(api.chatRangeChanges).mockImplementation(async (_chat, range) => ({
    files: Object.keys(files).map((path) => ({ path, status: "modified", staged: false })),
    more: false,
    base: range === "branch" ? "origin/main" : null,
  }));
  vi.mocked(api.chatRangeDiff).mockImplementation(async (_chat, path) => ({
    path,
    text: files[path] ? `diff --git a/${path} b/${path}\n${files[path].join("\n")}\n` : "",
    cut: false,
  }));
  vi.mocked(api.chatTurnHunk).mockImplementation(async (_chat, path, hunk) => {
    const at = files[path].indexOf(hunk);
    if (at < 0) throw new Error("This change moved since it was shown.");
    files[path].splice(at, 1);
    if (files[path].length === 0) delete files[path];
  });
  vi.mocked(api.chatTurnUndoAll).mockImplementation(async () => {
    files = {};
    return { left: [], kept: "/home/user/.grokhub/code-undone/1" };
  });
});

async function open(path: string) {
  const row = (await screen.findByText(path)).closest("li")!;
  await userEvent.click(within(row).getByRole("button", { name: `Show changes to ${path}` }));
  return screen.findByRole("region", { name: `Diff of ${path}` });
}

describe("hunk review", () => {
  it("rejects one hunk and leaves the others", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("a.txt");
    await userEvent.click(within(diff).getByRole("button", { name: "Reject change 2 of 3" }));
    expect(api.chatTurnHunk).toHaveBeenCalledWith(CHAT, "a.txt", HUNKS[1], "reject");
    await waitFor(() => expect(within(diff).queryByText("second new")).toBeNull());
    expect(within(diff).getByText("first new")).toBeInTheDocument();
    expect(within(diff).getByText("third new")).toBeInTheDocument();
    expect(within(diff).getByRole("button", { name: "Reject change 2 of 2" })).toBeEnabled();
    expect(screen.getByRole("status")).toHaveTextContent("Change rejected.");
    // The diff already shows it, so the words are for screen readers only.
    expect(screen.getByRole("status")).toHaveClass("sr-only");
    expect(diff).toHaveFocus();
  });

  it("accepts a file's last hunk and takes the file off the list", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("b.txt");
    await userEvent.click(within(diff).getByRole("button", { name: "Accept change 1 of 1" }));
    expect(api.chatTurnHunk).toHaveBeenCalledWith(CHAT, "b.txt", "@@ -1 +1 @@\n-b old\n+b new", "accept");
    await waitFor(() => expect(screen.queryByText("b.txt")).toBeNull());
    expect(screen.getByText("a.txt")).toBeInTheDocument();
  });

  it("skips a hunk without touching it, and it stays skipped after another is rejected", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("a.txt");
    await userEvent.click(within(diff).getByRole("button", { name: "Skip change 3 of 3" }));
    expect(within(diff).queryByText("third new")).toBeNull();
    expect(api.chatTurnHunk).not.toHaveBeenCalled();
    await userEvent.click(within(diff).getByRole("button", { name: "Reject change 1 of 3" }));
    const skip = await within(diff).findByRole("button", { name: "Skip change 2 of 2" });
    expect(skip).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(skip);
    expect(within(diff).getByText("third new")).toBeInTheDocument();
  });

  it("shows the file's diff as it is now when the hunk moved", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("b.txt");
    files["b.txt"] = ["@@ -1 +1 @@\n-b old\n+b newer"];
    await userEvent.click(within(diff).getByRole("button", { name: "Reject change 1 of 1" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("This change moved since it was shown.");
    expect(within(diff).getByText("b newer")).toBeInTheDocument();
  });

  it("offers no review of the hunk a long diff was cut in", async () => {
    vi.mocked(api.chatRangeDiff).mockResolvedValue({ path: "a.txt", text: HUNKS.join("\n"), cut: true });
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("a.txt");
    expect(within(diff).getByRole("button", { name: "Reject change 2 of 3" })).toBeInTheDocument();
    expect(within(diff).queryByRole("button", { name: "Reject change 3 of 3" })).toBeNull();
  });

  it("waits while a reply runs", async () => {
    render(<ChangesCard conversationId={CHAT} busy />);
    const diff = await open("b.txt");
    expect(within(diff).getByRole("button", { name: "Reject change 1 of 1" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Undo all" })).toBeDisabled();
  });
});

describe("Undo all", () => {
  it("puts every file back after one yes", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Undo all" }));
    expect(api.chatTurnUndoAll).not.toHaveBeenCalled();
    const ask = screen.getByRole("group", { name: "Put every file back?" });
    await userEvent.click(within(ask).getByRole("button", { name: "Undo all" }));
    expect(await screen.findByText(NO_CHANGES)).toBeInTheDocument();
    expect(api.chatTurnUndoAll).toHaveBeenCalledExactlyOnceWith(CHAT);
    expect(screen.getByRole("status")).toHaveTextContent(
      "Put every listed file back. The undone files are kept in /home/user/.grokhub/code-undone/1.",
    );
    expect(screen.getByRole("status")).not.toHaveClass("sr-only");
  });
});

describe("Undo all and new replies", () => {
  it("names the files that were left alone", async () => {
    vi.mocked(api.chatTurnUndoAll).mockResolvedValue({ left: [".env", "lib", "x", "y"], kept: null });
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Undo all" }));
    const ask = screen.getByRole("group", { name: "Put every file back?" });
    await userEvent.click(within(ask).getByRole("button", { name: "Undo all" }));
    await waitFor(() =>
      expect(screen.getByRole("status")).toHaveTextContent(
        "Put the files back, but left these alone: .env, lib, x and 1 more.",
      ),
    );
  });

  it("drops an open question and reads the files again once a new reply ends", async () => {
    const { rerender } = render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Undo all" }));
    expect(screen.getByRole("group", { name: "Put every file back?" })).toBeInTheDocument();
    rerender(<ChangesCard conversationId={CHAT} busy />);
    files = { "later.txt": ["@@ -1 +1 @@\n-old\n+new"] };
    rerender(<ChangesCard conversationId={CHAT} busy={false} />);
    expect(await screen.findByText("later.txt")).toBeInTheDocument();
    expect(screen.queryByText("a.txt")).toBeNull();
    expect(screen.queryByRole("group", { name: "Put every file back?" })).toBeNull();
  });
});

describe("views", () => {
  it("switches to side by side, says so and remembers it", async () => {
    const first = render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("b.txt");
    expect(within(diff).getAllByRole("columnheader")).toHaveLength(3);
    await userEvent.click(screen.getByRole("button", { name: "Side by side" }));
    expect(within(diff).getAllByRole("columnheader")).toHaveLength(4);
    expect(screen.getByRole("status")).toHaveTextContent("Diffs show side by side.");
    first.unmount();
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    expect(screen.getByRole("button", { name: "Side by side" })).toHaveAttribute("aria-pressed", "true");
    expect(within(await open("b.txt")).getAllByRole("columnheader")).toHaveLength(4);
  });

  it("shows the branch against its base, to read only", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Branch vs base" }));
    expect(await screen.findByText("Compared with origin/main.")).toBeInTheDocument();
    const diff = await open("a.txt");
    expect(api.chatRangeDiff).toHaveBeenCalledWith(CHAT, "a.txt", "branch");
    expect(within(diff).queryByRole("button")).toBeNull();
    for (const name of ["Keep changes to a.txt", "Undo changes to a.txt", "Keep all", "Undo all"]) {
      expect(screen.queryByRole("button", { name })).toBeNull();
    }
  });
});

describe("rewind steps", () => {
  const steps: api.RewindStep[] = [
    { step: 1, createdAt: 1000, files: ["a.txt"], partial: null },
    { step: 2, createdAt: 2000, files: [], partial: "a shell command's changes" },
  ];

  it("restores a step after a yes and reads the changes again", async () => {
    vi.mocked(api.chatRewindSteps).mockResolvedValue(steps);
    vi.mocked(api.chatRewindRestore).mockImplementation(async () => {
      delete files["a.txt"];
      return "Restored step 1. Undo with /rewind step 3.";
    });
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await screen.findByText("b.txt");
    await userEvent.click(screen.getByRole("button", { name: "Rewind steps" }));
    const list = await screen.findByRole("list", { name: "Rewind steps" });
    expect(within(list).getAllByText(/^Step \d$/).map((el) => el.textContent)).toEqual(["Step 2", "Step 1"]);
    // Step 2 saved nothing, so there is nothing to restore.
    expect(within(list).queryByRole("button", { name: "Restore step 2" })).toBeNull();
    expect(within(list).getByText("Can't be restored, not saved: a shell command's changes.")).toBeInTheDocument();

    await userEvent.click(within(list).getByRole("button", { name: "Restore step 1" }));
    expect(api.chatRewindRestore).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Restore" }));
    expect(api.chatRewindRestore).toHaveBeenCalledExactlyOnceWith(CHAT, 1);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Undo with /rewind step 3."));
    await waitFor(() => expect(screen.getAllByText("a.txt")).toHaveLength(1));
    expect(screen.getByText("b.txt")).toBeInTheDocument();
  });

  it("lists steps even when git can't read the changes", async () => {
    vi.mocked(api.chatRangeChanges).mockRejectedValue(new Error("No agent turn has run in this project yet."));
    vi.mocked(api.chatRewindSteps).mockResolvedValue([]);
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(screen.getByRole("button", { name: "Rewind steps" }));
    expect(await screen.findByText(NO_STEPS)).toBeInTheDocument();
  });

  it("links changed files to their /rewind step and refreshes steps after Undo", async () => {
    vi.mocked(api.chatRangeChanges).mockResolvedValue({
      files: [{ path: "a.txt", status: "modified", staged: false, rewindStep: 1 }],
      more: false,
      base: "saved steps (no git)",
    });
    vi.mocked(api.chatRewindSteps)
      .mockResolvedValueOnce(steps)
      .mockResolvedValueOnce([
        ...steps,
        { step: 3, createdAt: 3000, files: ["a.txt"], partial: null },
      ]);
    vi.mocked(api.chatTurnUndo).mockResolvedValue();

    render(<ChangesCard conversationId={CHAT} busy={false} />);
    // Non-git saved-steps mode renders unified diff without git hunk buttons.
    const diff = await open("a.txt");
    expect(within(diff).queryByRole("button", { name: /Reject change/ })).toBeNull();
    expect(screen.getByText("Compared with saved steps (no git).")).toBeInTheDocument();

    // Clicking the linked Step 1 button opens Rewind steps and highlights Step 1.
    await userEvent.click(screen.getByRole("button", { name: "View rewind step 1 for a.txt" }));
    const list = await screen.findByRole("list", { name: "Rewind steps" });
    const focused = within(list).getByText("Step 1").closest("li");
    expect(focused).toHaveAttribute("aria-current", "step");

    // Undoing a.txt mentions /rewind step 1 and refreshes Rewind steps to show the new undo step.
    await userEvent.click(screen.getByRole("button", { name: "Undo changes to a.txt" }));
    expect(screen.getByText(/linked to \/rewind step 1/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(api.chatTurnUndo).toHaveBeenCalledWith(CHAT, "a.txt"));
    await waitFor(() => expect(screen.getByText("Step 3")).toBeInTheDocument());
  });
});

function later<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: Error) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

const button = (name: string) => screen.getByRole("button", { name });
const STEPS: api.RewindStep[] = [
  { step: 1, createdAt: 1000, files: ["a.txt"], partial: null },
  { step: 2, createdAt: 2000, files: ["b.txt"], partial: null },
];
const LINKED: CodeRangeChanges = {
  files: [
    { path: "a.txt", status: "modified", staged: false, rewindStep: 1 },
    { path: "b.txt", status: "modified", staged: false, rewindStep: 2 },
  ],
  more: false,
  base: null,
};

describe("failed loads", () => {
  it("retries only the file list and shows it is reading again", async () => {
    const again = later<CodeRangeChanges>();
    vi.mocked(api.chatRangeChanges).mockRejectedValueOnce(new Error("Git is busy.")).mockReturnValueOnce(again.promise);
    vi.mocked(api.chatRewindSteps).mockResolvedValue(STEPS);
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't read the changes. Git is busy.");
    await userEvent.click(button("Rewind steps"));
    await screen.findByRole("list", { name: "Rewind steps" });

    await userEvent.click(button("Try again"));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByText("Reading the changes…")).toBeInTheDocument();
    await act(async () => again.resolve(LINKED));
    expect(button("Show changes to b.txt")).toBeInTheDocument();
    expect(api.chatRangeChanges).toHaveBeenCalledTimes(2);
    expect(api.chatRewindSteps).toHaveBeenCalledTimes(1);
  });

  it("retries only the rewind steps and shows it is reading again", async () => {
    const again = later<api.RewindStep[]>();
    vi.mocked(api.chatRewindSteps).mockRejectedValueOnce(new Error("Disk is busy.")).mockReturnValueOnce(again.promise);
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await screen.findByText("a.txt");
    await userEvent.click(button("Rewind steps"));
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't read the saved steps. Disk is busy.");

    await userEvent.click(button("Try again"));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByText("Reading the saved steps…")).toBeInTheDocument();
    await act(async () => again.resolve(STEPS));
    expect(button("Restore step 2")).toBeInTheDocument();
    expect(api.chatRewindSteps).toHaveBeenCalledTimes(2);
    expect(api.chatRangeChanges).toHaveBeenCalledTimes(1);
  });
});

describe("file actions", () => {
  it("names each file's full path and reports whether its diff is open", async () => {
    files = { "web/index.ts": [HUNKS[0]], "api/index.ts": [HUNKS[1]] };
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await screen.findByText("web/index.ts");
    for (const path of ["web/index.ts", "api/index.ts"]) {
      expect(button(`Show changes to ${path}`)).toHaveTextContent(/^Show$/);
      expect(button(`Show changes to ${path}`)).toHaveAttribute("aria-expanded", "false");
      expect(button(`Keep changes to ${path}`)).toHaveTextContent(/^Keep$/);
      expect(button(`Undo changes to ${path}`)).toHaveTextContent(/^Undo$/);
    }

    const diff = await open("api/index.ts");
    const hide = button("Hide changes to api/index.ts");
    expect(hide).toHaveTextContent(/^Hide$/);
    expect(hide).toHaveAttribute("aria-expanded", "true");
    expect(document.getElementById(hide.getAttribute("aria-controls")!)).toContainElement(diff);
    expect(button("Show changes to web/index.ts")).toHaveAttribute("aria-expanded", "false");

    await userEvent.click(hide);
    expect(button("Show changes to api/index.ts")).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("region", { name: "Diff of api/index.ts" })).toBeNull();
  });
});

describe("reading a diff", () => {
  const late: CodeDiff = { path: "a.txt", text: "@@ -1 +1 @@\n-late old\n+late new\n", cut: false };

  it("says it is reading under that file and reads it once", async () => {
    const read = later<CodeDiff>();
    vi.mocked(api.chatRangeDiff).mockReturnValueOnce(read.promise);
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const row = within((await screen.findByText("a.txt")).closest("li")!);
    await userEvent.click(row.getByRole("button", { name: "Show changes to a.txt" }));
    expect(row.getByRole("status")).toHaveTextContent("Reading…");
    await userEvent.click(row.getByRole("button", { expanded: true }));
    expect(api.chatRangeDiff).toHaveBeenCalledTimes(1);
    await act(async () => read.resolve(late));
    expect(row.queryByRole("status")).toBeNull();
    expect(row.getByText("late new")).toBeInTheDocument();
  });

  it("shows a failed first read under that file and retries it", async () => {
    vi.mocked(api.chatRangeDiff).mockRejectedValueOnce(new Error("File is locked."));
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const row = within((await screen.findByText("b.txt")).closest("li")!);
    await userEvent.click(row.getByRole("button", { name: "Show changes to b.txt" }));
    expect(await row.findByRole("alert")).toHaveTextContent("Couldn't read the changes to b.txt. File is locked.");
    await userEvent.click(row.getByRole("button", { name: "Try again" }));
    expect(await row.findByText("b new")).toBeInTheDocument();
    expect(row.queryByRole("alert")).toBeNull();
  });

  it("drops a read that lands after Keep", async () => {
    const read = later<CodeDiff>();
    vi.mocked(api.chatRangeDiff).mockReturnValueOnce(read.promise);
    vi.mocked(api.chatTurnKeep).mockResolvedValue();
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Show changes to a.txt" }));
    await userEvent.click(button("Keep changes to a.txt"));
    await act(async () => read.resolve(late));
    expect(button("Show changes to a.txt")).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("late new")).toBeNull();
  });

  it("ignores a read for a conversation or range no longer shown", async () => {
    const first = later<CodeDiff>();
    const second = later<CodeDiff>();
    vi.mocked(api.chatRangeDiff).mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const { rerender } = render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Show changes to a.txt" }));
    rerender(<ChangesCard conversationId="chat-2" busy={false} />);
    await act(async () => first.resolve(late));
    expect(await screen.findByRole("button", { name: "Show changes to a.txt" })).toBeInTheDocument();
    expect(screen.queryByText("late new")).toBeNull();

    await userEvent.click(button("Show changes to a.txt"));
    await userEvent.click(button("Branch vs base"));
    await act(async () => second.reject(new Error("Too late.")));
    expect(await screen.findByText("Compared with origin/main.")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(button("Show changes to a.txt")).toBeInTheDocument();
  });

  it("keeps the file open when the reread after a hunk fails, and retry only reads", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("a.txt");
    vi.mocked(api.chatRangeDiff).mockRejectedValueOnce(new Error("File is locked."));
    await userEvent.click(within(diff).getByRole("button", { name: "Reject change 2 of 3" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't reload the changes to a.txt.");
    expect(button("Hide changes to a.txt")).toHaveAttribute("aria-expanded", "true");

    await userEvent.click(button("Try again"));
    const fresh = await screen.findByRole("region", { name: "Diff of a.txt" });
    expect(within(fresh).getByRole("button", { name: "Reject change 2 of 2" })).toBeInTheDocument();
    expect(api.chatRangeDiff).toHaveBeenCalledTimes(3);
    expect(api.chatTurnHunk).toHaveBeenCalledTimes(1);
  });

  it("keeps the hunk's own error beside the reload error", async () => {
    vi.mocked(api.chatTurnHunk).mockRejectedValueOnce(new Error("This change moved."));
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("a.txt");
    vi.mocked(api.chatRangeDiff).mockRejectedValueOnce(new Error("File is locked."));
    await userEvent.click(within(diff).getByRole("button", { name: "Accept change 1 of 3" }));
    expect(await screen.findByText("Couldn't reload the changes to a.txt.")).toHaveAttribute("role", "alert");
    expect(screen.getByText("This change moved.")).toHaveAttribute("role", "alert");
    await userEvent.click(button("Try again"));
    await screen.findByRole("region", { name: "Diff of a.txt" });
    expect(screen.getByRole("alert")).toHaveTextContent("This change moved.");
    expect(api.chatTurnHunk).toHaveBeenCalledTimes(1);
  });

  it.each(["after", "before"])(
    "shows the reviewed diff when a read begun during the review lands %s the reread",
    async (order) => {
      const review = later<void>();
      const apply = vi.mocked(api.chatTurnHunk).getMockImplementation()!;
      vi.mocked(api.chatTurnHunk).mockImplementationOnce(async (...args) => {
        await review.promise;
        return apply(...args);
      });
      render(<ChangesCard conversationId={CHAT} busy={false} />);
      const diff = await open("a.txt");
      await userEvent.click(within(diff).getByRole("button", { name: "Accept change 2 of 3" }));

      const stale = later<CodeDiff>();
      const fresh = later<void>();
      const read = vi.mocked(api.chatRangeDiff).getMockImplementation()!;
      vi.mocked(api.chatRangeDiff)
        .mockReturnValueOnce(stale.promise)
        .mockImplementationOnce(async (...args) => {
          await fresh.promise;
          return read(...args);
        });
      await userEvent.click(button("Hide changes to a.txt"));
      await userEvent.click(button("Show changes to a.txt"));
      await act(async () => review.resolve());

      const landStale = () =>
        act(async () => stale.resolve({ path: "a.txt", text: `${HUNKS.join("\n")}\n`, cut: false }));
      const landFresh = () => act(async () => fresh.resolve());
      if (order === "before") {
        await landStale();
        expect(screen.queryByText("second new")).toBeNull();
        await landFresh();
      } else {
        await landFresh();
        await landStale();
      }

      const shown = within(screen.getByRole("region", { name: "Diff of a.txt" }));
      expect(shown.queryByText("second new")).toBeNull();
      expect(shown.getByText("first new")).toBeInTheDocument();
      expect(shown.getByText("third new")).toBeInTheDocument();
      expect(shown.queryAllByRole("button", { name: /of 3$/ })).toHaveLength(0);
      expect(shown.getByRole("button", { name: "Accept change 2 of 2" })).toBeEnabled();
    },
  );

  it("reads a reopened file once, also after a hunk review", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("a.txt");
    await userEvent.click(within(diff).getByRole("button", { name: "Accept change 2 of 3" }));
    await within(diff).findByRole("button", { name: "Accept change 2 of 2" });
    await userEvent.click(button("Hide changes to a.txt"));
    vi.mocked(api.chatRangeDiff).mockClear();

    const read = later<CodeDiff>();
    vi.mocked(api.chatRangeDiff).mockReturnValueOnce(read.promise);
    const show = button("Show changes to a.txt");
    // Both clicks land before React renders again.
    act(() => {
      show.click();
      show.click();
    });
    await userEvent.click(button("Hide changes to a.txt"));
    expect(api.chatRangeDiff).toHaveBeenCalledExactlyOnceWith(CHAT, "a.txt", "turn");
    await act(async () => read.resolve(late));
    expect(screen.getByText("late new")).toBeInTheDocument();
  });

  it("closes the diff when a reread finds nothing left", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    const diff = await open("a.txt");
    vi.mocked(api.chatRangeDiff).mockResolvedValueOnce({ path: "a.txt", text: "", cut: false });
    await userEvent.click(within(diff).getByRole("button", { name: "Accept change 1 of 3" }));
    expect(await screen.findByRole("button", { name: "Show changes to a.txt" })).toHaveAttribute("aria-expanded", "false");
  });
});

describe("jumping to a rewind step", () => {
  const scroll = vi.fn();
  const stepRow = (n: number) =>
    within(screen.getByRole("list", { name: "Rewind steps" })).getByText(`Step ${n}`).closest("li")!;

  beforeEach(() => {
    scroll.mockClear();
    Element.prototype.scrollIntoView = scroll;
    vi.mocked(api.chatRangeChanges).mockResolvedValue(LINKED);
    vi.mocked(api.chatRewindSteps).mockResolvedValue(STEPS);
  });
  afterEach(() => {
    Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    delete document.documentElement.dataset.reduceMotion;
  });

  it("waits for the steps, then scrolls to the step and focuses it", async () => {
    const read = later<api.RewindStep[]>();
    vi.mocked(api.chatRewindSteps).mockReturnValueOnce(read.promise);
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "View rewind step 1 for a.txt" }));
    expect(button("Rewind steps")).toHaveAttribute("aria-expanded", "true");
    expect(scroll).not.toHaveBeenCalled();

    await act(async () => read.resolve(STEPS));
    expect(scroll).toHaveBeenCalledExactlyOnceWith({ block: "nearest", behavior: "smooth" });
    expect(scroll.mock.contexts[0]).toBe(stepRow(1));
    expect(document.activeElement).toBe(stepRow(1));
    await userEvent.keyboard("{Enter}");
    expect(screen.queryByRole("group", { name: /Put the files back/ })).toBeNull();
    expect(api.chatRewindRestore).not.toHaveBeenCalled();
  });

  it("jumps within an open list, again on each click, and not when the list is reopened", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(button("Rewind steps"));
    await screen.findByRole("list", { name: "Rewind steps" });
    for (const n of [1, 2]) {
      await userEvent.click(button("View rewind step 2 for b.txt"));
      expect(scroll).toHaveBeenCalledTimes(n);
      expect(scroll.mock.contexts[n - 1]).toBe(stepRow(2));
      expect(document.activeElement).toBe(stepRow(2));
    }
    await userEvent.click(button("Rewind steps"));
    await userEvent.click(button("Rewind steps"));
    await screen.findByRole("list", { name: "Rewind steps" });
    expect(scroll).toHaveBeenCalledTimes(2);
    expect(document.activeElement).toBe(button("Rewind steps"));
  });

  it("moves to Try again when the steps fail, then finishes the jump", async () => {
    vi.mocked(api.chatRewindSteps).mockRejectedValueOnce(new Error("Disk is busy."));
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "View rewind step 1 for a.txt" }));
    const retry = await screen.findByRole("button", { name: "Try again" });
    expect(document.activeElement).toBe(retry);
    expect(scroll.mock.contexts[0]).toContainElement(retry);
    await userEvent.keyboard("{Enter}");
    await screen.findByRole("list", { name: "Rewind steps" });
    expect(document.activeElement).toBe(stepRow(1));
  });

  it("skips smooth scrolling under reduced motion", async () => {
    document.documentElement.dataset.reduceMotion = "true";
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "View rewind step 1 for a.txt" }));
    await screen.findByRole("list", { name: "Rewind steps" });
    expect(scroll).toHaveBeenCalledExactlyOnceWith({ block: "nearest", behavior: "auto" });
  });
});

describe("saved diff layout", () => {
  it.each([
    ["unified", "One column", 3, "Side by side", "split"],
    ["split", "Side by side", 4, "One column", "unified"],
  ])("loads a saved %s preference", async (saved, label, columns, other, stored) => {
    localStorage.setItem("code.diffLayout", saved);
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    expect(button(label)).toHaveAttribute("aria-pressed", "true");
    expect(within(await open("b.txt")).getAllByRole("columnheader")).toHaveLength(columns);
    await userEvent.click(button(other));
    expect(localStorage.getItem("code.diffLayout")).toBe(stored);
  });
});
