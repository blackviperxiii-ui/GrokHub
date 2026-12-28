import "@testing-library/jest-dom/vitest";
import { Activity } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CodeActivityEntry, CodeShipPlan } from "./api";

const api = vi.hoisted(() => ({
  codeShipPlan: vi.fn<(action: "push" | "pr", conversationId?: string) => Promise<CodeShipPlan>>(),
  codeShipRun: vi.fn<(action: "push" | "pr", command?: string | null, conversationId?: string) => Promise<{ command: string; exit: number; output: string; summary: string }>>(),
  codeNewBranch: vi.fn<(name: string, conversationId?: string) => Promise<string>>(),
  codeActivity: vi.fn<(conversationId?: string) => Promise<CodeActivityEntry[]>>(),
}));

vi.mock("./api", () => api);
const external = vi.hoisted(() => ({
  openExternal: vi.fn<() => Promise<void>>(),
  externalUrlOk: (url: string) => /^https?:\/\//i.test(url),
}));
const clipboard = vi.hoisted(() => ({ copyText: vi.fn<(text: string) => Promise<boolean>>() }));
vi.mock("./external", () => external);
vi.mock("./features/clipboard/copyText", () => clipboard);

import { CodeShip, SHIP_NOTE, SHIP_NO_ACTIVITY, SHIP_RULES, SHIP_SKIPS_HOOK } from "./CodeShip";

function plan(action: "push" | "pr", over: Partial<CodeShipPlan> = {}): CodeShipPlan {
  return {
    action,
    branch: "code/fix",
    command:
      action === "push"
        ? "git push --porcelain origin HEAD:refs/heads/code/fix"
        : "gh pr create --base beta --head code/fix --fill",
    blocked: null,
    autoBase: "beta",
    appMade: true,
    prUrl: null,
    skipsHook: false,
    ...over,
  };
}

/** The section as the app holds it: mounted once, hidden while another tab shows. */
function Tab({ shown }: { shown: boolean }) {
  return (
    <Activity mode={shown ? "visible" : "hidden"}>
      <CodeShip />
    </Activity>
  );
}

/** Let every answer already on its way land before looking at the page. */
const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 0)));

describe("Project chat → Push and PR", () => {
  beforeEach(() => {
    api.codeShipPlan.mockReset();
    api.codeShipRun.mockReset();
    api.codeNewBranch.mockReset();
    api.codeActivity.mockReset();
    api.codeActivity.mockResolvedValue([]);
    api.codeShipPlan.mockImplementation((action) => Promise.resolve(plan(action)));
    api.codeShipRun.mockResolvedValue({
      command: "git push --porcelain origin HEAD:refs/heads/code/fix",
      exit: 0,
      output: "To github.com:o/r.git\n",
      summary: "Pushed code/fix to origin.",
    });
    external.openExternal.mockReset().mockResolvedValue(undefined);
    clipboard.copyText.mockReset().mockResolvedValue(true);
  });

  it("in the agent window every call names the session, and push and PR run with no confirm", async () => {
    const sha = "4444444444444444444444444444444444444444";
    const command = `git push --porcelain --no-recurse-submodules --no-signed origin ${sha}:refs/heads/code/fix`;
    api.codeShipPlan.mockImplementation((action) => Promise.resolve(action === "push" ? plan("push", { command }) : plan("pr")));
    api.codeShipRun.mockResolvedValue({ command, exit: 0, output: "", summary: "Pushed 44444444 to code/fix on origin." });
    api.codeNewBranch.mockResolvedValue("code/two");
    render(<CodeShip conversationId="shell-c1" />);

    await userEvent.click(await screen.findByRole("button", { name: "Push code/fix" }));
    expect(await screen.findByText("Pushed 44444444 to code/fix on origin.")).toBeInTheDocument();
    expect(api.codeShipRun.mock.calls).toEqual([["push", command, "shell-c1"]]);

    await userEvent.click(screen.getByRole("button", { name: "Open PR into beta" }));
    await waitFor(() => expect(api.codeShipRun).toHaveBeenCalledTimes(2));
    expect(api.codeShipRun.mock.calls[1]).toEqual(["pr", "gh pr create --base beta --head code/fix --fill", "shell-c1"]);
    expect(screen.queryByRole("group", { name: /\?$/ })).toBeNull();

    // The commit made in the Tasks panel is pushed on its own branch, so the
    // card offers no other: a new branch would leave the commit behind.
    expect(screen.queryByLabelText("New branch")).toBeNull();
    expect(screen.queryByRole("button", { name: "Make branch" })).toBeNull();
    expect(api.codeNewBranch).not.toHaveBeenCalled();
    await settle();
    expect(api.codeShipPlan.mock.calls.length).toBeGreaterThan(0);
    expect(api.codeShipPlan.mock.calls.every((call) => call[1] === "shell-c1")).toBe(true);
    expect(api.codeActivity.mock.calls.every((call) => call[0] === "shell-c1")).toBe(true);
  });

  it("with no session the calls name none", async () => {
    render(<CodeShip />);
    await userEvent.click(await screen.findByRole("button", { name: "Push code/fix" }));
    expect(api.codeShipPlan.mock.calls.slice(0, 2)).toEqual([["push"], ["pr"]]);
    expect(api.codeActivity.mock.calls[0]).toEqual([]);
    expect(screen.getByLabelText("New branch")).toBeInTheDocument();
  });

  it("says when the repo's pre-push hook will not run", async () => {
    api.codeShipPlan.mockResolvedValue(plan("push", { skipsHook: true }));
    render(<CodeShip />);
    expect(await screen.findByText(SHIP_SKIPS_HOOK)).toBeInTheDocument();
    expect(SHIP_SKIPS_HOOK).toBe("This repo has a pre-push hook. Pushes from this chat skip it.");
  });

  it("says nothing about hooks when the repo has none", async () => {
    api.codeShipPlan.mockResolvedValue(plan("push"));
    render(<CodeShip />);
    expect(await screen.findByRole("button", { name: "Push code/fix" })).toBeEnabled();
    expect(screen.queryByText(SHIP_SKIPS_HOOK)).toBeNull();
  });

  it("every push runs the planned command on the click, with no confirm", async () => {
    render(<CodeShip />);
    expect(await screen.findByText(`${SHIP_NOTE} ${SHIP_RULES}`)).toBeInTheDocument();
    expect(SHIP_NOTE).toBe("Push and Open PR run when you click them, with no confirm.");
    expect(screen.getByText(SHIP_NO_ACTIVITY)).toBeInTheDocument();
    for (let i = 1; i <= 2; i++) {
      await userEvent.click(await screen.findByRole("button", { name: "Push code/fix" }));
      expect(await screen.findByRole("status")).toHaveTextContent("Pushed code/fix to origin.");
      expect(api.codeShipRun).toHaveBeenCalledTimes(i);
      expect(api.codeShipRun).toHaveBeenLastCalledWith("push", "git push --porcelain origin HEAD:refs/heads/code/fix");
    }
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  it("a blocked push says why and runs nothing", async () => {
    const why = "main is the main or default branch. The app never pushes to it; make a branch first.";
    api.codeShipPlan.mockImplementation((action) => Promise.resolve(plan(action, { branch: "main", blocked: why })));
    render(<CodeShip />);
    await userEvent.click(await screen.findByRole("button", { name: "Push main" }));
    expect(await screen.findByRole("status")).toHaveTextContent(why);
    expect(api.codeShipRun).not.toHaveBeenCalled();
  });

  it("Open PR into beta runs the gh command with no confirm", async () => {
    api.codeShipRun.mockResolvedValue({
      command: "gh pr create --base beta --head code/fix --fill",
      exit: 0,
      output: "https://github.com/o/r/pull/7\n",
      summary: "Opened a PR from code/fix into beta.",
    });
    render(<CodeShip />);
    await userEvent.click(await screen.findByRole("button", { name: "Open PR into beta" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Opened a PR from code/fix into beta.");
    expect(api.codeShipRun.mock.calls).toEqual([["pr", "gh pr create --base beta --head code/fix --fill"]]);
  });

  it("makes a branch and lists the activity log", async () => {
    api.codeNewBranch.mockResolvedValue("code/new");
    api.codeActivity.mockResolvedValue([
      {
        tsMs: 1_700_000_000_000,
        kind: "blocked",
        repoKey: "k",
        host: "github",
        branch: "main",
        command: "git push --porcelain origin HEAD:refs/heads/main",
        mode: "",
        approvedBy: "none",
        exit: null,
        summary: "main is the main or default branch.",
      },
    ]);
    render(<CodeShip />);
    const log = await screen.findByRole("list", { name: "Activity" });
    expect(log).toHaveTextContent("Blocked");
    expect(log).toHaveTextContent("git push --porcelain origin HEAD:refs/heads/main");
    await userEvent.type(screen.getByRole("textbox", { name: "New branch" }), "code/new");
    await userEvent.click(screen.getByRole("button", { name: "Make branch" }));
    expect(api.codeNewBranch).toHaveBeenCalledWith("code/new");
    expect(await screen.findByRole("status")).toHaveTextContent("On code/new now.");
  });

  it("puts the Activity list, which scrolls in its own box, in the tab order", async () => {
    api.codeActivity.mockResolvedValue([
      {
        tsMs: 1_700_000_000_000,
        kind: "push",
        repoKey: "k",
        host: "github",
        branch: "beta",
        command: "git push --porcelain origin HEAD:refs/heads/beta",
        mode: "",
        approvedBy: "rails",
        exit: 0,
        summary: "Pushed beta.",
      },
    ]);
    render(<CodeShip />);
    const log = await screen.findByRole("list", { name: "Activity" });
    expect(log).toHaveClass("code-activity");
    expect(log).toHaveAttribute("tabindex", "0");
  });

  it("after a new branch, a push sends the new branch's command", async () => {
    let branch = "code/a";
    api.codeShipPlan.mockImplementation((action) =>
      Promise.resolve(plan(action, { branch, command: `git push --porcelain origin HEAD:refs/heads/${branch}` })),
    );
    api.codeNewBranch.mockImplementation((name) => {
      branch = name;
      return Promise.resolve(name);
    });
    render(<CodeShip />);
    expect(await screen.findByRole("button", { name: "Push code/a" })).toBeEnabled();
    await userEvent.type(screen.getByRole("textbox", { name: "New branch" }), "code/b");
    await userEvent.click(screen.getByRole("button", { name: "Make branch" }));
    await userEvent.click(await screen.findByRole("button", { name: "Push code/b" }));
    await waitFor(() => expect(api.codeShipRun).toHaveBeenCalledTimes(1));
    expect(api.codeShipRun).toHaveBeenLastCalledWith("push", "git push --porcelain origin HEAD:refs/heads/code/b");
  });

  it("when the tab shows again, the push button names the branch checked out now", async () => {
    let branch = "code/a";
    api.codeShipPlan.mockImplementation((action) =>
      Promise.resolve(plan(action, { branch, command: `git push --porcelain origin HEAD:refs/heads/${branch}` })),
    );
    const view = render(<Tab shown />);
    expect(await screen.findByRole("button", { name: "Push code/a" })).toBeEnabled();
    branch = "code/b";
    view.rerender(<Tab shown={false} />);
    view.rerender(<Tab shown />);
    expect(await screen.findByRole("button", { name: "Push code/b" })).toBeEnabled();
    expect(api.codeShipRun).not.toHaveBeenCalled();
  });

  it("a new refresh key reads the plans and the activity list again and keeps everything else", async () => {
    let finish: (done: { command: string; exit: number; output: string; summary: string }) => void = () => {};
    api.codeShipRun.mockImplementationOnce(() => new Promise((done) => (finish = done)));
    const view = render(<CodeShip refreshKey={0} />);
    await userEvent.type(await screen.findByLabelText("New branch"), "code/keep-me");
    await userEvent.click(screen.getByRole("button", { name: "Push code/fix" }));
    expect(await screen.findByRole("button", { name: "Working…" })).toBeDisabled();
    // Mounting read the list once, and pressing Push read it again.
    expect(api.codeActivity).toHaveBeenCalledTimes(2);

    // A deploy finished while the push is still running.
    api.codeActivity.mockResolvedValue([
      {
        tsMs: 1_700_000_000_000,
        kind: "deploy",
        repoKey: "github.com/o/r",
        host: "github.com",
        branch: "code/fix",
        command: "npm run deploy",
        mode: "",
        approvedBy: "rails",
        exit: 0,
        summary: "Deploy finished.",
      },
    ]);
    view.rerender(<CodeShip refreshKey={1} />);
    expect(await screen.findByText("Deploy finished.")).toBeInTheDocument();
    expect(api.codeActivity).toHaveBeenCalledTimes(3);
    expect(screen.getByLabelText("New branch")).toHaveValue("code/keep-me");
    expect(screen.getByRole("button", { name: "Working…" })).toBeDisabled();
    expect(api.codeShipRun).toHaveBeenCalledTimes(1);

    await act(async () => finish({ command: "git push", exit: 0, output: "To github.com:o/r.git\n", summary: "Pushed code/fix to origin." }));
    expect(await screen.findByRole("status")).toHaveTextContent("Pushed code/fix to origin.");
    const output = screen.getByRole("log", { name: "Push output" });
    expect(output).toHaveTextContent("To github.com:o/r.git");
    expect(output).toHaveAttribute("tabindex", "0");
  });

  it("creates a new branch when Enter is pressed in the New branch field", async () => {
    api.codeNewBranch.mockResolvedValue("code/enter-branch");
    render(<CodeShip />);
    const input = await screen.findByLabelText("New branch");
    await userEvent.type(input, "code/enter-branch{Enter}");
    expect(api.codeNewBranch).toHaveBeenCalledWith("code/enter-branch");
    expect(await screen.findByRole("status")).toHaveTextContent("On code/enter-branch now.");
  });

  it("renders open PR as a link opening through openExternal with a Copy button", async () => {
    const prUrl = "https://github.com/o/r/pull/42";
    api.codeShipPlan.mockImplementation((action) =>
      Promise.resolve(action === "pr" ? plan("pr", { prUrl }) : plan("push")),
    );
    render(<CodeShip />);
    const link = await screen.findByRole("link", { name: `PR open: ${prUrl}` });
    expect(link).toHaveAttribute("href", prUrl);
    await userEvent.click(link);
    expect(external.openExternal).toHaveBeenCalledWith(prUrl);

    await userEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(clipboard.copyText).toHaveBeenCalledWith(prUrl);
    expect(await screen.findByRole("status")).toHaveTextContent("Copied PR link.");
  });

  it("renders non-http PR URLs as plain text and reports openExternal failures", async () => {
    api.codeShipPlan.mockImplementation((action) =>
      Promise.resolve(action === "pr" ? plan("pr", { prUrl: "javascript:alert(1)" }) : plan("push")),
    );
    const { rerender } = render(<CodeShip refreshKey={0} />);
    expect(await screen.findByText("PR open: javascript:alert(1)")).toBeInTheDocument();
    expect(screen.queryByRole("link")).toBeNull();

    const prUrl = "https://github.com/o/r/pull/43";
    external.openExternal.mockRejectedValueOnce(new Error("No browser configured"));
    api.codeShipPlan.mockImplementation((action) =>
      Promise.resolve(action === "pr" ? plan("pr", { prUrl }) : plan("push")),
    );
    rerender(<CodeShip refreshKey={1} />);
    await userEvent.click(await screen.findByRole("link", { name: `PR open: ${prUrl}` }));
    expect(await screen.findByRole("alert")).toHaveTextContent("No browser configured");
  });

  it("retries failed initial load and lets Clear dismiss push output", async () => {
    api.codeShipPlan.mockRejectedValueOnce(new Error("git busy"));
    render(<CodeShip />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/^git busy$/);

    api.codeShipPlan.mockImplementation((action) => Promise.resolve(plan(action)));
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("button", { name: "Push code/fix" })).toBeEnabled();

    api.codeShipRun.mockResolvedValueOnce({ command: "git push", exit: 0, output: "pushed ok\n", summary: "Pushed." });
    await userEvent.click(screen.getByRole("button", { name: "Push code/fix" }));
    expect(await screen.findByRole("log", { name: "Push output" })).toHaveTextContent("pushed ok");

    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(screen.queryByRole("log", { name: "Push output" })).toBeNull();
  });

  it("a push that throws says why in plain words and the buttons work again", async () => {
    api.codeShipRun.mockRejectedValueOnce(new Error("invoke failed: disk full\n    at save (src/api.ts:42:9)"));
    render(<CodeShip />);
    await userEvent.click(await screen.findByRole("button", { name: "Push code/fix" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    expect(screen.getByRole("button", { name: "Push code/fix" })).toBeEnabled();
    await userEvent.click(screen.getByRole("button", { name: "Push code/fix" }));
    expect(await screen.findByText("Pushed code/fix to origin.")).toHaveRole("status");
  });

  it("a refused branch says why, keeps the name and can be tried again", async () => {
    api.codeNewBranch.mockRejectedValueOnce(new Error("invoke failed: disk full\n    at save (src/api.ts:42:9)"));
    render(<CodeShip />);
    await screen.findByRole("button", { name: "Push code/fix" });
    await userEvent.type(screen.getByLabelText("New branch"), "code/two");
    await userEvent.click(screen.getByRole("button", { name: "Make branch" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    expect(screen.getByLabelText("New branch")).toHaveValue("code/two");
    expect(screen.getByRole("button", { name: "Make branch" })).toBeEnabled();
  });
});
