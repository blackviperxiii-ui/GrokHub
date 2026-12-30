import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { QuickChips, type StripChip } from "../../Chips";
import stylesCss from "../../styles.css?raw";
import homeCss from "../home-center/HomeCommandCenter.css?raw";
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
  onTap?: (chip: StripChip) => void;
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

const group = () => screen.getByRole("group", { name: "Suggestions" });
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
    render(<Composer start={[{ id: "long", label, title: "Why this? You often do  (Alt+1)" }, ...THREE]} />);
    expect(button(label)).toHaveAttribute("title", `${label}. Why this? You often do  (Alt+1)`);
    expect(button("Alpha chip ab")).toHaveAttribute("title", "Alpha chip ab  (Alt+2)");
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
    expect(onTap.mock.calls).toEqual([[THREE[2]]]);
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("closes on Escape with the focus back on +N, and on a press outside", async () => {
    size.toolbar = ROOM_1;
    render(<Composer />);
    await userEvent.click(more(2));
    expect(button("Bravo chip abcd")).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(more(2)).toHaveFocus();
    await userEvent.click(more(2));
    await userEvent.click(screen.getByLabelText("Message"));
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
  });

  it("moves focus to the first overflow chip on open, then ArrowDown/Up/Home/End through the list", async () => {
    size.toolbar = ROOM_1;
    render(<Composer start={[...THREE, { id: "d", label: "Delta chip abc" }]} />);
    await userEvent.click(more(3));
    const list = screen.getByRole("group", { name: "More suggestions" });
    expect(within(list).getByRole("button", { name: "Bravo chip abcd" })).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}");
    expect(button("Hide Bravo chip abcd")).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}");
    expect(button("Charlie chips")).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(button("Hide Delta chip abc")).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(button("Bravo chip abcd")).toHaveFocus();
    await userEvent.keyboard("{ArrowUp}");
    expect(button("Bravo chip abcd")).toHaveFocus();
  });

  it("scrolls the focused overflow chip into view when End moves past the list", async () => {
    const scrolled: HTMLElement[] = [];
    const was = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) {
      scrolled.push(this);
    };
    try {
      size.toolbar = ROOM_1;
      render(<Composer start={[...THREE, { id: "d", label: "Delta chip abc" }]} />);
      await userEvent.click(more(3));
      scrolled.length = 0;
      await userEvent.keyboard("{End}");
      const last = button("Hide Delta chip abc");
      expect(last).toHaveFocus();
      expect(scrolled).toContain(last);
    } finally {
      HTMLElement.prototype.scrollIntoView = was;
    }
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
    expect(button("Alpha chip ab")).toHaveFocus();
    expect(document.activeElement).not.toBe(document.body);
  });

  it("dismissing the last overflow chip never drops focus to document.body", async () => {
    size.toolbar = ROOM_1;
    render(<Composer />);
    await userEvent.click(more(2));
    expect(button("Bravo chip abcd")).toHaveFocus();
    await userEvent.click(button("Hide Bravo chip abcd"));
    expect(button("Charlie chips")).toHaveFocus();
    await userEvent.click(button("Hide Charlie chips"));
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(document.activeElement).not.toBe(document.body);
    expect(button("Alpha chip ab")).toHaveFocus();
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

  it("dismissing by key moves the focus to the next chip, then the one before, then the box", async () => {
    render(<Composer />);
    button("Hide Bravo chip abcd").focus();
    await userEvent.keyboard("{Enter}");
    expect(button("Charlie chips")).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}{Enter}");
    expect(button("Alpha chip ab")).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}{Enter}");
    expect(screen.getByLabelText("Message")).toHaveFocus();
    expect(screen.queryByRole("group", { name: "Suggestions" })).toBeNull();
  });

  it("while a reply runs, dismissing by key lands on the next ×, the only live button", async () => {
    render(<Composer busy />);
    button("Hide Alpha chip ab").focus();
    await userEvent.keyboard("{Enter}");
    expect(button("Hide Bravo chip abcd")).toHaveFocus();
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

  it("arrows and End stay on the chips in the row; Alt+3 still taps the third under +N", async () => {
    size.toolbar = ROOM_2;
    const onTap = vi.fn();
    render(<Composer onTap={onTap} />);
    button("Alpha chip ab").focus();
    await userEvent.keyboard("{End}");
    expect(button("Hide Bravo chip abcd")).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}");
    expect(button("Hide Bravo chip abcd")).toHaveFocus();
    fireEvent.keyDown(window, { code: "Digit3", altKey: true });
    expect(onTap.mock.calls).toEqual([[THREE[2]]]);
  });

  it("shows every chip where there is no layout to measure", () => {
    size.toolbar = 0;
    render(<Composer />);
    expect(inline()).toEqual(["a", "b", "c"]);
  });

  it("closes an open +N overflow menu and leaves no focusable chip elements when chips clear", async () => {
    const view = (chips: StripChip[]) => (
      <form>
        <div className="composer-toolbar">
          <div className="composer-toolbar-left" />
          <div className="composer-toolbar-center">
            <QuickChips chips={chips} variant="composer" onTap={() => {}} onHide={() => {}} />
          </div>
          <div className="composer-toolbar-right" />
        </div>
      </form>
    );
    const { rerender, container } = render(view(THREE));
    await resizeTo(ROOM_1);
    await userEvent.click(more(2));
    expect(screen.getByRole("group", { name: "More suggestions" })).toBeVisible();
    rerender(view([]));
    expect(screen.queryByRole("group", { name: "More suggestions" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Suggestions" })).toBeNull();
    expect(container.querySelectorAll("button")).toHaveLength(0);
  });
});
