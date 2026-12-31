import { useEffect, useState } from "react";
import {
  ensureChatAttachment,
  listChatDeferredAttachments,
  onSyncApplied,
  type BlobFetchStatus,
  type DeferredAttachment,
} from "../../api";

const OFFLINE = "Available when another device is online";

/** Inline deferred large attachments for the open chat — Retry pulls bytes. */
export function DeferredAttachments({ conversationId }: { conversationId: string }) {
  const [items, setItems] = useState<DeferredAttachment[]>([]);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  useEffect(() => {
    if (!conversationId) return;
    let live = true;
    function load() {
      void listChatDeferredAttachments(conversationId).then(
        (list) => {
          if (live) setItems(Array.isArray(list) ? list : []);
        },
        () => {
          if (live) setItems([]);
        },
      );
    }
    load();
    const un = onSyncApplied(() => {
      if (live) load();
    });
    return () => {
      live = false;
      void un.then(
        (off) => off(),
        () => {},
      );
    };
  }, [conversationId]);

  if (!conversationId || items.length === 0) return null;

  async function retry(item: DeferredAttachment) {
    setBusy(item.sha256);
    setNote(null);
    try {
      const status: BlobFetchStatus = await ensureChatAttachment(item.sessionId, item.name);
      if (status === "ready") {
        const list = await listChatDeferredAttachments(conversationId);
        setItems(Array.isArray(list) ? list : []);
      } else if (status === "unavailableOffline") {
        setNote(OFFLINE);
      } else {
        setNote("Pulling…");
        const list = await listChatDeferredAttachments(conversationId);
        setItems(Array.isArray(list) ? list : []);
      }
    } catch (err) {
      setNote(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div className="deferred-attachments" role="status">
      {items.map((item) => (
        <div key={`${item.sessionId}:${item.name}`} className="deferred-attachments-row">
          <span className="deferred-attachments-name">{item.name}</span>
          <span className="deferred-attachments-hint">{OFFLINE}</span>
          <button
            type="button"
            className="ghost"
            disabled={busy === item.sha256}
            onClick={() => void retry(item)}
          >
            {busy === item.sha256 ? "Retrying…" : "Retry"}
          </button>
        </div>
      ))}
      {note && (
        <p className="note" data-testid="deferred-status-note">
          {note}
        </p>
      )}
    </div>
  );
}
