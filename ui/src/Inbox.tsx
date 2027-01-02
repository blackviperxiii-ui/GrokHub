import { useCallback, useEffect, useId, useRef, useState } from "react";
import { answerInbox, decisionInbox, listChats, type Decision } from "./api";
import { errorText } from "./errorText";
import { AgentInbox } from "./features/agent-inbox/AgentInbox";
import "./features/decision-inbox/Inbox.css";
import { startPoll } from "./features/poll/startPoll";
import { ConfirmRow } from "./ui";

type InboxDecision = Decision & { fullWhat?: string };

function rowKey(row: InboxDecision): string {
  return `${row.kind}:${row.id}`;
}

function fullTextOf(row: InboxDecision): string {
  return row.fullWhat ?? row.what;
}

/** The cabin's needs-attention words (`motion::needs_attention_summary`). */
export function needsLine(count: number): string {
  if (count === 1) return "1 thing needs a decision";
  return `${count} things need a decision`;
}

/** The decision inbox (Order 733, the cabin's Pactwatch inbox): one line
 * over the chat — how much waits on you — opening into one row per
 * decision. Rows answer through the same path as their cards; an elicit's
 * row opens its chat instead, and its Deny cancels the ask. Hard rows
 * never offer Always. */
export function Inbox({ onOpenChat }: { onOpenChat: (chatId: string) => void }) {
  return (
    <>
      <DecisionInbox onOpenChat={onOpenChat} />
      <AgentInbox onOpenChat={onOpenChat} />
    </>
  );
}

function InboxRow({
  row,
  chatTitle,
  rowBusy,
  confirmingHard,
  expanded,
  onOpenChat,
  onToggleExpand,
  onStartHardConfirm,
  onCancelHardConfirm,
  onAnswer,
}: {
  row: InboxDecision;
  chatTitle: string;
  rowBusy: boolean;
  confirmingHard: boolean;
  expanded: boolean;
  onOpenChat: (chatId: string) => void;
  onToggleExpand: () => void;
  onStartHardConfirm: () => void;
  onCancelHardConfirm: () => void;
  onAnswer: (approve: boolean) => void;
}) {
  const detailId = useId();
  const textRef = useRef<HTMLSpanElement | null>(null);
  const [visuallyClipped, setVisuallyClipped] = useState(false);

  useEffect(() => {
    const el = textRef.current;
    if (!el) return;
    let rafId = 0;
    const measure = () => {
      rafId = 0;
      const node = textRef.current;
      if (!node) return;
      const clipped = node.scrollWidth > node.clientWidth;
      setVisuallyClipped((prev) => (prev === clipped ? prev : clipped));
    };
    const schedule = () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(measure);
    };
    schedule();
    window.addEventListener("resize", schedule);
    const observer =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(schedule) : null;
    observer?.observe(el);
    return () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      window.removeEventListener("resize", schedule);
      observer?.disconnect();
    };
  }, [row.what]);

  const fullText = fullTextOf(row);
  const needsExpand =
    fullText !== row.what || /[\r\n]/.test(fullText) || visuallyClipped;
  const showToggle = needsExpand || expanded;
  const showExpandedDetail = expanded && !confirmingHard;

  return (
    <li className={row.hard ? "inbox-row hard" : "inbox-row"}>
      <button
        type="button"
        className="inbox-what"
        onClick={() => row.chatId && onOpenChat(row.chatId)}
      >
        <span ref={textRef} className="inbox-text">
          {row.what}
        </span>
        <span className="inbox-chat">{chatTitle}</span>
      </button>
      {confirmingHard ? (
        <ConfirmRow
          question="Approve this sensitive action?"
          detail={<span className="inbox-confirm-detail">{fullText}</span>}
          action="Approve"
          busy={rowBusy}
          onConfirm={() => onAnswer(true)}
          onCancel={onCancelHardConfirm}
        />
      ) : (
        <span className="inbox-buttons">
          {showToggle && (
            <button
              type="button"
              className="quiet inbox-toggle"
              aria-expanded={expanded}
              aria-controls={detailId}
              onClick={onToggleExpand}
            >
              {expanded ? "Hide full request" : "Show full request"}
            </button>
          )}
          {row.kind === "elicit" ? (
            <>
              <button
                type="button"
                aria-label={`Open: ${row.what}`}
                disabled={rowBusy}
                onClick={() => onOpenChat(row.chatId)}
              >
                Open
              </button>
              <button
                type="button"
                className="quiet danger"
                aria-label={`Deny: ${row.what}`}
                disabled={rowBusy}
                onClick={() => onAnswer(false)}
              >
                Deny
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                aria-label={`Approve: ${row.what}`}
                disabled={rowBusy}
                onClick={() => (row.hard ? onStartHardConfirm() : onAnswer(true))}
              >
                Approve
              </button>
              <button
                type="button"
                className="quiet danger"
                aria-label={`Deny: ${row.what}`}
                disabled={rowBusy}
                onClick={() => onAnswer(false)}
              >
                Deny
              </button>
            </>
          )}
        </span>
      )}
      <div id={detailId} className="inbox-full" hidden={!showExpandedDetail}>
        {showExpandedDetail ? fullText : null}
      </div>
    </li>
  );
}

function DecisionInbox({ onOpenChat }: { onOpenChat: (chatId: string) => void }) {
  const [rows, setRows] = useState<InboxDecision[]>([]);
  const [titles, setTitles] = useState<Record<string, string>>({});
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busyIds, setBusyIds] = useState<Set<string>>(() => new Set());
  const busyRef = useRef<Set<string>>(new Set());
  const [confirmKey, setConfirmKey] = useState<string | null>(null);
  const [expandedKeys, setExpandedKeys] = useState<Set<string>>(() => new Set());

  const refresh = useCallback(() => {
    // The async boundary keeps a shell without the command (the web app
    // before it pairs, an older build) from throwing in the effect.
    Promise.resolve()
      .then(() => decisionInbox())
      .then((next) => {
        const filtered: InboxDecision[] = next.filter(
          (r) => !busyRef.current.has(rowKey(r)),
        );
        const present = new Set(filtered.map(rowKey));
        setRows(filtered);
        setExpandedKeys((prev) => {
          if (prev.size === 0) return prev;
          let changed = false;
          const kept = new Set<string>();
          for (const key of prev) {
            if (present.has(key)) kept.add(key);
            else changed = true;
          }
          return changed ? kept : prev;
        });
        setConfirmKey((prev) => (prev && present.has(prev) ? prev : null));
      })
      .catch(() => {
        // The inbox is a mirror; a failed read just leaves the last list.
      });
  }, []);

  useEffect(() => {
    refresh();
    return startPoll(refresh, { intervalMs: 5000 });
  }, [refresh]);

  useEffect(() => {
    Promise.resolve()
      .then(() => listChats())
      .then((chats) => setTitles(Object.fromEntries(chats.map((c) => [c.id, c.title]))))
      .catch(() => {});
  }, [rows.length]);

  if (rows.length === 0) return null;

  async function answer(row: InboxDecision, approve: boolean) {
    const key = rowKey(row);
    if (busyRef.current.has(key)) return;
    busyRef.current.add(key);
    setBusyIds((prev) => new Set(prev).add(key));
    setConfirmKey((prev) => (prev === key ? null : prev));
    setError(null);
    const snapshot = row;
    setRows((prev) => prev.filter((r) => rowKey(r) !== key));
    try {
      const out = await answerInbox(row.chatId, row.id, row.kind, approve);
      setExpandedKeys((prev) => {
        if (!prev.has(key)) return prev;
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
      if (out.startsWith("open:")) onOpenChat(out.slice("open:".length));
    } catch (err) {
      setError(errorText(err));
      setRows((prev) => (prev.some((r) => rowKey(r) === key) ? prev : [...prev, snapshot]));
    } finally {
      busyRef.current.delete(key);
      setBusyIds((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
      refresh();
    }
  }

  function toggleExpand(key: string) {
    setExpandedKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function chatLabel(row: InboxDecision): string {
    return titles[row.chatId] || "Chat";
  }

  return (
    <div className="inbox" role="region" aria-label="Decision inbox">
      <button
        type="button"
        className="inbox-line"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
      >
        {needsLine(rows.length)}
      </button>
      {open && (
        <ul className="inbox-rows">
          {rows.map((row) => {
            const key = rowKey(row);
            return (
              <InboxRow
                key={key}
                row={row}
                chatTitle={chatLabel(row)}
                rowBusy={busyIds.has(key)}
                confirmingHard={
                  row.hard && row.kind === "permission" && confirmKey === key
                }
                expanded={expandedKeys.has(key)}
                onOpenChat={onOpenChat}
                onToggleExpand={() => toggleExpand(key)}
                onStartHardConfirm={() => setConfirmKey(key)}
                onCancelHardConfirm={() => setConfirmKey(null)}
                onAnswer={(approve) => void answer(row, approve)}
              />
            );
          })}
        </ul>
      )}
      {error && (
        <p className="inbox-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
