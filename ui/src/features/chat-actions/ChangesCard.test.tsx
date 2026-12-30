import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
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
  await userEvent.click(within(row).getByRole("button", { name: "Show" }));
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
    await userEvent.click(screen.getByRole("button", { name: "Split" }));
    expect(within(diff).getAllByRole("columnheader")).toHaveLength(4);
    expect(screen.getByRole("status")).toHaveTextContent("Diffs show side by side.");
    first.unmount();
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    expect(screen.getByRole("button", { name: "Split" })).toHaveAttribute("aria-pressed", "true");
    expect(within(await open("b.txt")).getAllByRole("columnheader")).toHaveLength(4);
  });

  it("shows the branch against its base, to read only", async () => {
    render(<ChangesCard conversationId={CHAT} busy={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Branch vs base" }));
    expect(await screen.findByText("Compared with origin/main.")).toBeInTheDocument();
    const diff = await open("a.txt");
    expect(api.chatRangeDiff).toHaveBeenCalledWith(CHAT, "a.txt", "branch");
    expect(within(diff).queryByRole("button")).toBeNull();
    for (const name of ["Keep", "Undo", "Keep all", "Undo all"]) {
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
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByText(/linked to \/rewind step 1/)).toBeInTheDocument();
    await userEvent.click(screen.getAllByRole("button", { name: "Undo" }).at(-1)!);
    await waitFor(() => expect(api.chatTurnUndo).toHaveBeenCalledWith(CHAT, "a.txt"));
    await waitFor(() => expect(screen.getByText("Step 3")).toBeInTheDocument());
  });
});
