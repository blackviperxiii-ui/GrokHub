import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { CHIP_LABEL, DETACH_LABEL, OPEN_FOLDER, ProjectChip, ProjectHeader, useChatProject } from "./ProjectChip";
import * as api from "./api";
import * as appApi from "../../api";

vi.mock("./api", () => ({
  chatProjectGet: vi.fn(),
  chatProjectAttach: vi.fn(),
  chatProjectPick: vi.fn(),
  chatProjectDetach: vi.fn(),
}));

vi.mock("../../api", () => ({
  codeProjects: vi.fn(),
}));

const DEMO: api.ChatProject = {
  path: "/home/user/demo-repo",
  name: "demo-repo",
  branch: "feature-x",
  dirty: 2,
  isRepo: true,
};

function Harness({ busy = false, chat = "chat-1" }: { busy?: boolean; chat?: string }) {
  const state = useChatProject(chat, busy);
  return (
    <>
      <ProjectHeader state={state} />
      <ProjectChip state={state} busy={busy} />
    </>
  );
}

beforeEach(() => {
  vi.mocked(api.chatProjectGet).mockReset().mockResolvedValue(null);
  vi.mocked(api.chatProjectAttach).mockReset().mockResolvedValue(DEMO);
  vi.mocked(api.chatProjectPick).mockReset().mockResolvedValue(null);
  vi.mocked(api.chatProjectDetach).mockReset().mockResolvedValue(undefined);
  vi.mocked(appApi.codeProjects)
    .mockReset()
    .mockResolvedValue({
      bound: "",
      projects: [
        { id: "p1", name: "demo-repo", path: "/home/user/demo-repo", current: false, missing: false },
        { id: "p2", name: "gone", path: "/home/user/gone", current: false, missing: true },
      ],
    });
});

describe("ProjectChip", () => {
  it("picks a recent project, shows it with its branch, and clears it", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await waitFor(() => expect(api.chatProjectGet).toHaveBeenCalledWith("chat-1"));
    expect(screen.queryByRole("status", { name: "Attached project" })).toBeNull();

    await user.click(screen.getByRole("button", { name: CHIP_LABEL }));
    const row = await screen.findByRole("menuitem", { name: "demo-repo" });
    expect(screen.queryByRole("menuitem", { name: "gone" })).toBeNull();
    expect(screen.getByRole("menuitem", { name: OPEN_FOLDER })).toBeTruthy();
    await user.click(row);

    expect(api.chatProjectAttach).toHaveBeenCalledWith("chat-1", "/home/user/demo-repo");
    const head = await screen.findByRole("status", { name: "Attached project" });
    expect(head.textContent).toContain("demo-repo");
    expect(head.textContent).toContain("feature-x");
    expect(head.textContent).toContain("2 changed");
    expect(screen.getByRole("button", { name: `${CHIP_LABEL}: demo-repo` })).toBeTruthy();

    await user.click(screen.getByRole("button", { name: DETACH_LABEL }));
    expect(api.chatProjectDetach).toHaveBeenCalledWith("chat-1");
    await waitFor(() => expect(screen.queryByRole("status", { name: "Attached project" })).toBeNull());
    expect(screen.getByRole("button", { name: CHIP_LABEL })).toBeTruthy();
  });

  it("shows a chat's saved project when it opens", async () => {
    vi.mocked(api.chatProjectGet).mockResolvedValue(DEMO);
    render(<Harness />);
    const head = await screen.findByRole("status", { name: "Attached project" });
    expect(head.textContent).toContain("feature-x");
  });

  it("opens the folder picker from the menu", async () => {
    const user = userEvent.setup();
    vi.mocked(api.chatProjectPick).mockResolvedValue({ ...DEMO, branch: "main", dirty: 0 });
    render(<Harness />);
    await user.click(screen.getByRole("button", { name: CHIP_LABEL }));
    await user.click(await screen.findByRole("menuitem", { name: OPEN_FOLDER }));
    const head = await screen.findByRole("status", { name: "Attached project" });
    expect(head.textContent).toContain("main");
    expect(head.textContent).not.toContain("changed");
  });

  it("says why when attaching fails", async () => {
    const user = userEvent.setup();
    vi.mocked(api.chatProjectAttach).mockRejectedValue(new Error("Wait for the reply to finish, then change the project."));
    render(<Harness />);
    await user.click(screen.getByRole("button", { name: CHIP_LABEL }));
    await user.click(await screen.findByRole("menuitem", { name: "demo-repo" }));
    expect((await screen.findByRole("alert")).textContent).toBe("Wait for the reply to finish, then change the project.");
  });

  it("can't change the project while a reply runs", () => {
    render(<Harness busy />);
    expect((screen.getByRole("button", { name: CHIP_LABEL }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("never shows another chat's project after the chat changes", async () => {
    vi.mocked(api.chatProjectGet).mockImplementation((id) => Promise.resolve(id === "chat-1" ? DEMO : null));
    const { rerender } = render(<Harness />);
    await screen.findByRole("status", { name: "Attached project" });
    rerender(<Harness chat="chat-2" busy />);
    expect(screen.queryByRole("status", { name: "Attached project" })).toBeNull();
    rerender(<Harness chat="chat-2" />);
    await waitFor(() => expect(api.chatProjectGet).toHaveBeenCalledWith("chat-2"));
    expect(screen.queryByRole("status", { name: "Attached project" })).toBeNull();
  });

  it("keeps a late attach with the chat it started in", async () => {
    const user = userEvent.setup();
    let attached = false;
    let finish: ((p: api.ChatProject) => void) | undefined;
    vi.mocked(api.chatProjectGet).mockImplementation((id) =>
      Promise.resolve(attached && id === "chat-1" ? DEMO : null),
    );
    vi.mocked(api.chatProjectAttach).mockReturnValue(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    const { rerender } = render(<Harness />);
    await user.click(screen.getByRole("button", { name: CHIP_LABEL }));
    await user.click(await screen.findByRole("menuitem", { name: "demo-repo" }));
    rerender(<Harness chat="chat-2" />);
    attached = true;
    finish?.(DEMO);
    await waitFor(() => expect(api.chatProjectGet).toHaveBeenCalledWith("chat-2"));
    expect(screen.queryByRole("status", { name: "Attached project" })).toBeNull();
    rerender(<Harness chat="chat-1" />);
    expect((await screen.findByRole("status", { name: "Attached project" })).textContent).toContain("feature-x");
  });
});
