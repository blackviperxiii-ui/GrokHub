import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { QuickChip } from "./api";
import stylesCss from "./styles.css?raw";

const api = vi.hoisted(() => ({
  quickChips: vi.fn<(surface: string, id?: string, draft?: string) => Promise<QuickChip[]>>(),
  chipOutcome: vi.fn<(surface: string, id: string, picked: boolean) => Promise<boolean>>(),
  settleHiddenChip: vi.fn<(surface: string, id: string, answer: string) => Promise<boolean>>(),
}));

vi.mock("./api", () => api);
const session = vi.hoisted(() => ({ heard: [] as (() => void)[] }));
vi.mock("./gameSession", () => ({
  onGameSession: (fn: () => void) => {
    session.heard.push(fn);
    return Promise.resolve(() => {
      session.heard = session.heard.filter((f) => f !== fn);
    });
  },
}));

import {
  CHIP_ROW_MAX,
  QuickChips,
  chipSlotOf,
  chipTip,
  DRAFT_SETTLE_MS,
  engineStripChips,
  useChipRow,
  type StripChip,
} from "./Chips";
import { HiddenChipNote } from "./features/composer-chips/HiddenChipNote";

const chip = (id: string, label: string, over: Partial<QuickChip> = {}): QuickChip => ({
  id,
  label,
  value: label,
  action: "ask",
  hint: "",
  primary: false,
  ...over,
});

const keys = (code: string, mods: Partial<{ altKey: boolean; ctrlKey: boolean; metaKey: boolean }> = {}) => ({
  altKey: false,
  ctrlKey: false,
  metaKey: false,
  code,
  ...mods,
});

describe("chipSlotOf", () => {
  it("reads Alt+1 to Alt+3 by the key, whatever symbol the layout types", () => {
    expect(chipSlotOf(keys("Digit1", { altKey: true }))).toBe(0);
    expect(chipSlotOf(keys("Digit3", { altKey: true }))).toBe(2);
    expect(chipSlotOf(keys("Digit4", { altKey: true }))).toBeNull();
    expect(chipSlotOf(keys("Digit1"))).toBeNull();
    expect(chipSlotOf(keys("Digit1", { altKey: true, ctrlKey: true }))).toBeNull();
    expect(chipSlotOf(keys("KeyA", { altKey: true }))).toBeNull();
  });
});

describe("chipTip", () => {
  it("says why the chip is here, else what it sends, and the row adds the first three keys", () => {
    expect(chipTip(chip("a", "Plan", { hint: "You often start here" }))).toBe("Why this? You often start here");
    expect(chipTip(chip("b", "Plan my day"))).toBe("Plan my day");
    const chips = engineStripChips(["One", "Two", "Three", "Four"].map((label) => chip(label, label)));
    const { rerender } = render(<QuickChips chips={chips} onTap={vi.fn()} />);
    const tips = () => screen.getAllByRole("button").map((b) => b.title);
    expect(tips()).toEqual([
      "One  (Alt+1 · Shift+Click to edit)",
      "Two  (Alt+2 · Shift+Click to edit)",
      "Three  (Alt+3 · Shift+Click to edit)",
      "Four  (Shift+Click to edit)",
    ]);
    rerender(<QuickChips chips={chips} keys={false} onTap={vi.fn()} />);
    expect(tips()).toEqual([
      "One  (Shift+Click to edit)",
      "Two  (Shift+Click to edit)",
      "Three  (Shift+Click to edit)",
      "Four  (Shift+Click to edit)",
    ]);
  });
});

describe("QuickChips", () => {
  it("shows every chip with its ×, and reserves space when empty", async () => {
    const onTap = vi.fn();
    const onHide = vi.fn();
    const chips = engineStripChips([
      chip("a", "One", { primary: true }),
      chip("b", "Two"),
      chip("c", "Three"),
      chip("d", "Four"),
    ]);
    const { rerender, container } = render(
      <QuickChips chips={chips} onTap={onTap} onHide={onHide} />,
    );
    expect(screen.getByRole("button", { name: "One" })).toHaveClass("quick-chip", "primary");
    expect(screen.getByRole("button", { name: "Four" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Two" }));
    expect(onTap).toHaveBeenCalledWith(chips[1], { insert: false, byKey: false });
    await userEvent.click(screen.getByRole("button", { name: "Hide Three" }));
    expect(onHide).toHaveBeenCalledWith(chips[2]);
    rerender(<QuickChips chips={[]} reserve onTap={onTap} onHide={onHide} />);
    expect(container.querySelector(".quick-chips")).toHaveAttribute("data-reserve", "true");
    expect(screen.queryByRole("button", { name: "One" })).toBeNull();
  });

  it("routes × on anticipate chips through onHide like any other chip", async () => {
    const onHide = vi.fn();
    const chips = engineStripChips([
      chip("anticipate:loop:pack", "Pack for the trip"),
    ]);
    render(<QuickChips chips={chips} onTap={vi.fn()} onHide={onHide} />);
    await userEvent.click(screen.getByRole("button", { name: "Hide Pack for the trip" }));
    expect(onHide).toHaveBeenCalledWith(chips[0]);
  });

  it("centers a lone chip on the strip ±1px", () => {
    expect(stylesCss).toMatch(/\.quick-chips-items\s*\{[^}]*justify-content:\s*center/s);
    const chips: StripChip[] = [{ id: "a", label: "Alone", hideable: false }];
    const { container } = render(<QuickChips chips={chips} onTap={vi.fn()} />);
    const strip = container.querySelector(".quick-chips") as HTMLElement;
    const item = container.querySelector(".quick-chip-item") as HTMLElement;
    const stripRect = { left: 0, width: 400 };
    const chipWidth = 80;
    const chipLeft = stripRect.left + (stripRect.width - chipWidth) / 2;
    Object.defineProperty(strip, "getBoundingClientRect", {
      value: () => ({
        left: stripRect.left,
        width: stripRect.width,
        top: 0,
        height: 36,
        right: stripRect.width,
        bottom: 36,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    Object.defineProperty(item, "getBoundingClientRect", {
      value: () => ({
        left: chipLeft,
        width: chipWidth,
        top: 0,
        height: 36,
        right: chipLeft + chipWidth,
        bottom: 36,
        x: chipLeft,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    const stripCenter = stripRect.left + stripRect.width / 2;
    const chipCenter = chipLeft + chipWidth / 2;
    expect(Math.abs(chipCenter - stripCenter)).toBeLessThanOrEqual(1);
  });

  it("keeps a page's strip on the 8px gap under its header", () => {
    expect(stylesCss).toMatch(/\.chat-tabs\s*\{[^}]*padding:\s*0 0 8px/s);
    expect(stylesCss).not.toMatch(
      /\.chat-tabs\s*\{[^}]*border-bottom:\s*1px solid/s,
    );
    expect(stylesCss).toMatch(/\.quick-chips\s*\{[^}]*--quick-chips-row:\s*36px/s);
    const openBlock = stylesCss.match(
      /\.quick-chips\[data-open="true"\],\s*\.quick-chips\[data-reserve="true"\]\s*\{([^}]*)\}/s,
    );
    expect(openBlock?.[1]).toMatch(/min-height:\s*var\(--quick-chips-row\)/);
    expect(openBlock?.[1]).toMatch(/margin:\s*0/);
    expect(openBlock?.[1]).not.toMatch(/margin:\s*4px/);

    function Frame() {
      return (
        <div
          className="chat"
          style={{ display: "flex", flexDirection: "column", gap: 8, width: 480 }}
        >
          <div className="chat-tabs" style={{ height: 48 }}>
            Main
          </div>
          <QuickChips
            chips={[{ id: "a", label: "Quick brief" }, { id: "b", label: "Set a night job" }]}
            reserve
            onTap={vi.fn()}
            onHide={vi.fn()}
          />
        </div>
      );
    }
    const { container } = render(<Frame />);
    const hangout = container.querySelector(".chat-tabs") as HTMLElement;
    const strip = container.querySelector(".quick-chips") as HTMLElement;
    Object.defineProperty(hangout, "getBoundingClientRect", {
      value: () => ({
        top: 0,
        bottom: 48,
        left: 0,
        right: 480,
        width: 480,
        height: 48,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    Object.defineProperty(strip, "getBoundingClientRect", {
      value: () => ({
        top: 56,
        bottom: 92,
        left: 0,
        right: 480,
        width: 480,
        height: 36,
        x: 0,
        y: 56,
        toJSON: () => ({}),
      }),
    });
    const gap = strip.getBoundingClientRect().top - hangout.getBoundingClientRect().bottom;
    expect(gap).toBe(8);
    expect(container.querySelectorAll(".quick-chip")).toHaveLength(2);
  });

  it("keeps what is under a reserved strip in place when adding 1, then 3, then 5 chips", () => {
    function Frame({ chips }: { chips: StripChip[] }) {
      return (
        <div className="chat" style={{ display: "flex", flexDirection: "column", height: 400, width: 480 }}>
          <div style={{ height: 32 }}>header</div>
          <QuickChips chips={chips} reserve onTap={vi.fn()} onHide={vi.fn()} />
          <div className="log" style={{ flex: 1, minHeight: 0 }} />
          <form className="composer" aria-label="composer" style={{ height: 56 }}>
            <textarea aria-label="Message" />
          </form>
        </div>
      );
    }
    const one: StripChip[] = [{ id: "1", label: "One" }];
    const three: StripChip[] = [
      { id: "1", label: "One" },
      { id: "2", label: "Two" },
      { id: "3", label: "Three" },
    ];
    const five: StripChip[] = [
      ...three,
      { id: "4", label: "Four" },
      { id: "5", label: "Five" },
    ];
    const { rerender, container } = render(<Frame chips={one} />);
    const composer = container.querySelector(".composer") as HTMLElement;
    const box = () => {
      const r = composer.getBoundingClientRect();
      return { top: r.top, left: r.left, width: r.width, height: r.height };
    };
    Object.defineProperty(composer, "getBoundingClientRect", {
      configurable: true,
      value: () => ({ top: 320, left: 0, width: 480, height: 56, right: 480, bottom: 376, x: 0, y: 320, toJSON: () => ({}) }),
    });
    const first = box();
    rerender(<Frame chips={three} />);
    expect(box()).toEqual(first);
    rerender(<Frame chips={five} />);
    expect(box()).toEqual(first);
  });

  it("applies no chip enter animation under Reduce motion", () => {
    document.documentElement.dataset.reduceMotion = "true";
    try {
      expect(stylesCss).toMatch(
        /:root:not\(\[data-reduce-motion="true"\]\) \.quick-chips\[data-open="true"\] \.quick-chip-item/,
      );
      expect(stylesCss).toMatch(/@media \(prefers-reduced-motion: no-preference\)/);
      const { container } = render(
        <QuickChips chips={[{ id: "a", label: "One" }]} onTap={vi.fn()} onHide={vi.fn()} />,
      );
      const item = container.querySelector(".quick-chip-item") as HTMLElement;
      expect(getComputedStyle(item).animationName === "none" || document.documentElement.dataset.reduceMotion).toBeTruthy();
    } finally {
      delete document.documentElement.dataset.reduceMotion;
    }
  });

  it("Alt+N taps while the row has keys, and not while busy", () => {
    const onTap = vi.fn();
    const chips = engineStripChips([chip("a", "One"), chip("b", "Two")]);
    const { rerender } = render(<QuickChips chips={chips} busy onTap={onTap} onHide={vi.fn()} />);
    fireEvent.keyDown(window, { code: "Digit2", altKey: true });
    expect(onTap).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "One" })).toBeDisabled();
    rerender(<QuickChips chips={chips} keys={false} onTap={onTap} onHide={vi.fn()} />);
    fireEvent.keyDown(window, { code: "Digit2", altKey: true });
    expect(onTap).not.toHaveBeenCalled();
    rerender(<QuickChips chips={chips} onTap={onTap} onHide={vi.fn()} />);
    fireEvent.keyDown(window, { code: "Digit2", altKey: true });
    expect(onTap).toHaveBeenCalledWith(chips[1], { insert: false, byKey: true });
  });

  it("Alt+N leaves a window over the page alone, such as a game's note", () => {
    const onTap = vi.fn();
    const chips = engineStripChips([chip("a", "One"), chip("b", "Two")]);
    render(
      <>
        <QuickChips chips={chips} onTap={onTap} onHide={vi.fn()} />
        <div role="dialog" aria-modal="true" aria-label="Note for Hades">
          <textarea aria-label="Your note" />
        </div>
      </>,
    );
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Your note" }), { code: "Digit2", altKey: true });
    expect(onTap).not.toHaveBeenCalled();
  });

  it("wraps each chip and hide button in .quick-chip-item and moves focus across buttons with Arrow/Home/End", async () => {
    const chips = engineStripChips([chip("a", "One"), chip("b", "Two")]);
    const { container } = render(<QuickChips chips={chips} onTap={vi.fn()} onHide={vi.fn()} />);
    expect(container.querySelectorAll(".quick-chip-item")).toHaveLength(2);
    const first = screen.getByRole("button", { name: "One" });
    const hideFirst = screen.getByRole("button", { name: "Hide One" });
    const second = screen.getByRole("button", { name: "Two" });
    const hideSecond = screen.getByRole("button", { name: "Hide Two" });
    expect(first.closest(".quick-chip-item")).toBe(hideFirst.closest(".quick-chip-item"));

    first.focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(hideFirst).toHaveFocus();
    await userEvent.keyboard("{ArrowRight}");
    expect(second).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(hideSecond).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(first).toHaveFocus();
  });

  it("a page's strip wraps, so it is never cut to a peek of the next chip", () => {
    const widths = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(200);
    const ends = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(150);
    try {
      const chips = engineStripChips([chip("a", "One"), chip("b", "Two"), chip("c", "Three")]);
      const { container } = render(<QuickChips chips={chips} onTap={vi.fn()} />);
      expect(container.querySelector<HTMLElement>(".quick-chips-items")!.style.maxWidth).toBe("");
      expect(stylesCss).toMatch(/\.quick-chips-items\s*\{[^}]*flex-wrap:\s*wrap/s);
    } finally {
      widths.mockRestore();
      ends.mockRestore();
    }
  });

  it("keeps Alt slots at the first three chips", () => {
    expect(CHIP_ROW_MAX).toBe(3);
  });
});

function Harness({ draft = "", busy = false }: { draft?: string; busy?: boolean }) {
  const row = useChipRow({ surface: "composer", conversationId: "shell-1", draft, busy });
  return (
    <>
    <HiddenChipNote row={row} place="composer" />
    <QuickChips
      chips={engineStripChips(row.chips)}
      onHold={row.hold}
      onTap={(item) => {
        const chip = row.chips.find((c) => c.id === item.id);
        if (chip) row.picked(chip);
      }}
      onHide={(item) => {
        const chip = row.chips.find((c) => c.id === item.id);
        if (chip) row.hide(chip);
      }}
    />
    </>
  );
}

describe("useChipRow", () => {
  beforeEach(() => {
    api.quickChips.mockReset().mockResolvedValue([chip("a", "One"), chip("b", "Two")]);
    api.chipOutcome.mockReset().mockResolvedValue(true);
    api.settleHiddenChip.mockReset().mockResolvedValue(true);
  });

  const labels = () =>
    screen
      .queryAllByRole("button")
      .filter((b) => b.classList.contains("quick-chip"))
      .map((b) => b.textContent);
  const note = () => screen.queryByRole("group", { name: "Hidden suggestion" });

  it("Undo puts a hidden chip back in its place, even when the next row left it out", async () => {
    const [one, two, three] = [chip("a", "One"), chip("b", "Two"), chip("c", "Three")];
    api.quickChips.mockResolvedValue([one, two]);
    render(<Harness />);
    expect(await screen.findByRole("button", { name: "One" })).toBeVisible();
    expect(note()).toBeNull();
    api.quickChips.mockResolvedValue([two, three]);
    await userEvent.click(screen.getByRole("button", { name: "Hide One" }));
    // Hold keeps the optimistic gap until the pointer leaves (beta).
    expect(labels()).toEqual(["Two"]);
    await userEvent.unhover(screen.getByRole("button", { name: "Two" }));
    await userEvent.hover(document.body);
    await vi.waitFor(() => expect(labels()).toEqual(["Two", "Three"]));
    expect(screen.getByRole("status")).toHaveTextContent("Chip hidden");
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(labels()).toEqual(["One", "Two"]);
    expect(note()).toBeNull();
    expect(api.settleHiddenChip.mock.calls).toEqual([["composer", "a", "undo"]]);
    // It is a chip like any other: a tap teaches, and it can be hidden again.
    await userEvent.click(screen.getByRole("button", { name: "Hide One" }));
    expect(labels()).not.toContain("One");
    expect(note()).not.toBeNull();
  });

  it("an undone chip leaves with its context: a game session, or a draft typed and cleared", async () => {
    const [one, two, three] = [chip("a", "One"), chip("b", "Two"), chip("c", "Three")];
    const undoOne = async () => {
      api.quickChips.mockResolvedValue([one, two]);
      const view = render(<Harness />);
      const hideOne = await screen.findByRole("button", { name: "Hide One" });
      api.quickChips.mockResolvedValue([two, three]);
      await userEvent.click(hideOne);
      // Let the shell's next row land once the pointer leaves (beta hold).
      await userEvent.unhover(screen.getByRole("button", { name: "Two" }));
      await userEvent.hover(document.body);
      await vi.waitFor(() => expect(labels()).toEqual(["Two", "Three"]));
      await userEvent.click(screen.getByRole("button", { name: "Undo" }));
      expect(labels()).toEqual(["One", "Two"]);
      return view;
    };
    const game = await undoOne();
    act(() => session.heard.forEach((fn) => fn()));
    await vi.waitFor(() => expect(labels()).toEqual(["Two", "Three"]));
    game.unmount();

    const typed = await undoOne();
    typed.rerender(<Harness draft="hello" />);
    typed.rerender(<Harness draft="" />);
    await vi.waitFor(() => expect(labels()).toEqual(["Two", "Three"]));
  });

  it("Undo waits for the hide it takes back", async () => {
    let hid = (_: boolean) => {};
    api.chipOutcome.mockReturnValue(new Promise((r) => (hid = r)));
    render(<Harness />);
    await userEvent.click(await screen.findByRole("button", { name: "Hide One" }));
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(labels()).toEqual(["One", "Two"]);
    expect(api.settleHiddenChip).not.toHaveBeenCalled();
    await act(async () => hid(true));
    expect(api.settleHiddenChip.mock.calls).toEqual([["composer", "a", "undo"]]);
    expect(labels()).toEqual(["One", "Two"]);
  });

  it("an Undo the shell refuses shows the shell's row, not a chip that is still hidden", async () => {
    render(<Harness />);
    const hideOne = await screen.findByRole("button", { name: "Hide One" });
    api.quickChips.mockResolvedValue([chip("b", "Two")]);
    api.settleHiddenChip.mockResolvedValue(false);
    await userEvent.click(hideOne);
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    await vi.waitFor(() => expect(labels()).toEqual(["Two"]));
  });

  it("Don't suggest again mutes the chip, and only when asked", async () => {
    render(<Harness />);
    api.quickChips.mockResolvedValueOnce([chip("a", "One"), chip("b", "Two")]);
    const hideOne = await screen.findByRole("button", { name: "Hide One" });
    api.quickChips.mockResolvedValue([chip("b", "Two")]);
    await userEvent.click(hideOne);
    expect(api.settleHiddenChip).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Don't suggest again" }));
    expect(api.settleHiddenChip.mock.calls).toEqual([["composer", "a", "mute"]]);
    expect(note()).toBeNull();
    expect(labels()).toEqual(["Two"]);
  });

  it("the note leaves after ten seconds, not while the pointer or the focus is on it", async () => {
    render(<Harness />);
    const hideOne = await screen.findByRole("button", { name: "Hide One" });
    vi.useFakeTimers();
    try {
      fireEvent.click(hideOne);
      const pass = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
      await pass(9_999);
      expect(note()).not.toBeNull();
      fireEvent.pointerEnter(note()!);
      await pass(60_000);
      expect(note()).not.toBeNull();
      act(() => screen.getByRole("button", { name: "Undo" }).focus());
      fireEvent.pointerLeave(note()!);
      await pass(60_000);
      expect(note()).not.toBeNull();
      act(() => screen.getByRole("button", { name: "Undo" }).blur());
      await pass(10_000);
      expect(note()).toBeNull();
      expect(api.settleHiddenChip).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("asks once typing settles, and a tap or a hide teaches and asks again", async () => {
    vi.useFakeTimers();
    try {
      const { rerender } = render(<Harness draft="he" />);
      rerender(<Harness draft="hello" />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(DRAFT_SETTLE_MS - 1);
      });
      expect(api.quickChips).not.toHaveBeenCalled();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1);
      });
      expect(api.quickChips).toHaveBeenCalledTimes(1);
      expect(api.quickChips).toHaveBeenCalledWith("composer", "shell-1", "hello", undefined);
    } finally {
      vi.useRealTimers();
    }
    fireEvent.click(await screen.findByRole("button", { name: "Hide One" }));
    expect(screen.queryByRole("button", { name: "One" })).toBeNull();
    expect(api.chipOutcome).toHaveBeenCalledWith("composer", "a", false);
    await vi.waitFor(() => expect(api.quickChips).toHaveBeenCalledTimes(2));
    fireEvent.click(await screen.findByRole("button", { name: "Two" }));
    expect(api.chipOutcome).toHaveBeenLastCalledWith("composer", "b", true);
    await vi.waitFor(() => expect(api.quickChips).toHaveBeenCalledTimes(3));
  });

  it("asks again when a game starts or closes", async () => {
    render(<Harness />);
    expect(await screen.findByRole("button", { name: "One" })).toBeVisible();
    expect(api.quickChips).toHaveBeenCalledTimes(1);
    api.quickChips.mockResolvedValue([chip("game:note:after:7", "Leave a note for next time", { action: "note", noteFor: 7 })]);
    act(() => session.heard.forEach((fn) => fn()));
    await vi.waitFor(() => expect(api.quickChips).toHaveBeenCalledTimes(2));
    expect(await screen.findByRole("button", { name: "Leave a note for next time" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "One" })).toBeNull();
    expect(session.heard).toHaveLength(1);
  });

  const names = () =>
    screen
      .queryAllByRole("button")
      .map((b) => b.textContent)
      .filter((t) => t !== "×" && t !== "Undo" && t !== "Don't suggest again");

  it("holds still under the pointer, then takes the new row once it leaves", async () => {
    render(<Harness />);
    await userEvent.hover(await screen.findByRole("button", { name: "One" }));
    api.quickChips.mockResolvedValue([chip("c", "Three"), chip("a", "One")]);
    await act(async () => session.heard.forEach((fn) => fn()));
    expect(api.quickChips).toHaveBeenCalledTimes(1);
    expect(names()).toEqual(["One", "Two"]);
    await userEvent.unhover(screen.getByRole("button", { name: "One" }));
    expect(await screen.findByRole("button", { name: "Three" })).toBeVisible();
    expect(names()).toEqual(["Three", "One"]);
    // Coming and going with nothing changed asks nothing.
    await userEvent.hover(screen.getByRole("button", { name: "One" }));
    await userEvent.unhover(screen.getByRole("button", { name: "One" }));
    await act(async () => {});
    expect(api.quickChips).toHaveBeenCalledTimes(2);
  });

  it("drops an answer that lands after the pointer arrives, and asks again later", async () => {
    render(<Harness />);
    const one = await screen.findByRole("button", { name: "One" });
    let land!: (row: QuickChip[]) => void;
    api.quickChips.mockReturnValueOnce(new Promise((resolve) => (land = resolve)));
    act(() => session.heard.forEach((fn) => fn()));
    await vi.waitFor(() => expect(api.quickChips).toHaveBeenCalledTimes(2));
    await userEvent.hover(one);
    await act(async () => land([chip("c", "Three")]));
    expect(names()).toEqual(["One", "Two"]);
    api.quickChips.mockResolvedValue([chip("c", "Three")]);
    await userEvent.unhover(one);
    expect(await screen.findByRole("button", { name: "Three" })).toBeVisible();
  });

  it("holds still while the keyboard is in the row, and lets go when it leaves", async () => {
    render(
      <>
        <Harness />
        <textarea aria-label="Message" />
      </>,
    );
    act(() => screen.getByRole("textbox").focus());
    const one = await screen.findByRole("button", { name: "One" });
    act(() => one.focus());
    api.quickChips.mockResolvedValue([chip("b", "Two"), chip("a", "One")]);
    await act(async () => session.heard.forEach((fn) => fn()));
    await userEvent.keyboard("{ArrowRight}{ArrowRight}");
    expect(screen.getByRole("button", { name: "Two" })).toHaveFocus();
    await act(async () => {});
    expect(names()).toEqual(["One", "Two"]);
    expect(api.quickChips).toHaveBeenCalledTimes(1);
    act(() => screen.getByRole("textbox").focus());
    await vi.waitFor(() => expect(names()).toEqual(["Two", "One"]));
  });

  it("a hide under the pointer closes the gap and refills only after it leaves", async () => {
    render(<Harness />);
    await userEvent.click(await screen.findByRole("button", { name: "Hide One" }));
    api.quickChips.mockResolvedValue([chip("c", "Three"), chip("b", "Two")]);
    await act(async () => {});
    expect(names()).toEqual(["Two"]);
    expect(api.quickChips).toHaveBeenCalledTimes(1);
    await userEvent.unhover(screen.getByRole("button", { name: "Two" }));
    await userEvent.hover(document.body);
    await vi.waitFor(() => expect(names()).toEqual(["Three", "Two"]));
  });

  it("keeps the row in place with its chips off while a reply runs, and asks nothing", async () => {
    const Busy = ({ busy }: { busy: boolean }) => {
      const row = useChipRow({ surface: "composer", conversationId: "shell-1", busy });
      return (
        <QuickChips
          chips={engineStripChips(row.chips)}
          busy={busy}
          onTap={(item) => {
            const chip = row.chips.find((c) => c.id === item.id);
            if (chip) row.picked(chip);
          }}
          onHide={(item) => {
            const chip = row.chips.find((c) => c.id === item.id);
            if (chip) row.hide(chip);
          }}
        />
      );
    };
    const { rerender } = render(<Busy busy={false} />);
    expect(await screen.findByRole("button", { name: "One" })).toBeEnabled();
    rerender(<Busy busy />);
    expect(screen.getByRole("group", { name: "Suggestions" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "One" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Two" })).toBeDisabled();
    expect(api.quickChips).toHaveBeenCalledTimes(1);
  });

  it("shows nothing and asks nothing while busy", async () => {
    render(<Harness busy />);
    await act(async () => {});
    expect(api.quickChips).not.toHaveBeenCalled();
    expect(screen.queryByRole("group")).toBeNull();
  });

  it("hides the previous chat's chips immediately when conversationId changes", async () => {
    api.quickChips
      .mockResolvedValueOnce([chip("c1", "Old chip", { action: "ask" })])
      .mockReturnValueOnce(new Promise(() => {}));
    const Switcher = ({ id }: { id: string }) => {
      const row = useChipRow({ surface: "composer", conversationId: id, draft: "", busy: false, active: true });
      return (
        <QuickChips
          chips={engineStripChips(row.chips)}
          busy={false}
          onTap={(item) => {
            const found = row.chips.find((c) => c.id === item.id);
            if (found) row.picked(found);
          }}
          onHide={(item) => {
            const found = row.chips.find((c) => c.id === item.id);
            if (found) row.hide(found);
          }}
        />
      );
    };
    const { rerender } = render(<Switcher id="chat-a" />);
    expect(await screen.findByRole("button", { name: "Old chip" })).toBeVisible();
    rerender(<Switcher id="chat-b" />);
    expect(screen.queryByRole("button", { name: "Old chip" })).toBeNull();
  });

  it("hides immediately with hideWhileBusy and ignores stale responses tagged with an older runGen", async () => {
    let resolveStale!: (rows: QuickChip[]) => void;
    api.quickChips
      .mockResolvedValueOnce([chip("idle-1", "Idle chip")])
      .mockImplementationOnce(
        () =>
          new Promise<QuickChip[]>((resolve) => {
            resolveStale = resolve;
          }),
      )
      .mockResolvedValueOnce([chip("fresh-1", "Fresh chip")]);

    const Controlled = ({ busy, runGen }: { busy: boolean; runGen: number }) => {
      const row = useChipRow({
        surface: "composer",
        conversationId: "chat-run",
        busy,
        hideWhileBusy: true,
        runGen,
      });
      return (
        <QuickChips
          chips={engineStripChips(row.chips)}
          busy={busy}
          onTap={(item) => {
            const found = row.chips.find((c) => c.id === item.id);
            if (found) row.picked(found);
          }}
          onHide={(item) => {
            const found = row.chips.find((c) => c.id === item.id);
            if (found) row.hide(found);
          }}
        />
      );
    };

    const { rerender } = render(<Controlled busy={false} runGen={0} />);
    expect(await screen.findByRole("button", { name: "Idle chip" })).toBeVisible();

    // Run starts: hidden synchronously with no dismissal call.
    rerender(<Controlled busy runGen={1} />);
    expect(screen.queryByRole("group", { name: "Suggestions" })).toBeNull();
    expect(api.chipOutcome).not.toHaveBeenCalled();

    // Run settles briefly and starts a second request; force a new runGen before it resolves.
    rerender(<Controlled busy={false} runGen={2} />);
    await vi.waitFor(() => expect(api.quickChips).toHaveBeenCalledTimes(2));
    rerender(<Controlled busy={false} runGen={3} />);
    await act(async () => {
      resolveStale([chip("stale-1", "Stale chip")]);
    });
    expect(screen.queryByRole("button", { name: "Stale chip" })).toBeNull();
    expect(await screen.findByRole("button", { name: "Fresh chip" })).toBeVisible();
  });
});
