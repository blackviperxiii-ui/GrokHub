import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { MeetingsAct, MeetingsPage } from "./api";
import {
  dirtySources,
  editorDirtyPath,
  isEditorDirty,
  resetEditorDirtyForTests,
} from "./features/code/editorDirty";
import {
  JOIN_NEEDED,
  MEETINGS_CLOSE_LABEL,
  MEETINGS_EMPTY,
  MEETINGS_EMPTY_READY,
  Meetings,
  NOTES_AUTOSAVE_MS,
  NOTES_READONLY_HINT,
  RECORD_NEEDED,
  REDACT_PII_HINT,
  REDACT_PII_TITLE,
  meetingWhen,
} from "./Meetings";

const api = vi.hoisted(() => ({
  getMeetings: vi.fn<(query?: string) => Promise<MeetingsPage>>(),
  meetingsAct: vi.fn<(act: MeetingsAct, query?: string) => Promise<MeetingsPage>>(),
}));

vi.mock("./api", async (importOriginal) => {
  const real = await importOriginal<typeof import("./api")>();
  return { ...real, getMeetings: api.getMeetings, meetingsAct: api.meetingsAct };
});

function emptyPage(over: Partial<MeetingsPage> = {}): MeetingsPage {
  return {
    consent: { join: false, record: false, redactPii: false },
    live: null,
    past: [],
    hits: [],
    query: "",
    ...over,
  };
}

describe("Meetings", () => {
  beforeEach(() => {
    resetEditorDirtyForTests();
    api.getMeetings.mockReset().mockResolvedValue(emptyPage());
    api.meetingsAct.mockReset();
  });

  afterEach(() => {
    vi.useRealTimers();
    resetEditorDirtyForTests();
  });

  it("loads empty and requires pointer Allow before start", async () => {
    render(<Meetings />);
    expect(await screen.findByText(MEETINGS_EMPTY)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start meeting" })).toBeDisabled();

    api.meetingsAct.mockResolvedValueOnce(
      emptyPage({ consent: { join: true, record: false, redactPii: false } }),
    );
    await userEvent.click(screen.getAllByRole("button", { name: "Allow" })[0]!);
    await waitFor(() => expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "setJoin", on: true }, ""));
    await waitFor(() => expect(screen.getByRole("button", { name: "Start meeting" })).toBeEnabled());
  });

  it("starts a meeting, follows notes, talks, ends, and searches", async () => {
    api.getMeetings.mockResolvedValue(
      emptyPage({ consent: { join: true, record: true, redactPii: false } }),
    );
    const live: MeetingsPage = emptyPage({
      consent: { join: true, record: true, redactPii: false },
      live: {
        id: "mtg1",
        title: "Standup",
        status: "live",
        startedMs: 1,
        endedMs: null,
        liveNotes: "",
        transcript: [],
      },
    });
    api.meetingsAct
      .mockResolvedValueOnce(live)
      .mockResolvedValueOnce({
        ...live,
        live: {
          ...live.live!,
          liveNotes: "Ship Friday",
          transcript: [
            { id: "l1", atMs: 2, kind: "note", speaker: "", text: "Ship Friday" },
          ],
        },
      })
      .mockResolvedValueOnce({
        ...live,
        live: {
          ...live.live!,
          liveNotes: "Ship Friday",
          transcript: [
            { id: "l1", atMs: 2, kind: "note", speaker: "", text: "Ship Friday" },
            { id: "l2", atMs: 3, kind: "talk", speaker: "", text: "Any blockers?" },
          ],
        },
      })
      .mockResolvedValueOnce(
        emptyPage({
          consent: { join: true, record: true, redactPii: false },
          past: [
            {
              id: "mtg1",
              title: "Standup",
              status: "ended",
              startedMs: 1,
              endedMs: 4,
              liveNotes: "Ship Friday",
              transcript: [
                { id: "l1", atMs: 2, kind: "note", speaker: "", text: "Ship Friday" },
                { id: "l2", atMs: 3, kind: "talk", speaker: "", text: "Any blockers?" },
              ],
            },
          ],
        }),
      )
      .mockResolvedValueOnce(
        emptyPage({
          consent: { join: true, record: true, redactPii: false },
          query: "blockers",
          hits: [
            {
              meetingId: "mtg1",
              meetingTitle: "Standup",
              lineId: "l2",
              kind: "talk",
              speaker: "",
              text: "Any blockers?",
              atMs: 3,
            },
          ],
        }),
      );

    render(<Meetings />);
    await screen.findByRole("button", { name: "Start meeting" });
    await userEvent.type(screen.getByLabelText("Meeting title"), "Standup");
    await userEvent.click(screen.getByRole("button", { name: "Start meeting" }));
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "start", title: "Standup" }, ""),
    );
    expect(await screen.findByText("Live · Standup")).toBeInTheDocument();

    await userEvent.type(screen.getByLabelText("Live notes"), "Ship Friday");
    await userEvent.click(screen.getByRole("button", { name: "Save notes" }));
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith(
        { kind: "followNotes", notes: "Ship Friday" },
        "",
      ),
    );

    await userEvent.type(screen.getByLabelText("In-meeting Talk"), "Any blockers?");
    await userEvent.click(screen.getByRole("button", { name: "Talk" }));
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "talk", text: "Any blockers?" }, ""),
    );

    await userEvent.click(screen.getByRole("button", { name: "End meeting" }));
    await waitFor(() => expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "end" }, ""));

    await userEvent.type(screen.getByLabelText("Search transcripts"), "blockers");
    await userEvent.click(screen.getByRole("button", { name: "Search" }));
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "search", query: "blockers" }, "blockers"),
    );
    expect(await screen.findByText(/Any blockers\?/)).toBeInTheDocument();
  });

  it("lists extracted action items on a past meeting and a clean empty fallback", async () => {
    api.getMeetings.mockResolvedValue(
      emptyPage({
        past: [
          {
            id: "mtg1",
            title: "Standup",
            status: "ended",
            startedMs: 1,
            endedMs: 4,
            liveNotes: "",
            transcript: [],
            actionItems: [
              {
                owner: "user",
                action: "file the bug",
                due: "Friday",
                sourceQuote: "user will file the bug by Friday",
              },
            ],
          },
          {
            id: "mtg2",
            title: "Chat",
            status: "ended",
            startedMs: 5,
            endedMs: 6,
            liveNotes: "",
            transcript: [{ id: "l1", atMs: 5, kind: "speech", speaker: "host", text: "No blockers" }],
            actionItems: [],
          },
        ],
      }),
    );
    render(<Meetings />);
    const standupSummary = (await screen.findByText("Standup")).closest("summary")!;
    const chatSummary = screen.getByText("Chat").closest("summary")!;
    expect(standupSummary.closest("details")).not.toHaveAttribute("open");
    expect(chatSummary.closest("details")).not.toHaveAttribute("open");
    expect(standupSummary).toHaveTextContent("1 action");
    expect(chatSummary).toHaveTextContent("0 actions");

    await userEvent.click(standupSummary);
    await userEvent.click(chatSummary);
    expect(standupSummary.closest("details")).toHaveAttribute("open");
    expect(chatSummary.closest("details")).toHaveAttribute("open");
    expect(screen.getByText(/file the bug/)).toBeInTheDocument();
    expect(screen.getByText(/due Friday/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Copy action items" })).toBeInTheDocument();
    expect(screen.getByText("No action items.")).toBeInTheDocument();
  });

  it("says the transcript switch masks meeting lines only, not speech to text", async () => {
    api.getMeetings.mockResolvedValue(emptyPage());
    render(<Meetings />);
    expect(await screen.findByRole("switch", { name: "Redact PII in transcripts" })).toBeVisible();
    expect(
      screen.getByText(
        "Off by default. When on, emails, phone numbers, card numbers and addresses in notes, Talk and speech lines are masked before they are saved.",
      ),
    ).toBeVisible();
    expect(screen.queryByText(/speech-to-text|speech to text/i)).toBeNull();
  });

  it("sends setRedactPii when the transcript toggle is flipped", async () => {
    api.getMeetings.mockResolvedValue(emptyPage());
    api.meetingsAct.mockResolvedValueOnce(
      emptyPage({ consent: { join: false, record: false, redactPii: true } }),
    );
    render(<Meetings />);
    const sw = await screen.findByRole("switch", { name: REDACT_PII_TITLE });
    expect(sw).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText(REDACT_PII_HINT)).toBeVisible();
    await userEvent.click(sw);
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "setRedactPii", on: true }, ""),
    );
    expect(await screen.findByRole("switch", { name: REDACT_PII_TITLE })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  const READY = { join: true, record: true, redactPii: false };
  function liveMeeting(liveNotes = "", over: Partial<MeetingsPage> = {}): MeetingsPage {
    return emptyPage({
      consent: READY,
      live: {
        id: "mtg1",
        title: "Standup",
        status: "live",
        startedMs: 1,
        endedMs: null,
        liveNotes,
        transcript: [],
      },
      ...over,
    });
  }

  it("keeps unsaved live notes when a Talk line is sent", async () => {
    api.getMeetings.mockResolvedValue(liveMeeting());
    api.meetingsAct.mockResolvedValueOnce(liveMeeting());
    render(<Meetings />);
    const notes = await screen.findByLabelText("Live notes");
    await userEvent.type(notes, "Draft decision");
    await userEvent.type(screen.getByLabelText("In-meeting Talk"), "Any blockers?");
    await userEvent.click(screen.getByRole("button", { name: "Talk" }));
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "talk", text: "Any blockers?" }, ""),
    );
    await waitFor(() => expect(screen.getByLabelText("In-meeting Talk")).toHaveValue(""));
    expect(screen.getByLabelText("Live notes")).toHaveValue("Draft decision");
  });

  it("saves unsaved notes before ending the meeting so they are not lost", async () => {
    api.getMeetings.mockResolvedValue(liveMeeting("Ship Friday"));
    api.meetingsAct.mockResolvedValueOnce(liveMeeting("Ship Friday\nAction: write docs"));
    api.meetingsAct.mockResolvedValueOnce(emptyPage({ consent: READY }));
    render(<Meetings />);
    const notes = await screen.findByLabelText("Live notes");
    expect(notes).toHaveValue("Ship Friday");
    await userEvent.type(notes, "{Enter}Action: write docs");
    await userEvent.click(screen.getByRole("button", { name: "End meeting" }));
    await waitFor(() => expect(api.meetingsAct).toHaveBeenCalledTimes(2));
    expect(api.meetingsAct.mock.calls[0]).toEqual([
      { kind: "followNotes", notes: "Ship Friday\nAction: write docs" },
      "",
    ]);
    expect(api.meetingsAct.mock.calls[1]).toEqual([{ kind: "end" }, ""]);
  });

  it("ends without a notes save when the notes are unchanged", async () => {
    api.getMeetings.mockResolvedValue(liveMeeting("Ship Friday"));
    api.meetingsAct.mockResolvedValueOnce(emptyPage({ consent: READY }));
    render(<Meetings />);
    await screen.findByLabelText("Live notes");
    await userEvent.click(screen.getByRole("button", { name: "End meeting" }));
    await waitFor(() => expect(api.meetingsAct).toHaveBeenCalledTimes(1));
    expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "end" }, "");
  });

  it("clears the hits when the search box is emptied", async () => {
    api.getMeetings.mockResolvedValue(emptyPage({ consent: READY }));
    api.meetingsAct.mockResolvedValueOnce(
      emptyPage({
        consent: READY,
        query: "blockers",
        hits: [
          {
            meetingId: "mtg1",
            meetingTitle: "Standup",
            lineId: "l2",
            kind: "talk",
            speaker: "",
            text: "Any blockers?",
            atMs: 3,
          },
        ],
      }),
    );
    render(<Meetings />);
    const box = await screen.findByLabelText("Search transcripts");
    await userEvent.type(box, "blockers");
    await userEvent.click(screen.getByRole("button", { name: "Search" }));
    expect(await screen.findByText(/Any blockers\?/)).toBeInTheDocument();
    await userEvent.clear(box);
    expect(screen.queryByText(/Any blockers\?/)).toBeNull();
    expect(screen.getByText(MEETINGS_EMPTY_READY)).toBeInTheDocument();
  });

  it("names the searched phrase in No matches and does not change it while typing", async () => {
    api.getMeetings.mockResolvedValue(emptyPage({ consent: READY }));
    api.meetingsAct.mockResolvedValueOnce(emptyPage({ consent: READY, query: "zzz" }));
    render(<Meetings />);
    const box = await screen.findByLabelText("Search transcripts");
    expect(screen.queryByText(/No matches/)).toBeNull();
    await userEvent.type(box, "zzz");
    expect(screen.queryByText(/No matches/)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Search" }));
    expect(await screen.findByText("No matches for “zzz”.")).toBeInTheDocument();
    await userEvent.type(box, "q");
    expect(screen.getByText("No matches for “zzz”.")).toBeInTheDocument();
  });

  it("says why Start is disabled until Join is allowed, and why Talk is until Record is", async () => {
    api.getMeetings.mockResolvedValue(emptyPage());
    const { unmount } = render(<Meetings />);
    expect(await screen.findByText(JOIN_NEEDED)).toBeInTheDocument();
    unmount();

    api.getMeetings.mockResolvedValue(
      liveMeeting("Existing note", { consent: { join: true, record: false, redactPii: false } }),
    );
    render(<Meetings />);
    expect(await screen.findByText(RECORD_NEEDED)).toBeInTheDocument();
    expect(screen.getByText(NOTES_READONLY_HINT)).toBeInTheDocument();
    expect(screen.queryByText(JOIN_NEEDED)).toBeNull();
    expect(screen.getByRole("button", { name: "Save notes" })).toBeDisabled();
    const notes = screen.getByLabelText("Live notes");
    expect(notes).toHaveAttribute("readonly");
    expect(notes).toHaveAccessibleDescription(NOTES_READONLY_HINT);
    expect(notes).toHaveValue("Existing note");
    await userEvent.type(notes, " ignored");
    expect(notes).toHaveValue("Existing note");
    expect(api.meetingsAct).not.toHaveBeenCalled();
  });

  it("offers a start-one-above empty state once Join and Record are allowed", async () => {
    api.getMeetings.mockResolvedValue(emptyPage({ consent: READY }));
    render(<Meetings />);
    expect(await screen.findByText("No past meetings yet. Start one above and it will show up here.")).toBeInTheDocument();
    expect(screen.queryByText(MEETINGS_EMPTY)).toBeNull();
  });

  it("shows when a past meeting ran and for how long", async () => {
    const start = Date.UTC(2026, 11, 1, 12, 0);
    api.getMeetings.mockResolvedValue(
      emptyPage({
        past: [
          {
            id: "mtg1",
            title: "Standup",
            status: "ended",
            startedMs: start,
            endedMs: start + 45 * 60000,
            liveNotes: "",
            transcript: [],
          },
        ],
      }),
    );
    render(<Meetings />);
    const line = await screen.findByText(/· 45 min$/);
    expect(line.textContent).toMatch(/Dec [12], 2026/);
    expect(meetingWhen(start, start + 20000)).toMatch(/· under a minute$/);
    expect(meetingWhen(start, null)).not.toMatch(/·/);
  });

  it("confirms Copy action items, and says so when the clipboard refuses", async () => {
    const writeText = vi.fn<(text: string) => Promise<void>>().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const past = {
      id: "mtg1",
      title: "Standup",
      status: "ended",
      startedMs: 1,
      endedMs: 2,
      liveNotes: "",
      transcript: [],
      actionItems: [{ owner: "user", action: "file the bug", due: "Friday", sourceQuote: "q" }],
    };
    api.getMeetings.mockResolvedValue(emptyPage({ past: [past] }));
    render(<Meetings />);
    await userEvent.click((await screen.findByText("Standup")).closest("summary")!);
    await userEvent.click(screen.getByRole("button", { name: "Copy action items" }));
    expect(writeText).toHaveBeenCalledWith("user: file the bug, due Friday");
    expect(await screen.findByText("Copied.")).toBeInTheDocument();

    writeText.mockRejectedValueOnce(new Error("denied"));
    await userEvent.click(screen.getByRole("button", { name: "Copy action items" }));
    expect(await screen.findByText("Could not copy.")).toBeInTheDocument();
  });

  it("shows the load error with Try again, and keeps Allow off until it loads", async () => {
    api.getMeetings.mockRejectedValueOnce("meetings.json: bad").mockResolvedValue(emptyPage());
    render(<Meetings />);
    expect(await screen.findByText("meetings.json: bad")).toBeInTheDocument();
    for (const b of screen.getAllByRole("button", { name: "Allow" })) expect(b).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(MEETINGS_EMPTY)).toBeInTheDocument();
    expect(screen.queryByText("meetings.json: bad")).toBeNull();
    expect(api.getMeetings).toHaveBeenCalledTimes(2);
  });

  it("debounces autosave ~2 s when Record is on and resets on continued typing", async () => {
    vi.useFakeTimers();
    api.getMeetings.mockResolvedValue(liveMeeting());
    api.meetingsAct.mockResolvedValueOnce(liveMeeting("Action: send recap"));

    render(<Meetings />);
    await act(async () => {
      await Promise.resolve();
    });

    const notes = screen.getByLabelText("Live notes");
    expect(notes).not.toHaveAttribute("readonly");

    fireEvent.change(notes, { target: { value: "Action:" } });
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument();
    expect(isEditorDirty()).toBe(true);
    expect(editorDirtyPath()).toBe(MEETINGS_CLOSE_LABEL);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NOTES_AUTOSAVE_MS - 500);
    });
    expect(api.meetingsAct).not.toHaveBeenCalled();

    fireEvent.change(notes, { target: { value: "Action: send recap" } });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NOTES_AUTOSAVE_MS - 500);
    });
    expect(api.meetingsAct).not.toHaveBeenCalled();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(api.meetingsAct).toHaveBeenCalledTimes(1);
    expect(api.meetingsAct).toHaveBeenCalledWith(
      { kind: "followNotes", notes: "Action: send recap" },
      "",
    );
    expect(screen.getByText("Notes autosaved.")).toBeInTheDocument();
    expect(screen.queryByText("Unsaved changes")).toBeNull();
    expect(isEditorDirty()).toBe(false);
  });

  it("keeps unsaved edits in the box on autosave failure without retry spam", async () => {
    vi.useFakeTimers();
    api.getMeetings.mockResolvedValue(liveMeeting("Initial"));
    api.meetingsAct.mockRejectedValueOnce("disk full");

    render(<Meetings />);
    await act(async () => {
      await Promise.resolve();
    });

    const notes = screen.getByLabelText("Live notes");
    fireEvent.change(notes, { target: { value: "Initial + unsaved" } });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NOTES_AUTOSAVE_MS);
    });
    expect(api.meetingsAct).toHaveBeenCalledTimes(1);
    expect(screen.getByText("disk full")).toBeInTheDocument();
    expect(notes).toHaveValue("Initial + unsaved");
    expect(isEditorDirty()).toBe(true);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NOTES_AUTOSAVE_MS * 2);
    });
    expect(api.meetingsAct).toHaveBeenCalledTimes(1);
  });

  it("preserves newer edits typed while autosave is in flight", async () => {
    vi.useFakeTimers();
    let resolveSave!: (page: MeetingsPage) => void;
    api.getMeetings.mockResolvedValue(liveMeeting());
    api.meetingsAct
      .mockImplementationOnce(
        () =>
          new Promise<MeetingsPage>((resolve) => {
            resolveSave = resolve;
          }),
      )
      .mockResolvedValueOnce(liveMeeting("First + Second"));

    render(<Meetings />);
    await act(async () => {
      await Promise.resolve();
    });

    const notes = screen.getByLabelText("Live notes");
    fireEvent.change(notes, { target: { value: "First" } });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NOTES_AUTOSAVE_MS);
    });
    expect(api.meetingsAct).toHaveBeenCalledTimes(1);

    fireEvent.change(notes, { target: { value: "First + Second" } });
    await act(async () => {
      resolveSave(liveMeeting("First"));
      await Promise.resolve();
    });
    expect(notes).toHaveValue("First + Second");
    expect(isEditorDirty()).toBe(true);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NOTES_AUTOSAVE_MS);
    });
    expect(api.meetingsAct).toHaveBeenCalledTimes(2);
    expect(api.meetingsAct).toHaveBeenLastCalledWith(
      { kind: "followNotes", notes: "First + Second" },
      "",
    );
    expect(isEditorDirty()).toBe(false);
  });

  it("registers unsaved notes with the close prompt for save and discard", async () => {
    api.getMeetings.mockResolvedValue(liveMeeting("Saved line"));
    api.meetingsAct.mockResolvedValueOnce(liveMeeting("Saved line\nNew line"));

    const { unmount } = render(<Meetings />);
    const notes = await screen.findByLabelText("Live notes");
    expect(isEditorDirty()).toBe(false);

    await userEvent.type(notes, "{Enter}New line");
    expect(isEditorDirty()).toBe(true);
    expect(editorDirtyPath()).toBe(MEETINGS_CLOSE_LABEL);

    const entry = dirtySources().find((item) => item.id === "meetings");
    expect(entry?.handlers).not.toBeNull();

    await act(async () => {
      await entry?.handlers?.save();
    });
    expect(api.meetingsAct).toHaveBeenCalledWith(
      { kind: "followNotes", notes: "Saved line\nNew line" },
      "",
    );
    expect(isEditorDirty()).toBe(false);

    await userEvent.type(notes, " discarded");
    expect(isEditorDirty()).toBe(true);
    const afterEdit = dirtySources().find((item) => item.id === "meetings");
    act(() => {
      afterEdit?.handlers?.discard();
    });
    expect(notes).toHaveValue("Saved line\nNew line");
    expect(isEditorDirty()).toBe(false);

    await userEvent.type(notes, " unmount");
    expect(isEditorDirty()).toBe(true);
    unmount();
    expect(isEditorDirty()).toBe(false);
  });

  it("lets Revoke activate from keyboard (detail: 0) while keeping Allow pointer-only", async () => {
    api.getMeetings.mockResolvedValue(emptyPage());
    const { unmount } = render(<Meetings />);
    const allowButtons = await screen.findAllByRole("button", { name: "Allow" });
    expect(allowButtons).toHaveLength(2);

    fireEvent.click(allowButtons[0]!, { detail: 0 });
    fireEvent.click(allowButtons[1]!, { detail: 0 });
    allowButtons[0]!.focus();
    await userEvent.keyboard("{Enter}");
    expect(api.meetingsAct).not.toHaveBeenCalled();
    unmount();

    api.getMeetings.mockResolvedValue(emptyPage({ consent: READY }));
    api.meetingsAct
      .mockResolvedValueOnce(
        emptyPage({ consent: { join: true, record: false, redactPii: false } }),
      )
      .mockResolvedValueOnce(emptyPage());

    render(<Meetings />);
    const revokeButtons = await screen.findAllByRole("button", { name: "Revoke" });
    expect(revokeButtons).toHaveLength(2);

    fireEvent.click(revokeButtons[1]!, { detail: 0 });
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "setRecord", on: false }, ""),
    );

    const remainingRevoke = screen.getByRole("button", { name: "Revoke" });
    remainingRevoke.focus();
    await userEvent.keyboard("{Enter}");
    await waitFor(() =>
      expect(api.meetingsAct).toHaveBeenCalledWith({ kind: "setJoin", on: false }, ""),
    );
  });

  it("collapses past meetings by default and expands and scrolls to the meeting when a search hit is clicked", async () => {
    const past = [
      {
        id: "mtg1",
        title: "Alpha Sync",
        status: "ended",
        startedMs: 1000,
        endedMs: 61000,
        liveNotes: "",
        transcript: [{ id: "l1", atMs: 1500, kind: "note", speaker: "", text: "Budget approved" }],
        actionItems: [],
      },
      {
        id: "mtg2",
        title: "Beta Launch",
        status: "ended",
        startedMs: 120000,
        endedMs: 180000,
        liveNotes: "",
        transcript: [{ id: "l2", atMs: 125000, kind: "talk", speaker: "", text: "Ship release Friday" }],
        actionItems: [
          { owner: "user", action: "tag beta", due: "Friday", sourceQuote: "user will tag beta" },
        ],
      },
    ];
    api.getMeetings.mockResolvedValue(emptyPage({ consent: READY, past }));
    api.meetingsAct.mockResolvedValueOnce(
      emptyPage({
        consent: READY,
        past,
        query: "release",
        hits: [
          {
            meetingId: "mtg2",
            meetingTitle: "Beta Launch",
            lineId: "l2",
            kind: "talk",
            speaker: "",
            text: "Ship release Friday",
            atMs: 125000,
          },
        ],
      }),
    );

    const origScroll = HTMLElement.prototype.scrollIntoView;
    const scrollSpy = vi.fn();
    HTMLElement.prototype.scrollIntoView = scrollSpy;
    try {
      render(<Meetings />);
      const alphaDetails = (await screen.findByText("Alpha Sync")).closest("details")!;
      const betaDetails = screen.getByText("Beta Launch").closest("details")!;
      expect(alphaDetails).not.toHaveAttribute("open");
      expect(betaDetails).not.toHaveAttribute("open");
      expect(alphaDetails.querySelector("summary")).toHaveTextContent("0 actions");
      expect(betaDetails.querySelector("summary")).toHaveTextContent("1 action");

      await userEvent.type(screen.getByLabelText("Search transcripts"), "release");
      await userEvent.click(screen.getByRole("button", { name: "Search" }));

      const hitButton = await screen.findByRole("button", { name: /Beta Launch.*Ship release Friday/ });
      await userEvent.click(hitButton);

      expect(betaDetails).toHaveAttribute("open");
      expect(alphaDetails).not.toHaveAttribute("open");
      expect(scrollSpy).toHaveBeenCalled();
      const highlighted = betaDetails.querySelector('[aria-current="location"]');
      expect(highlighted).toHaveTextContent("Talk: Ship release Friday");
    } finally {
      HTMLElement.prototype.scrollIntoView = origScroll;
    }
  });
});
