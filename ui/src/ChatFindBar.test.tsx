import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ChatFindBar, FIND_LABEL, FIND_PLACEHOLDER } from "./ChatFindBar";

function Bar({
  query = "",
  label = "",
  hasHits = false,
  onQuery = vi.fn(),
  onStep = vi.fn(),
  onClose = vi.fn(),
}: {
  query?: string;
  label?: string;
  hasHits?: boolean;
  onQuery?: (query: string) => void;
  onStep?: (forward: boolean) => void;
  onClose?: () => void;
}) {
  return (
    <ChatFindBar
      query={query}
      label={label}
      hasHits={hasHits}
      onQuery={onQuery}
      onStep={onStep}
      onClose={onClose}
    />
  );
}

describe("ChatFindBar", () => {
  it("reports the typed query so the chat can match it", async () => {
    const user = userEvent.setup();
    const onQuery = vi.fn();
    render(<Bar onQuery={onQuery} />);
    const box = screen.getByRole("textbox", { name: FIND_PLACEHOLDER });
    expect(screen.getByRole("search", { name: FIND_LABEL })).toBeInTheDocument();
    await user.type(box, "build");
    expect(onQuery.mock.calls.map((call) => call[0]).join("")).toBe("build");
  });

  it("steps to the next and previous match from the keys and buttons", async () => {
    const user = userEvent.setup();
    const onStep = vi.fn();
    render(<Bar query="build" label="2 of 5" hasHits onStep={onStep} />);
    expect(screen.getByText("2 of 5")).toBeInTheDocument();

    const box = screen.getByRole("textbox", { name: FIND_PLACEHOLDER });
    box.focus();
    await user.keyboard("{Enter}");
    expect(onStep).toHaveBeenLastCalledWith(true);
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    expect(onStep).toHaveBeenLastCalledWith(false);

    await user.click(screen.getByRole("button", { name: "Next match" }));
    expect(onStep).toHaveBeenLastCalledWith(true);
    await user.click(screen.getByRole("button", { name: "Previous match" }));
    expect(onStep).toHaveBeenLastCalledWith(false);
    expect(onStep).toHaveBeenCalledTimes(4);
  });

  it("closes on Escape and leaves next and previous disabled with no hits", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onStep = vi.fn();
    render(<Bar query="zzz" label="No matches" hasHits={false} onClose={onClose} onStep={onStep} />);
    expect(screen.getByRole("button", { name: "Next match" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Previous match" })).toBeDisabled();

    screen.getByRole("textbox", { name: FIND_PLACEHOLDER }).focus();
    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onStep).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Close find" }));
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});
