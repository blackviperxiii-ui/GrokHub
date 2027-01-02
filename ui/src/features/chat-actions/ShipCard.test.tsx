import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as appApi from "../../api";
import * as api from "./api";
import { ChatActionCard } from "./ChatActions";

vi.mock("./api", () => ({ chatConflicts: vi.fn() }));

vi.mock("../../api", () => ({
  getQueue: vi.fn(),
  shipStatus: vi.fn(),
  shipCommit: vi.fn(),
  shipWaive: vi.fn(),
  codeShipPlan: vi.fn(),
  codeShipRun: vi.fn(),
  codeNewBranch: vi.fn(),
}));

const CHAT = "chat-1";

function status(
  blocked: string[] = [],
  checks: Partial<appApi.ShipChecks> = {},
  commit: Partial<appApi.CommitPlan> = {},
): appApi.ShipStatus {
  return {
    blocked,
    checks: { branch: "work/one", review: { state: "clean" }, tests: { state: "noCommand" }, secrets: [], ...checks },
    commit: {
      tree: "t1",
      head: "h1",
      files: [{ status: "M", path: "src/app.rs" }],
      more: 0,
      commits: [],
      author: "user <user@example.com>",
      message: "Change made in this session",
      notices: [],
      waived: 0,
      allowed: 0,
      confirm: blocked.length ? null : "commit t1",
      ...commit,
    },
    shipped: null,
  };
}

function open() {
  render(<ChatActionCard item={{ action: "ship", run: "ship-1", conversationId: CHAT, at: 1000 }} />);
}

const click = async (name: string) => userEvent.click(await screen.findByRole("button", { name }));

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(api.chatConflicts).mockResolvedValue({ operation: null, finish: null, files: [] });
  vi.mocked(appApi.codeShipPlan).mockImplementation(async (action) => ({
    action,
    branch: "work/one",
    command: action === "push" ? "git push origin h1:refs/heads/work/one" : "gh pr create --base beta",
    blocked: null,
    autoBase: "beta",
    appMade: false,
    prUrl: null,
    skipsHook: false,
  }));
  vi.mocked(appApi.shipCommit).mockResolvedValue({
    sha: "abcdef0123",
    said: "Committed abcdef01 to work/one.",
    status: { ...status(["There is nothing to commit."], {}, { files: [] }), shipped: "abcdef0123" },
  });
});

describe("Ship card", () => {
  it("commits the message the person typed, after showing its confirm", async () => {
    vi.mocked(appApi.shipStatus).mockImplementation(async (_id, draft) =>
      draft?.message
        ? status([], {}, { message: draft.message, confirm: `commit t1: "${draft.message}"` })
        : status(),
    );
    open();
    const field = await screen.findByLabelText("Commit message");
    expect(field).toHaveValue("Change made in this session");
    await userEvent.clear(field);
    await userEvent.type(field, "Fix the greeting");
    await click("Commit");
    expect(await screen.findByText('commit t1: "Fix the greeting"')).toBeInTheDocument();
    await click("Commit");
    expect(appApi.shipCommit).toHaveBeenCalledWith(CHAT, "Fix the greeting", [], 'commit t1: "Fix the greeting"');
  });

  it("lets a refused message be fixed", async () => {
    vi.mocked(appApi.shipStatus).mockImplementation(async (_id, draft) => {
      if (draft?.message === "") return status(["Write a commit message."], {}, { message: "" });
      if (draft?.message) return status([], {}, { message: draft.message, confirm: "commit t1 again" });
      return status();
    });
    open();
    const field = await screen.findByLabelText("Commit message");
    await userEvent.clear(field);
    await click("Commit");
    expect(await screen.findByText("Write a commit message.")).toBeInTheDocument();
    await userEvent.type(screen.getByLabelText("Commit message"), "Better");
    await click("Commit");
    expect(await screen.findByText("commit t1 again")).toBeInTheDocument();
  });

  it("waives a review blocker", async () => {
    const review: appApi.Review = {
      findings: [
        { severity: "high", text: "The total is off by one." },
        { severity: "low", text: "A long name." },
      ],
      blockers: 1,
      atMs: 2000,
      planGiven: true,
      tree: "t1",
    };
    vi.mocked(appApi.getQueue).mockResolvedValue({ todos: [], tasks: [], review });
    vi.mocked(appApi.shipWaive).mockResolvedValue({ todos: [], tasks: [], review: { ...review, waived: [0] } });
    vi.mocked(appApi.shipStatus)
      .mockResolvedValueOnce(status(["The review found 1 blocker."], { review: { state: "blockers", count: 1 } }))
      .mockResolvedValue(status());
    open();
    expect(await screen.findByText("The total is off by one.")).toBeInTheDocument();
    expect(screen.queryByText("A long name.")).toBeNull();
    await click("Waive: The total is off by one.");
    expect(appApi.shipWaive).toHaveBeenCalledWith(CHAT, "t1", 2000, 0);
    expect(await screen.findByRole("button", { name: "Commit" })).toBeEnabled();
  });

  it("names flagged places and commits with the lines allowed", async () => {
    const hits: appApi.SecretHit[] = [
      { path: "src/a.rs", line: 3, kind: "shape", commit: null },
      { path: "src/b.rs", line: 7, kind: "shape", commit: "c0ffee1234" },
    ];
    vi.mocked(appApi.shipStatus).mockImplementation(async (_id, draft) => {
      const allowed = draft?.allowed ?? [];
      const secrets = hits.map((hit) => ({
        ...hit,
        allowed: allowed.includes(`${hit.path}:${hit.line}@${hit.commit ?? "t1"}`),
      }));
      const left = secrets.filter((hit) => !hit.allowed).length;
      return status(left ? [`The secret scan flagged ${left} places in the change.`] : [], { secrets });
    });
    open();
    await click("Allow src/a.rs:3");
    expect(await screen.findByText("The secret scan flagged 1 places in the change.")).toBeInTheDocument();
    await click("Allow src/b.rs:7");
    await click("Commit");
    await click("Commit");
    expect(appApi.shipCommit).toHaveBeenCalledWith(
      CHAT,
      "Change made in this session",
      ["src/a.rs:3@t1", "src/b.rs:7@c0ffee1234"],
      "commit t1",
    );
  });

  it("offers no Allow for a secrets file", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue(
      status(["The secret scan flagged 1 place in the change."], {
        secrets: [{ path: ".env", line: null, kind: "name", commit: null }],
      }),
    );
    open();
    const list = await screen.findByRole("list", { name: "Flagged places" });
    expect(within(list).getByText(".env")).toBeInTheDocument();
    expect(within(list).queryByRole("button")).toBeNull();
  });

  it("pushes commits made outside the card", async () => {
    vi.mocked(appApi.shipStatus).mockResolvedValue(
      status(
        ["There is nothing to commit.", "The change has not been reviewed."],
        { review: { state: "none" } },
        { files: [], commits: [{ sha: "h1", subject: "By hand" }] },
      ),
    );
    vi.mocked(appApi.codeShipRun).mockResolvedValue({
      command: "git push origin h1:refs/heads/work/one",
      exit: 0,
      output: "",
      summary: "Pushed h1 to work/one on origin.",
    });
    open();
    expect(await screen.findByText("Nothing to commit on work/one.")).toBeInTheDocument();
    expect(screen.queryByText("The change has not been reviewed.")).toBeNull();
    expect(screen.getByRole("button", { name: "Open PR" })).toBeInTheDocument();
    await click("Push");
    await screen.findByRole("group", { name: "Push work/one?" });
    await click("Push");
    await waitFor(() =>
      expect(appApi.codeShipRun).toHaveBeenCalledWith("push", "git push origin h1:refs/heads/work/one", CHAT),
    );
    expect(await screen.findByText("Pushed h1 to work/one on origin.")).toBeInTheDocument();
  });
});
