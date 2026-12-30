import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { ChatFindBar, FIND_LABEL, FIND_PLACEHOLDER } from "../../ChatFindBar";
import { findLabel, findRows, findStep } from "../../chatFind";

const ROWS = [
  "Printer bed is level",
  "The nozzle is clean",
  "Start the PRINTER warm-up",
  "Slice the model",
  "Check the printer camera",
];

/** The bar wired the way Chat wires it: the real matchers pick the rows, a
 *  new query lands on the newest hit, and a step walks the hits. */
function Finder({ onClose, onParentKey }: { onClose: () => void; onParentKey?: () => void }) {
  const [query, setQuery] = useState("");
  const [pick, setPick] = useState(0);
  const hits = findRows(ROWS, query);
  const at = hits[Math.min(pick, hits.length - 1)];
  return (
    <div onKeyDown={onParentKey}>
      <ChatFindBar
        query={query}
        label={findLabel(pick, hits.length, query)}
        hasHits={hits.length > 0}
        onQuery={(next) => {
          setQuery(next);
          setPick(Math.max(findRows(ROWS, next).length - 1, 0));
        }}
        onStep={(forward) => setPick(findStep(pick, hits.length, forward))}
        onClose={onClose}
      />
      <output aria-label="Current match">{at === undefined ? "" : ROWS[at]}</output>
    </div>
  );
}

const box = () => screen.getByRole("textbox", { name: FIND_PLACEHOLDER });
const count = () => document.querySelector(".chat-find-count")!;
const match = () => screen.getByRole("status", { name: "Current match" });

describe("ChatFindBar", () => {
  it("opens as a search landmark with the box focused and both steps off", () => {
    render(<Finder onClose={vi.fn()} />);
    expect(screen.getByRole("search", { name: FIND_LABEL })).toBeInTheDocument();
    expect(box()).toHaveFocus();
    expect(box()).toHaveAttribute("placeholder", "Find in this chat");
    expect(count()).toHaveTextContent(/^$/);
    expect(count()).toHaveAttribute("aria-live", "polite");
    expect(screen.getByRole("button", { name: "Previous match" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Next match" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Close find" })).toBeEnabled();
  });

  it("matches the query ignoring case and counts from the newest hit", async () => {
    const user = userEvent.setup();
    render(<Finder onClose={vi.fn()} />);
    // Typing lands in the box without a click: it took focus on open.
    await user.keyboard("printer");
    expect(box()).toHaveValue("printer");
    expect(count()).toHaveTextContent(/^3 of 3$/);
    expect(match()).toHaveTextContent("Check the printer camera");
    expect(screen.getByRole("button", { name: "Next match" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Previous match" })).toBeEnabled();

    await user.clear(box());
    await user.keyboard("nozzle");
    expect(count()).toHaveTextContent(/^1 of 1$/);
    expect(match()).toHaveTextContent("The nozzle is clean");
  });

  it("says No matches, turns the steps off, and goes blank again with the box", async () => {
    const user = userEvent.setup();
    render(<Finder onClose={vi.fn()} />);
    await user.keyboard("filament");
    expect(count()).toHaveTextContent(/^No matches$/);
    expect(match()).toHaveTextContent(/^$/);
    expect(screen.getByRole("button", { name: "Next match" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Previous match" })).toBeDisabled();

    await user.clear(box());
    expect(count()).toHaveTextContent(/^$/);
    // Spaces alone are a blank query, not a search for spaces.
    await user.keyboard("   ");
    expect(count()).toHaveTextContent(/^$/);
    expect(screen.getByRole("button", { name: "Next match" })).toBeDisabled();
  });

  it("steps with Enter and Shift+Enter, wrapping at both ends", async () => {
    const user = userEvent.setup();
    render(<Finder onClose={vi.fn()} />);
    await user.keyboard("printer");
    expect(count()).toHaveTextContent(/^3 of 3$/);

    await user.keyboard("{Enter}");
    expect(count()).toHaveTextContent(/^1 of 3$/);
    expect(match()).toHaveTextContent("Printer bed is level");
    await user.keyboard("{Enter}");
    expect(count()).toHaveTextContent(/^2 of 3$/);
    expect(match()).toHaveTextContent("Start the PRINTER warm-up");

    await user.keyboard("{Shift>}{Enter}{/Shift}");
    expect(count()).toHaveTextContent(/^1 of 3$/);
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    expect(count()).toHaveTextContent(/^3 of 3$/);
    expect(match()).toHaveTextContent("Check the printer camera");
    // Stepping never edits the query or takes the keyboard out of the box.
    expect(box()).toHaveValue("printer");
    expect(box()).toHaveFocus();
  });

  it("steps with the Previous and Next buttons the same way", async () => {
    const user = userEvent.setup();
    render(<Finder onClose={vi.fn()} />);
    await user.keyboard("printer");
    await user.click(screen.getByRole("button", { name: "Previous match" }));
    expect(count()).toHaveTextContent(/^2 of 3$/);
    await user.click(screen.getByRole("button", { name: "Next match" }));
    await user.click(screen.getByRole("button", { name: "Next match" }));
    expect(count()).toHaveTextContent(/^1 of 3$/);
    expect(match()).toHaveTextContent("Printer bed is level");
  });

  it("reports each step's direction and each edit to its owner", async () => {
    const user = userEvent.setup();
    const onQuery = vi.fn();
    const onStep = vi.fn();
    render(
      <ChatFindBar query="bed" label="1 of 2" hasHits onQuery={onQuery} onStep={onStep} onClose={vi.fn()} />,
    );
    expect(count()).toHaveTextContent(/^1 of 2$/);
    await user.keyboard("{Enter}");
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    await user.click(screen.getByRole("button", { name: "Next match" }));
    await user.click(screen.getByRole("button", { name: "Previous match" }));
    expect(onStep.mock.calls).toEqual([[true], [false], [true], [false]]);
    // The box is controlled: one more letter asks for the whole new query.
    await user.type(box(), "s");
    expect(onQuery.mock.calls).toEqual([["beds"]]);
  });

  it("closes on Escape once and keeps the key from the page behind it", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onParentKey = vi.fn();
    render(<Finder onClose={onClose} onParentKey={onParentKey} />);
    await user.keyboard("bed");
    expect(onParentKey).toHaveBeenCalledTimes(3);
    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
    // Escape stops at the bar, so it can't also cancel a run or close a panel.
    expect(onParentKey).toHaveBeenCalledTimes(3);
    // Closing is the owner's call: the bar keeps the query it was given.
    expect(box()).toHaveValue("bed");
  });

  it("closes from the Close button", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    render(<Finder onClose={onClose} />);
    await user.click(screen.getByRole("button", { name: "Close find" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("leaves Enter and Escape to the input method while it is composing", () => {
    const onStep = vi.fn();
    const onClose = vi.fn();
    render(<ChatFindBar query="ni" label="1 of 2" hasHits onQuery={vi.fn()} onStep={onStep} onClose={onClose} />);
    fireEvent.keyDown(box(), { key: "Enter", isComposing: true });
    fireEvent.keyDown(box(), { key: "Escape", isComposing: true });
    // Some input methods only mark the key with code 229.
    fireEvent.keyDown(box(), { key: "Enter", keyCode: 229 });
    expect(onStep).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.keyDown(box(), { key: "Enter" });
    expect(onStep.mock.calls).toEqual([[true]]);
  });
});
