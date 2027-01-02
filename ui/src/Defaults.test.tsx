import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Settings } from "./api";

const api = vi.hoisted(() => ({
  pickFolder: vi.fn<(title?: string) => Promise<string | null>>(),
  saveDefaults: vi.fn<
    (
      workspace: string,
      approvals: string,
      alwaysCollapseThoughts: boolean,
      showThinking: boolean,
    ) => Promise<Settings>
  >(),
}));

vi.mock("./api", () => api);

import { Defaults } from "./Defaults";

function shape(over: Partial<Settings> = {}): Settings {
  return {
    closeToTray: true,
    hasApiKey: false,
    workspace: "",
    workspacePath: "/home/user/GrokHub",
    approvals: "always",
    desktopControl: false,
    theme: "system",
    summonHotkey: false,
    notifications: true,
    version: "3.1.0",
    showThinking: false,
    ...over,
    dockPanels: over.dockPanels ?? false,
    dockLayout: over.dockLayout ?? { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
  };
}

describe("Defaults", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    localStorage.clear();
  });

  it("has no model or effort to see or pick and no Save button", () => {
    const view = render(<Defaults settings={shape()} />);
    expect(screen.queryByLabelText("Model")).toBeNull();
    expect(screen.queryByText(/model/i)).toBeNull();
    expect(screen.queryByText(/effort/i)).toBeNull();
    expect(screen.queryByText(/grok-/i)).toBeNull();
    expect(screen.queryByRole("button", { name: /save/i })).toBeNull();
    expect(screen.getByRole("button", { name: "Browse" })).toBeVisible();
    expect(screen.queryByRole("switch", { name: "Always collapse" })).toBeNull();
    view.unmount();
    render(<Defaults settings={shape()} readOnly />);
    expect(screen.queryByText(/model/i)).toBeNull();
    expect(screen.queryByText(/effort/i)).toBeNull();
    expect(screen.queryByText(/grok-/i)).toBeNull();
  });

  it("saves the work folder and approvals immediately, and no choice asks first", async () => {
    const onSaved = vi.fn();
    const savedAuto = shape({ approvals: "auto" });
    const savedWork = shape({ workspace: "/work", workspacePath: "/work", approvals: "auto" });
    api.saveDefaults.mockResolvedValueOnce(savedAuto).mockResolvedValueOnce(savedWork);
    render(<Defaults settings={shape()} onSaved={onSaved} />);

    expect(screen.getByText("/home/user/GrokHub")).toBeInTheDocument();
    const pick = screen.getByLabelText("When the AI wants to change things");
    expect(pick).toHaveValue("always");
    expect(Array.from(pick.querySelectorAll("option"), (o: HTMLOptionElement) => o.value)).toEqual(["auto", "always"]);
    expect(screen.queryByText("Ask me first")).toBeNull();
    expect(
      screen.getByText(
        "Files change and commands run without asking, in chats and in background runs. Your deny rules, safety refusals, Undo and backups still apply.",
      ),
    ).toHaveClass("warn");
    await userEvent.selectOptions(pick, "auto");
    expect(api.saveDefaults).toHaveBeenCalledWith("", "auto", false, false);
    expect(
      screen.getByText("In scheduled and background runs, a quick check runs routine steps and refuses risky ones. Chats you're in skip this check."),
    ).not.toHaveClass("warn");
    await userEvent.type(screen.getByLabelText("Work folder"), " /work {Enter}");

    expect(api.saveDefaults).toHaveBeenLastCalledWith("/work", "auto", false, false);
    expect(onSaved).toHaveBeenLastCalledWith(savedWork);
    expect(await screen.findByText("Work folder saved")).toBeInTheDocument();
  });

  it("loads a legacy alwaysCollapseThoughts value without error and preserves it on save", async () => {
    api.saveDefaults.mockResolvedValue(shape({ alwaysCollapseThoughts: true, showThinking: true }));
    render(<Defaults settings={shape({ alwaysCollapseThoughts: true })} />);
    expect(screen.queryByRole("switch", { name: "Always collapse" })).toBeNull();
    await userEvent.click(screen.getByRole("switch", { name: "Show thinking" }));
    expect(api.saveDefaults).toHaveBeenCalledWith("", "always", true, true);
    expect(await screen.findByText("Show thinking saved")).toBeInTheDocument();
  });

  it("a computer that never set Show thinking reads as on", () => {
    render(<Defaults settings={shape({ showThinking: undefined })} />);
    expect(screen.getByRole("switch", { name: "Show thinking" })).toHaveAttribute("aria-checked", "true");
  });

  it("the web app keeps its own Show thinking and saves nothing on the computer", async () => {
    render(<Defaults settings={shape({ showThinking: true })} readOnly />);
    const toggle = screen.getByRole("switch", { name: "Show thinking" });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await userEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(localStorage.getItem("shell.showThinking")).toBe("false");
    expect(api.saveDefaults).not.toHaveBeenCalled();
  });

  it("saves Show thinking on and flips immediately", async () => {
    api.saveDefaults.mockResolvedValue(shape({ showThinking: true }));
    render(<Defaults settings={shape()} />);
    const toggle = screen.getByRole("switch", { name: "Show thinking" });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(
      screen.getByText("Chat shows thinking and tool steps above each reply."),
    ).toBeInTheDocument();
    await userEvent.click(toggle);
    expect(api.saveDefaults).toHaveBeenCalledWith("", "always", false, true);
    expect(screen.getByRole("switch", { name: "Show thinking" })).toHaveAttribute("aria-checked", "true");
  });

  it("an untouched Show thinking takes the value read again", () => {
    const view = render(<Defaults settings={shape()} />);
    view.rerender(<Defaults settings={shape({ showThinking: true })} />);
    expect(screen.getByRole("switch", { name: "Show thinking" })).toHaveAttribute("aria-checked", "true");
  });

  it("shows a save error inline", async () => {
    api.saveDefaults.mockRejectedValue("disk full");
    render(<Defaults settings={shape()} />);
    await userEvent.click(screen.getByRole("switch", { name: "Show thinking" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("disk full");
  });

  it("the web app sees them and can change only what its own browser shows", () => {
    render(<Defaults settings={shape({ approvals: "auto" })} readOnly />);
    expect(screen.getByText("/home/user/GrokHub")).toBeInTheDocument();
    expect(screen.getByText("Skip risky steps")).toBeInTheDocument();
    expect(screen.queryByText("Always collapse")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    // Show thinking is this browser's own, so it is the one thing left to change.
    expect(screen.getAllByRole("switch")).toEqual([screen.getByRole("switch", { name: "Show thinking" })]);
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("readOnly falls back cleanly if approvals is an unexpected value like ask", () => {
    render(<Defaults settings={shape({ approvals: "ask" as Settings["approvals"] })} readOnly />);
    expect(screen.getByText("ask")).toBeInTheDocument();
  });

  it("picks a work folder with Browse and saves it", async () => {
    const picked = shape({ workspace: "/picked/work", workspacePath: "/picked/work" });
    api.pickFolder.mockResolvedValueOnce(null).mockResolvedValueOnce("/picked/work");
    api.saveDefaults.mockResolvedValueOnce(picked);
    render(<Defaults settings={shape()} />);

    const browse = screen.getByRole("button", { name: "Browse" });
    await userEvent.click(browse);
    expect(api.pickFolder).toHaveBeenCalledWith("Choose a work folder");
    expect(api.saveDefaults).not.toHaveBeenCalled();

    await userEvent.click(browse);
    expect(api.saveDefaults).toHaveBeenCalledWith("/picked/work", "always", false, false);
    expect(screen.getByLabelText("Work folder")).toHaveValue("/picked/work");
    expect(await screen.findByText("Work folder saved")).toBeInTheDocument();
  });

  it("errors inline without saving when Work folder is an invalid path", async () => {
    render(<Defaults settings={shape()} />);
    const input = screen.getByLabelText("Work folder");
    await userEvent.type(input, "relative/work{Enter}");
    expect(api.saveDefaults).not.toHaveBeenCalled();
    expect(await screen.findByRole("alert")).toHaveTextContent("relative/work isn't a full folder path.");
    expect(input).toHaveAttribute("aria-invalid", "true");

    await userEvent.clear(input);
    await userEvent.type(input, "C:bad");
    await userEvent.tab();
    expect(api.saveDefaults).not.toHaveBeenCalled();
    expect(await screen.findByRole("alert")).toHaveTextContent("C:bad isn't a full folder path.");
  });

  it("reverts approvals and thinking on save failure and sends saved workspace instead of invalid draft", async () => {
    api.saveDefaults.mockRejectedValueOnce("disk full").mockRejectedValueOnce("disk full");
    render(<Defaults settings={shape({ workspace: "/safe/work", approvals: "auto", showThinking: false })} />);
    const input = screen.getByLabelText("Work folder");
    await userEvent.clear(input);
    await userEvent.type(input, "relative/bad");

    const select = screen.getByRole("combobox");
    await userEvent.selectOptions(select, "always");
    expect(api.saveDefaults).toHaveBeenLastCalledWith("/safe/work", "always", false, false);
    expect(await screen.findByText("disk full")).toHaveAttribute("role", "alert");
    expect(select).toHaveValue("auto");

    const toggle = screen.getByRole("switch", { name: /Show thinking/i });
    await userEvent.click(toggle);
    expect(api.saveDefaults).toHaveBeenLastCalledWith("/safe/work", "auto", false, true);
    expect(toggle).toHaveAttribute("aria-checked", "false");
  });

  it("keeps a pending work folder when Show thinking saves before the blur save resolves", async () => {
    let resolveWork: (next: Settings) => void = () => {};
    const savedWork = shape({ workspace: "/work", workspacePath: "/work" });
    const savedBoth = shape({
      workspace: "/work",
      workspacePath: "/work",
      showThinking: true,
    });
    api.saveDefaults
      .mockImplementationOnce(
        () =>
          new Promise<Settings>((resolve) => {
            resolveWork = resolve;
          }),
      )
      .mockResolvedValueOnce(savedBoth);
    const onSaved = vi.fn();
    render(<Defaults settings={shape()} onSaved={onSaved} />);

    await userEvent.type(screen.getByLabelText("Work folder"), "/work");
    await userEvent.tab();
    expect(api.saveDefaults).toHaveBeenCalledTimes(1);
    expect(api.saveDefaults).toHaveBeenCalledWith("/work", "always", false, false);

    await userEvent.click(screen.getByRole("switch", { name: "Show thinking" }));
    await act(async () => {
      resolveWork(savedWork);
    });
    await waitFor(() => expect(api.saveDefaults).toHaveBeenCalledTimes(2));
    expect(api.saveDefaults).toHaveBeenLastCalledWith("/work", "always", false, true);
    expect(onSaved).toHaveBeenLastCalledWith(savedBoth);
    expect(screen.getByLabelText("Work folder")).toHaveValue("/work");
    expect(screen.getByRole("switch", { name: "Show thinking" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("shows a warning alert in Settings when prefix_cache every_turn is configured and hides it by default", () => {
    const view = render(<Defaults settings={shape()} />);
    expect(screen.queryByRole("alert")).toBeNull();
    view.unmount();

    const warning =
      'Prompt prefix cache is set to every_turn in prefix_cache.toml. Rewriting earlier turns on every request reduces prompt-cache hits; remove old_notes = "every_turn" to keep the append-only at_compaction default.';
    const editable = render(<Defaults settings={shape({ prefixCacheWarning: warning })} />);
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("every_turn");
    expect(alert).toHaveClass("warn");
    editable.unmount();

    render(<Defaults settings={shape({ prefixCacheWarning: warning })} readOnly />);
    expect(screen.getByRole("alert")).toHaveTextContent("every_turn");
  });
});
