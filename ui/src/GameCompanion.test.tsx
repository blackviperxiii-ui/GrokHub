import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CompanionFrame, CompanionNote } from "./api";

const api = vi.hoisted(() => ({
  companionFrame: vi.fn<
    (noteId: number, lastPlayed: number, steamAppId?: number | null) => Promise<CompanionFrame>
  >(),
  companionNote: vi.fn<(appId: number) => Promise<CompanionNote>>(),
  companionSetNote: vi.fn<(appId: number, text: string) => Promise<string>>(),
}));

vi.mock("./api", () => api);
vi.mock("./GameWatch", () => ({
  GameWatch: ({ compact }: { compact?: boolean }) => (
    <p>{compact ? "Game watcher compact" : "Game watcher full"}</p>
  ),
}));

import { GameCompanion, NEWS_UNAVAILABLE, NO_NEWS, noteIdFor } from "./GameCompanion";

describe("GameCompanion", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.companionNote.mockResolvedValue({ game: "Portal 2", note: "" });
    api.companionSetNote.mockImplementation(async (_id, text) => text);
  });

  it("keys notes by Steam app id or Battle.net seed", () => {
    expect(noteIdFor({ kind: "steam", appId: 620, lastPlayed: 1 })).toBe(620);
    expect(noteIdFor({ kind: "battlenet", seed: 42 })).toBe(42);
  });

  it("renders notes, news, guides and hides the empty game-screen slot when no children exist", async () => {
    api.companionNote.mockResolvedValue({ game: "Portal 2", note: "try co-op" });
    api.companionFrame.mockResolvedValue({
      note: "try co-op",
      news: [{ title: "Patch notes", url: "https://example.com/p" }],
      guidesUrl: "https://steamcommunity.com/app/620/guides/?browsefilter=toprated",
    });
    render(<GameCompanion target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }} />);
    await screen.findByDisplayValue("try co-op");
    expect(api.companionNote).toHaveBeenCalledWith(620);
    expect(api.companionFrame).toHaveBeenCalledWith(620, 1_700_000_000, 620);
    expect(screen.getByRole("link", { name: "Patch notes" })).toHaveAttribute(
      "href",
      "https://example.com/p",
    );
    expect(screen.getByRole("link", { name: "Top-rated community guides" })).toBeVisible();
    expect(screen.queryByLabelText("Game screen")).toBeNull();
    expect(screen.queryByText("Game details land here in a later update.")).toBeNull();

    api.companionSetNote.mockResolvedValue("finish it");
    await userEvent.clear(screen.getByLabelText("Game note"));
    await userEvent.type(screen.getByLabelText("Game note"), "finish it");
    await userEvent.click(screen.getByRole("button", { name: "Save note" }));
    expect(api.companionSetNote).toHaveBeenCalledWith(620, "finish it");
    expect(await screen.findByRole("status")).toHaveTextContent("Note saved.");
  });

  it("shows a news item that isn't a web page as plain text, not a link", async () => {
    api.companionFrame.mockResolvedValue({
      note: "",
      news: [{ title: "Odd item", url: "javascript:alert(1)" }],
      guidesUrl: null,
    });
    render(<GameCompanion target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }} />);
    expect(await screen.findByText("Odd item")).toBeVisible();
    expect(screen.queryByRole("link", { name: "Odd item" })).toBeNull();
  });

  it("shows empty news for Steam and unavailable news for Battle.net", async () => {
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    const { rerender } = render(
      <GameCompanion target={{ kind: "steam", appId: 620, lastPlayed: 0 }} />,
    );
    expect(await screen.findByText(NO_NEWS)).toBeVisible();

    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    rerender(<GameCompanion target={{ kind: "battlenet", seed: 9 }} />);
    await waitFor(() => expect(api.companionFrame).toHaveBeenCalledWith(9, 0, null));
    expect(NEWS_UNAVAILABLE).toBe("News isn't available for this game");
    expect(await screen.findByText("News isn't available for this game")).toBeVisible();
  });

  it("mounts children into the game-screen slot", async () => {
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    render(
      <GameCompanion target={{ kind: "battlenet", seed: 1 }}>
        <p>WoW screen</p>
      </GameCompanion>,
    );
    expect(await screen.findByText("WoW screen")).toBeVisible();
  });

  it("keeps note editable and saveable when news fails, and retries news inside its block", async () => {
    api.companionNote.mockResolvedValue({ game: "Portal 2", note: "saved earlier" });
    api.companionFrame.mockRejectedValueOnce("Steam news offline");
    render(<GameCompanion target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }} />);

    expect(await screen.findByDisplayValue("saved earlier")).toBeVisible();
    const news = screen.getByLabelText("News since last played");
    expect(await within(news).findByRole("status")).toHaveTextContent("Steam news offline");
    const retry = within(news).getByRole("button", { name: "Try again" });

    api.companionSetNote.mockResolvedValue("saved even without news");
    await userEvent.clear(screen.getByLabelText("Game note"));
    await userEvent.type(screen.getByLabelText("Game note"), "saved even without news");
    await userEvent.click(screen.getByRole("button", { name: "Save note" }));
    expect(api.companionSetNote).toHaveBeenCalledWith(620, "saved even without news");

    api.companionFrame.mockResolvedValueOnce({
      note: "saved earlier",
      news: [{ title: "Recovered news", url: "https://example.com/ok" }],
      guidesUrl: null,
    });
    await userEvent.click(retry);
    expect(await within(news).findByRole("link", { name: "Recovered news" })).toBeVisible();
  });

  it("does not overwrite text typed while the saved note is still loading", async () => {
    let resolveNote: (v: CompanionNote) => void = () => {};
    api.companionNote.mockImplementationOnce(() => new Promise((res) => (resolveNote = res)));
    api.companionFrame.mockResolvedValue({ note: "stale server note", news: [], guidesUrl: null });
    render(<GameCompanion target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }} />);

    const box = screen.getByLabelText("Game note");
    await userEvent.type(box, "my fresh draft");
    resolveNote({ game: "Portal 2", note: "stale server note" });
    await waitFor(() => expect(api.companionFrame).toHaveBeenCalled());
    expect(box).toHaveValue("my fresh draft");
  });

  it("asks about a Steam game by putting the name in a Chat draft", async () => {
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    const onAsk = vi.fn<(text: string) => void>();
    render(
      <GameCompanion
        target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }}
        gameName="Portal 2"
        onAsk={onAsk}
      />,
    );
    await userEvent.click(await screen.findByRole("button", { name: "Ask about this game" }));
    expect(onAsk).toHaveBeenCalledTimes(1);
    expect(onAsk).toHaveBeenCalledWith("About Portal 2: ");
  });

  it("asks about a Battle.net game using the tile name, not the note lookup fallback", async () => {
    api.companionNote.mockResolvedValue({ game: "this game", note: "" });
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    const onAsk = vi.fn<(text: string) => void>();
    render(
      <GameCompanion target={{ kind: "battlenet", seed: 42 }} gameName="World of Warcraft" onAsk={onAsk} />,
    );
    await userEvent.click(await screen.findByRole("button", { name: "Ask about this game" }));
    expect(onAsk).toHaveBeenCalledWith("About World of Warcraft: ");
  });

  it("hides Ask about this game when Chat cannot take a draft", async () => {
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    render(<GameCompanion target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }} />);
    await screen.findByText(NO_NEWS);
    expect(screen.queryByRole("button", { name: "Ask about this game" })).toBeNull();
  });

  it("autosaves an unsaved note when switching games before Save is clicked", async () => {
    api.companionNote.mockResolvedValue({ game: "Portal 2", note: "" });
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    const { rerender, unmount } = render(
      <GameCompanion key="steam-620" target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }} />,
    );
    await waitFor(() => expect(api.companionNote).toHaveBeenCalledWith(620));
    await userEvent.type(screen.getByLabelText("Game note"), "remember turret puzzle");

    // Switching games cleanly unmounts/remounts by key (as Library.tsx does) and flushes the note.
    rerender(<GameCompanion key="battlenet-9" target={{ kind: "battlenet", seed: 9 }} />);
    await waitFor(() => expect(api.companionSetNote).toHaveBeenCalledWith(620, "remember turret puzzle"));
    unmount();
  });

  it("shows the compact Game watcher switch for Counter-Strike 2 (730) and Dota 2 (570)", async () => {
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    const { rerender } = render(
      <GameCompanion key="steam-730" target={{ kind: "steam", appId: 730, lastPlayed: 1_700_000_000 }} />,
    );
    expect(await screen.findByText("Game watcher compact")).toBeVisible();

    rerender(
      <GameCompanion key="steam-570" target={{ kind: "steam", appId: 570, lastPlayed: 1_700_000_000 }} />,
    );
    expect(await screen.findByText("Game watcher compact")).toBeVisible();
  });

  it("hides the compact Game watcher switch for other Steam games and Battle.net games", async () => {
    api.companionFrame.mockResolvedValue({ note: "", news: [], guidesUrl: null });
    const { rerender } = render(
      <GameCompanion key="steam-620" target={{ kind: "steam", appId: 620, lastPlayed: 1_700_000_000 }} />,
    );
    await screen.findByText(NO_NEWS);
    expect(screen.queryByText("Game watcher compact")).not.toBeInTheDocument();

    rerender(<GameCompanion key="battlenet-730" target={{ kind: "battlenet", seed: 730 }} />);
    await screen.findByText(NEWS_UNAVAILABLE);
    expect(screen.queryByText("Game watcher compact")).not.toBeInTheDocument();

    rerender(<GameCompanion key="battlenet-570" target={{ kind: "battlenet", seed: 570 }} />);
    await screen.findByText(NEWS_UNAVAILABLE);
    expect(screen.queryByText("Game watcher compact")).not.toBeInTheDocument();
  });
});
