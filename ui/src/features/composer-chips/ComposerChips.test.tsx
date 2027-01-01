import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { QuickChips, type StripChip } from "../../Chips";
import stylesCss from "../../styles.css?raw";
import homeCss from "../home-center/HomeCommandCenter.css?raw";
import type { ChipTap } from "./chipKeys";
import chipCss from "./composer-chips.css?raw";

/** jsdom has no layout, so these stand in for the browser's widths: 8px a
 * letter, a 40px frame and ×, and labels that stop at 16rem. */
const size = { toolbar: 1200, left: 150, right: 250 };
let resized: (() => void)[] = [];

const natural = (el: HTMLElement) => (el.textContent ?? "").replace("×", "").length * 8;
function widthOf(el: HTMLElement): number {
  if (el.classList.contains("composer-toolbar")) return size.toolbar;
  if (el.classList.contains("composer-toolbar-left")) return size.left;
  if (el.classList.contains("composer-toolbar-right")) return size.right;
  if (el.classList.contains("quick-chip-label")) return Math.min(natural(el), 256);
  if (el.classList.contains("quick-chip-item")) return Math.min(natural(el), 256) + 40;
  return 0;
}

beforeEach(() => {
  Object.assign(size, { toolbar: 1200, left: 150, right: 250 });
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    return widthOf(this);
  });
  vi.spyOn(Element.prototype, "scrollWidth", "get").mockImplementation(function (this: Element) {
    return natural(this as HTMLElement);
  });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(cb: () => void) {
        resized.push(cb);
      }
      observe() {}
      disconnect() {}
    },
  );
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  resized = [];
});

async function resizeTo(toolbar: number) {
  size.toolbar = toolbar;
  await act(async () => {
    for (const cb of resized) cb();
    // A change of row waits one frame.
    await new Promise((r) => requestAnimationFrame(() => r(null)));
  });
}

// 104 + 40, 120 + 40 and 104 + 40 px.
const THREE: StripChip[] = [
  { id: "a", label: "Alpha chip ab" },
  { id: "b", label: "Bravo chip abcd" },
  { id: "c", label: "Charlie chips" },
];

function Composer({
  start = THREE,
  busy = false,
  onTap = () => {},
  onHide = () => {},
  onSubmit = () => {},
}: {
  start?: StripChip[];
  busy?: boolean;
  onTap?: (chip: StripChip, tap: ChipTap) => void;
  onHide?: (chip: StripChip) => void;
  onSubmit?: () => void;
}) {
  const [chips, setChips] = useState(start);
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        onSubmit();
      }}
    >
      <textarea aria-label="Message" />
      <div className="composer-toolbar">
        <div className="composer-toolbar-left" />
        <div className="composer-toolbar-center">
          <QuickChips
            variant="composer"
            chips={chips}
            busy={busy}
            onTap={onTap}
            onHide={(chip) => {
              onHide(chip);
              setChips((now) => now.filter((c) => c.id !== chip.id));
            }}
          />
        </div>
        <div className="composer-toolbar-right" />
      </div>
    </form>
  );
}

const group = () => screen.getByRole("toolbar", { name: "Suggestions" });
const inline = () =>
  Array.from(document.querySelectorAll<HTMLElement>(".quick-chips-items > .quick-chip-item:not([hidden])"), (el) =>
    el.dataset.chipId,
  );
const more = (n: number) => screen.getByRole("button", { name: `${n} more suggestion${n === 1 ? "" : "s"}` });
const button = (name: string) => screen.getByRole("button", { name });

/** Room for the first chip and +2, or the first two and +1. */
const ROOM_1 = 150 + 250 + 16 + 210;
const ROOM_2 = 150 + 250 + 16 + 370;

describe("quick chips in the composer", () => {
  it("centers all chips, leans on the wide side, then moves the last ones under +N and back", async () => {
    render(<Composer />);
    expect(inline()).toEqual(["a", "b", "c"]);
    expect(group()).toHaveAttribute("data-align", "center");
    expect(group()).toHaveStyle({ paddingLeft: "100px", paddingRight: "0px" });
    await resizeTo(900);
    expect(inline()).toEqual(["a", "b", "c"]);
    expect(group()).toHaveAttribute("data-align", "end");
    await resizeTo(ROOM_2);
    expect(inline()).toEqual(["a", "b"]);
    expect(more(1)).toHaveTextContent("+1");
    // Out of the row means out of the accessibility tree and the Tab order.
    expect(screen.queryByRole("button", { name: "Charlie chips" })).toBeNull();
    await resizeTo(500);
    expect(group()).toHaveAttribute("data-layout", "own-row");
    await resizeTo(1200);
    expect(inline()).toEqual(["a", "b", "c"]);
    expect(screen.queryByRole("button", { name: /more suggestion/ })).toBeNull();
  });

  it("keeps a cut label whole in the tip and the name", async () => {
    const label = "Summarize every message in this very long conversation";
    render(<Composer start={[{ id: "long", label, title: "Why this? You often do" }, ...THREE]} />);
    expect(button(label)).toHaveAttribute(
      "title",
      `${label}. Why this? You often do  (Alt+1 · Shift+Click to edit)`,
    );
    expect(button("Alpha chip ab")).toHaveAttribute(
      "title",
      "Alpha chip ab  (Alt+2 · Shift+Click to edit)",
    );
    // 256 of label and 40 of frame shrink to the 180 px left beside +3.
    await resizeTo(150 + 250 + 16 + 230);
    expect(inline()).toEqual(["long"]);
    expect(button(label).closest(".quick-chip-item")).toHaveStyle({ maxWidth: "180px" });
  });

  it("opens the rest from +N, and picking one closes the list without submitting the form", async () => {
    size.toolbar = ROOM_1;
    const onTap = vi.fn();
    const onSubmit = vi.fn();
    render(<Composer onTap={onTap} onSubmit={onSubmit} />);
    expect(more(2)).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(more(2));
    const list = screen.getByRole("group", { name: "More suggestions" });
    expect(more(2)).toHaveAttribute("aria-expanded", "true");
    expect(more(2)).toHaveAttribute("aria-controls", list.id);
    expect(within(list).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Bravo chip abcd",
      "×",
      "Charlie chips",
      "×",
    ]);
    await userEvent.click(within(list).getByRole("button", { name: "Charlie chips" }));
    expect(onTap.mock.calls).toEqual([[THREE[2], { insert: false, byKey: false }]]);
    expect(screen.getByLabelText("Message")).toHaveFocus();
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("closes on Escape with the focus back on +N, and on a press outside", async () => {
    size.toolbar = ROOM_1;
    render(<Composer />);
    await userEvent.click(more(2));
    await userEvent.tab();
    expect(button("Bravo chip abcd")).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(more(2)).toHaveFocus();
    await userEvent.click(more(2));
    await userEvent.click(screen.getByLabelText("Message"));
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
  });

  it("dismissing from the list keeps it open and focused until it is empty", async () => {
    size.toolbar = ROOM_1;
    const onHide = vi.fn();
    render(<Composer start={[...THREE, { id: "d", label: "Delta chip abc" }]} onHide={onHide} />);
    await userEvent.click(more(3));
    await userEvent.click(button("Hide Bravo chip abcd"));
    expect(onHide.mock.calls).toEqual([[THREE[1]]]);
    expect(button("Charlie chips")).toHaveFocus();
    await userEvent.click(button("Hide Charlie chips"));
    expect(button("Delta chip abc")).toHaveFocus();
    await userEvent.click(button("Hide Delta chip abc"));
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(inline()).toEqual(["a"]);
    expect(screen.getByLabelText("Message")).toHaveFocus();
  });

  it("keeps 2px red :focus-visible rings on quick chips and Home pills", () => {
    const styles = stylesCss.replace(/\/\*[\s\S]*?\*\//g, "");
    const home = homeCss.replace(/\/\*[\s\S]*?\*\//g, "");
    const chips = chipCss.replace(/\/\*[\s\S]*?\*\//g, "");
    expect(styles).toMatch(/\.quick-chip-item:has\(:focus-visible\)\s*\{[^}]*outline:\s*2px solid var\(--red\)/);
    expect(home).toMatch(/\.home-pill-btn:focus-visible\s*\{[^}]*outline:\s*2px solid var\(--red\)/);
    expect(home).not.toMatch(/\.home-pill-btn:focus-visible\s*\{[^}]*outline:\s*none/);
    expect(home).toMatch(/\.home-quick-chip:focus-visible\s*\{[^}]*outline:\s*2px solid var\(--red\)/);
    expect(chips).toMatch(/\.composer-chip-list \.quick-chip-item:has\(:focus-visible\)\s*\{[^}]*outline-offset:\s*-2px/);
  });

  it("Delete on a chip in the list hides it, closes the list and goes back to the box", async () => {
    size.toolbar = ROOM_1;
    const onHide = vi.fn();
    render(<Composer onHide={onHide} />);
    await userEvent.click(more(2));
    await userEvent.tab();
    await userEvent.keyboard("{ArrowDown}");
    expect(button("Charlie chips")).toHaveFocus();
    await userEvent.keyboard("{Delete}");
    expect(onHide.mock.calls).toEqual([[THREE[2]]]);
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(screen.getByLabelText("Message")).toHaveFocus();
  });

  it.each(["{Delete}", "{Backspace}"])("%s on a chip hides it and goes back to the box", async (key) => {
    const onHide = vi.fn();
    const onTap = vi.fn();
    render(<Composer onHide={onHide} onTap={onTap} />);
    button("Bravo chip abcd").focus();
    await userEvent.keyboard(key);
    expect(onHide.mock.calls).toEqual([[THREE[1]]]);
    expect(onTap).not.toHaveBeenCalled();
    expect(inline()).toEqual(["a", "c"]);
    expect(screen.getByLabelText("Message")).toHaveFocus();
  });

  it("Enter on a chip or its × goes back to the box, and so does a click", async () => {
    const onTap = vi.fn();
    render(<Composer onTap={onTap} />);
    const box = screen.getByLabelText("Message");
    button("Alpha chip ab").focus();
    await userEvent.keyboard("{Enter}");
    expect(onTap.mock.calls).toEqual([[THREE[0], { insert: false, byKey: true }]]);
    expect(box).toHaveFocus();
    button("Hide Alpha chip ab").focus();
    await userEvent.keyboard("{Enter}");
    expect(inline()).toEqual(["b", "c"]);
    expect(box).toHaveFocus();
    box.blur();
    await userEvent.click(button("Hide Bravo chip abcd"));
    expect(inline()).toEqual(["c"]);
    expect(box).toHaveFocus();
  });

  it("a finger's tap leaves the box alone, so no on-screen keyboard comes up", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(pointer: coarse)" }));
    render(<Composer />);
    await userEvent.click(button("Alpha chip ab"));
    await userEvent.click(button("Hide Bravo chip abcd"));
    expect(screen.getByLabelText("Message")).not.toHaveFocus();
  });

  it("while a reply runs, Tab stops on the first ×, the only live button of its chip", async () => {
    const onHide = vi.fn();
    render(<Composer busy onHide={onHide} />);
    screen.getByLabelText("Message").focus();
    await userEvent.tab();
    expect(button("Hide Alpha chip ab")).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}");
    expect(button("Hide Bravo chip abcd")).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(onHide.mock.calls).toEqual([[THREE[1]]]);
    expect(screen.getByLabelText("Message")).toHaveFocus();
  });

  it("is one Tab stop: arrows, Home and End move between the chips and +N", async () => {
    size.toolbar = ROOM_2;
    render(
      <>
        <Composer />
        <button type="button">After</button>
      </>,
    );
    const stops = () => Array.from(document.querySelectorAll('.composer-toolbar [tabindex="0"]'), (el) => el.textContent);
    expect(stops()).toEqual(["Alpha chip ab"]);
    screen.getByLabelText("Message").focus();
    await userEvent.tab();
    expect(button("Alpha chip ab")).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}");
    expect(button("Bravo chip abcd")).toHaveFocus();
    expect(stops()).toEqual(["Bravo chip abcd"]);
    await userEvent.tab();
    expect(button("After")).toHaveFocus();
    // Tab comes back to the chip it left.
    await userEvent.tab({ shift: true });
    expect(button("Bravo chip abcd")).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(more(1)).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}");
    expect(more(1)).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(button("Alpha chip ab")).toHaveFocus();
    await userEvent.keyboard("{ArrowLeft}");
    expect(button("Alpha chip ab")).toHaveFocus();
  });

  it("Shift or Alt held asks for the text in the box, by pointer and by key", async () => {
    const onTap = vi.fn();
    render(<Composer onTap={onTap} />);
    fireEvent.click(button("Alpha chip ab"), { shiftKey: true, detail: 1 });
    fireEvent.click(button("Bravo chip abcd"), { altKey: true, detail: 1 });
    fireEvent.keyDown(window, { code: "Digit3", altKey: true, shiftKey: true });
    expect(onTap.mock.calls).toEqual([
      [THREE[0], { insert: true, byKey: false }],
      [THREE[1], { insert: true, byKey: false }],
      [THREE[2], { insert: true, byKey: true }],
    ]);
  });

  it("a focused chip that loses its room hands the focus to +N, and takes it back", async () => {
    render(<Composer />);
    button("Charlie chips").focus();
    await resizeTo(ROOM_2);
    expect(more(1)).toHaveFocus();
    await resizeTo(1200);
    expect(button("Charlie chips")).toHaveFocus();
  });

  it("leaves the focus alone when a resize or an update has nothing to do with it", async () => {
    render(<Composer />);
    screen.getByLabelText("Message").focus();
    await resizeTo(ROOM_1);
    await resizeTo(1200);
    expect(screen.getByLabelText("Message")).toHaveFocus();
  });

  it("Alt+N taps only what is in the row: a chip under +N has no key and no hint of one", async () => {
    size.toolbar = ROOM_2;
    const onTap = vi.fn();
    render(<Composer onTap={onTap} />);
    fireEvent.keyDown(window, { code: "Digit3", altKey: true });
    expect(onTap).not.toHaveBeenCalled();
    await userEvent.click(more(1));
    expect(button("Charlie chips")).toHaveAttribute("title", "Charlie chips  (Shift+Click to edit)");
    fireEvent.keyDown(window, { code: "Digit3", altKey: true });
    expect(onTap).not.toHaveBeenCalled();
    fireEvent.keyDown(window, { code: "Digit2", altKey: true });
    expect(onTap.mock.calls).toEqual([[THREE[1], { insert: false, byKey: true }]]);
    expect(screen.getByLabelText("Message")).toHaveFocus();
    await resizeTo(1200);
    fireEvent.keyDown(window, { code: "Digit3", altKey: true });
    expect(onTap).toHaveBeenLastCalledWith(THREE[2], { insert: false, byKey: true });
  });

  it("shows every chip where there is no layout to measure", () => {
    size.toolbar = 0;
    render(<Composer />);
    expect(inline()).toEqual(["a", "b", "c"]);
  });
});
