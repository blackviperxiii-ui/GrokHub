import "@testing-library/jest-dom/vitest";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Capabilities, FixView } from "./api";
import type { AutoReply } from "./autoSetupApi";
import type { OnboardAct, OnboardReply } from "./onboardApi";

const FIX: FixView = {
  title: "GPU ran hot",
  verdict: null,
  options: [{ kind: "ask", title: "Ask about it", why: "Talk it through.", steps: [] }],
  compare: [],
};
vi.mock("./api", () => ({
  pulseFix: () => Promise.resolve(FIX),
  getAiModels: () => Promise.reject(new Error("no AI models here")),
}));
vi.mock("./autoSetupApi", () => ({ autoSetup: () => Promise.resolve(null), TEXT_STEPS: [100, 115, 130, 150] }));
vi.mock("./onboardApi", async (orig) => {
  const real = await orig<typeof import("./onboardApi")>();
  const reply: OnboardReply = {
    pending: true,
    stage: "pending",
    step: "welcome",
    answers: real.EMPTY_ANSWERS,
    drafts: null,
    amr: false,
    openclaw: false,
    importSources: [],
    saved: null,
    note: null,
  };
  return {
    ...real,
    onboard: (act: OnboardAct) => Promise.resolve({ ...reply, pending: act.act !== "skip" }),
  };
});

import { FirstRun } from "./AutoSetup";
import { ClearChatDialog } from "./ClearChat";
import { DeleteMessageDialog } from "./DeleteMessage";
import { Lightbox } from "./FeedCard";
import { OnboardStage } from "./GetToKnowYou";
import { Palette } from "./Palette";
import { FixWindow } from "./PulseFix";
import { Shortcuts } from "./Shortcuts";
import { modalTabStops, useModalFocus } from "./ui";

const CAPS: Capabilities = {
  desktopControl: false,
  pulse: false,
  localAi: false,
  tray: false,
  webAccess: false,
  plugins: false,
  library: false,
  autoSetup: false,
};
const WELCOME: AutoReply = {
  firstRun: true,
  textSize: 100,
  reduceMotion: false,
  chatObjectives: false,
  theme: "system",
  question: null,
  summary: false,
  made: [],
  offered: [],
  note: null,
  rows: [],
  said: null,
};

/** App chrome with a button that opens the window; the window portals beside it. */
function Host({ dialog }: { dialog: (close: () => void) => ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <div data-app-root>
        <button type="button">before</button>
        <button type="button" onClick={() => setOpen(true)}>
          opener
        </button>
        <button type="button">behind</button>
      </div>
      {open && dialog(() => setOpen(false))}
    </>
  );
}

function FixtureModal({
  onClose,
  children,
}: {
  onClose: () => void;
  children?: ReactNode;
}) {
  const box = useRef<HTMLDivElement>(null);
  useModalFocus(box, true, undefined, onClose);
  useEffect(() => {
    box.current?.querySelector<HTMLElement>("button, summary, [contenteditable], audio")?.focus();
  }, []);
  return (
    <div ref={box} role="dialog" aria-modal="true" aria-label="Fixture">
      {children}
      <button type="button" onClick={onClose}>
        Close
      </button>
    </div>
  );
}

/** Each window, with the names of its first and last control. */
const WINDOWS: [string, (close: () => void) => ReactNode, string, string][] = [
  ["Clear chat", (c) => <ClearChatDialog onConfirm={c} onClose={c} />, "Clear chat", "Keep"],
  ["Delete message", (c) => <DeleteMessageDialog reply={false} onConfirm={c} onClose={c} />, "Delete", "Keep"],
  ["Image", (c) => <Lightbox src="data:image/png;base64,AA==" name="a.png" onClose={c} />, "Download", "Close"],
  ["PC health options", (c) => <FixWindow id="gpu-hot" label="GPU ran hot" onAsk={() => {}} onClose={c} />, "Close", "Ask"],
  ["Command palette", (c) => <Palette caps={CAPS} onPick={() => {}} onClose={c} />, "Search pages and commands", "Close"],
  ["Keyboard shortcuts", (c) => <Shortcuts keys={[{ keys: "Ctrl+K", action: "Command palette" }]} onClose={c} />, "Close", "Close"],
  ["First run", (c) => (
      <FirstRun
        reply={WELCOME}
        act={async (a) => {
          if (a.act === "finish") c();
          return true;
        }}
        onClose={c}
      />
    ), "Make things bigger", "Get started"],
  ["Get to know you", () => <OnboardStage after />, "Skip for now", "Start"],
];

describe("a window over the page", () => {
  it.each(WINDOWS)("%s keeps Tab inside, closes on Escape and gives focus back", async (_name, dialog, first, last) => {
    render(<Host dialog={dialog} />);
    const opener = screen.getByRole("button", { name: "opener" });
    await userEvent.click(opener);
    const box = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[aria-modal="true"]');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    await screen.findAllByRole(first === "Search pages and commands" ? "combobox" : first === "Download" ? "link" : "button", { name: first });
    await screen.findAllByRole("button", { name: last });

    for (let i = 0; i < 6; i++) {
      await userEvent.tab();
      expect(box).toContainElement(document.activeElement as HTMLElement);
    }
    for (let i = 0; i < 6; i++) {
      await userEvent.tab({ shift: true });
      expect(box).toContainElement(document.activeElement as HTMLElement);
    }

    const controls = box.querySelectorAll<HTMLElement>("a[href], button, input");
    const firstControl = controls[0];
    const lastControl = controls[controls.length - 1];
    expect(firstControl).toHaveAccessibleName(first);
    expect(lastControl).toHaveAccessibleName(last);
    lastControl.focus();
    await userEvent.tab();
    expect(firstControl).toHaveFocus();
    await userEvent.tab({ shift: true });
    expect(lastControl).toHaveFocus();

    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(document.querySelector('[aria-modal="true"]')).toBeNull());
    expect(opener).toHaveFocus();
  });

  it("the window opened last holds the keyboard when two are open", async () => {
    const stay = () => {};
    function Two() {
      const [palette, setPalette] = useState(false);
      return (
        <>
          <ClearChatDialog onConfirm={() => setPalette(true)} onClose={stay} />
          {palette && <Palette caps={CAPS} onPick={() => {}} onClose={() => setPalette(false)} />}
        </>
      );
    }
    render(<Two />);
    await userEvent.click(screen.getByRole("button", { name: "Clear chat" }));
    const palette = screen.getByRole("dialog", { name: "Command palette" });
    const search = screen.getByRole("combobox", { name: "Search pages and commands" });
    expect(search).toHaveFocus();
    await userEvent.tab();
    expect(palette).toContainElement(document.activeElement as HTMLElement);
    expect(document.activeElement).toHaveAccessibleName("Close");
    await userEvent.tab();
    expect(search).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Command palette" })).toBeNull();
    expect(screen.getByRole("button", { name: "Clear chat" })).toHaveFocus();
    await userEvent.tab();
    expect(screen.getByRole("button", { name: "Keep" })).toHaveFocus();
  });

  it("a window in a hidden part of the app leaves Tab to the page that is shown", async () => {
    const stay = () => {};
    render(
      <>
        <div hidden>
          <DeleteMessageDialog reply={false} onConfirm={stay} onClose={stay} />
        </div>
        <button type="button">one</button>
        <button type="button">two</button>
      </>,
    );
    const one = screen.getByRole("button", { name: "one" });
    const two = screen.getByRole("button", { name: "two" });
    one.focus();
    await userEvent.tab();
    expect(two).toHaveFocus();
    await userEvent.tab({ shift: true });
    expect(one).toHaveFocus();
  });

  it("a shown window holds the keyboard when a hidden one opened after it", async () => {
    const stay = () => {};
    render(
      <>
        <button type="button">behind</button>
        <ClearChatDialog onConfirm={stay} onClose={stay} />
        <div hidden>
          <DeleteMessageDialog reply={false} onConfirm={stay} onClose={stay} />
        </div>
      </>,
    );
    const first = screen.getByRole("button", { name: "Clear chat" });
    const last = screen.getByRole("button", { name: "Keep" });
    last.focus();
    await userEvent.tab();
    expect(first).toHaveFocus();
    await userEvent.tab({ shift: true });
    expect(last).toHaveFocus();
  });

  it("closing gives focus back without scrolling the page to the opener", async () => {
    render(<Host dialog={(c) => <Shortcuts keys={[{ keys: "Ctrl+K", action: "Command palette" }]} onClose={c} />} />);
    const opener = screen.getByRole("button", { name: "opener" });
    await userEvent.click(opener);
    await waitFor(() => expect(document.querySelector('[aria-modal="true"]')).not.toBeNull());
    const focus = vi.spyOn(opener, "focus");
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(document.querySelector('[aria-modal="true"]')).toBeNull());
    expect(focus.mock.calls).toEqual([[{ preventScroll: true }]]);
    expect(opener).toHaveFocus();
  });

  it("marks the app root inert so controls outside the window are not reachable", async () => {
    render(<Host dialog={(c) => <ClearChatDialog onConfirm={c} onClose={c} />} />);
    const opener = screen.getByRole("button", { name: "opener" });
    const behind = screen.getByRole("button", { name: "behind" });
    await userEvent.click(opener);
    const root = document.querySelector<HTMLElement>("[data-app-root]");
    await waitFor(() => expect(root).toHaveAttribute("inert"));
    expect(behind.closest("[inert]")).toBe(root);
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(root).not.toHaveAttribute("inert"));
    expect(opener).toHaveFocus();
  });

  it("nested windows: only the top one is interactive; closing restores inert on the app root alone", async () => {
    function Nested() {
      const [clearOpen, setClearOpen] = useState(true);
      const [palette, setPalette] = useState(false);
      return (
        <>
          <div data-app-root>
            <button type="button">behind</button>
          </div>
          {clearOpen && (
            <ClearChatDialog onConfirm={() => setPalette(true)} onClose={() => setClearOpen(false)} />
          )}
          {palette && <Palette caps={CAPS} onPick={() => {}} onClose={() => setPalette(false)} />}
        </>
      );
    }
    render(<Nested />);
    const root = document.querySelector<HTMLElement>("[data-app-root]");
    const clear = await screen.findByRole("alertdialog", { name: "Clear this chat?" });
    await waitFor(() => expect(root).toHaveAttribute("inert"));
    await userEvent.click(screen.getByRole("button", { name: "Clear chat" }));
    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    await waitFor(() => expect(clear).toHaveAttribute("inert"));
    expect(root).toHaveAttribute("inert");
    expect(palette).not.toHaveAttribute("inert");
    for (let i = 0; i < 4; i++) {
      await userEvent.tab();
      expect(palette).toContainElement(document.activeElement as HTMLElement);
    }
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Command palette" })).toBeNull());
    expect(screen.getByRole("alertdialog", { name: "Clear this chat?" })).not.toHaveAttribute("inert");
    expect(root).toHaveAttribute("inert");
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(document.querySelector('[aria-modal="true"]')).toBeNull());
    expect(root).not.toHaveAttribute("inert");
  });

  it("Tabs through summary, audio[controls], and contenteditable in that order", async () => {
    render(
      <Host
        dialog={(c) => (
          <FixtureModal onClose={c}>
            <details>
              <summary>More</summary>
              <p>hidden</p>
            </details>
            <audio controls tabIndex={0} src="data:audio/wav;base64,AA==" />
            <div contentEditable="true" tabIndex={0} suppressContentEditableWarning>
              note
            </div>
          </FixtureModal>
        )}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "opener" }));
    const box = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[aria-label="Fixture"]');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    const stops = modalTabStops(box);
    expect(stops.map((s) => s.tagName.toLowerCase())).toEqual(["summary", "audio", "div", "button"]);
    expect(stops[2]).toHaveAttribute("contenteditable", "true");
    stops[0].focus();
    expect(stops[0]).toHaveFocus();
    await userEvent.tab();
    expect(stops[1]).toHaveFocus();
    await userEvent.tab();
    expect(stops[2]).toHaveFocus();
  });

  it("Lightbox Escape uses one shared modal keydown listener", async () => {
    const docKeys: EventListener[] = [];
    const winKeys: EventListener[] = [];
    const docAdd = document.addEventListener.bind(document);
    const winAdd = window.addEventListener.bind(window);
    vi.spyOn(document, "addEventListener").mockImplementation((type, fn, opts) => {
      if (type === "keydown") docKeys.push(fn as EventListener);
      return docAdd(type, fn as EventListener, opts);
    });
    vi.spyOn(window, "addEventListener").mockImplementation((type, fn, opts) => {
      if (type === "keydown") winKeys.push(fn as EventListener);
      return winAdd(type, fn as EventListener, opts);
    });
    render(<Host dialog={(c) => <Lightbox src="data:image/png;base64,AA==" name="a.png" onClose={c} />} />);
    await userEvent.click(screen.getByRole("button", { name: "opener" }));
    await waitFor(() => expect(document.querySelector('[aria-modal="true"]')).not.toBeNull());
    expect(winKeys).toHaveLength(0);
    expect(docKeys).toHaveLength(1);
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(document.querySelector('[aria-modal="true"]')).toBeNull());
    expect(screen.getByRole("button", { name: "opener" })).toHaveFocus();
  });
});

afterEach(() => {
  document.querySelectorAll("[data-app-root][inert]").forEach((el) => el.removeAttribute("inert"));
});
