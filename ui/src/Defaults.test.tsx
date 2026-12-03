import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Settings } from "./api";

const api = vi.hoisted(() => ({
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
    ...over,
    dockPanels: over.dockPanels ?? false,
    dockLayout: over.dockLayout ?? { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
  };
}

describe("Defaults", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("has no model or effort to see or pick: the router picks both", () => {
    const view = render(<Defaults settings={shape()} />);
    expect(screen.queryByLabelText("Model")).toBeNull();
    expect(screen.queryByText(/model/i)).toBeNull();
    expect(screen.queryByText(/effort/i)).toBeNull();
    expect(screen.queryByText(/grok-/i)).toBeNull();
    expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Save defaults"]);
    view.unmount();
    render(<Defaults settings={shape()} readOnly />);
    expect(screen.queryByText(/model/i)).toBeNull();
    expect(screen.queryByText(/effort/i)).toBeNull();
    expect(screen.queryByText(/grok-/i)).toBeNull();
  });

  it("saves the work folder and approvals, and no choice asks first", async () => {
    const onSaved = vi.fn();
    const saved = shape({ workspace: "/work", workspacePath: "/work", approvals: "auto" });
    api.saveDefaults.mockResolvedValue(saved);
    render(<Defaults settings={shape()} onSaved={onSaved} />);

    expect(screen.getByText("/home/user/GrokHub")).toBeInTheDocument();
    const pick = screen.getByLabelText("When the AI wants to change things");
    expect(pick).toHaveValue("always");
    expect(Array.from(pick.querySelectorAll("option"), (o: HTMLOptionElement) => o.value)).toEqual(["auto", "always"]);
    expect(screen.queryByText("Ask me first")).toBeNull();
    expect(
      screen.getByText(
        "Files change and commands run without asking. The rails still hold: spend caps, refusals, Undo and backups.",
      ),
    ).toHaveClass("warn");
    await userEvent.selectOptions(pick, "auto");
    expect(
      screen.getByText("A quick check runs routine steps and refuses risky ones. Nothing waits for you."),
    ).not.toHaveClass("warn");
    await userEvent.type(screen.getByLabelText("Work folder"), " /work ");
    await userEvent.click(screen.getByRole("button", { name: "Save defaults" }));

    expect(api.saveDefaults).toHaveBeenCalledWith("/work", "auto", false, false);
    expect(onSaved).toHaveBeenCalledWith(saved);
    expect(await screen.findByText("Defaults saved.")).toBeInTheDocument();
  });

  it("saves Always collapse with the button and reads it back", async () => {
    api.saveDefaults.mockResolvedValue(shape({ alwaysCollapseThoughts: true }));
    render(<Defaults settings={shape()} />);
    const toggle = screen.getByRole("switch", { name: "Always collapse" });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(
      screen.getByText("Thoughts start collapsed in every session. Expand opens one at a time."),
    ).toBeInTheDocument();
    await userEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-checked", "true");
    expect(api.saveDefaults).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Save defaults" }));
    expect(api.saveDefaults).toHaveBeenCalledWith("", "always", true, false);
    expect(await screen.findByText("Defaults saved.")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Always collapse" })).toHaveAttribute("aria-checked", "true");
  });

  it("saves Show thinking off by default and reads it back on", async () => {
    api.saveDefaults.mockResolvedValue(shape({ showThinking: true }));
    render(<Defaults settings={shape()} />);
    const toggle = screen.getByRole("switch", { name: "Show thinking" });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(
      screen.getByText("Hangout shows a Thought process card while a reply is running. Off by default."),
    ).toBeInTheDocument();
    await userEvent.click(toggle);
    await userEvent.click(screen.getByRole("button", { name: "Save defaults" }));
    expect(api.saveDefaults).toHaveBeenCalledWith("", "always", false, true);
    expect(screen.getByRole("switch", { name: "Show thinking" })).toHaveAttribute("aria-checked", "true");
  });

  it("an untouched Always collapse takes the value read again", () => {
    const view = render(<Defaults settings={shape()} />);
    view.rerender(<Defaults settings={shape({ alwaysCollapseThoughts: true })} />);
    expect(screen.getByRole("switch", { name: "Always collapse" })).toHaveAttribute("aria-checked", "true");
  });

  it("shows a save error", async () => {
    api.saveDefaults.mockRejectedValue("disk full");
    render(<Defaults settings={shape()} />);
    await userEvent.click(screen.getByRole("button", { name: "Save defaults" }));
    expect(await screen.findByText("disk full")).toBeInTheDocument();
  });

  it("the web app sees them with nothing to change them", () => {
    render(<Defaults settings={shape({ approvals: "auto" })} readOnly />);
    expect(screen.getByText("/home/user/GrokHub")).toBeInTheDocument();
    expect(screen.getByText("Skip risky steps")).toBeInTheDocument();
    expect(screen.getByText("Always collapse").nextElementSibling).toHaveTextContent("Off");
    expect(screen.getByText("Show thinking").nextElementSibling).toHaveTextContent("Off");
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
  });
});
