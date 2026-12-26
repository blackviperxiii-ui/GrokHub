import { useEffect, useRef, useState } from "react";
import { getQueue, onTasksChanged, type QueueTask } from "../../api";
import { onRunEvent } from "./runBus";
import {
  emptyRun,
  noteChatEvent,
  noteHelpers,
  phaseLabel,
  runFooter,
  startRun,
  type RunNote,
} from "./runPhase";
import "./run-phase.css";

function helpersOf(tasks: QueueTask[]): QueueTask[] {
  return tasks.filter((task) => task.model !== undefined);
}

/**
 * Phase pill and footer for a turn that uses helpers. A plain turn shows
 * neither. Reads the queue when this chat's tasks change.
 */
export function RunPhaseBar({
  conversationId,
  runSeq,
}: {
  conversationId: string;
  runSeq: number;
}) {
  const [note, setNote] = useState<RunNote>(emptyRun);
  const [helpers, setHelpers] = useState<QueueTask[]>([]);
  const helpersRef = useRef(helpers);
  const seqRef = useRef(0);
  helpersRef.current = helpers;

  useEffect(() => {
    setNote(emptyRun());
    setHelpers([]);
    seqRef.current = 0;
  }, [conversationId]);

  useEffect(() => {
    if (runSeq === 0 || runSeq === seqRef.current) return;
    seqRef.current = runSeq;
    const known = helpersRef.current.map((task) => task.id);
    setNote((prev) => startRun(prev, known, Date.now()));
  }, [runSeq]);

  useEffect(() => {
    let dropped = false;
    let stopChat: (() => void) | undefined;
    let stopTasks: (() => void) | undefined;
    const load = () => {
      getQueue(conversationId).then(
        (queue: { tasks?: QueueTask[] } | null) => {
          if (dropped) return;
          const next = helpersOf(queue?.tasks ?? []);
          setHelpers(next);
          setNote((prev) => noteHelpers(prev, next));
        },
        () => {},
      );
    };
    stopChat = onRunEvent(({ conversationId: id, event }) => {
      if (dropped || id !== conversationId) return;
      setNote((prev) => noteChatEvent(prev, event, Date.now()));
    });
    void onTasksChanged((changed) => {
      if (!dropped && changed === conversationId) load();
    }).then((unlisten) => {
      if (dropped) unlisten();
      else {
        stopTasks = unlisten;
        load();
      }
    }, () => {
      if (!dropped) load();
    });
    return () => {
      dropped = true;
      stopChat?.();
      stopTasks?.();
    };
  }, [conversationId]);

  const label = phaseLabel(note, helpers);
  const footer = runFooter(note, helpers, Date.now());
  if (!label && !footer) return null;
  return (
    <div className="run-phase">
      {label && (
        <p className="run-phase-pill" role="status">
          {label}
        </p>
      )}
      {footer && (
        <p className="run-phase-footer">
          <span>{footer.time}</span>
          {footer.sources !== null && <span>{footer.sources === 1 ? "1 source" : `${footer.sources} sources`}</span>}
          {footer.tokens !== null && <span>{footer.tokens} tokens</span>}
        </p>
      )}
    </div>
  );
}
