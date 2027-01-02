import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { QuickChip, Settings } from "../../api";

const api = vi.hoisted(() => ({
  chips: [] as QuickChip[],
  sendChat: vi.fn(() => Promise.resolve("end_turn")),
}));

vi.mock("../../api", async () => {
  const { chatTabApiStubs } = await import("../../chatTabApiStubs");
  return {
    ...chatTabApiStubs(),
    quickChips: () => Promise.resolve(api.chips),
    chipOutcome: () => Promise.resolve(true),
    getStartChat: () => Promise.resolve(null),
    loadChat: vi.fn(),
    sendChat: api.sendChat,
    getSettings: () => Promise.resolve({ hasApiKey: true, approvals: "always" } as Settings),
    closeChat: () => Promise.resolve(),
    onChatEvent: () => Promise.resolve(() => {}),
    helperQuestions: () => Promise.resolve([]),
    onEventGap: () => Promise.resolve(() => {}),
    onFileDrop: () => Promise.resolve(() => {}),
    removeAttachment: () => Promise.resolve(),
  };
});

import { Chat } from "../../Chat";
import { QuickChips } from "../../Chips";
import { ReplyChips } from "../../ReplyChips";

const chip = (id: string, label: string, value: string): QuickChip => ({
  id,
  label,
  value,
  action: "ask",
  hint: "",
  primary: false,
});

describe("chip taps", () => {
  it("a draft chip replaces what Chat's box holds, and another chip adds to it", async () => {
    const built = "fix my wifi. Investigate with your tools for real evidence.";
    api.chips = [chip("pred-draft-fix", "Debug with evidence", built), chip("seed-1", "Say more", "Say more.")];
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByLabelText("Message");
    await userEvent.type(box, "fix my wifi");
    await userEvent.click(await screen.findByRole("button", { name: "Debug with evidence" }));
    expect(box).toHaveValue(built);
    await userEvent.click(await screen.findByRole("button", { name: "Say more" }));
    expect(box).toHaveValue(`${built} Say more.`);
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("Alt+1 taps only the row on the page that shows", () => {
    const onPick = vi.fn();
    const onTap = vi.fn();
    const reply = { key: "plan:go", label: "Yes, go", act: "send" as const, text: "Go ahead." };
    const home = { id: "a", label: "One" };
    const pages = (chatHidden: boolean) => (
      <>
        <div hidden={chatHidden}>
          <section>
            <ReplyChips chips={[reply]} onPick={onPick} />
          </section>
        </div>
        <div hidden={!chatHidden}>
          <QuickChips chips={[home]} onTap={onTap} />
        </div>
      </>
    );
    const { rerender } = render(pages(true));
    fireEvent.keyDown(window, { code: "Digit1", altKey: true });
    expect(onTap).toHaveBeenCalledExactlyOnceWith(home, { insert: false, byKey: true });
    expect(onPick).not.toHaveBeenCalled();

    rerender(pages(false));
    fireEvent.keyDown(window, { code: "Digit1", altKey: true });
    expect(onPick).toHaveBeenCalledExactlyOnceWith(reply);
    expect(onTap).toHaveBeenCalledTimes(1);
  });

  it("Alt+1 leaves a hidden composer row alone and the key free", () => {
    const onTap = vi.fn();
    render(
      <div hidden>
        <QuickChips variant="composer" chips={[{ id: "a", label: "One" }]} onTap={onTap} />
      </div>,
    );
    expect(fireEvent.keyDown(window, { code: "Digit1", altKey: true })).toBe(true);
    expect(onTap).not.toHaveBeenCalled();
  });
});
