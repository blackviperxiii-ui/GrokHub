import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ProactiveConversation, ProactiveDial } from "./api";

const transport = vi.hoisted(() => ({
  call: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  subscribe: vi.fn(async () => () => {}),
  inShell: vi.fn(() => true),
}));
vi.mock("../../transport", () => transport);

import { ProactiveConversationBanner, ProactiveDialSetting } from "./ProactiveConversations";

let dial: ProactiveDial;
let pending: ProactiveConversation[];

beforeEach(() => {
  dial = "balanced";
  pending = [
    {
      conversationId: "shell-proactive-1",
      title: "Plan the garden",
      text: "Want to pick this back up: Plan the garden?",
      provenance: "Why I'm reaching out: an earlier conversation. We left this unfinished.",
      createdMs: 1,
      notify: true,
    },
  ];
  transport.inShell.mockReturnValue(true);
  transport.call.mockReset().mockImplementation(async (command, args) => {
    if (command === "proactive_conversations") {
      return { dial, pending: dial === "off" ? [] : pending };
    }
    if (command === "proactive_conversations_dial") {
      if (args?.dial) dial = args.dial as ProactiveDial;
      return dial;
    }
    if (command === "proactive_conversations_action") {
      pending = pending.filter((p) => p.conversationId !== args?.id);
      return null;
    }
    throw new Error(`unexpected command ${command}`);
  });
});

describe("proactive conversations", () => {
  it("shows why the conversation started and opens it", async () => {
    const onOpen = vi.fn();
    render(<ProactiveConversationBanner onOpen={onOpen} />);
    expect(
      await screen.findByText("Why I'm reaching out: an earlier conversation. We left this unfinished."),
    ).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Open chat" }));
    expect(transport.call).toHaveBeenCalledWith("proactive_conversations_action", {
      id: "shell-proactive-1",
      action: "open",
    });
    expect(onOpen).toHaveBeenCalledWith("shell-proactive-1");
    expect(screen.queryByRole("complementary", { name: "Proactive conversation" })).toBeNull();
  });

  it("dismisses the banner and keeps it when saving the dismissal fails", async () => {
    const onOpen = vi.fn();
    render(<ProactiveConversationBanner onOpen={onOpen} />);
    const dismiss = await screen.findByRole("button", { name: "Dismiss" });
    transport.call.mockRejectedValueOnce("Could not save");
    await userEvent.click(dismiss);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not save");
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    await waitFor(() =>
      expect(screen.queryByRole("complementary", { name: "Proactive conversation" })).toBeNull(),
    );
    expect(pending).toEqual([]);
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("saves the selected dial and hides the banner when turned off", async () => {
    render(
      <>
        <ProactiveDialSetting />
        <ProactiveConversationBanner onOpen={() => {}} />
      </>,
    );
    const select = await screen.findByRole("combobox", { name: "Proactive conversations" });
    expect(select).toHaveValue("balanced");
    await screen.findByRole("complementary", { name: "Proactive conversation" });
    await userEvent.selectOptions(select, "digest_only");
    await waitFor(() => expect(select).toHaveValue("digest_only"));
    expect(dial).toBe("digest_only");
    await userEvent.selectOptions(select, "off");
    await waitFor(() =>
      expect(screen.queryByRole("complementary", { name: "Proactive conversation" })).toBeNull(),
    );
    expect(dial).toBe("off");
  });

  it("marks a conversation opened from History as read", async () => {
    render(<ProactiveConversationBanner onOpen={() => {}} openedId="shell-proactive-1" />);
    await waitFor(() =>
      expect(transport.call).toHaveBeenCalledWith("proactive_conversations_action", {
        id: "shell-proactive-1",
        action: "open",
      }),
    );
    expect(screen.queryByRole("complementary", { name: "Proactive conversation" })).toBeNull();
  });

  it("does not call desktop commands from the web app", () => {
    transport.inShell.mockReturnValue(false);
    const { container } = render(
      <>
        <ProactiveDialSetting />
        <ProactiveConversationBanner onOpen={() => {}} />
      </>,
    );
    expect(container.firstChild).toBeNull();
    expect(transport.call).not.toHaveBeenCalled();
  });
});
