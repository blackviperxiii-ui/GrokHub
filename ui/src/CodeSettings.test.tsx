import { Activity } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { BOARD_WATCH_TITLE } from "./BoardWatchPanel";
import { CODE_SETTINGS_NOTE, CodeSettings, SHIP_SETTINGS_RULES } from "./CodeSettings";
import codeSettingsSource from "./CodeSettings.tsx?raw";
import { markCodeTabOpened, resetDeveloperSettingsFlags, saveShowDeveloperSettings } from "./features/fleet/detectedTools";

const api = vi.hoisted(() => ({
  getCodeShip: vi.fn(),
  saveCodeShip: vi.fn(),
  codeProjects: vi.fn(() => Promise.resolve({ bound: "/home/user/GrokHub", projects: [] as { id: string; name: string; path: string; current: boolean; missing: boolean }[] })),
  // The board watcher's view never lands: these tests read Settings → Code's
  // own rows.
  boardWatchView: vi.fn(() => new Promise(() => {})),
  boardWatchSave: vi.fn(),
  boardWatchBoards: vi.fn(),
  boardWatchMark: vi.fn(),
}));

vi.mock("./api", () => api);

const SHIP = {
  autoBase: "beta",
  hosts: { github: true, other: false },
  extraProtected: ["main"],
  activityKeep: 2000,
};

/** The page as Settings holds it: mounted once, hidden while another tab shows. */
function Shown({ shown }: { shown: boolean }) {
  return (
    <Activity mode={shown ? "visible" : "hidden"}>
      <CodeSettings showDeveloper />
    </Activity>
  );
}

/** Let every answer already on its way land before looking at the page. */
const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 0)));

describe("Settings → Code", () => {
  beforeEach(() => {
    resetDeveloperSettingsFlags();
    api.getCodeShip.mockReset();
    api.codeProjects.mockReset();
    api.codeProjects.mockResolvedValue({ bound: "/home/user/GrokHub", projects: [] });
    api.saveCodeShip.mockReset();
    api.getCodeShip.mockResolvedValue(SHIP);
    api.saveCodeShip.mockImplementation((ship: typeof SHIP) => Promise.resolve(ship));
  });

  it("has no ask mode, no always-asks text and no remember toggles", async () => {
    render(<CodeSettings showDeveloper />);
    expect(await screen.findByText(SHIP_SETTINGS_RULES)).toBeInTheDocument();
    expect(screen.getByText(CODE_SETTINGS_NOTE)).toBeInTheDocument();
    expect(screen.queryAllByRole("radio")).toEqual([]);
    expect(screen.queryByRole("switch", { name: "Remember this project's test command" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "Remember this project's deploy command" })).toBeNull();
    expect(document.body).not.toHaveTextContent(/always asks/i);
  });

  it("the source has no Ask mode and no always-asks text", () => {
    expect(codeSettingsSource).not.toContain("Ask before every push and PR");
    expect(codeSettingsSource).not.toContain("(always asks)");
  });

  it("saves the PR base, protected branches and other hosts", async () => {
    render(<CodeSettings showDeveloper />);
    const extra = await screen.findByRole("textbox", { name: "Also protected" });
    await userEvent.clear(extra);
    await userEvent.type(extra, "main, release");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.saveCodeShip).toHaveBeenLastCalledWith({ ...SHIP, extraProtected: ["main", "release"] });
    const other = screen.getByRole("switch", { name: "Push to git hosts other than GitHub" });
    expect(other).toHaveAttribute("aria-checked", "false");
    await userEvent.click(other);
    expect(api.saveCodeShip).toHaveBeenLastCalledWith({
      ...SHIP,
      extraProtected: ["main", "release"],
      hosts: { github: true, other: true },
    });
  });

  it("keeps a typed PR base and protected list when the page shows again", async () => {
    const view = render(<Shown shown />);
    const base = await screen.findByRole("textbox", { name: "PR base" });
    await userEvent.clear(base);
    await userEvent.type(base, "develop");
    const extra = screen.getByRole("textbox", { name: "Also protected" });
    await userEvent.clear(extra);
    await userEvent.type(extra, "release");
    api.getCodeShip.mockResolvedValue({ ...SHIP, autoBase: "next", extraProtected: ["main", "stable"] });
    view.rerender(<Shown shown={false} />);
    view.rerender(<Shown shown />);
    await waitFor(() => expect(api.getCodeShip).toHaveBeenCalledTimes(2));
    await settle();
    expect(screen.getByRole("textbox", { name: "PR base" })).toHaveValue("develop");
    expect(screen.getByRole("textbox", { name: "Also protected" })).toHaveValue("release");
  });

  it("an untouched PR base and protected list take the fresh values when the page shows again", async () => {
    const view = render(<Shown shown />);
    expect(await screen.findByRole("textbox", { name: "PR base" })).toHaveValue("beta");
    expect(screen.getByRole("textbox", { name: "Also protected" })).toHaveValue("main");
    api.getCodeShip.mockResolvedValue({ ...SHIP, autoBase: "develop", extraProtected: ["main", "release"] });
    view.rerender(<Shown shown={false} />);
    view.rerender(<Shown shown />);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "PR base" })).toHaveValue("develop"));
    expect(screen.getByRole("textbox", { name: "Also protected" })).toHaveValue("main, release");
  });

  it("shows why a PR base was refused", async () => {
    api.saveCodeShip.mockRejectedValue("The PR base can't be main: main is never pushed to.");
    render(<CodeSettings showDeveloper />);
    const base = await screen.findByRole("textbox", { name: "PR base" });
    await userEvent.clear(base);
    await userEvent.type(base, "main{Enter}");
    expect(await screen.findByText("The PR base can't be main: main is never pushed to.")).toBeInTheDocument();
  });

  it("does not render duplicate Coding skills sync controls in Settings → Code", async () => {
    render(<CodeSettings showDeveloper />);
    expect(await screen.findByText(CODE_SETTINGS_NOTE)).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Coding skills" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Sync now" })).toBeNull();
  });

  it("hides Pushes and PRs and the board watcher in fresh state, and shows them after a project is added, Attach project in Chat is used, or the toggle is saved", async () => {
    const fresh = render(<CodeSettings />);
    await screen.findByRole("group", { name: "Code settings" });
    await waitFor(() => expect(api.codeProjects).toHaveBeenCalled());
    expect(screen.queryByRole("group", { name: "Pushes and PRs" })).toBeNull();
    expect(screen.queryByRole("region", { name: BOARD_WATCH_TITLE })).toBeNull();
    fresh.unmount();

    api.codeProjects.mockResolvedValueOnce({
      bound: "/home/user/repo",
      projects: [{ id: "p1", name: "repo", path: "/home/user/repo", current: true, missing: false }],
    });
    const withProject = render(<CodeSettings />);
    expect(await screen.findByRole("group", { name: "Pushes and PRs" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: BOARD_WATCH_TITLE })).toBeInTheDocument();
    withProject.unmount();

    api.codeProjects.mockResolvedValue({ bound: "/home/user/GrokHub", projects: [] });
    markCodeTabOpened();
    const withCodeUsed = render(<CodeSettings />);
    expect(await screen.findByRole("group", { name: "Pushes and PRs" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: BOARD_WATCH_TITLE })).toBeInTheDocument();
    withCodeUsed.unmount();

    resetDeveloperSettingsFlags();
    saveShowDeveloperSettings(true);
    render(<CodeSettings />);
    expect(await screen.findByRole("group", { name: "Pushes and PRs" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: BOARD_WATCH_TITLE })).toBeInTheDocument();
  });
});
