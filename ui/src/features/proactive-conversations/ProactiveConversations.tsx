import { useCallback, useEffect, useId, useRef, useState } from "react";
import { PRODUCT_NAME } from "../../brand";
import { errorText } from "../../errorText";
import { inShell, subscribe } from "../../transport";
import { usePoll } from "../poll/usePoll";
import {
  actOnProactive,
  DIAL_CHANGED,
  DIALS,
  getDial,
  loadProactive,
  PROACTIVE_EVENT,
  saveDial,
  type ProactiveConversation,
  type ProactiveDial,
} from "./api";
import "./proactive-conversations.css";

export function ProactiveDialSetting() {
  const id = useId();
  const [dial, setDial] = useState<ProactiveDial | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!inShell()) return;
    let live = true;
    getDial().then(
      (next) => {
        if (live && DIALS.some((d) => d.value === next)) setDial(next);
      },
      () => {
        // Phones and older desktop builds do not offer proactive conversations.
      },
    );
    return () => {
      live = false;
    };
  }, []);

  if (dial === null) return null;
  const selected = DIALS.find((d) => d.value === dial);

  async function change(next: ProactiveDial) {
    setSaving(true);
    setError(null);
    try {
      setDial(await saveDial(next));
    } catch (err) {
      setError(errorText(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="proactive-dial">
      <label htmlFor={id}>Proactive conversations</label>
      <select
        id={id}
        value={dial}
        disabled={saving}
        aria-describedby={`${id}-note`}
        onChange={(e) => {
          const next = DIALS.find((d) => d.value === e.target.value);
          if (next) void change(next.value);
        }}
      >
        {DIALS.map((d) => (
          <option key={d.value} value={d.value}>
            {d.label}
          </option>
        ))}
      </select>
      <p className="note" id={`${id}-note`}>
        {selected?.note} {PRODUCT_NAME} waits during games, fullscreen apps and quiet hours, and sends at most two
        proactive notifications a day. Dismissing a conversation makes the next one wait longer.
      </p>
      {error && (
        <p className="note warn" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export function ProactiveConversationBanner({
  onOpen,
  openedId,
  suppressed = false,
}: {
  onOpen: (id: string) => void;
  /** The saved chat the user last opened, from here or from History. */
  openedId?: string;
  suppressed?: boolean;
}) {
  const [pending, setPending] = useState<ProactiveConversation[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const sequence = useRef(0);
  const acting = useRef(false);
  const opened = useRef(openedId);

  const refresh = useCallback(() => {
    if (!inShell() || acting.current) return;
    const n = ++sequence.current;
    loadProactive().then(
      async (view) => {
        if (n !== sequence.current) return;
        let next = view?.pending ?? [];
        const current = next.find((p) => p.conversationId === opened.current);
        if (current) {
          await actOnProactive(current.conversationId, "open");
          next = next.filter((p) => p.conversationId !== current.conversationId);
        }
        if (n === sequence.current) setPending(next);
      },
      () => {
        if (n === sequence.current) setPending([]);
      },
    );
  }, []);

  useEffect(() => {
    opened.current = openedId;
    if (!inShell()) return;
    let live = true;
    let stop: (() => void) | undefined;
    refresh();
    void subscribe(PROACTIVE_EVENT, refresh).then(
      (unlisten) => {
        if (live) stop = unlisten;
        else unlisten();
      },
      () => {},
    );
    window.addEventListener(DIAL_CHANGED, refresh);
    return () => {
      live = false;
      sequence.current += 1;
      stop?.();
      window.removeEventListener(DIAL_CHANGED, refresh);
    };
  }, [openedId, refresh]);

  usePoll(refresh, { intervalMs: 10_000 });

  const item = pending[pending.length - 1];
  if (!item || suppressed) return null;

  async function act(action: "open" | "dismiss", conversationId: string) {
    if (acting.current) return;
    acting.current = true;
    sequence.current += 1;
    setBusy(true);
    setError(null);
    try {
      await actOnProactive(conversationId, action);
      setPending((now) => now.filter((p) => p.conversationId !== conversationId));
      if (action === "open") onOpen(conversationId);
    } catch (err) {
      setError(errorText(err));
    } finally {
      acting.current = false;
      setBusy(false);
    }
  }

  return (
    <aside className="proactive-conversation" aria-label="Proactive conversation" aria-live="polite">
      <h2>{item.title}</h2>
      <p>{item.text}</p>
      <p className="proactive-conversation-why">{item.provenance}</p>
      {error && (
        <p className="note warn" role="alert">
          {error}
        </p>
      )}
      <div className="proactive-conversation-actions">
        <button type="button" disabled={busy} onClick={() => void act("open", item.conversationId)}>
          Open chat
        </button>
        <button type="button" disabled={busy} onClick={() => void act("dismiss", item.conversationId)}>
          Dismiss
        </button>
      </div>
    </aside>
  );
}
