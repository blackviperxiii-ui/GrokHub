import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { rovingTabsKeyDown, useRovingTabs } from "./useRovingTabs";

function ManualList() {
  const { onKeyDown } = useRovingTabs();
  const [selected, setSelected] = useState("a");
  return (
    <div role="tablist" aria-label="Demo" onKeyDown={onKeyDown}>
      {(["a", "b", "c"] as const).map((id) => (
        <button
          key={id}
          type="button"
          role="tab"
          aria-selected={selected === id}
          tabIndex={selected === id ? 0 : -1}
          onClick={() => setSelected(id)}
        >
          {id.toUpperCase()}
        </button>
      ))}
    </div>
  );
}

function AutoList({ onMove }: { onMove: (index: number) => void }) {
  const [selected, setSelected] = useState(0);
  const { onKeyDown } = useRovingTabs({
    onMove: (index) => {
      setSelected(index);
      onMove(index);
    },
  });
  return (
    <div role="tablist" aria-label="Auto" onKeyDown={onKeyDown}>
      {["One", "Two", "Three"].map((label, index) => (
        <button
          key={label}
          type="button"
          role="tab"
          aria-selected={selected === index}
          tabIndex={selected === index ? 0 : -1}
          onClick={() => setSelected(index)}
        >
          {label}
        </button>
      ))}
    </div>
  );
}

describe("useRovingTabs", () => {
  it("moves focus with Arrow / Home / End and wraps without selecting", () => {
    render(<ManualList />);
    const a = screen.getByRole("tab", { name: "A" });
    const b = screen.getByRole("tab", { name: "B" });
    const c = screen.getByRole("tab", { name: "C" });
    a.focus();
    fireEvent.keyDown(a, { key: "ArrowRight" });
    expect(b).toHaveFocus();
    expect(a).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(b, { key: "End" });
    expect(c).toHaveFocus();
    fireEvent.keyDown(c, { key: "ArrowRight" });
    expect(a).toHaveFocus();
    fireEvent.keyDown(a, { key: "Home" });
    expect(a).toHaveFocus();
    fireEvent.keyDown(a, { key: "ArrowLeft" });
    expect(c).toHaveFocus();
  });

  it("calls onMove for automatic activation", () => {
    const onMove = vi.fn();
    render(<AutoList onMove={onMove} />);
    const one = screen.getByRole("tab", { name: "One" });
    const two = screen.getByRole("tab", { name: "Two" });
    one.focus();
    fireEvent.keyDown(one, { key: "ArrowRight" });
    expect(two).toHaveFocus();
    expect(two).toHaveAttribute("aria-selected", "true");
    expect(onMove).toHaveBeenCalledWith(1);
  });

  it("moves focus with ArrowUp / ArrowDown when orientation is vertical", () => {
    function VerticalList() {
      const { onKeyDown } = useRovingTabs({ orientation: "vertical" });
      return (
        <div role="tablist" aria-orientation="vertical" aria-label="Files" onKeyDown={onKeyDown}>
          {["a", "b", "c"].map((id, i) => (
            <button key={id} type="button" role="tab" tabIndex={i === 0 ? 0 : -1}>
              {id}
            </button>
          ))}
        </div>
      );
    }
    render(<VerticalList />);
    const a = screen.getByRole("tab", { name: "a" });
    const b = screen.getByRole("tab", { name: "b" });
    const c = screen.getByRole("tab", { name: "c" });
    a.focus();
    fireEvent.keyDown(a, { key: "ArrowDown" });
    expect(b).toHaveFocus();
    fireEvent.keyDown(b, { key: "ArrowDown" });
    expect(c).toHaveFocus();
    fireEvent.keyDown(c, { key: "ArrowUp" });
    expect(b).toHaveFocus();
    fireEvent.keyDown(b, { key: "Home" });
    expect(a).toHaveFocus();
    fireEvent.keyDown(a, { key: "ArrowRight" });
    expect(a).toHaveFocus();
  });

  it("ignores keys when focus is outside the tablist tabs", () => {
    const onMove = vi.fn();
    render(
      <div>
        <button type="button">Outside</button>
        <div
          role="tablist"
          aria-label="Bare"
          onKeyDown={(event) => rovingTabsKeyDown(event, { onMove })}
        >
          <button type="button" role="tab" tabIndex={0}>
            Only
          </button>
        </div>
      </div>,
    );
    const outside = screen.getByRole("button", { name: "Outside" });
    outside.focus();
    fireEvent.keyDown(screen.getByRole("tablist"), { key: "ArrowRight" });
    expect(onMove).not.toHaveBeenCalled();
  });
});
