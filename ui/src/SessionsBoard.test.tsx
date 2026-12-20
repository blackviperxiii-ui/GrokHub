import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionsBoardPage } from "./api";

const api = vi.hoisted(() => ({
  getSessionsBoard: vi.fn<() => Promise<SessionsBoardPage>>(),
  sessionsBoardStamp: vi.fn<() => Promise<number>>(),
  sessionsBoardPin: vi.fn(),
  sessionsBoardReshape: vi.fn(),
}));

vi.mock("./api", () => api);

const external = vi.hoisted(() => ({
  openExternal: vi.fn<(url: string) => Promise<void>>(),
}));

vi.mock("./external", () => external);

import { SESSIONS_EMPTY, SESSIONS_FILTERED_EMPTY, SessionsBoard } from "./SessionsBoard";

function page(over: Partial<SessionsBoardPage> = {}): SessionsBoardPage {
  return {
    name: "Sessions",
    filter: "everyone",
    query: "",
    stamp: 1,
    total: 1,
    shown: 1,
    columns: [
      {
        id: "working",
        label: "Working",
        rule: "running",
        fallback: false,
        tiles: [
          {
            id: "shell-a",
            title: "Ship Sessions board",
            preview: "Working on placement rules",
            run: "running",
            prs: [{ url: "https://github.com/o/r/pull/1", state: "open" }],
            updatedMs: 1000,
            pinned: false,
            columnId: "working",
          },
        ],
      },
      {
        id: "done",
        label: "Done",
        rule: "idle",
        fallback: true,
        tiles: [],
      },
    ],
    ...over,
  };
}

describe("SessionsBoard", () => {
  beforeEach(() => {
    api.getSessionsBoard.mockReset();
    api.sessionsBoardStamp.mockReset();
    api.sessionsBoardPin.mockReset();
    api.sessionsBoardReshape.mockReset();
    api.getSessionsBoard.mockResolvedValue(page());
    api.sessionsBoardStamp.mockResolvedValue(1);
    external.openExternal.mockReset();
    external.openExternal.mockResolvedValue(undefined);
  });

  it("opens a PR link in the system browser", async () => {
    render(<SessionsBoard onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("link", { name: /PR #1 · open/i }));
    expect(external.openExternal).toHaveBeenCalledTimes(1);
    expect(external.openExternal).toHaveBeenCalledWith("https://github.com/o/r/pull/1");
  });

  it("background reloads keep the applied query, not text still being typed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<SessionsBoard onOpenChat={() => {}} />);
      await screen.findByText("Ship Sessions board");
      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
      await user.type(screen.getByLabelText("Filter by title"), "half typed");
      api.getSessionsBoard.mockClear();
      api.sessionsBoardStamp.mockResolvedValue(2);
      await vi.advanceTimersByTimeAsync(3100);
      await waitFor(() => expect(api.getSessionsBoard).toHaveBeenCalled());
      expect(api.getSessionsBoard.mock.calls[0]).toEqual(["everyone", ""]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows run-status tiles and PR links from the page", async () => {
    const open = vi.fn();
    render(<SessionsBoard onOpenChat={open} />);
    expect(await screen.findByText("Ship Sessions board")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Working" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /PR #1 · open/i })).toHaveAttribute(
      "href",
      "https://github.com/o/r/pull/1",
    );
    await userEvent.click(screen.getByRole("button", { name: /Ship Sessions board/i }));
    expect(open).toHaveBeenCalledWith("shell-a");
  });

  it("asks the Board agent to reshape columns", async () => {
    api.sessionsBoardReshape.mockResolvedValue({
      note: "Renamed working to Active.",
      page: page({
        columns: [
          {
            id: "working",
            label: "Active",
            rule: "running",
            fallback: false,
            tiles: [],
          },
        ],
        shown: 0,
        total: 0,
      }),
    });
    render(<SessionsBoard onOpenChat={() => {}} />);
    await screen.findByText("Ship Sessions board");
    const input = screen.getByLabelText("Organize columns");
    await userEvent.type(input, "rename working to Active");
    await userEvent.click(screen.getByRole("button", { name: "Organize" }));
    await waitFor(() => expect(api.sessionsBoardReshape).toHaveBeenCalled());
    expect(api.sessionsBoardReshape).toHaveBeenCalledWith(
      "rename working to Active",
      "everyone",
      "",
    );
    expect(await screen.findByText("Renamed working to Active.")).toBeInTheDocument();
    expect(screen.getByText(SESSIONS_EMPTY)).toBeInTheDocument();

    input.focus();
    await userEvent.type(input, "reset columns{enter}");
    await waitFor(() => expect(api.sessionsBoardReshape).toHaveBeenCalledTimes(2));
    expect(document.activeElement).toBe(input);
  });

  it("shows a loading status before first load and shared error card with Try again on failure", async () => {
    let resolveFirst: (v: SessionsBoardPage) => void = () => {};
    api.getSessionsBoard.mockImplementationOnce(
      () => new Promise<SessionsBoardPage>((resolve) => (resolveFirst = resolve)),
    );

    const { unmount } = render(<SessionsBoard onOpenChat={() => {}} />);
    const skeleton = screen.getByRole("status", { name: "Loading sessions board" });
    expect(skeleton).toHaveAttribute("aria-busy", "true");
    expect(screen.queryByText(SESSIONS_EMPTY)).toBeNull();
    resolveFirst(page());
    await screen.findByText("Ship Sessions board");
    unmount();

    api.getSessionsBoard.mockRejectedValueOnce(new Error("session store unavailable"));
    api.getSessionsBoard.mockRejectedValueOnce(new Error("still unavailable"));
    api.getSessionsBoard.mockResolvedValueOnce(page());
    render(<SessionsBoard onOpenChat={() => {}} />);
    const alert = await screen.findByRole("alert", { name: "Sessions board error" });
    expect(alert).toHaveTextContent("session store unavailable");
    expect(screen.queryByText(SESSIONS_EMPTY)).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("alert", { name: "Sessions board error" })).toHaveTextContent(
      "still unavailable",
    );
    expect(screen.queryByText(SESSIONS_EMPTY)).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Ship Sessions board")).toBeInTheDocument();
  });

  it("keeps focus in the title filter input when submitting a query", async () => {
    render(<SessionsBoard onOpenChat={() => {}} />);
    await screen.findByText("Ship Sessions board");
    const filterInput = screen.getByLabelText("Filter by title");
    await userEvent.type(filterInput, "Sessions{enter}");
    await waitFor(() => expect(api.getSessionsBoard).toHaveBeenCalledWith("everyone", "Sessions"));
    expect(document.activeElement).toBe(filterInput);
  });

  it("uses the column label rather than raw id when pinning a tile", async () => {
    api.sessionsBoardPin.mockResolvedValueOnce(page());
    render(<SessionsBoard onOpenChat={() => {}} />);
    await screen.findByText("Ship Sessions board");
    const select = screen.getByLabelText("Pin Ship Sessions board to column");
    await userEvent.selectOptions(select, "done");
    expect(await screen.findByText("Pinned to Done.")).toBeInTheDocument();
  });

  it("ignores duplicate query submits while busy and preserves new agent text typed in flight", async () => {
    render(<SessionsBoard onOpenChat={() => {}} />);
    await screen.findByText("Ship Sessions board");
    api.getSessionsBoard.mockClear();

    let resolveQuery: (v: SessionsBoardPage) => void = () => {};
    api.getSessionsBoard.mockImplementationOnce(
      () => new Promise<SessionsBoardPage>((resolve) => (resolveQuery = resolve)),
    );
    const filterInput = screen.getByLabelText("Filter by title");
    await userEvent.type(filterInput, "Sessions{enter}{enter}");
    expect(api.getSessionsBoard).toHaveBeenCalledTimes(1);
    expect(filterInput).toHaveAttribute("aria-busy", "true");
    resolveQuery(page({ query: "Sessions" }));
    await waitFor(() => expect(filterInput).toHaveAttribute("aria-busy", "false"));

    let resolveReshape: (v: { note: string; page: SessionsBoardPage }) => void = () => {};
    api.sessionsBoardReshape.mockImplementationOnce(
      () => new Promise((resolve) => (resolveReshape = resolve)),
    );
    const agentInput = screen.getByLabelText("Organize columns") as HTMLInputElement;
    await userEvent.type(agentInput, "first instruction{enter}");
    await userEvent.clear(agentInput);
    await userEvent.type(agentInput, "follow-up draft");
    resolveReshape({ note: "Done.", page: page() });
    expect(await screen.findByText("Done.")).toBeInTheDocument();
    expect(agentInput.value).toBe("follow-up draft");
  });

  it("ignores stale background poll responses and finishes loading if a filter supersedes initial load", async () => {
    // 1. User switches filter while initial load is still pending, and the filter fails before initial load settles.
    let rejectFilter: (e: Error) => void = () => {};
    api.getSessionsBoard
      .mockImplementationOnce(() => new Promise<SessionsBoardPage>(() => {}))
      .mockImplementationOnce(
        () => new Promise<SessionsBoardPage>((_, reject) => (rejectFilter = reject)),
      );

    const { unmount } = render(<SessionsBoard onOpenChat={() => {}} />);
    await userEvent.click(screen.getByRole("button", { name: "Involving me" }));
    rejectFilter(new Error("filter request failed"));
    expect(
      await screen.findByRole("alert", { name: "Sessions board error" }),
    ).toHaveTextContent("filter request failed");
    unmount();

    // 2. An in-flight background poll response never overwrites a user filter request.
    api.getSessionsBoard.mockClear();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getSessionsBoard.mockResolvedValueOnce(page({ stamp: 1 }));
      render(<SessionsBoard onOpenChat={() => {}} />);
      await screen.findByText("Ship Sessions board");

      let resolvePollFetch: (v: SessionsBoardPage) => void = () => {};
      api.sessionsBoardStamp.mockResolvedValue(2);
      api.getSessionsBoard
        .mockImplementationOnce(() => new Promise<SessionsBoardPage>((resolve) => (resolvePollFetch = resolve)))
        .mockResolvedValueOnce(
          page({
            filter: "involvingMe",
            columns: [
              {
                id: "working",
                label: "Filtered Working",
                rule: "running",
                fallback: false,
                tiles: [],
              },
            ],
          }),
        );

      await vi.advanceTimersByTimeAsync(3100);
      await waitFor(() => expect(api.getSessionsBoard).toHaveBeenCalledTimes(2));

      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
      await user.click(screen.getByRole("button", { name: "Involving me" }));
      await screen.findByRole("region", { name: "Filtered Working" });

      await act(async () => {
        resolvePollFetch(
          page({
            filter: "everyone",
            columns: [
              {
                id: "working",
                label: "Stale Poll Working",
                rule: "running",
                fallback: false,
                tiles: [],
              },
            ],
          }),
        );
        await vi.advanceTimersByTimeAsync(20);
      });
      expect(screen.queryByRole("region", { name: "Stale Poll Working" })).toBeNull();
      expect(screen.getByRole("region", { name: "Filtered Working" })).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows Clear on title filter, clears draft or applied query", async () => {
    render(<SessionsBoard onOpenChat={() => {}} />);
    await screen.findByText("Ship Sessions board");
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();

    const filterInput = screen.getByLabelText("Filter by title") as HTMLInputElement;
    await userEvent.type(filterInput, "draft");
    const clearBtn = screen.getByRole("button", { name: "Clear" });
    api.getSessionsBoard.mockClear();
    await userEvent.click(clearBtn);
    expect(filterInput.value).toBe("");
    expect(api.getSessionsBoard).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();

    await userEvent.type(filterInput, "Sessions{enter}");
    await waitFor(() => expect(api.getSessionsBoard).toHaveBeenCalledWith("everyone", "Sessions"));
    api.getSessionsBoard.mockClear();
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    await waitFor(() => expect(api.getSessionsBoard).toHaveBeenCalledWith("everyone", ""));
    expect(filterInput.value).toBe("");
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();
  });

  it("shows filtered-empty state with Clear filters reset when total > 0", async () => {
    api.getSessionsBoard
      .mockResolvedValueOnce(page({ filter: "everyone", query: "", total: 2, shown: 1 }))
      .mockResolvedValueOnce(
        page({
          filter: "involvingMe",
          query: "",
          total: 2,
          shown: 0,
          columns: [
            { id: "working", label: "Working", rule: "running", fallback: false, tiles: [] },
            { id: "done", label: "Done", rule: "idle", fallback: true, tiles: [] },
          ],
        }),
      )
      .mockResolvedValueOnce(
        page({
          filter: "involvingMe",
          query: "nope",
          total: 2,
          shown: 0,
          columns: [
            { id: "working", label: "Working", rule: "running", fallback: false, tiles: [] },
            { id: "done", label: "Done", rule: "idle", fallback: true, tiles: [] },
          ],
        }),
      )
      .mockResolvedValueOnce(page({ filter: "everyone", query: "", total: 2, shown: 1 }));

    render(<SessionsBoard onOpenChat={() => {}} />);
    await screen.findByText("Ship Sessions board");
    await userEvent.click(screen.getByRole("button", { name: "Involving me" }));
    expect(await screen.findByText(SESSIONS_FILTERED_EMPTY)).toBeInTheDocument();
    expect(screen.queryByText(SESSIONS_EMPTY)).toBeNull();

    const filterInput = screen.getByLabelText("Filter by title") as HTMLInputElement;
    await userEvent.type(filterInput, "nope{enter}");
    await waitFor(() => expect(api.getSessionsBoard).toHaveBeenCalledWith("involvingMe", "nope"));

    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    await waitFor(() => expect(api.getSessionsBoard).toHaveBeenLastCalledWith("everyone", ""));
    expect(await screen.findByText("Ship Sessions board")).toBeInTheDocument();
    expect(filterInput.value).toBe("");
    expect(screen.getByRole("button", { name: "Everyone" })).toHaveAttribute("aria-pressed", "true");
  });

  it("ignores Enter in Organize columns during IME composition", async () => {
    render(<SessionsBoard onOpenChat={() => {}} />);
    await screen.findByText("Ship Sessions board");
    const agentInput = screen.getByLabelText("Organize columns");
    await userEvent.type(agentInput, "rename working to Active");
    fireEvent.keyDown(agentInput, { key: "Enter", isComposing: true });
    fireEvent.keyDown(agentInput, { key: "Enter", keyCode: 229 });
    expect(api.sessionsBoardReshape).not.toHaveBeenCalled();
  });
});
