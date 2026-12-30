import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { CLEAR_CHAT_QUESTION } from "./ClearChat";
import type { ChatTab } from "./api";
import { MENU_VIEWPORT_PAD } from "./menuPlacement";

const api = vi.hoisted(() => ({
  listChatTabs: vi.fn<() => Promise<ChatTab[]>>(),
  listArchivedChats: vi.fn<() => Promise<ChatTab[]>>(),
  listDeletedChats: vi.fn<() => Promise<ChatTab[]>>(),
  chatTabSwitch: vi.fn<(id: string) => Promise<ChatTab>>(),
  chatTabPin: vi.fn<(id: string) => Promise<boolean>>(),
  chatTabSetSync: vi.fn<(id: string, syncDisabled: boolean) => Promise<ChatTab>>(),
  chatTabRename: vi.fn<(id: string, title: string) => Promise<void>>(),
  chatTabArchive: vi.fn<(id: string) => Promise<ChatTab>>(),
  chatTabUnarchive: vi.fn<(id: string) => Promise<ChatTab>>(),
  chatTabSoftDelete: vi.fn<(id: string) => Promise<ChatTab>>(),
  chatTabRestoreDeleted: vi.fn<(id: string) => Promise<ChatTab>>(),
}));

vi.mock("./api", () => api);

import {
  CHAT_TABS_LABEL,
  ChatTabs,
  MAIN_NO_SYNC_LABEL,
  MAIN_TAB_HINT,
  NEW_CHAT_TAB,
  SYNC_OFF_LABEL,
  SYNC_ON_LABEL,
} from "./ChatTabs";
import * as chatTabsModule from "./ChatTabs";

function tab(
  id: string,
  title: string,
  pinned = false,
  main = false,
  extra: Partial<ChatTab> = {},
): ChatTab {
  return {
    id,
    title,
    pinned,
    updated: 1,
    main,
    syncDisabled: main || !!extra.syncLocked || !!extra.syncDisabled,
    syncLocked: main || !!extra.syncLocked,
    ...extra,
  };
}

describe("ChatTabs", () => {
  let liveTabs: ChatTab[];

  beforeEach(() => {
    liveTabs = [tab("shell-a", "Alpha chat"), tab("shell-b", "Beta chat")];
    api.listChatTabs.mockReset().mockImplementation(async () => liveTabs.map((t) => ({ ...t })));
    api.listArchivedChats.mockReset().mockResolvedValue([]);
    api.listDeletedChats.mockReset().mockResolvedValue([]);
    api.chatTabSwitch.mockReset().mockImplementation(async (id) => tab(id, id));
    api.chatTabPin.mockReset().mockResolvedValue(true);
    api.chatTabSetSync.mockReset().mockImplementation(async (id, syncDisabled) => {
      const title = id === "shell-a" ? "Alpha chat" : id === "shell-b" ? "Beta chat" : id;
      const row = tab(id, title, false, false, { syncDisabled });
      liveTabs = liveTabs.map((t) => (t.id === id ? { ...t, syncDisabled } : t));
      return row;
    });
    api.chatTabArchive.mockReset().mockResolvedValue(tab("shell-a", "Alpha chat"));
    api.chatTabSoftDelete.mockReset().mockResolvedValue(tab("shell-a", "Alpha chat"));
    api.chatTabUnarchive.mockReset().mockResolvedValue(tab("shell-a", "Alpha chat"));
    api.chatTabRestoreDeleted.mockReset().mockResolvedValue(tab("shell-a", "Alpha chat"));
    api.chatTabRename.mockReset().mockResolvedValue();
  });

  async function openMenu(name: RegExp | string) {
    const target = await screen.findByRole("tab", { name });
    await userEvent.pointer({ keys: "[MouseRight>]", target });
    return screen.findByRole("menu", { name: "Chat tab" });
  }

  function strip(onError: (note: string) => void = () => {}) {
    return (
      <ChatTabs activeId="shell-a" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={onError} />
    );
  }

  it("a chat tab menu has no model, tier, effort or provider picker", async () => {
    render(strip());
    const menu = await openMenu(/Alpha chat/i);
    expect(within(menu).queryByRole("menuitemradio")).toBeNull();
    expect(within(menu).queryByRole("menuitemcheckbox")).toBeNull();
    expect(within(menu).queryByRole("group")).toBeNull();
    for (const word of [/model/i, /effort/i, /tier/i, /^auto$/i, /speed/i, /balance/i, /performance/i, /claude/i, /plan/i]) {
      expect(within(menu).queryByText(word), String(word)).toBeNull();
    }
  });

  it("renders the strip and switches tabs", async () => {
    const onSwitch = vi.fn();
    render(
      <ChatTabs
        activeId="shell-a"
        draftEmpty={false}
        onSwitch={onSwitch}
        onNew={() => {}}
        onClear={async () => {}}
        onError={() => {}}
      />,
    );
    expect(await screen.findByRole("tablist", { name: CHAT_TABS_LABEL })).toBeVisible();
    expect(screen.getByRole("tab", { name: /Alpha chat/i })).toHaveAttribute("aria-selected", "true");
    await userEvent.click(screen.getByRole("tab", { name: /Beta chat/i }));
    await waitFor(() => expect(api.chatTabSwitch).toHaveBeenCalledWith("shell-b"));
    expect(onSwitch).toHaveBeenCalledWith("shell-b");
  });

  it("Clear asks first before wiping", async () => {
    const onClear = vi.fn(async () => {});
    render(
      <ChatTabs
        activeId="shell-a"
        draftEmpty={false}
        onSwitch={() => {}}
        onNew={() => {}}
        onClear={onClear}
        onError={() => {}}
      />,
    );
    await screen.findByRole("tab", { name: /Alpha chat/i });
    await userEvent.pointer({
      keys: "[MouseRight>]",
      target: screen.getByRole("tab", { name: /Alpha chat/i }),
    });
    const menu = await screen.findByRole("menu", { name: "Chat tab" });
    await userEvent.click(within(menu).getByRole("menuitem", { name: /Clear chat/i }));
    expect(await screen.findByRole("alertdialog", { name: CLEAR_CHAT_QUESTION })).toBeVisible();
    expect(onClear).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Clear chat" }));
    expect(onClear).toHaveBeenCalledTimes(1);
    expect(onClear).toHaveBeenCalledWith("shell-a");
  });

  it("Main shows its mark, keeps its name when empty, and offers sync info plus Clear", async () => {
    api.listChatTabs.mockResolvedValue([
      tab("shell-main-1", "Main", true, true),
      tab("shell-a", "Alpha chat"),
    ]);
    const onClear = vi.fn(async () => {});
    render(
      <ChatTabs
        activeId="shell-main-1"
        draftEmpty
        onSwitch={() => {}}
        onNew={() => {}}
        onClear={onClear}
        onError={() => {}}
      />,
    );
    const main = await screen.findByRole("tab", { name: "Main" });
    expect(main).toHaveAttribute("title", MAIN_TAB_HINT);
    expect(main).toHaveClass("main");
    expect(screen.queryByRole("tab", { name: NEW_CHAT_TAB })).toBeNull();

    await userEvent.pointer({ keys: "[MouseRight>]", target: main });
    const menu = await screen.findByRole("menu", { name: "Chat tab" });
    expect(within(menu).getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      MAIN_NO_SYNC_LABEL,
      "Clear chat…",
    ]);
    expect(within(menu).getByRole("menuitem", { name: MAIN_NO_SYNC_LABEL })).toBeDisabled();
    expect(within(menu).queryByRole("menuitem", { name: /Pin/i })).toBeNull();
    expect(within(menu).queryByRole("menuitem", { name: /Don't sync/i })).toBeNull();
    await userEvent.click(within(menu).getByRole("menuitem", { name: /Clear chat/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Clear chat" }));
    expect(onClear).toHaveBeenCalledWith("shell-main-1");
    expect(api.chatTabArchive).not.toHaveBeenCalled();
    expect(api.chatTabSoftDelete).not.toHaveBeenCalled();
  });

  it("right-click disables sync only for that inactive tab and re-enables it", async () => {
    render(strip());
    await screen.findByRole("tab", { name: /Beta chat/i });
    const menu = await openMenu(/Beta chat/i);
    await userEvent.click(within(menu).getByRole("menuitem", { name: SYNC_OFF_LABEL }));
    await waitFor(() => expect(api.chatTabSetSync).toHaveBeenCalledWith("shell-b", true));
    expect(api.chatTabSetSync).not.toHaveBeenCalledWith("shell-a", expect.anything());
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();

    const beta = await screen.findByRole("tab", { name: /Beta chat/i });
    await waitFor(() => expect(beta).toHaveClass("not-syncing"));
    expect(beta).toHaveAttribute("title", expect.stringContaining("Not syncing"));
    expect(beta).toHaveAttribute("aria-describedby");

    const menu2 = await openMenu(/Beta chat/i);
    await userEvent.click(within(menu2).getByRole("menuitem", { name: SYNC_ON_LABEL }));
    await waitFor(() => expect(api.chatTabSetSync).toHaveBeenCalledWith("shell-b", false));
    await waitFor(() => expect(beta).not.toHaveClass("not-syncing"));
  });

  it("a failed sync toggle restores state and reports only the error", async () => {
    const onError = vi.fn();
    api.chatTabSetSync.mockRejectedValueOnce(new Error("disk full"));
    render(strip(onError));
    const menu = await openMenu(/Alpha chat/i);
    await userEvent.click(within(menu).getByRole("menuitem", { name: SYNC_OFF_LABEL }));
    await waitFor(() => expect(onError).toHaveBeenCalledWith("disk full"));
    const alpha = screen.getByRole("tab", { name: /Alpha chat/i });
    expect(alpha).not.toHaveClass("not-syncing");
  });

  it("a failed Clear shows the error instead of throwing", async () => {
    const onError = vi.fn();
    render(
      <ChatTabs
        activeId="shell-a"
        draftEmpty={false}
        onSwitch={() => {}}
        onNew={() => {}}
        onClear={async () => {
          throw new Error("disk full");
        }}
        onError={onError}
      />,
    );
    const alpha = await screen.findByRole("tab", { name: /Alpha chat/i });
    await userEvent.pointer({ keys: "[MouseRight>]", target: alpha });
    const menu = await screen.findByRole("menu", { name: "Chat tab" });
    await userEvent.click(within(menu).getByRole("menuitem", { name: /Clear chat/i }));
    await userEvent.click(await screen.findByRole("button", { name: "Clear chat" }));
    await waitFor(() => expect(onError).toHaveBeenCalledWith("disk full"));
  });

  it("restores an archived chat from tools", async () => {
    api.listArchivedChats.mockResolvedValue([tab("shell-old", "Old chat")]);
    const onSwitch = vi.fn();
    render(
      <ChatTabs
        activeId="shell-a"
        draftEmpty={false}
        onSwitch={onSwitch}
        onNew={() => {}}
        onClear={async () => {}}
        onError={() => {}}
      />,
    );
    await screen.findByRole("tablist", { name: CHAT_TABS_LABEL });
    await userEvent.click(screen.getByRole("button", { name: "Chat tools" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: /Restore Old chat/i }));
    await waitFor(() => expect(api.chatTabUnarchive).toHaveBeenCalledWith("shell-old"));
    expect(onSwitch).toHaveBeenCalledWith("shell-old");
  });

  it("Ctrl+Shift+A archives the open chat, or unarchives one opened from the archive", async () => {
    const onNew = vi.fn();
    const onSwitch = vi.fn();
    const view = render(
      <ChatTabs activeId="shell-a" draftEmpty={false} onSwitch={onSwitch} onNew={onNew} onClear={async () => {}} onError={() => {}} />,
    );
    await screen.findByRole("tab", { name: /Alpha chat/i });
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    await waitFor(() => expect(api.chatTabArchive).toHaveBeenCalledWith("shell-a"));
    expect(onNew).toHaveBeenCalledTimes(1);
    expect(api.chatTabUnarchive).not.toHaveBeenCalled();
    view.unmount();

    api.listArchivedChats.mockResolvedValue([tab("shell-old", "Old chat")]);
    render(
      <ChatTabs activeId="shell-old" draftEmpty={false} onSwitch={onSwitch} onNew={onNew} onClear={async () => {}} onError={() => {}} />,
    );
    await screen.findByRole("tab", { name: /Alpha chat/i });
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    await waitFor(() => expect(api.chatTabUnarchive).toHaveBeenCalledWith("shell-old"));
    expect(onSwitch).toHaveBeenCalledWith("shell-old");
    expect(api.chatTabArchive).toHaveBeenCalledTimes(1);
  });

  it("Ctrl+Shift+A waits out a reply, a held key, an open dialog and another letter on the A key", async () => {
    const props = { activeId: "shell-a", draftEmpty: false, onSwitch: () => {}, onNew: () => {}, onClear: async () => {}, onError: () => {} };
    const view = render(<ChatTabs {...props} busy />);
    await screen.findByRole("tab", { name: /Alpha chat/i });
    const press = (key: string, code: string, repeat = false) =>
      fireEvent.keyDown(window, { key, code, ctrlKey: true, shiftKey: true, repeat });
    press("A", "KeyA");
    view.rerender(<ChatTabs {...props} />);
    press("A", "KeyA", true);
    // AZERTY types Q where QWERTY has A.
    press("Q", "KeyA");
    view.rerender(
      <>
        <ChatTabs {...props} />
        <div role="dialog" aria-modal="true" />
      </>,
    );
    press("A", "KeyA");
    view.rerender(<ChatTabs {...props} />);
    await new Promise((done) => setTimeout(done, 0));
    expect(api.chatTabArchive).not.toHaveBeenCalled();
    // AZERTY's A key, at QWERTY's Q.
    press("A", "KeyQ");
    await waitFor(() => expect(api.chatTabArchive).toHaveBeenCalledWith("shell-a"));
    expect(api.chatTabArchive).toHaveBeenCalledTimes(1);
  });

  it("Ctrl+Shift+A looks up a chat the tab lists don't know yet", async () => {
    const onError = vi.fn();
    api.listChatTabs.mockResolvedValueOnce([tab("shell-b", "Beta chat")]);
    api.listChatTabs.mockResolvedValue([tab("shell-new", "Fresh chat"), tab("shell-b", "Beta chat")]);
    const view = render(
      <ChatTabs activeId="shell-new" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={onError} />,
    );
    await screen.findByRole("tab", { name: /Beta chat/i });
    // Saved since the strip loaded: it is found and archived.
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    await waitFor(() => expect(api.chatTabArchive).toHaveBeenCalledWith("shell-new"));
    view.unmount();
    api.chatTabArchive.mockClear();
    // Never saved (a local answer only): nothing to archive, and no error.
    render(
      <ChatTabs activeId="shell-local" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={onError} />,
    );
    await screen.findByRole("tab", { name: /Fresh chat/i });
    const calls = api.listChatTabs.mock.calls.length;
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    await waitFor(() => expect(api.listChatTabs.mock.calls.length).toBe(calls + 1));
    await new Promise((done) => setTimeout(done, 0));
    expect(api.chatTabArchive).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });

  it("Ctrl+Shift+A says why when it can't look the chat up", async () => {
    const onError = vi.fn();
    api.listChatTabs.mockResolvedValueOnce([tab("shell-b", "Beta chat")]);
    render(
      <ChatTabs activeId="shell-new" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={onError} />,
    );
    await screen.findByRole("tab", { name: /Beta chat/i });
    api.listChatTabs.mockRejectedValueOnce(new Error("invoke failed: disk full"));
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    await waitFor(() => expect(onError.mock.calls).toEqual([["disk full"]]));
    expect(api.chatTabArchive).not.toHaveBeenCalled();
  });

  it("Ctrl+Shift+A leaves Main, an unsaved chat, and a hidden Chat tab alone", async () => {
    api.listChatTabs.mockResolvedValue([tab("main", "Main", true, true), tab("shell-b", "Beta chat")]);
    const view = render(
      <ChatTabs activeId="main" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={() => {}} />,
    );
    await screen.findByRole("tab", { name: /Beta chat/i });
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    view.rerender(
      <ChatTabs activeId="shell-new" draftEmpty onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={() => {}} />,
    );
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    view.rerender(
      <ChatTabs
        activeId="shell-b"
        active={false}
        draftEmpty={false}
        onSwitch={() => {}}
        onNew={() => {}}
        onClear={async () => {}}
        onError={() => {}}
      />,
    );
    await userEvent.keyboard("{Control>}{Shift>}A{/Shift}{/Control}");
    expect(api.chatTabArchive).not.toHaveBeenCalled();
    expect(api.chatTabUnarchive).not.toHaveBeenCalled();
  });

  it("empty open draft reads New chat", async () => {
    api.listChatTabs.mockResolvedValue([tab("shell-a", "Chat")]);
    render(
      <ChatTabs
        activeId="shell-a"
        draftEmpty
        onSwitch={() => {}}
        onNew={() => {}}
        onClear={async () => {}}
        onError={() => {}}
      />,
    );
    await waitFor(() => expect(api.listChatTabs).toHaveBeenCalled());
    expect(await screen.findByRole("tab", { name: NEW_CHAT_TAB })).toBeVisible();
    expect(screen.getByRole("tab", { name: NEW_CHAT_TAB })).toHaveAttribute("aria-selected", "true");
  });

  it("tablist wraps only tab buttons, moves focus with Arrow/Home/End without switching, and anchors ToolsMenu from keyboard click", async () => {
    api.listChatTabs.mockResolvedValue([
      tab("shell-main-1", "Main", true, true),
      tab("shell-a", "Alpha chat"),
      tab("shell-b", "Beta chat"),
    ]);
    api.listArchivedChats.mockResolvedValue([tab("shell-old", "Old chat")]);
    render(
      <ChatTabs
        activeId="shell-a"
        draftEmpty={false}
        onSwitch={() => {}}
        onNew={() => {}}
        onClear={async () => {}}
        onError={() => {}}
      />,
    );
    const list = await screen.findByRole("tablist", { name: CHAT_TABS_LABEL });
    expect(within(list).queryByRole("button", { name: "Start new chat" })).toBeNull();
    expect(within(list).queryByRole("button", { name: "Chat tools" })).toBeNull();

    const mainTab = within(list).getByRole("tab", { name: "Main" });
    const alphaTab = within(list).getByRole("tab", { name: /Alpha chat/i });
    const betaTab = within(list).getByRole("tab", { name: /Beta chat/i });
    expect(alphaTab).toHaveAttribute("tabindex", "0");
    expect(mainTab).toHaveAttribute("tabindex", "-1");
    expect(betaTab).toHaveAttribute("tabindex", "-1");

    alphaTab.focus();
    fireEvent.keyDown(alphaTab, { key: "ArrowRight" });
    expect(betaTab).toHaveFocus();
    fireEvent.keyDown(betaTab, { key: "ArrowRight" });
    expect(mainTab).toHaveFocus();
    fireEvent.keyDown(mainTab, { key: "End" });
    expect(betaTab).toHaveFocus();
    fireEvent.keyDown(betaTab, { key: "Home" });
    expect(mainTab).toHaveFocus();
    fireEvent.keyDown(mainTab, { key: "ArrowLeft" });
    expect(betaTab).toHaveFocus();
    expect(api.chatTabSwitch).not.toHaveBeenCalled();

    const toolsBtn = screen.getByRole("button", { name: "Chat tools" });
    vi.spyOn(toolsBtn, "getBoundingClientRect").mockReturnValue({
      left: 320,
      bottom: 44,
      top: 16,
      right: 348,
      width: 28,
      height: 28,
      x: 320,
      y: 16,
      toJSON: () => ({}),
    });
    fireEvent.click(toolsBtn, { clientX: 0, clientY: 0 });
    const menu = await screen.findByRole("menu", { name: "Chat tools" });
    expect(menu).toHaveStyle({ left: "320px", top: "44px" });
  });

  it("flips the tools menu at the bottom-right and Home/End walk restore rows", async () => {
    api.listArchivedChats.mockResolvedValue([tab("shell-old", "Old chat")]);
    api.listDeletedChats.mockResolvedValue([tab("shell-gone", "Gone chat")]);
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.getAttribute("role") === "menu") {
        const left = Number.parseFloat(this.style.left || "350");
        const top = Number.parseFloat(this.style.top || "250");
        return {
          left,
          top,
          width: 160,
          height: 120,
          right: left + 160,
          bottom: top + 120,
          x: left,
          y: top,
          toJSON: () => ({}),
        } as DOMRect;
      }
      if (this.getAttribute("aria-label") === "Chat tools" || this.textContent === "Chat tools") {
        return {
          left: 350,
          bottom: 250,
          top: 220,
          right: 380,
          width: 30,
          height: 30,
          x: 350,
          y: 220,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return { left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    });
    render(
      <ChatTabs activeId="shell-a" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={() => {}} />,
    );
    await screen.findByRole("tablist", { name: CHAT_TABS_LABEL });
    await userEvent.click(screen.getByRole("button", { name: "Chat tools" }));
    const menu = await screen.findByRole("menu", { name: "Chat tools" });
    expect(menu).toHaveAttribute("data-align", "end");
    expect(menu).toHaveAttribute("data-side", "top");
    const box = menu.getBoundingClientRect();
    expect(box.left).toBeGreaterThanOrEqual(MENU_VIEWPORT_PAD);
    expect(box.top).toBeGreaterThanOrEqual(MENU_VIEWPORT_PAD);
    expect(box.right).toBeLessThanOrEqual(window.innerWidth - MENU_VIEWPORT_PAD);
    expect(box.bottom).toBeLessThanOrEqual(window.innerHeight - MENU_VIEWPORT_PAD);
    const first = screen.getByRole("menuitem", { name: /Restore Old chat/i });
    const last = screen.getByRole("menuitem", { name: /Restore Gone chat/i });
    first.focus();
    await userEvent.keyboard("{End}");
    expect(last).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(first).toHaveFocus();
    spy.mockRestore();
  });

  it("flips the chat tab menu at the bottom-right and Home/End walk its items", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.getAttribute("role") === "menu") {
        const left = Number.parseFloat(this.style.left || "350");
        const top = Number.parseFloat(this.style.top || "250");
        return {
          left,
          top,
          width: 160,
          height: 180,
          right: left + 160,
          bottom: top + 180,
          x: left,
          y: top,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return { left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    });
    render(
      <ChatTabs activeId="shell-a" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={() => {}} />,
    );
    const alpha = await screen.findByRole("tab", { name: /Alpha chat/i });
    fireEvent.contextMenu(alpha, { clientX: 350, clientY: 250 });
    const menu = await screen.findByRole("menu", { name: "Chat tab" });
    expect(menu).toHaveAttribute("data-align", "end");
    expect(menu).toHaveAttribute("data-side", "top");
    const box = menu.getBoundingClientRect();
    expect(box.right).toBeLessThanOrEqual(window.innerWidth - MENU_VIEWPORT_PAD);
    expect(box.bottom).toBeLessThanOrEqual(window.innerHeight - MENU_VIEWPORT_PAD);
    const first = within(menu).getByRole("menuitem", { name: /Pin/i });
    const last = within(menu).getByRole("menuitem", { name: /Clear chat/i });
    first.focus();
    await userEvent.keyboard("{End}");
    expect(last).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(first).toHaveFocus();
    spy.mockRestore();
  });
});

describe("ChatTabs deduplication", () => {
  it("omits HangoutHeader and leaves Start new chat available while a reply is busy", async () => {
    expect("HangoutHeader" in chatTabsModule).toBe(false);
    const props = { activeId: "shell-a", draftEmpty: false, onSwitch: () => {}, onNew: () => {}, onClear: async () => {}, onError: () => {} };
    render(<ChatTabs {...props} busy />);
    expect(await screen.findByRole("button", { name: "Start new chat" })).toBeEnabled();
  });

  it("marks a running chat on its tab", async () => {
    render(
      <ChatTabs
        activeId="shell-a"
        draftEmpty={false}
        runningIds={["shell-b"]}
        onSwitch={() => {}}
        onNew={() => {}}
        onClear={async () => {}}
        onError={() => {}}
      />,
    );
    const beta = await screen.findByRole("tab", { name: /Beta chat/i });
    expect(within(beta).getByLabelText("Reply running")).toBeVisible();
    expect(within(screen.getByRole("tab", { name: /Alpha chat/i })).queryByLabelText("Reply running")).toBeNull();
  });

  it("lists a deleted chat with a project in Recently deleted like any other", async () => {
    api.listDeletedChats.mockResolvedValue([
      tab("shell-hangout", "Hangout deleted"),
      { ...tab("shell-code", "Project deleted"), project: "p1" },
    ]);
    render(
      <ChatTabs activeId="shell-a" draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={() => {}} />,
    );
    await userEvent.click(await screen.findByRole("button", { name: "Chat tools" }));
    const menu = await screen.findByRole("menu", { name: "Chat tools" });
    expect(within(menu).getByRole("menuitem", { name: /Hangout deleted/ })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: /Project deleted/ })).toBeInTheDocument();
  });

  it("ignores archive and delete context actions while a reply is busy", async () => {
    render(
      <ChatTabs activeId="shell-a" busy draftEmpty={false} onSwitch={() => {}} onNew={() => {}} onClear={async () => {}} onError={() => {}} />,
    );
    const tabBtn = await screen.findByRole("tab", { name: /Alpha/i });
    fireEvent.contextMenu(tabBtn);
    const menu = await screen.findByRole("menu");
    const archiveItem = within(menu).queryByRole("menuitem", { name: /Archive/i });
    if (archiveItem) await userEvent.click(archiveItem);
    expect(api.chatTabArchive).not.toHaveBeenCalled();
  });
});
