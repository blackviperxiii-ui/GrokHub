import { useEffect, useRef, useState } from "react";
import { RotateCcw, X } from "lucide-react";
import { errorText } from "../../errorText";
import { chatSessionLeft, chatSessionResume, type ChatSessionLeft } from "./api";

function leftOffSummary(left: ChatSessionLeft): string {
  if (left.blocker) return `Blocked: ${left.blocker}`;
  if (left.next) return left.next;
  if (left.goal) return left.goal;
  return left.ask ?? "";
}

/** Session-resume chip for a project chat that has a saved checkpoint (`code_keep`).
 * Shows nothing when no session checkpoint exists (repo status lives in ProjectHeader). */
export function ProjectResumeChip({
  conversationId,
  enabled,
  busy,
  onResume,
}: {
  conversationId: string;
  enabled: boolean;
  busy: boolean;
  onResume: (prompt: string) => void;
}) {
  const [loaded, setLoaded] = useState<{ chat: string; left: ChatSessionLeft | null }>({
    chat: "",
    left: null,
  });
  const [dismissedFor, setDismissedFor] = useState("");
  const [resuming, setResuming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seqRef = useRef(0);

  useEffect(() => {
    if (!enabled || busy) return;
    const seq = ++seqRef.current;
    const chat = conversationId;
    chatSessionLeft(chat).then(
      (left) => {
        if (seqRef.current === seq) setLoaded({ chat, left });
      },
      () => {
        if (seqRef.current === seq) setLoaded({ chat, left: null });
      },
    );
  }, [conversationId, enabled, busy]);

  if (!enabled || busy) return null;
  if (loaded.chat !== conversationId || !loaded.left) return null;
  if (dismissedFor === conversationId) return null;

  const summary = leftOffSummary(loaded.left);

  async function resume() {
    if (resuming) return;
    setResuming(true);
    setError(null);
    try {
      const prompt = await chatSessionResume(conversationId);
      setDismissedFor(conversationId);
      onResume(prompt);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setResuming(false);
    }
  }

  return (
    <div className="chat-project-resume" role="region" aria-label="Session resume">
      <button
        type="button"
        className="chip chat-project-resume-btn"
        disabled={resuming}
        onClick={() => void resume()}
      >
        <RotateCcw size={13} strokeWidth={1.8} aria-hidden />
        <span>Resume session</span>
      </button>
      {summary && (
        <span className="chat-project-resume-summary" title={summary}>
          {summary}
        </span>
      )}
      <button
        type="button"
        className="quiet chat-project-resume-dismiss"
        aria-label="Dismiss session resume"
        disabled={resuming}
        onClick={() => setDismissedFor(conversationId)}
      >
        <X size={14} strokeWidth={1.8} aria-hidden />
      </button>
      {error && (
        <span className="note warn" role="status">
          {error}
        </span>
      )}
    </div>
  );
}
