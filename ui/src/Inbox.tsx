import { useCallback, useEffect, useRef, useState } from "react";
import { answerInbox, decisionInbox, listChats, type Decision } from "./api";
import { errorText } from "./errorText";
import { AgentInbox } from "./features/agent-inbox/AgentInbox";
import { startPoll } from "./features/poll/startPoll";
import { ConfirmRow } from "./ui";

function rowKey(row: Decision): string {
  return `${row.kind}:${row.id}`;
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

function DecisionInbox({ onOpenChat }: { onOpenChat: (chatId: string) => void }) {
  const [rows, setRows] = useState<Decision[]>([]);
  const [titles, setTitles] = useState<Record<string, string>>({});
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busyIds, setBusyIds] = useState<Set<string>>(() => new Set());
  const busyRef = useRef<Set<string>>(new Set());
  const [confirmKey, setConfirmKey] = useState<string | null>(null);

  const refresh = useCallback(() => {
    // The async boundary keeps a shell without the command (the web app
    // before it pairs, an older build) from throwing in the effect.
    Promise.resolve()
      .then(() => decisionInbox())
      .then((next) => setRows(next.filter((r) => !busyRef.current.has(rowKey(r)))))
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

  async function answer(row: Decision, approve: boolean) {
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

  function chatLabel(row: Decision): string {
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
            const rowBusy = busyIds.has(key);
            const confirmingHard = row.hard && row.kind === "permission" && confirmKey === key;
            return (
              <li key={key} className={row.hard ? "inbox-row hard" : "inbox-row"}>
                <button
                  type="button"
                  className="inbox-what"
                  title={row.what}
                  onClick={() => row.chatId && onOpenChat(row.chatId)}
                >
                  <span className="inbox-text">{row.what}</span>
                  <span className="inbox-chat">{chatLabel(row)}</span>
                </button>
                {confirmingHard ? (
                  <ConfirmRow
                    question="Approve this sensitive action?"
                    action="Approve"
                    busy={rowBusy}
                    onConfirm={() => void answer(row, true)}
                    onCancel={() => setConfirmKey(null)}
                  />
                ) : (
                  <span className="inbox-buttons">
                    {row.kind === "elicit" ? (
                      <>
                        <button type="button" disabled={rowBusy} onClick={() => onOpenChat(row.chatId)}>
                          Open
                        </button>
                        <button
                          type="button"
                          className="quiet danger"
                          disabled={rowBusy}
                          onClick={() => void answer(row, false)}
                        >
                          Deny
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          type="button"
                          disabled={rowBusy}
                          onClick={() => (row.hard ? setConfirmKey(key) : void answer(row, true))}
                        >
                          Approve
                        </button>
                        <button
                          type="button"
                          className="quiet danger"
                          disabled={rowBusy}
                          onClick={() => void answer(row, false)}
                        >
                          Deny
                        </button>
                      </>
                    )}
                  </span>
                )}
              </li>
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
