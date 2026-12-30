import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CreativeView } from "./api";

const transport = vi.hoisted(() => ({
  call: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  subscribe: vi.fn(async () => () => {}),
  inShell: vi.fn(() => true),
}));
vi.mock("../../transport", () => transport);

import { CreativeMomentsPrompt, CreativeMomentsSetting } from "./CreativeMoments";

let view: CreativeView;

const prompt = () => screen.queryByRole("complementary", { name: "Creative Moments" });
const actions = () => transport.call.mock.calls.filter(([command]) => command === "creative_moments_action");

beforeEach(() => {
  view = { enabled: false, cloud: false, answered: false, cloudImageCents: 2 };
  transport.inShell.mockReturnValue(true);
  transport.call.mockReset().mockImplementation(async (command, args) => {
    if (command === "creative_moments_action") {
      if (args?.action === "enable") view = { ...view, enabled: true, answered: true };
      else if (args?.action === "mute") view = { ...view, enabled: false, answered: true };
      else if (args?.action === "cloud_on") view = { ...view, cloud: true };
      else if (args?.action === "cloud_off") view = { ...view, cloud: false };
      else throw new Error(`unexpected action ${String(args?.action)}`);
    } else if (command !== "creative_moments") {
      throw new Error(`unexpected command ${command}`);
    }
    return { ...view };
  });
});

describe("Creative Moments notification", () => {
  it.each([
    ["Yes", "enable", true],
    ["No", "mute", false],
  ])("%s saves the choice, clears it and doesn't ask again", async (name, action, enabled) => {
    const { unmount } = render(<CreativeMomentsPrompt />);
    await userEvent.click(await screen.findByRole("button", { name }));
    await waitFor(() => expect(prompt()).toBeNull());
    expect(actions()).toEqual([["creative_moments_action", { action }]]);
    expect(view.enabled).toBe(enabled);
    unmount();

    transport.call.mockClear();
    render(<CreativeMomentsPrompt />);
    await waitFor(() => expect(transport.call).toHaveBeenCalledWith("creative_moments"));
    await expect(screen.findByRole("button", { name: "Yes" }, { timeout: 100 })).rejects.toThrow();
  });

  it("asks only Yes or No", async () => {
    render(<CreativeMomentsPrompt />);
    await screen.findByRole("button", { name: "Yes" });
    expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Yes", "No"]);
    expect(screen.queryByRole("spinbutton")).toBeNull();
    expect(screen.queryByRole("checkbox")).toBeNull();
  });

  it("stays with the reason when the choice couldn't be saved", async () => {
    render(<CreativeMomentsPrompt />);
    const no = await screen.findByRole("button", { name: "No" });
    transport.call.mockRejectedValueOnce("Could not save");
    await userEvent.click(no);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not save");
    await userEvent.click(screen.getByRole("button", { name: "No" }));
    await waitFor(() => expect(prompt()).toBeNull());
  });

  it("waits behind an open dialog, and never shows outside the desktop app", async () => {
    const { rerender, unmount } = render(<CreativeMomentsPrompt suppressed />);
    await waitFor(() => expect(transport.call).toHaveBeenCalledWith("creative_moments"));
    expect(prompt()).toBeNull();
    rerender(<CreativeMomentsPrompt />);
    expect(await screen.findByRole("button", { name: "Yes" })).toBeVisible();
    unmount();

    transport.inShell.mockReturnValue(false);
    transport.call.mockClear();
    const outside = render(<CreativeMomentsPrompt />);
    expect(outside.container.firstChild).toBeNull();
    expect(transport.call).not.toHaveBeenCalled();
  });
});

describe("Creative Moments setting", () => {
  it("is an on/off switch, with cloud offered only while on and no limits", async () => {
    render(<CreativeMomentsSetting />);
    const toggle = await screen.findByRole("switch", { name: "Creative Moments" });
    expect(toggle).not.toBeChecked();
    expect(screen.queryByRole("switch", { name: "Use cloud pictures" })).toBeNull();

    await userEvent.click(toggle);
    expect(toggle).toBeChecked();
    const cloud = screen.getByRole("switch", { name: "Use cloud pictures" });
    expect(cloud).not.toBeChecked();
    await userEvent.click(cloud);
    expect(cloud).toBeChecked();
    expect(screen.getByText(/Each costs about \$0\.02\./)).toBeVisible();

    expect(screen.queryByRole("spinbutton")).toBeNull();
    expect(screen.queryByRole("button", { name: /save|snooze|mute/i })).toBeNull();
    expect(screen.queryByText(/limit|spending|at most/i)).toBeNull();

    await userEvent.click(toggle);
    expect(toggle).not.toBeChecked();
    expect(actions().map(([, args]) => args?.action)).toEqual(["enable", "cloud_on", "mute"]);
  });

  it("answers the notification too", async () => {
    render(
      <>
        <CreativeMomentsPrompt />
        <CreativeMomentsSetting />
      </>,
    );
    await screen.findByRole("button", { name: "Yes" });
    await userEvent.click(screen.getByRole("switch", { name: "Creative Moments" }));
    await waitFor(() => expect(prompt()).toBeNull());
  });
});
