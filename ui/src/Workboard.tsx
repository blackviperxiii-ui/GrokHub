import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type FormEvent,
} from "react";
import {
  getWorkboard,
  workboardAct,
  workboardDeleteArchived,
  workboardLog,
  workboardPlaybook,
  workboardRecur,
  workboardResume,
  workboardStamp,
  workboardWork,
  type BoardAct,
  type BoardCard,
  type BoardLane,
  type BoardPage,
  type BoardSwept,
  type BoardWork,
  type WorkLogLine,
} from "./api";
import { cardsByChat } from "./activity";
import { newConversationId } from "./Chat";
import { StatusTracker, TodoProgress, statusFromLane } from "./Progress";
import { SessionsBoard } from "./SessionsBoard";
import { CardChat, ownChat } from "./WorkboardChat";
import { CardTriage, dueLocalValue, priorityChip } from "./WorkboardTriage";
import {
  VirtualList,
  shouldVirtualize,
  usePageShellScroll,
  type FlatRow,
} from "./features/virtual-list";
import { PageShell } from "./LayoutPrimitives";
import { errorText } from "./errorText";
import { Menu, MenuItem } from "./Menu";
import { ConfirmRow, PageHead, StatusLine, useNote, type Note } from "./ui";
import { WorkflowDetail } from "./ProofDrawer";
import { WorkflowRail, hasWorkflow } from "./WorkflowRail";
import { SyncConflictBadge } from "./features/sync/SyncConflictBadge";
import { findConflictForItem, useSyncConflicts } from "./features/sync/useSyncConflicts";
import {
  AttachFailed,
  WorkflowPicker,
  addCard,
  attachPick,
  type WorkflowPick,
} from "./WorkflowPicker";
import { ago } from "./ago";
import { startPoll } from "./features/poll/startPoll";
import { usePoll } from "./features/poll/usePoll";
import { hasUnsavedText, useDirtySource } from "./features/unsaved/useDirtySource";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import {
  BoardCardPreview,
  BoardDndProvider,
  BoardLaneSection,
  useBoardCard,
  type ActiveDrag,
} from "./features/workboard-drag/BoardDnd";
import {
  KEYBOARD_HELP,
  cardIdOf,
  cardKey,
  laneKey,
  laneOf,
  type DragTarget,
} from "./features/workboard-drag/dragTargets";
import { ToastStack } from "./features/toasts/ToastStack";
import { NO_NOTICES, pushToastOnly, spendAction, type Notice, type Notices } from "./notices";
import "./features/workboard/Workboard.css";

/** How long the Unlink Undo toast stays, matching Home triage Undo. */
const UNLINK_UNDO_MS = 6_000;

export type WorkboardKind = "cards" | "sessions";

export const BOARD_EMPTY = "No cards yet. A chat run files one here, or add your own.";
export const BOARD_HELP =
  `Drag a card to move it, or drop it on a card to put it above that one. ${KEYBOARD_HELP} Work puts the card in the chat box for you to send. Agent runs change the board too, and this page shows their changes within a few seconds.`;
/** How often the page checks whether the cabin saved the board. */
export const STAMP_EVERY_MS = 3000;
/** Longest "Left off" text on a compact card, like the cabin's meta line. */
const LEFT_OFF_MAX = 60;

const STEP_MARK: Record<BoardCard["steps"][number]["status"], string> = {
  done: "✓",
  doing: "→",
  planned: "·",
  skipped: "–",
  failed: "×",
};

function clip(text: string, max: number): string {
  const one = text.replace(/\s+/g, " ").trim();
  return one.length > max ? `${one.slice(0, max - 1)}…` : one;
}

type Lanes = { lane: BoardLane; label: string }[];

const DAY_MS = 86_400_000;
/** The bulk deletes the Archived view offers: all, then older than 30 or 90 days. */
export const BULK_DAYS = [0, 30, 90] as const;

export function bulkLabel(days: number): string {
  return days === 0 ? "Delete all archived" : `Delete archived older than ${days} days`;
}

/** How many archived cards a bulk delete of `days` takes, by the backend's rule. */
export function olderCount(cards: BoardCard[], days: number, now: number): number {
  return cards.filter((c) => c.archivedMs > 0 && now - c.archivedMs >= days * DAY_MS).length;
}

export function confirmText(n: number): string {
  return n === 1
    ? "Delete 1 archived card and its log for good?"
    : `Delete ${n} archived cards and their logs for good?`;
}

/** Cards whose title, detail or notes hold `query`, any case. */
export function findCards(cards: BoardCard[], query: string): BoardCard[] {
  const q = query.trim().toLowerCase();
  if (!q) return cards;
  return cards.filter((c) => [c.title, c.detail, c.notes].some((t) => t.toLowerCase().includes(q)));
}

export const findArchived = findCards;

/** The cabin's Workboards page on the same workboard.json. Every change goes
 * through the shared board lock and merge, so neither app overwrites the
 * other, and the page reloads when the file changes. `onWork` puts a card's
 * first message in the chat box. Resume picks a paused run up from its
 * checkpoint: an automation's or a background run's card goes on by itself
 * in the background, and any other card hands `onResume` its resume block to
 * send once in its chat. */
export function Workboard({
  onWork,
  onResume,
  resumable = true,
  onCards,
  onSwept,
  openCard,
  onOpenChat,
  onUndoToast,
}: {
  onWork: (prompt: string) => void;
  onResume?: (resume: { conversationId: string; prompt: string }) => void;
  /** False in the web app, where Resume stays on your computer. */
  resumable?: boolean;
  /** The chat-to-card map, after every load. */
  onCards?: (byChat: Record<string, string>) => void;
  /** The last tidy's note, after every load: it goes to the Notifications
   * menu, with Undo, instead of a banner here. */
  onSwept?: (swept: BoardSwept | null) => void;
  /** Opens this card, as the Activity dock asks. `n` repeats a request. */
  openCard?: { id: string; n: number };
  /** Opens a Sessions tile's conversation in Chat. */
  onOpenChat?: (id: string) => void;
  /** App-wide Undo toast for Unlink; without it, a local toastOnly Undo shows. */
  onUndoToast?: (message: string, onUndo: () => void, durationMs: number) => void;
}) {
  const [kind, setKind] = useState<WorkboardKind>("cards");
  const kindOrder: WorkboardKind[] = ["cards", "sessions"];
  function selectKind(next: WorkboardKind) {
    setKind(next);
    if (next === "sessions") setActiveQuery("");
  }
  const { onKeyDown: onKindTabsKeyDown } = useRovingTabs({
    onMove: (index) => selectKind(kindOrder[index] ?? kind),
  });
  const [page, setPage] = useState<BoardPage | null>(null);
  const {
    conflicts: syncConflicts,
    error: syncConflictsError,
    refresh: refreshSyncConflicts,
    resolve: resolveSyncConflict,
  } = useSyncConflicts();
  const [pick, setPick] = useState<WorkflowPick>(null);
  /** A card that was added but whose workflow did not start: Attach again. */
  const [reattach, setReattach] = useState<{ id: string; pick: NonNullable<WorkflowPick> } | null>(
    null,
  );
  const [title, setTitle] = useState("");
  const [detail, setDetail] = useState("");
  const { note, ok: noteOk, fail: noteFail, clear: noteClear } = useNote();
  const [cardNote, setCardNote] = useState<{ id: string; note: NonNullable<Note> } | null>(null);
  const [busy, setBusy] = useState(false);
  const [showArchived, setShowArchived] = useState(false);
  const [activeQuery, setActiveQuery] = useState("");
  const [query, setQuery] = useState("");
  /** A bulk delete waiting for its confirm: days, 0 for all. */
  const [bulk, setBulk] = useState<number | null>(null);
  const [dragging, setDragging] = useState<ActiveDrag | null>(null);
  const [dragOver, setDragOver] = useState<DragTarget | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [chatDrafts, setChatDrafts] = useState<Record<string, string>>({});
  const [blockDrafts, setBlockDrafts] = useState<Record<string, string | null>>({});
  const [stepsDrafts, setStepsDrafts] = useState<Record<string, string | null>>({});
  const [localNotices, setLocalNotices] = useState<Notices>(NO_NOTICES);
  const localUndoRef = useRef(new Map<string, () => void>());
  const localUndoSeqRef = useRef(0);
  const titleInput = useRef<HTMLInputElement>(null);
  const archivedListAnchor = useRef<HTMLDivElement>(null);
  const { scrollParent: archivedScrollParent, scrollMargin: archivedScrollMargin } =
    usePageShellScroll(archivedListAnchor);

  // The clock for "5m ago": read when the board or a log loads, and each minute.
  const [now, setNow] = useState(() => Date.now());
  usePoll(() => setNow(Date.now()), { intervalMs: 60_000 });

  const mutationGenRef = useRef(0);
  const busyRef = useRef(false);

  function reloadWorkboard() {
    noteClear();
    const gen = mutationGenRef.current;
    getWorkboard().then(
      (next) => {
        if (gen !== mutationGenRef.current) return;
        setPage(next);
        setNow(Date.now());
      },
      (err) => {
        if (gen === mutationGenRef.current) noteFail(err);
      },
    );
  }

  useEffect(() => {
    const gen = mutationGenRef.current;
    getWorkboard().then(
      (next) => {
        if (gen !== mutationGenRef.current) return;
        setPage(next);
        setNow(Date.now());
      },
      (err) => {
        if (gen === mutationGenRef.current) noteFail(err);
      },
    );
  }, [noteFail]);

  useEffect(() => {
    if (!open || dragging) return;
    function onKey(e: KeyboardEvent) {
      if (e.key !== "Escape" || e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      const target = e.target as HTMLElement | null;
      if (
        target?.closest(
          "input, textarea, [contenteditable='true'], [contenteditable=''], [role='menu'], [role='listbox'], select",
        )
      ) {
        return;
      }
      e.preventDefault();
      setOpen(null);
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, dragging]);

  useEffect(() => {
    if (page) onCards?.(cardsByChat(page));
  }, [page, onCards]);
  const swept = page?.swept ?? null;
  useEffect(() => {
    onSwept?.(swept);
  }, [swept, onSwept]);

  // The cabin may save meanwhile: check the file's mtime, reload on a change.
  const stamp = page?.stamp;
  useEffect(() => {
    if (stamp === undefined) return;
    let live = true;
    const stop = startPoll(() => {
      const gen = mutationGenRef.current;
      workboardStamp().then(
        (current) => {
          if (!live || gen !== mutationGenRef.current) return;
          if (current !== stamp) {
            getWorkboard().then(
              (next) => {
                if (live && gen === mutationGenRef.current) setPage(next);
              },
              () => {},
            );
          }
        },
        () => {},
      );
    }, { intervalMs: STAMP_EVERY_MS });
    return () => {
      live = false;
      stop();
    };
  }, [stamp]);

  // The Activity dock asked for a card: open it once per request.
  const [asked, setAsked] = useState<number>();
  if (openCard && openCard.n !== asked) {
    setAsked(openCard.n);
    setOpen(openCard.id);
  }

  function hasCard(nextPage: BoardPage | null, id: string): boolean {
    return Boolean(nextPage?.columns.some((col) => col.cards.some((c) => c.id === id)));
  }

  function setCardStatus(id: string, nextPage: BoardPage | null, msg: string, isError: boolean) {
    if (hasCard(nextPage, id)) {
      setCardNote({ id, note: { text: msg, error: isError } });
      noteClear();
    } else {
      setCardNote(null);
      if (isError) noteFail(msg);
      else noteOk(msg);
    }
  }

  function noteCardFail(id: string, err: unknown) {
    setCardStatus(id, page, errorText(err), true);
  }

  /** Throws when the change wasn't saved; the board's note says so too. */
  async function commit(work: () => Promise<BoardPage>, done?: string, cardId?: string): Promise<void> {
    if (busyRef.current) throw new Error("The board is still saving. Try again in a moment.");
    busyRef.current = true;
    mutationGenRef.current += 1;
    setBusy(true);
    try {
      const nextPage = await work();
      setPage(nextPage);
      if (done) {
        if (cardId) setCardStatus(cardId, nextPage, done, false);
        else {
          setCardNote(null);
          noteOk(done);
        }
      } else {
        if (cardId) setCardNote((prev) => (prev?.id === cardId ? null : prev));
        noteClear();
      }
    } catch (err) {
      // The cabin may have changed it; show what the file holds now.
      const latest = await getWorkboard().catch(() => null);
      if (latest) setPage(latest);
      if (cardId) {
        setCardStatus(cardId, latest ?? page, errorText(err), true);
      } else {
        setCardNote(null);
        noteFail(err);
      }
      throw err;
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function run(work: () => Promise<BoardPage>, done?: string, cardId?: string): Promise<boolean> {
    return commit(work, done, cardId).then(
      () => true,
      () => false,
    );
  }

  async function add(event: FormEvent) {
    event.preventDefault();
    if (!title.trim() || busy || busyRef.current) return;
    const done = pick ? "Added to Todo with its workflow." : "Added to Todo.";
    setReattach(null);
    const added = () => {
      setTitle("");
      setDetail("");
      setPick(null);
    };
    const work = async () => {
      try {
        return await addCard(title, detail, pick);
      } catch (err) {
        // The card exists: clear the form so Add card can't make a second.
        if (err instanceof AttachFailed && pick) {
          setReattach({ id: err.id, pick });
          added();
        }
        throw err;
      }
    };
    if (await run(work, done)) added();
  }

  async function attachAgain() {
    if (!reattach || busy || busyRef.current) return;
    const { id, pick: again } = reattach;
    const attach = async () => (await attachPick(id, again)) ?? getWorkboard();
    if (await run(attach, "Workflow attached.")) setReattach(null);
  }

  function act(card: BoardCard, what: BoardAct, done?: string) {
    return run(() => workboardAct(card.id, what), done, card.id);
  }

  const showUnlinkUndo = useCallback(
    (message: string, onUndo: () => void) => {
      if (onUndoToast) {
        onUndoToast(message, onUndo, UNLINK_UNDO_MS);
        return;
      }
      const undoId = `local:${++localUndoSeqRef.current}`;
      localUndoRef.current.set(undoId, onUndo);
      setLocalNotices((cur) =>
        pushToastOnly(cur, "info", message, Date.now(), {
          action: { kind: "undoHomeTriage", label: "Undo", id: undoId },
          from: "Workboard",
          durationMs: UNLINK_UNDO_MS,
        }),
      );
    },
    [onUndoToast],
  );

  function unlinkCard(card: BoardCard) {
    const chat = card.chat;
    if (!chat) return;
    void act(card, { kind: "unlink" }).then((ok) => {
      if (!ok) return;
      showUnlinkUndo(`Unlinked ${card.title}.`, () => {
        void act(card, { kind: "relink", chat }, `Restored chat link on ${card.title}.`);
      });
    });
  }

  function handleLocalNoticeAction(notice: Notice) {
    const action = notice.action;
    if (!action || action.kind !== "undoHomeTriage") return;
    setLocalNotices((cur) => spendAction(cur, notice.id));
    const undo = localUndoRef.current.get(action.id);
    if (!undo) return;
    localUndoRef.current.delete(action.id);
    undo();
  }

  function forgetLocalUndo(gone: Notice) {
    if (gone.action?.kind === "undoHomeTriage") localUndoRef.current.delete(gone.action.id);
  }

  function work(card: BoardCard) {
    return startWork(() => workboardWork(card.id), card.id);
  }

  async function startWork(start: () => Promise<BoardWork>, cardId?: string) {
    if (busyRef.current) return;
    busyRef.current = true;
    mutationGenRef.current += 1;
    setBusy(true);
    try {
      const started = await start();
      setPage(started.page);
      if (cardId) setCardNote((prev) => (prev?.id === cardId ? null : prev));
      noteClear();
      onWork(started.prompt);
    } catch (err) {
      const latest = await getWorkboard().catch(() => null);
      if (latest) setPage(latest);
      if (cardId) setCardStatus(cardId, latest ?? page, errorText(err), true);
      else noteFail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function resume(card: BoardCard) {
    if (busyRef.current) return;
    busyRef.current = true;
    mutationGenRef.current += 1;
    setBusy(true);
    try {
      // A cabin chat is not one of this app's: the card resumes in a new one.
      const started = await workboardResume(card.id, ownChat(card) ?? newConversationId());
      setPage(started.page);
      if (started.background) {
        setCardStatus(card.id, started.page, "Resumed in the background from where it left off.", false);
        return;
      }
      setCardNote((prev) => (prev?.id === card.id ? null : prev));
      noteClear();
      onResume?.({ conversationId: started.conversationId, prompt: started.prompt });
    } catch (err) {
      // A card that is gone leaves the page: show what the file holds now.
      const latest = await getWorkboard().catch(() => null);
      if (latest) setPage(latest);
      setCardStatus(card.id, latest ?? page, errorText(err), true);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  /** A drop: onto a card puts the dragged card just above it, onto a lane at its end. */
  function dropCard(id: string, what: BoardAct) {
    if (busy || filtered) return;
    const card = page?.columns.flatMap((c) => c.cards).find((c) => c.id === id);
    if (card) void act(card, what);
  }

  const total = page ? page.columns.reduce((n, c) => n + c.cards.length, 0) : 0;
  const filtered = activeQuery.trim().length > 0;
  const lanes = page ? page.columns.map((c) => ({ lane: c.lane, label: c.label })) : [];
  const filteredColumns = page
    ? page.columns.map((col) => ({
        ...col,
        cards: filtered ? findCards(col.cards, activeQuery) : col.cards,
      }))
    : [];
  const shown = filteredColumns.filter(
    (col) => col.lane !== "followUp" || col.cards.length > 0 || dragging,
  );
  const archivedFiltered = useMemo(
    () => (page ? findCards(page.archived, query) : []),
    [page, query],
  );
  const virtualizeArchived = shouldVirtualize(archivedFiltered.length);
  const archivedFlatRows = useMemo(
    (): FlatRow<BoardCard>[] =>
      archivedFiltered.map((item, i) => ({
        type: "item",
        key: item.id,
        item,
        itemIndex: i,
        setSize: archivedFiltered.length,
        posInSet: i + 1,
      })),
    [archivedFiltered],
  );
  const visibleTotal = shown.reduce((n, c) => n + c.cards.length, 0);
  // Keyboard drag walks these in reading order. Follow up's own cards are not
  // drop spots, so only its lane is.
  const dropOrder = shown.flatMap((col) => [
    ...(col.lane === "followUp" ? [] : col.cards.map((c) => cardKey(c.id))),
    laneKey(col.lane),
  ]);
  function describeSpot(key: string): string {
    const id = cardIdOf(key);
    if (id !== null) {
      const hit = page?.columns.flatMap((c) => c.cards).find((c) => c.id === id);
      return hit ? hit.title : "a card";
    }
    const lane = laneOf(key);
    return page?.columns.find((c) => c.lane === lane)?.label ?? "a lane";
  }

  return (
    <PageShell className="workboard" aria-label="Workboard">
      <div className="wb-topbar">
        <PageHead title="Workboard">
          Track tasks, active runs, and verified workflows across lanes.
        </PageHead>
        <div
          className="workboard-kinds"
          role="tablist"
          aria-label="Board kind"
          onKeyDown={onKindTabsKeyDown}
        >
          <button
            type="button"
            role="tab"
            aria-selected={kind === "cards"}
            tabIndex={kind === "cards" ? 0 : -1}
            className={kind === "cards" ? "active" : undefined}
            onClick={() => selectKind("cards")}
          >
            Cards
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={kind === "sessions"}
            tabIndex={kind === "sessions" ? 0 : -1}
            className={kind === "sessions" ? "active" : undefined}
            onClick={() => selectKind("sessions")}
          >
            Sessions
          </button>
        </div>
      </div>
      {kind === "sessions" ? (
        <SessionsBoard
          onOpenChat={(id) => {
            onOpenChat?.(id);
          }}
        />
      ) : (
        <>
      <div className="wb-composer">
        <form className="workboard-add" onSubmit={(e) => void add(e)}>
          <input
            ref={titleInput}
            aria-label="Card title"
            placeholder="Card title"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
          />
          <input
            aria-label="Card detail"
            placeholder="Detail (optional)"
            value={detail}
            onChange={(e) => setDetail(e.target.value)}
          />
          <WorkflowPicker value={pick} onChange={setPick} />
          <button type="submit" className="wb-primary-btn" disabled={busy || !title.trim()}>
            Add card
          </button>
        </form>
        <div className="wb-help-row">
          <p className="wb-help-text">{KEYBOARD_HELP}</p>
        </div>
      </div>
      <div className="wb-filter-bar">
        <input
          aria-label="Find an active card"
          placeholder="Find an active card"
          value={activeQuery}
          onChange={(e) => setActiveQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape" && activeQuery) {
              e.preventDefault();
              setActiveQuery("");
            }
          }}
        />
        {activeQuery && (
          <button type="button" className="quiet" onClick={() => setActiveQuery("")}>
            Clear
          </button>
        )}
      </div>
      <StatusLine note={note} />
      {reattach && (
        <button type="button" className="quiet" disabled={busy} onClick={() => void attachAgain()}>
          Attach again
        </button>
      )}
      {page?.queueNote && <p className="wb-queue-note">{page.queueNote}</p>}
      {page === null && !note && (
        <div className="wb-skel-grid" aria-busy="true">
          <span className="sr-only">Loading the workboard…</span>
          {[0, 1, 2].map((i) => (
            <div key={i} className="wb-skel-card" aria-hidden="true">
              <div className="wb-skel wb-skel--title" />
              <div className="wb-skel" />
              <div className="wb-skel wb-skel--short" />
            </div>
          ))}
        </div>
      )}
      {page === null && note && (
        <button type="button" className="quiet" onClick={reloadWorkboard}>
          Try again
        </button>
      )}
      {page && total === 0 && (
        <div className="wb-empty-state">
          <h2 className="wb-empty-title">Board is clear</h2>
          <p className="empty">{BOARD_EMPTY}</p>
          <button type="button" className="wb-primary-btn" onClick={() => titleInput.current?.focus()}>
            New card
          </button>
        </div>
      )}
      {page && total > 0 && visibleTotal === 0 && (
        <div className="wb-empty-state">
          <p className="empty">No active card matches.</p>
          <button type="button" className="quiet" onClick={() => setActiveQuery("")}>
            Clear filter
          </button>
        </div>
      )}
      {page && total > 0 && visibleTotal > 0 && (
        <BoardDndProvider
          active={dragging}
          over={dragOver}
          onActiveChange={setDragging}
          onOverChange={setDragOver}
          order={dropOrder}
          describe={describeSpot}
          onDrop={dropCard}
          preview={(id) => {
            const lifted = page.columns.find((c) => c.cards.some((c2) => c2.id === id));
            const card = lifted?.cards.find((c) => c.id === id);
            return card && lifted ? (
              <BoardCardPreview title={card.title} owner={card.owner} laneLabel={lifted.label} />
            ) : null;
          }}
        >
        <div className="board-columns" data-dragging={dragging ? "yes" : undefined}>
          {shown.map((col) => (
              <BoardLaneSection
                key={col.lane}
                lane={col.lane}
                label={col.label}
                className={col.lane === "followUp" ? "board-column follow-up" : "board-column"}
              >
                <div className="wb-col-head">
                  <h2>
                    {col.label}
                    {col.lane === "followUp" &&
                      col.cards.some((c) => c.fresh) &&
                      ` · ${col.cards.filter((c) => c.fresh).length} new`}
                  </h2>
                  <span className="wb-col-count" aria-hidden="true">
                    {col.cards.length}
                  </span>
                </div>
                {col.cards.length === 0 && <p className="wb-lane-empty">No cards</p>}
                <ul className="rows">
                  {col.cards.map((card, at) => (
                    <BoardCardRow
                      key={card.id}
                      card={card}
                      syncConflict={findConflictForItem(syncConflicts, "workboard_card", card.id)}
                      syncConflictRefreshError={syncConflictsError}
                      onRetrySyncConflicts={refreshSyncConflicts}
                      onResolveSyncConflict={resolveSyncConflict}
                      lane={col.lane}
                      lanes={lanes}
                      at={at}
                      count={col.cards.length}
                      busy={busy}
                      filtered={filtered}
                      now={now}
                      isOpen={open === card.id}
                      resumable={resumable && Boolean(onResume)}
                      cardNote={cardNote?.id === card.id ? cardNote.note : null}
                      chatDraft={chatDrafts[card.id] ?? ""}
                      onChatDraftChange={(next) =>
                        setChatDrafts((prev) => ({ ...prev, [card.id]: next }))
                      }
                      blockDraft={card.id in blockDrafts ? blockDrafts[card.id] : null}
                      onBlockDraftChange={(next) =>
                        setBlockDrafts((prev) => ({ ...prev, [card.id]: next }))
                      }
                      stepsDraft={card.id in stepsDrafts ? stepsDrafts[card.id] : null}
                      onStepsDraftChange={(next) =>
                        setStepsDrafts((prev) => ({ ...prev, [card.id]: next }))
                      }
                      onToggle={() => setOpen(open === card.id ? null : card.id)}
                      onAct={(what, done) => act(card, what, done)}
                      onCommit={(what, done) => commit(() => workboardAct(card.id, what), done, card.id)}
                      onUnlink={() => unlinkCard(card)}
                      onWork={() => void work(card)}
                      onResume={() => void resume(card)}
                      onPlaybook={(id, name) => void startWork(() => workboardPlaybook(card.id, id, name), card.id)}
                      onRecur={(choice) =>
                        void run(
                          () => workboardRecur(card.id, choice),
                          "It recurs now. Each run reports back on this card.",
                          card.id,
                        )
                      }
                      onNow={() => setNow(Date.now())}
                      onPage={(next) => {
                        mutationGenRef.current += 1;
                        setPage(next);
                      }}
                      onError={(err) => noteCardFail(card.id, err)}
                    />
                  ))}
                </ul>
              </BoardLaneSection>
            ))}
        </div>
        </BoardDndProvider>
      )}
      {page && page.archived.length > 0 && (
        <div className="board-archived">
          <div className="wb-archived-bar">
            <button
              type="button"
              className="quiet"
              aria-pressed={showArchived}
              onClick={() => {
                setShowArchived((v) => !v);
                setBulk(null);
              }}
            >
              Archived ({page.archived.length})
            </button>
            {showArchived && (
              <input
                aria-label="Find an archived card"
                placeholder="Find an archived card"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            )}
          </div>
          {showArchived && (
            <>
              <BulkDelete
                cards={page.archived}
                now={now}
                busy={busy}
                pending={bulk}
                onAsk={setBulk}
                onDelete={async (days) => {
                  const n = olderCount(page.archived, days, now);
                  if (await run(() => workboardDeleteArchived(days), `Deleted ${n} archived ${n === 1 ? "card" : "cards"}.`))
                    setBulk(null);
                }}
              />
              {virtualizeArchived ? (
                <div
                  ref={archivedListAnchor}
                  className="board-archived-virtual"
                  role="list"
                  aria-label="Archived cards"
                >
                  <VirtualList
                    rows={archivedFlatRows}
                    getScrollElement={() => archivedScrollParent}
                    scrollMargin={archivedScrollMargin}
                    stickyHeader={false}
                    estimateSize={() => 120}
                    renderRow={(row) =>
                      row.type === "item" ? (
                        <ArchivedRow
                          card={row.item}
                          busy={busy}
                          now={now}
                          onAct={(what, done) => act(row.item, what, done)}
                        />
                      ) : null
                    }
                    className="rows board-archived-list"
                    role="presentation"
                  />
                </div>
              ) : (
                <ul className="rows" aria-label="Archived cards">
                  {archivedFiltered.map((card) => (
                    <ArchivedRow
                      key={card.id}
                      card={card}
                      busy={busy}
                      now={now}
                      onAct={(what, done) => act(card, what, done)}
                    />
                  ))}
                </ul>
              )}
              {archivedFiltered.length === 0 && (
                <p className="card-status">No archived card matches.</p>
              )}
            </>
          )}
        </div>
      )}
        </>
      )}
      {!onUndoToast && (
        <ToastStack notices={localNotices} onAction={handleLocalNoticeAction} onDismiss={forgetLocalUndo} />
      )}
    </PageShell>
  );
}

type OnAct = (what: BoardAct, done?: string) => Promise<boolean>;

/** Delete for good, a second step so a stray click cannot remove a card. */
function DeleteButton({ card, busy, onAct }: { card: BoardCard; busy: boolean; onAct: OnAct }) {
  const [asking, setAsking] = useState(false);
  if (!asking) {
    return (
      <button type="button" className="quiet wb-delete-btn" disabled={busy} onClick={() => setAsking(true)}>
        Delete
      </button>
    );
  }
  return (
    <span className="board-confirm" role="group" aria-label="Delete this card?">
      <span>Delete this card for good?</span>
      <button
        type="button"
        className="danger"
        disabled={busy}
        onClick={() => void onAct({ kind: "delete" }, `Deleted ${card.title}.`)}
      >
        Delete card
      </button>
      <button type="button" className="quiet" onClick={() => setAsking(false)}>
        Keep
      </button>
    </span>
  );
}

/** The bulk deletes, each asking first with the count. None touches a card
 * on the board. */
function BulkDelete({
  cards,
  now,
  busy,
  pending,
  onAsk,
  onDelete,
}: {
  cards: BoardCard[];
  now: number;
  busy: boolean;
  pending: number | null;
  onAsk: (days: number | null) => void;
  onDelete: (days: number) => Promise<void>;
}) {
  if (pending !== null) {
    const n = olderCount(cards, pending, now);
    return (
      <span className="board-confirm" role="group" aria-label="Delete archived cards?">
        <span>{confirmText(n)}</span>
        <button type="button" className="danger" disabled={busy || n === 0} onClick={() => void onDelete(pending)}>
          Delete {n}
        </button>
        <button type="button" className="quiet" onClick={() => onAsk(null)}>
          Keep
        </button>
      </span>
    );
  }
  return (
    <div className="card-buttons" role="group" aria-label="Delete archived">
      {BULK_DAYS.filter((days) => olderCount(cards, days, now) > 0).map((days) => (
        <button key={days} type="button" className="quiet" disabled={busy} onClick={() => onAsk(days)}>
          {bulkLabel(days)}
        </button>
      ))}
    </div>
  );
}

function ArchivedRow({ card, busy, now, onAct }: { card: BoardCard; busy: boolean; now: number; onAct: OnAct }) {
  return (
    <li className="card board-card done" aria-label={card.title}>
      <div className="card-title">{card.title}</div>
      {card.archivedMs > 0 && <div className="card-status">Archived {ago(card.archivedMs, now)}</div>}
      <div className="card-buttons">
        <button
          type="button"
          className="wb-card-primary"
          disabled={busy}
          onClick={() => void onAct({ kind: "restore" }, `Restored ${card.title} to Todo.`)}
        >
          Restore
        </button>
        <DeleteButton card={card} busy={busy} onAct={onAct} />
      </div>
    </li>
  );
}

/** Compact secondary actions menu: notes, edit, move to lane, unlink, stop run,
 * archive, and delete. Arrow keys walk it, Escape closes it and returns focus to More. */
function CardMoreMenu({
  card,
  lane,
  lanes,
  busy,
  canStop,
  onNotes,
  onEdit,
  onMove,
  onUnlink,
  onStop,
  onArchive,
  onDelete,
}: {
  card: BoardCard;
  lane: BoardLane;
  lanes: Lanes;
  busy: boolean;
  canStop: boolean;
  onNotes: () => void;
  onEdit: () => void;
  onMove: (to: BoardLane) => void;
  onUnlink: () => void;
  onStop: () => void;
  onArchive: () => void;
  onDelete: () => void;
}) {
  const [open, setOpen] = useState(false);
  const wrap = useRef<HTMLSpanElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const dests = lanes.filter((l) => l.lane !== lane);

  useEffect(() => {
    if (open) menu.current?.querySelector<HTMLButtonElement>("button")?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    function onDown(event: globalThis.MouseEvent) {
      if (wrap.current && event.target instanceof Node && !wrap.current.contains(event.target)) {
        setOpen(false);
      }
    }
    document.addEventListener("mousedown", onDown, true);
    return () => document.removeEventListener("mousedown", onDown, true);
  }, [open]);

  function close() {
    setOpen(false);
    button.current?.focus();
  }

  return (
    <span ref={wrap} className="board-move">
      <button
        ref={button}
        type="button"
        className="quiet"
        aria-haspopup="menu"
        aria-expanded={open}
        disabled={busy}
        onClick={() => setOpen((v) => !v)}
      >
        More
      </button>
      {open && (
        <Menu ref={menu} className="board-menu" aria-label="More actions" onClose={close}>
          <MenuItem
            onClick={() => {
              setOpen(false);
              onNotes();
            }}
          >
            {card.notes ? "Edit notes" : "Add notes"}
          </MenuItem>
          <MenuItem
            onClick={() => {
              setOpen(false);
              onEdit();
            }}
          >
            Edit
          </MenuItem>
          {dests.map((d) => (
            <MenuItem
              key={d.lane}
              onClick={() => {
                close();
                onMove(d.lane);
              }}
            >
              {`Move to ${d.label}`}
            </MenuItem>
          ))}
          {card.chat && (
            <MenuItem
              onClick={() => {
                setOpen(false);
                onUnlink();
              }}
            >
              Unlink
            </MenuItem>
          )}
          {canStop && (
            <MenuItem
              onClick={() => {
                setOpen(false);
                onStop();
              }}
            >
              Stop run
            </MenuItem>
          )}
          <MenuItem
            onClick={() => {
              close();
              onArchive();
            }}
          >
            Archive
          </MenuItem>
          <MenuItem
            className="danger"
            onClick={() => {
              setOpen(false);
              onDelete();
            }}
          >
            Delete
          </MenuItem>
        </Menu>
      )}
    </span>
  );
}

/** An opened card: its steps, where it left off, Resume and Hand back for a
 * paused run, Move up and down, and its log, read only when you ask. */
function CardDetail({
  card,
  lane,
  at,
  count,
  busy,
  now,
  resumable,
  chatDraft,
  onChatDraftChange,
  blockDraft,
  onBlockDraftChange,
  stepsDraft,
  onStepsDraftChange,
  onAct,
  onWork,
  onResume,
  onPlaybook,
  onRecur,
  onNow,
  onPage,
  onError,
  checking,
  onChecking,
}: {
  card: BoardCard;
  lane: BoardLane;
  at: number;
  count: number;
  busy: boolean;
  now: number;
  resumable: boolean;
  chatDraft: string;
  onChatDraftChange: (next: string) => void;
  blockDraft: string | null;
  onBlockDraftChange: (next: string | null) => void;
  stepsDraft: string | null;
  onStepsDraftChange: (next: string | null) => void;
  checking: number | null;
  onChecking: (step: number | null) => void;
  onAct: OnAct;
  onWork: () => void;
  onResume: () => void;
  onPlaybook: (id: string, name: string) => void;
  onRecur: (choice: number) => void;
  onNow: () => void;
  onPage: (page: BoardPage) => void;
  onError: (err: unknown) => void;
}) {
  const [log, setLog] = useState<WorkLogLine[] | null>(null);

  async function readLog() {
    try {
      setLog(await workboardLog(card.id));
      onNow();
    } catch (err) {
      onError(err);
    }
  }

  return (
    <div className="work-open">
      <StatusTracker current={statusFromLane(lane)} label="Card status" />
      <CardTriage
        card={card}
        lane={lane}
        busy={busy}
        desktop={resumable}
        blocking={blockDraft}
        onBlockingChange={onBlockDraftChange}
        steps={stepsDraft}
        onStepsChange={onStepsDraftChange}
        onAct={onAct}
        onWork={onWork}
        onPlaybook={onPlaybook}
        onRecur={onRecur}
        onError={onError}
      />
      {card.userSteps && card.steps.length > 0 && <p className="card-status">Your plan</p>}
      {hasWorkflow(card) ? (
        <WorkflowDetail
          card={card}
          busy={busy}
          checking={checking}
          onChecking={onChecking}
          onPage={onPage}
          onError={onError}
        />
      ) : card.steps.length > 0 && (
        <>
          <TodoProgress
            done={card.progress[0]}
            total={card.steps.length}
            label={`${card.title} progress`}
            className="work-detail-progress"
          />
          <ol className="work-steps" aria-label="Steps">
            {card.steps.map((step, i) => {
              const checked = step.status === "done";
              return (
                <li key={i} className={`work-step ${step.status}`}>
                  <label className="work-step-check">
                    <input
                      type="checkbox"
                      checked={checked}
                      disabled={busy}
                      aria-label={step.text}
                      onChange={() =>
                        void onAct({ kind: "toggleStep", index: i, done: !checked })
                      }
                    />
                    <span className="work-mark" aria-hidden="true">
                      {STEP_MARK[step.status]}
                    </span>{" "}
                    <span>
                      {step.text}
                      {step.how && <span className="work-step-how"> — {step.how}</span>}
                    </span>
                    <span className="sr-only"> ({step.status})</span>
                  </label>
                </li>
              );
            })}
          </ol>
        </>
      )}
      {card.checkpoint && (
        <dl className="work-checkpoint" aria-label="Where it left off">
          {card.checkpoint.goal && (
            <>
              <dt>Goal</dt>
              <dd>{card.checkpoint.goal}</dd>
            </>
          )}
          {card.checkpoint.next && (
            <>
              <dt>Next</dt>
              <dd>{card.checkpoint.next}</dd>
            </>
          )}
          {card.checkpoint.blocker && (
            <>
              <dt>Stopped on</dt>
              <dd>{card.checkpoint.blocker}</dd>
            </>
          )}
          {card.checkpoint.refs.length > 0 && (
            <>
              <dt>Refs</dt>
              <dd>{card.checkpoint.refs.join(" · ")}</dd>
            </>
          )}
        </dl>
      )}
      {resumable && lane !== "followUp" && (
        <CardChat
          card={card}
          done={lane === "done"}
          draft={chatDraft}
          onDraftChange={onChatDraftChange}
          onPage={onPage}
          onError={onError}
        />
      )}
      <div className="card-buttons">
        {card.canResume && (
          <>
            {resumable && (
              <button type="button" disabled={busy} onClick={onResume}>
                Resume
              </button>
            )}
            <button
              type="button"
              disabled={busy}
              title="Make the card yours, back in Todo"
              onClick={() => void onAct({ kind: "handBack" }, "The card is yours now. It is in Todo.")}
            >
              Hand back
            </button>
          </>
        )}
        <button
          type="button"
          className="quiet"
          aria-expanded={log !== null}
          onClick={() => (log === null ? void readLog() : setLog(null))}
        >
          Log
        </button>
        <button
          type="button"
          className="quiet"
          disabled={busy || at <= 0}
          onClick={() => void onAct({ kind: "rank", up: true })}
        >
          Move up
        </button>
        <button
          type="button"
          className="quiet"
          disabled={busy || at >= count - 1}
          onClick={() => void onAct({ kind: "rank", up: false })}
        >
          Move down
        </button>
      </div>
      {log !== null && (
        <div className="work-log" aria-label="Log">
          {log.length === 0 ? (
            <p className="empty">No log yet.</p>
          ) : (
            <ol>
              {log.map((line, i) => (
                <li key={i}>
                  {ago(line.at, now)}
                  {line.kind ? ` · ${line.kind}` : ""} · {line.text}
                </li>
              ))}
            </ol>
          )}
          <button type="button" className="quiet" onClick={() => void readLog()}>
            Refresh
          </button>
        </div>
      )}
    </div>
  );
}

type CardText = { title: string; detail: string };

function BoardCardRow({
  card,
  syncConflict,
  syncConflictRefreshError,
  onRetrySyncConflicts,
  onResolveSyncConflict,
  lane,
  lanes,
  at,
  count,
  busy,
  filtered,
  now,
  isOpen,
  resumable,
  cardNote,
  chatDraft,
  onChatDraftChange,
  blockDraft,
  onBlockDraftChange,
  stepsDraft,
  onStepsDraftChange,
  onToggle,
  onAct,
  onCommit,
  onUnlink,
  onWork,
  onResume,
  onPlaybook,
  onRecur,
  onNow,
  onPage,
  onError,
}: {
  card: BoardCard;
  syncConflict?: import("./features/sync/syncApi").SyncConflictCopy;
  syncConflictRefreshError?: string | null;
  onRetrySyncConflicts?: () => void;
  onResolveSyncConflict?: (conflictId: string, choice: import("./features/sync/syncApi").ConflictChoice) => Promise<void>;
  lane: BoardLane;
  lanes: Lanes;
  at: number;
  count: number;
  busy: boolean;
  filtered: boolean;
  now: number;
  isOpen: boolean;
  resumable: boolean;
  cardNote: Note;
  chatDraft: string;
  onChatDraftChange: (next: string) => void;
  blockDraft: string | null;
  onBlockDraftChange: (next: string | null) => void;
  stepsDraft: string | null;
  onStepsDraftChange: (next: string | null) => void;
  onToggle: () => void;
  onAct: OnAct;
  /** `onAct` that throws the reason when the change wasn't saved. */
  onCommit: (what: BoardAct, done?: string) => Promise<void>;
  /** One-click unlink with Undo toast (no confirmation). */
  onUnlink: () => void;
  onWork: () => void;
  onResume: () => void;
  onPlaybook: (id: string, name: string) => void;
  onRecur: (choice: number) => void;
  onNow: () => void;
  onPage: (page: BoardPage) => void;
  onError: (err: unknown) => void;
}) {
  const [editing, setEditing] = useState<CardText & { base: CardText } | null>(null);
  const [notes, setNotes] = useState<{ text: string; base: string } | null>(null);
  const [editPick, setEditPick] = useState<WorkflowPick>(null);
  const [checking, setChecking] = useState<number | null>(null);
  const [confirmAction, setConfirmAction] = useState<null | "stop" | "delete">(null);
  const [done, total] = card.progress;
  const canDrag = !filtered && editing === null && notes === null;
  const canStop =
    (card.running || card.steps.some((s) => s.status === "planned" || s.status === "doing")) &&
    lane !== "done";
  const { attach, attachHandle, rowProps, handleProps, dragging, dropAbove } = useBoardCard(
    { id: card.id, lane },
    { draggable: !busy && canDrag, droppable: !filtered && lane !== "followUp" },
  );

  async function commitEdit(): Promise<void> {
    if (!editing) return;
    if (!editing.title.trim()) throw new Error("Give the card a title first.");
    await onCommit({ kind: "edit", title: editing.title, detail: editing.detail }, "Saved.");
    try {
      const page = await attachPick(card.id, editPick);
      if (page) onPage(page);
    } catch (err) {
      onError(err);
      throw err;
    }
    setEditPick(null);
    setEditing(null);
  }

  async function commitNotes(): Promise<void> {
    if (notes === null) return;
    await onCommit({ kind: "notes", notes: notes.text }, "Notes saved. Work hands them to the chat.");
    setNotes(null);
  }

  function saveEdit(event: FormEvent) {
    event.preventDefault();
    commitEdit().catch(() => {});
  }

  function saveNotes(event: FormEvent) {
    event.preventDefault();
    commitNotes().catch(() => {});
  }

  const editUnsaved =
    editing !== null &&
    (editPick !== null ||
      hasUnsavedText(editing.title, editing.base.title) ||
      hasUnsavedText(editing.detail, editing.base.detail));
  const notesUnsaved = notes !== null && hasUnsavedText(notes.text, notes.base);
  useDirtySource(`workboard:${card.id}`, editUnsaved || notesUnsaved ? `Card ${clip(card.title, LEFT_OFF_MAX)}` : null, {
    save: async () => {
      if (editUnsaved) await commitEdit();
      if (notesUnsaved) await commitNotes();
    },
    discard: () => {
      setEditPick(null);
      setEditing(null);
      setNotes(null);
    },
  });

  const meta: string[] = [];
  if (card.leftOff) meta.push(`Left off: ${clip(card.leftOff, LEFT_OFF_MAX)}`);
  if (card.updatedMs > 0) meta.push(`Updated ${ago(card.updatedMs, now)}`);
  if (card.chat) meta.push("Chat");

  return (
    <li
      ref={attach}
      className={card.fresh ? "card board-card fresh" : "card board-card"}
      aria-label={card.title}
      data-dragging={dragging ? "yes" : undefined}
      data-drop-above={dropAbove ? "yes" : undefined}
      {...rowProps}
    >
      {canDrag && (
        <button
          type="button"
          ref={attachHandle}
          className="card-grip"
          aria-label="Drag card"
          disabled={busy}
          {...handleProps}
        >
          <span aria-hidden="true">⠿</span>
        </button>
      )}
      {editing ? (
        <form className="board-edit" onSubmit={saveEdit}>
          <input
            aria-label="Title"
            value={editing.title}
            onChange={(e) => setEditing({ ...editing, title: e.target.value })}
          />
          <input
            aria-label="Detail"
            value={editing.detail}
            onChange={(e) => setEditing({ ...editing, detail: e.target.value })}
          />
          <WorkflowPicker
            value={editPick}
            onChange={setEditPick}
            noneLabel={card.workflow ? `Keep ${card.workflow.name}` : "No workflow"}
          />
          <div className="card-buttons">
            <button type="submit" disabled={busy || !editing.title.trim()}>
              Save
            </button>
            <button
              type="button"
              className="quiet"
              onClick={() => {
                setEditPick(null);
                setEditing(null);
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      ) : (
        <>
          <button type="button" className="work-head" aria-expanded={isOpen} onClick={onToggle}>
            {!hasWorkflow(card) && card.steps.length > 0 && (
              <span
                className="work-ring"
                role="img"
                aria-label={`${done} of ${total}`}
                style={{ "--fill": total ? done / total : 0 } as CSSProperties}
              />
            )}
            <span className="card-title">{card.title}</span>
            <svg className="work-caret" width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
              <path
                d="M4.25 2.5L7.75 6L4.25 9.5"
                stroke="currentColor"
                strokeWidth="1.5"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </button>
          {!hasWorkflow(card) && card.steps.length > 0 && (
            <TodoProgress
              done={done}
              total={card.steps.length}
              label={`${card.title} steps`}
              className="work-card-progress"
            />
          )}
          <div className="work-meta">
            {card.fresh && <span className="work-badge fresh">New</span>}
            <span className={`work-badge ${card.owner === "Agent" ? "agent" : "you"}`}>{card.owner}</span>
            {!hasWorkflow(card) && card.running && <span className="work-badge running">Running</span>}
            {card.kind && <span className="work-badge kind">{card.kind}</span>}
            {card.queued && <span className="work-badge queued">{card.queued}</span>}
            {priorityChip(card.priority) && (
              <span className={`work-badge priority ${card.priority}`}>{priorityChip(card.priority)}</span>
            )}
            {card.dueAt != null && (
              <span className="work-badge due" title={dueLocalValue(card.dueAt)}>
                Due {new Date(card.dueAt).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" })}
              </span>
            )}
            {syncConflict && onResolveSyncConflict && (
              <SyncConflictBadge
                conflict={syncConflict}
                refreshError={syncConflictRefreshError}
                onRetryRefresh={onRetrySyncConflicts}
                onResolve={onResolveSyncConflict}
              />
            )}
            {meta.length > 0 && <span className="card-status">{meta.join(" · ")}</span>}
          </div>
          {hasWorkflow(card) && (
            <WorkflowRail
              card={card}
              blocked={lane === "blocked"}
              checking={checking}
              busy={busy}
              onPage={onPage}
              onError={onError}
            />
          )}
          {card.detail && <div className="card-status">{card.detail}</div>}
          {card.result && (
            <details className="board-report board-result" open>
              <summary>Result</summary>
              <pre>{card.result}</pre>
            </details>
          )}
          {card.report && card.report !== card.result && (
            <details className="board-report">
              <summary>Latest report</summary>
              <pre>{card.report}</pre>
            </details>
          )}
          {card.notes && notes === null && <div className="board-notes">Notes: {card.notes}</div>}
        </>
      )}
      {notes !== null && (
        <form className="board-notes-edit" onSubmit={saveNotes}>
          <textarea
            aria-label="Notes for the agent"
            rows={3}
            value={notes.text}
            onChange={(e) => setNotes({ ...notes, text: e.target.value })}
          />
          <div className="card-buttons">
            <button type="submit" disabled={busy}>
              Save notes
            </button>
            <button type="button" className="quiet" onClick={() => setNotes(null)}>
              Cancel
            </button>
          </div>
        </form>
      )}
      {isOpen && editing === null && (
        <CardDetail
          card={card}
          lane={lane}
          at={at}
          count={count}
          busy={busy}
          now={now}
          resumable={resumable}
          chatDraft={chatDraft}
          onChatDraftChange={onChatDraftChange}
          blockDraft={blockDraft}
          onBlockDraftChange={onBlockDraftChange}
          stepsDraft={stepsDraft}
          onStepsDraftChange={onStepsDraftChange}
          onAct={onAct}
          onWork={onWork}
          onResume={onResume}
          onPlaybook={onPlaybook}
          onRecur={onRecur}
          onNow={onNow}
          onPage={onPage}
          onError={onError}
          checking={checking}
          onChecking={setChecking}
        />
      )}
      <StatusLine note={cardNote} className="note" />
      {editing === null && notes === null && confirmAction === "delete" && (
        <span className="board-confirm" role="group" aria-label="Delete this card?">
          <span>Delete this card for good?</span>
          <button
            type="button"
            className="danger"
            disabled={busy}
            onClick={() => {
              setConfirmAction(null);
              void onAct({ kind: "delete" }, `Deleted ${card.title}.`);
            }}
          >
            Delete card
          </button>
          <button type="button" className="quiet" onClick={() => setConfirmAction(null)}>
            Keep
          </button>
        </span>
      )}
      {editing === null && notes === null && confirmAction === "stop" && (
        <ConfirmRow
          question={`Stop running ${card.title}?`}
          action="Stop run"
          busy={busy}
          onConfirm={() => {
            setConfirmAction(null);
            void onAct({ kind: "cancel" }, `Stopped ${card.title}.`);
          }}
          onCancel={() => setConfirmAction(null)}
        />
      )}
      {editing === null && notes === null && confirmAction === null && (
        <div className="card-buttons">
          {lane !== "done" && (
            <button
              type="button"
              className={hasWorkflow(card) && lane === "blocked" ? "quiet" : "wb-card-primary"}
              disabled={busy}
              onClick={onWork}
            >
              Work
            </button>
          )}
          <CardMoreMenu
            card={card}
            lane={lane}
            lanes={lanes}
            busy={busy}
            canStop={canStop}
            onNotes={() => setNotes({ text: card.notes, base: card.notes })}
            onEdit={() => {
              setEditPick(null);
              const base = { title: card.title, detail: card.detail };
              setEditing({ ...base, base });
            }}
            onMove={(to) => void onAct({ kind: "move", to })}
            onUnlink={onUnlink}
            onStop={() => setConfirmAction("stop")}
            onArchive={() => void onAct({ kind: "archive" }, `Archived ${card.title}.`)}
            onDelete={() => setConfirmAction("delete")}
          />
        </div>
      )}
    </li>
  );
}
