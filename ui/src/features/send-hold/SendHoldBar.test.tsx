import "@testing-library/jest-dom/vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SendHoldBar, type SendHoldItem } from "./SendHoldBar";

const api = vi.hoisted(() => ({
  undoSendHold: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("../../api", () => api);

function hold(over: Partial<SendHoldItem> = {}): SendHoldItem {
  return {
    kind: "sendHold",
    id: "hold-1",
    label: "write note.txt",
    state: "holding",
    seconds: 5,
    since: Date.now(),
    ...over,
  };
}

describe("SendHoldBar", () => {
  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    api.undoSendHold.mockReset().mockResolvedValue(undefined);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("counts down while holding and shows the literal label", () => {
    const item = hold({ since: Date.now(), seconds: 5 });
    render(<SendHoldBar item={item} />);

    const bar = screen.getByRole("group", { name: "Sending, undo" });
    expect(bar).toHaveTextContent("Sending… 5s");
    expect(bar).toHaveTextContent("write note.txt");
    expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled();

    act(() => {
      vi.advanceTimersByTime(2_250);
    });
    expect(screen.getByRole("group", { name: "Sending, undo" })).toHaveTextContent(
      "Sending… 3s",
    );
  });

  it("Undo calls undoSendHold with the hold id", async () => {
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    render(<SendHoldBar item={hold({ id: "hold-42" })} />);

    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.undoSendHold).toHaveBeenCalledTimes(1);
    expect(api.undoSendHold).toHaveBeenCalledWith("hold-42");
    expect(screen.getByRole("button", { name: "Undoing…" })).toBeDisabled();
  });

  it("shows the literal end copy when the hold finishes", () => {
    const { rerender } = render(<SendHoldBar item={hold({ state: "sent" })} />);
    expect(screen.getByRole("status", { name: "Send" })).toHaveTextContent("Sent");
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();

    rerender(<SendHoldBar item={hold({ state: "undone" })} />);
    expect(screen.getByRole("status", { name: "Send" })).toHaveTextContent(
      "Undone. Nothing was sent.",
    );

    rerender(<SendHoldBar item={hold({ state: "stopped" })} />);
    expect(screen.getByRole("status", { name: "Send" })).toHaveTextContent(
      "Stopped. Nothing was sent.",
    );
  });

  it("surfaces a failed Undo as an alert and re-enables the button", async () => {
    api.undoSendHold.mockRejectedValueOnce(new Error("hold already left"));
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    render(<SendHoldBar item={hold()} />);

    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Error: hold already left");
    expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled();
  });
});
