import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CreativePicture, CreativeView } from "./api";

const transport = vi.hoisted(() => ({
  call: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  handler: undefined as undefined | ((payload: unknown) => void),
  inShell: vi.fn(() => true),
}));
vi.mock("../../transport", () => ({
  call: transport.call,
  inShell: transport.inShell,
  subscribe: async (_event: string, handler: (payload: unknown) => void) => {
    transport.handler = handler;
    return () => {
      transport.handler = undefined;
    };
  },
}));

import { CreativeMoments } from "./CreativeMoments";

let view: CreativeView;

beforeEach(() => {
  view = {
    enabled: false,
    cloud: false,
    snoozedUntil: 0,
    dailyCapCents: 4,
    monthlyCapCents: 40,
    spentTodayCents: 0,
    spentMonthCents: 0,
    cloudImageCents: 2,
    latest: null,
  };
  transport.inShell.mockReturnValue(true);
  transport.call.mockReset().mockImplementation(async (command, args) => {
    if (command === "creative_moments_action") {
      switch (args?.action) {
        case "enable":
          view = { ...view, enabled: true, snoozedUntil: 0 };
          break;
        case "mute":
          view = { ...view, enabled: false, snoozedUntil: 0 };
          break;
        case "snooze":
          view = { ...view, snoozedUntil: Date.now() + 86_400_000 };
          break;
        case "resume":
          view = { ...view, snoozedUntil: 0 };
          break;
        case "cloud_on":
          view = { ...view, cloud: true };
          break;
        case "cloud_off":
          view = { ...view, cloud: false };
          break;
      }
    } else if (command === "creative_moments_caps") {
      view = {
        ...view,
        dailyCapCents: Number(args?.dailyCents),
        monthlyCapCents: Number(args?.monthlyCents),
      };
    } else if (command !== "creative_moments") {
      throw new Error(`unexpected command ${command}`);
    }
    return { ...view };
  });
});

describe("Creative Moments", () => {
  it("opts in, snoozes, resumes and mutes", async () => {
    const user = userEvent.setup();
    render(<CreativeMoments conversationId="shell-1" />);
    await user.click(await screen.findByRole("button", { name: "Creative Moments" }));
    const enable = screen.getByRole("checkbox", { name: /Share surprise pictures/ });
    expect(enable).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: /Use cloud pictures/ })).not.toBeChecked();
    await user.click(enable);
    await user.click(await screen.findByRole("button", { name: "Snooze 24 hours" }));
    expect(transport.call).toHaveBeenCalledWith("creative_moments_action", { action: "snooze" });
    await user.click(await screen.findByRole("button", { name: "Resume" }));
    await user.click(await screen.findByRole("button", { name: "Mute" }));
    await waitFor(() => expect(enable).not.toBeChecked());
    expect(screen.queryByRole("button", { name: "Mute" })).toBeNull();
  });

  it("saves cloud limits and opens a new picture in another chat", async () => {
    const user = userEvent.setup();
    const onOpen = vi.fn();
    render(<CreativeMoments conversationId="shell-1" onOpen={onOpen} />);
    await user.click(await screen.findByRole("button", { name: "Creative Moments" }));
    await user.click(screen.getByRole("checkbox", { name: /Use cloud pictures/ }));
    await waitFor(() => expect(screen.getByRole("checkbox", { name: /Use cloud pictures/ })).toBeChecked());
    const daily = screen.getByRole("spinbutton", { name: "Daily limit ($)" });
    await user.clear(daily);
    await user.type(daily, "0.02");
    await user.click(screen.getByRole("button", { name: "Save limits" }));
    expect(transport.call).toHaveBeenCalledWith("creative_moments_caps", { dailyCents: 2, monthlyCents: 40 });
    expect(await screen.findByText(/of \$0.02 today/)).toBeVisible();

    const picture: CreativePicture = {
      conversationId: "shell-2",
      picture: "/home/user/media/creative-1.png",
      caption: "A picture for you.",
      atMs: 1,
    };
    act(() => transport.handler?.(picture));
    await user.click(await screen.findByRole("button", { name: "Open picture" }));
    expect(onOpen).toHaveBeenCalledWith("shell-2");
    expect(screen.queryByRole("button", { name: "Open picture" })).toBeNull();
  });

  it("shows a failed save and hides outside the desktop app", async () => {
    const user = userEvent.setup();
    view.enabled = true;
    const { unmount } = render(<CreativeMoments />);
    const mute = await screen.findByRole("button", { name: "Mute" });
    transport.call.mockRejectedValueOnce("Could not save");
    await user.click(mute);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not save");
    expect(screen.getByRole("button", { name: "Mute" })).toBeVisible();
    unmount();

    transport.inShell.mockReturnValue(false);
    transport.call.mockClear();
    const outside = render(<CreativeMoments />);
    expect(outside.container.firstChild).toBeNull();
    expect(transport.call).not.toHaveBeenCalled();
  });
});
