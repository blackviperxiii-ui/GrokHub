import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Capabilities } from "./api";
import { Rail } from "./Rail";

const DESKTOP: Capabilities = {
  desktopControl: true,
  pulse: true,
  localAi: true,
  tray: true,
  webAccess: true,
  plugins: true,
  library: true,
  autoSetup: true,
  code: true,
  mods: true,
};

// Model both breakpoints independently, including a live resize.
function mockRailWidth(initialWidth: number) {
  let width = initialWidth;
  const queries = new Map<string, Set<() => void>>();
  vi.stubGlobal("matchMedia", vi.fn((query: string) => {
    const listeners = queries.get(query) ?? new Set<() => void>();
    queries.set(query, listeners);
    return {
      media: query,
      get matches() {
        return width <= Number(query.match(/max-width: (\d+)px/)?.[1]);
      },
      addEventListener: (_: string, cb: () => void) => listeners.add(cb),
      removeEventListener: (_: string, cb: () => void) => listeners.delete(cb),
    };
  }));
  return (next: number) => {
    const previous = width;
    width = next;
    for (const [query, listeners] of queries) {
      const max = Number(query.match(/max-width: (\d+)px/)?.[1]);
      if ((previous <= max) !== (width <= max)) {
        for (const listener of listeners) listener();
      }
    }
  };
}

afterEach(() => vi.unstubAllGlobals());

describe("Rail", () => {
  it("defaults to Core and You, with More revealing the rest", async () => {
    const onOpen = vi.fn();
    render(
      <Rail
        caps={DESKTOP}
        view="chat"
        pinned={[]}
        collapsed={[]}
        onOpen={onOpen}
        onPin={() => {}}
        onToggleSection={() => {}}
      />,
    );
    const nav = screen.getByRole("navigation", { name: "Views" });
    expect(nav).not.toHaveAttribute("data-rail-mode");
    expect(screen.queryByRole("button", { name: "Simple" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Advanced" })).not.toBeInTheDocument();
    for (const group of ["Core", "You"]) {
      expect(screen.getByRole("button", { name: group })).toHaveAttribute("aria-expanded", "true");
    }
    expect(screen.queryByRole("button", { name: "Work" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Make" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "PC" })).not.toBeInTheDocument();
    for (const page of ["Home", "Chat", "Code", "Library", "Personal", "Pulse", "Journal", "History", "Settings"]) {
      expect(screen.getByRole("button", { name: page })).toBeInTheDocument();
    }
    expect(screen.queryByRole("button", { name: "Workboard" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Skills" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Devices" })).not.toBeInTheDocument();

    const more = screen.getByRole("button", { name: "More" });
    expect(more).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(more);
    expect(more).toHaveAttribute("aria-expanded", "true");
    for (const group of ["Work", "Make", "PC"]) {
      expect(screen.getByRole("button", { name: group })).toHaveAttribute("aria-expanded", "true");
    }
    await userEvent.click(screen.getByRole("button", { name: "Automations" }));
    await userEvent.click(screen.getByRole("button", { name: "Skills" }));
    await userEvent.click(screen.getByRole("button", { name: "Workboard" }));
    await userEvent.click(screen.getByRole("button", { name: "Mods" }));
    expect(onOpen.mock.calls.map((c) => c[0])).toEqual(["automations", "skills", "workboard", "mods"]);
  });

  it("keeps a temporary slot when the open page is behind More", () => {
    render(
      <Rail
        caps={DESKTOP}
        view="devices"
        pinned={[]}
        collapsed={[]}
        onOpen={() => {}}
        onPin={() => {}}
        onToggleSection={() => {}}
      />,
    );
    expect(screen.getByRole("button", { name: "More" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "PC" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Devices" })).toHaveAttribute("aria-current", "page");
  });

  it("collapses a section and keeps arrow keys on the remaining buttons", async () => {
    mockRailWidth(900);
    const onToggle = vi.fn();
    render(
      <Rail
        caps={DESKTOP}
        view="chat"
        pinned={[]}
        collapsed={["you"]}
        onOpen={() => {}}
        onPin={() => {}}
        onToggleSection={onToggle}
      />,
    );
    expect(screen.queryByRole("button", { name: "Pulse" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "More" }));
    const work = screen.getByRole("button", { name: "Work" });
    expect(work).toHaveAttribute("aria-expanded", "true");
    await userEvent.click(work);
    expect(onToggle).toHaveBeenCalledWith("work");
    const chat = screen.getByRole("button", { name: "Chat" });
    chat.focus();
    await userEvent.keyboard("{ArrowDown}");
    expect(document.activeElement).not.toBe(chat);
    expect(document.activeElement?.tagName).toBe("BUTTON");
    expect(work).toHaveAttribute("aria-label", "Work");
    expect(work).not.toHaveAttribute("title");
    // Clear the page button tip left by arrow focus before asserting Work's tip.
    await act(async () => {
      (document.activeElement as HTMLElement | null)?.blur();
    });
    await waitFor(() => expect(screen.queryByRole("tooltip")).not.toBeInTheDocument());
    await act(async () => {
      work.focus();
    });
    const tip = await screen.findByRole("tooltip");
    expect(tip).toHaveTextContent("Work");
    expect(work).toHaveAttribute("aria-describedby", tip.id);
    expect(screen.getByRole("button", { name: "Home" })).toHaveAttribute("data-mobile-nav", "true");
    expect(screen.getByRole("button", { name: "Settings" })).toHaveAttribute("data-mobile-nav", "true");
    expect(screen.getByRole("button", { name: "Devices" })).not.toHaveAttribute("data-mobile-nav");
  });

  it.each([981, 980, 600])("shows only needed tooltips at %ipx", async (width) => {
    mockRailWidth(width);
    render(
      <Rail
        caps={DESKTOP}
        view="chat"
        pinned={[]}
        collapsed={[]}
        onOpen={() => {}}
        onPin={() => {}}
        onToggleSection={() => {}}
        profile={{ name: "", shownName: "You", initial: "Y", picture: null }}
        onProfile={() => {}}
      />,
    );
    for (const label of ["Chat", "Core", "More", "Settings", "You, Account settings"]) {
      const trigger = screen.getByRole("button", { name: label });
      const enabled = width <= 980 || label === "You, Account settings";
      fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
      if (enabled) {
        const tip = await screen.findByRole("tooltip");
        expect(trigger).toHaveAttribute("aria-describedby", tip.id);
      } else {
        expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
        expect(trigger).not.toHaveAttribute("aria-describedby");
      }
      fireEvent.pointerLeave(trigger, { pointerType: "mouse" });
      await act(async () => trigger.focus());
      if (enabled) {
        expect(await screen.findByRole("tooltip")).toBeInTheDocument();
      } else {
        expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      }
      await act(async () => trigger.blur());
    }
  });

  it("dismisses a compact tooltip when labels become visible without losing focus", async () => {
    const resize = mockRailWidth(980);
    render(
      <Rail
        caps={DESKTOP}
        view="chat"
        pinned={[]}
        collapsed={[]}
        onOpen={() => {}}
        onPin={() => {}}
        onToggleSection={() => {}}
      />,
    );
    const chat = screen.getByRole("button", { name: "Chat" });
    await act(async () => chat.focus());
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Chat");
    await act(async () => resize(981));
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    expect(chat).not.toHaveAttribute("aria-describedby");
    expect(chat).toHaveFocus();
    await act(async () => resize(980));
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    fireEvent.pointerEnter(chat, { pointerType: "mouse" });
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Chat");
  });

  it("right-clicking any pinnable rail view including Chat pins and unpins uniformly without Shift", async () => {
    const onPin = vi.fn();
    const { rerender } = render(
      <Rail
        caps={DESKTOP}
        view="chat"
        pinned={[]}
        collapsed={[]}
        onOpen={() => {}}
        onPin={onPin}
        onToggleSection={() => {}}
      />,
    );
    await userEvent.pointer({ keys: "[MouseRight]", target: screen.getByRole("button", { name: "Chat" }) });
    expect(onPin).toHaveBeenCalledWith("chat", true);

    rerender(
      <Rail
        caps={{ ...DESKTOP, remote: true }}
        view="chat"
        pinned={["chat"]}
        collapsed={[]}
        onOpen={() => {}}
        onPin={onPin}
        onToggleSection={() => {}}
      />,
    );
    await userEvent.pointer({ keys: "[MouseRight]", target: screen.getByRole("button", { name: "Chat" }) });
    expect(onPin).toHaveBeenCalledWith("chat", false);

    await userEvent.pointer({ keys: "[MouseRight]", target: screen.getByRole("button", { name: "Settings" }) });
    expect(onPin).toHaveBeenCalledTimes(2);
  });

  it("closes More overflow when crossing the phone-rail breakpoint", async () => {
    const listeners = new Set<() => void>();
    let matches = false;
    const prev = window.matchMedia;
    window.matchMedia = vi.fn(() => ({
      get matches() {
        return matches;
      },
      media: "(max-width: 600px)",
      onchange: null,
      addEventListener: (_: string, cb: () => void) => listeners.add(cb),
      removeEventListener: (_: string, cb: () => void) => listeners.delete(cb),
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => true,
    })) as unknown as typeof window.matchMedia;
    try {
      render(
        <Rail
          caps={DESKTOP}
          view="chat"
          pinned={[]}
          collapsed={[]}
          onOpen={() => {}}
          onPin={() => {}}
          onToggleSection={() => {}}
        />,
      );
      const more = screen.getByRole("button", { name: "More" });
      await userEvent.click(more);
      expect(more).toHaveAttribute("aria-expanded", "true");

      await act(async () => {
        matches = true;
        for (const cb of listeners) cb();
      });
      expect(screen.getByRole("button", { name: "More" })).toHaveAttribute("aria-expanded", "false");
    } finally {
      window.matchMedia = prev;
    }
  });
});
