import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import {
  onAiReviewStatus,
  onSessionChange,
  sessionAiReview,
  sessionAiReviewCancel,
  sessionAiReviewDecide,
  sessionEdit,
  sessionFix,
  sessionRevert,
  sessionSync,
  sessionTune,
  type AiReviewDecideRequest,
  type AutoTuneReviewResult,
  type SessionReply,
  type SessionSelection,
  type SettingValue,
  type SlicerSession,
  type TuneGoal,
  type TuneReport,
} from "./sessionApi";

/** Dragging a model on the plate changes the selection many times a second. */
const SETTLE_MS = 200;
/** Default soft budget on GPU-accelerated hardware before showing "still running". */
export const SOFT_BUDGET_GPU_MS = 8_000;
/** Soft budget on CPU-only hardware. */
export const SOFT_BUDGET_CPU_MS = 15_000;

export type AiReviewPhase =
  | "idle"
  | "reviewing"
  | "escalating"
  | "slow"
  | "proposals"
  | "looksGood"
  | "allDropped"
  | "fallback"
  | "skipped"
  | "applied";

interface ReviewTrack {
  phase: AiReviewPhase;
  result: AutoTuneReviewResult | null;
  about: string | null;
  appliedReviewId: string | null;
  appliedCount: number;
  canUndo: boolean;
  note: string | null;
}

const IDLE_REVIEW: ReviewTrack = {
  phase: "idle",
  result: null,
  about: null,
  appliedReviewId: null,
  appliedCount: 0,
  canUndo: false,
  note: null,
};

/** The live setup the Slicer tab shares with Print Lab Chat. `session` stays
 * null where the app can't share one, and the tab then works on its own.
 * `onAdopt` gets each state that already knows what the tab shows. */
export function useSlicerSession(
  selection: SessionSelection | null,
  onAdopt: (state: SlicerSession) => void,
  options?: { softBudgetMs?: number },
) {
  const [session, setSession] = useState<SlicerSession | null>(null);
  const [notes, setNotes] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [synced, setSynced] = useState<string | null>(null);
  // The pick the app refused to take in.
  const [refused, setRefused] = useState<string | null>(null);
  const [saving, setSaving] = useState(0);
  const [tuned, setTuned] = useState<{ report: TuneReport; about: string | null } | null>(null);
  const [tuning, setTuning] = useState(false);
  const [review, setReview] = useState<ReviewTrack>(IDLE_REVIEW);
  const wanted = selection === null ? null : JSON.stringify(selection);
  const softBudgetOverride = options?.softBudgetMs;

  const now = useRef({
    latest: null as SlicerSession | null,
    saving: 0,
    synced: null as string | null,
    wanted,
    onAdopt,
    syncTimer: null as ReturnType<typeof setTimeout> | null,
    softTimer: null as ReturnType<typeof setTimeout> | null,
    reviewGen: 0,
    reviewInFlight: false,
    /** Changes made before there was a session to change. */
    early: [] as (() => void)[],
  });
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const syncingRef = useRef<{ wanted: string; promise: Promise<void> } | null>(null);
  useEffect(() => {
    now.current.wanted = wanted;
    now.current.onAdopt = onAdopt;
  });

  const clearSoftTimer = useCallback(() => {
    if (now.current.softTimer !== null) {
      clearTimeout(now.current.softTimer);
      now.current.softTimer = null;
    }
  }, []);

  const cancelInFlight = useCallback(() => {
    now.current.reviewGen += 1;
    clearSoftTimer();
    if (now.current.reviewInFlight) {
      now.current.reviewInFlight = false;
      void sessionAiReviewCancel().catch(() => {
        // Best-effort cancellation when no backend command exists.
      });
    }
  }, [clearSoftTimer]);

  const invalidateAiReview = useCallback(() => {
    cancelInFlight();
    setReview((cur) => (cur.phase === "idle" && !cur.canUndo ? cur : IDLE_REVIEW));
  }, [cancelInFlight]);

  const take = useCallback((state: SlicerSession) => {
    const at = now.current;
    if (at.latest === null || state.revision >= at.latest.revision) {
      at.latest = state;
      setSession(state);
    }
    // A state from before an edit or a new pick must not undo it on the page.
    // One that came meanwhile is taken over when the last reply is in.
    if (at.saving === 0 && at.synced === at.wanted) at.onAdopt(at.latest);
  }, []);

  const performSync = useCallback((target: string): Promise<void> => {
    if (syncingRef.current?.wanted === target) return syncingRef.current.promise;
    const promise = sessionSync(JSON.parse(target) as SessionSelection).then(
      (reply) => {
        if (now.current.wanted !== target) return;
        now.current.synced = target;
        setSynced(target);
        setRefused(null);
        setNotes(reply.notes ?? []);
        setError(null);
        for (const change of now.current.early.splice(0)) change();
        take(reply.state);
      },
      (err) => {
        if (now.current.wanted !== target) return;
        setRefused(target);
        // Without a session yet, the tab slices from what it shows.
        if (now.current.latest !== null) setError(errorText(err));
      },
    ).finally(() => {
      if (syncingRef.current?.wanted === target) syncingRef.current = null;
    });
    syncingRef.current = { wanted: target, promise };
    return promise;
  }, [take]);

  const flushSync = useCallback(async (): Promise<boolean> => {
    const target = now.current.wanted;
    if (target === null) return false;
    if (now.current.synced === target && now.current.latest !== null) return true;
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    await performSync(target);
    return now.current.synced === target && now.current.latest !== null;
  }, [performSync]);

  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    onSessionChange((state) => {
      if (live) take(state);
    }).then(
      (unlisten) => {
        if (live) stop = unlisten;
        else unlisten();
      },
      () => {
        // Each reply below carries the state too.
      },
    );
    return () => {
      live = false;
      stop?.();
    };
  }, [take]);

  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    const maybeSub = onAiReviewStatus((event) => {
      if (!live || !now.current.reviewInFlight) return;
      if (event.status === "escalating") {
        setReview((cur) => {
          if (cur.phase === "reviewing" || cur.phase === "slow") {
            return { ...cur, phase: "escalating" };
          }
          return cur;
        });
      } else if (event.status === "reviewing") {
        setReview((cur) => (cur.phase === "idle" ? { ...cur, phase: "reviewing" } : cur));
      }
    });
    if (maybeSub && typeof maybeSub.then === "function") {
      maybeSub.then(
        (unlisten) => {
          if (live) stop = unlisten;
          else unlisten();
        },
        () => {
          // Unmocked or unavailable event bus; review still completes normally.
        },
      );
    }
    return () => {
      live = false;
      stop?.();
    };
  }, []);

  // Cancel any in-flight review when the selection changes or on unmount.
  useEffect(() => {
    return () => {
      cancelInFlight();
    };
  }, [wanted, cancelInFlight]);

  useEffect(() => {
    if (wanted === null) return;
    let live = true;
    const timer = setTimeout(() => {
      timerRef.current = null;
      if (!live) return;
      void performSync(wanted);
    }, SETTLE_MS);
    timerRef.current = timer;
    return () => {
      live = false;
      clearTimeout(timer);
      if (timerRef.current === timer) timerRef.current = null;
    };
  }, [wanted, performSync]);

  /** Resolves with why it failed, or null once the reply is taken in. */
  const start = useCallback(
    (change: () => Promise<SessionReply>): Promise<string | null> => {
      const done = () => {
        now.current.saving -= 1;
        setSaving(now.current.saving);
      };
      now.current.saving += 1;
      setSaving(now.current.saving);
      return change().then(
        (reply) => {
          done();
          setError(null);
          if (reply.notes && reply.notes.length > 0) setNotes(reply.notes);
          take(reply.state);
          return null;
        },
        (err) => {
          done();
          setError(errorText(err));
          return errorText(err);
        },
      );
    },
    [take],
  );

  const send = useCallback(
    (change: () => Promise<SessionReply>) => {
      if (now.current.latest === null) {
        now.current.early.push(() => void start(change));
        return;
      }
      void start(change);
    },
    [start],
  );

  const startAiReview = useCallback(
    async (goal: TuneGoal, intent?: string): Promise<AutoTuneReviewResult | null> => {
      const about = now.current.wanted;
      cancelInFlight();
      const gen = now.current.reviewGen;
      now.current.reviewInFlight = true;
      setReview({
        phase: "reviewing",
        result: null,
        about,
        appliedReviewId: null,
        appliedCount: 0,
        canUndo: false,
        note: null,
      });

      const budget = softBudgetOverride ?? SOFT_BUDGET_GPU_MS;
      now.current.softTimer = setTimeout(() => {
        now.current.softTimer = null;
        if (now.current.reviewGen !== gen) return;
        setReview((cur) =>
          cur.phase === "reviewing" || cur.phase === "escalating"
            ? { ...cur, phase: "slow" }
            : cur,
        );
      }, budget);

      try {
        const reply = await sessionAiReview(goal, intent);
        if (now.current.reviewGen !== gen || now.current.wanted !== about) {
          return null;
        }
        now.current.reviewInFlight = false;
        clearSoftTimer();
        // Gracefully handle unmocked tests where sessionAiReview resolves to undefined.
        if (!reply || !reply.review) {
          setReview({
            phase: "fallback",
            result: null,
            about,
            appliedReviewId: null,
            appliedCount: 0,
            canUndo: false,
            note: null,
          });
          return null;
        }
        if (reply.stale) {
          setReview(IDLE_REVIEW);
          return null;
        }
        take(reply.state);
        const phase: AiReviewPhase =
          reply.review.status === "proposals" && reply.review.proposals.length > 0
            ? "proposals"
            : reply.review.status === "looksGood"
              ? "looksGood"
              : reply.review.status === "allDropped"
                ? "allDropped"
                : reply.review.status === "skipped"
                  ? "skipped"
                  : "fallback";
        setReview({
          phase,
          result: reply.review,
          about,
          appliedReviewId: null,
          appliedCount: 0,
          canUndo: false,
          note: null,
        });
        return reply.review;
      } catch {
        if (now.current.reviewGen !== gen || now.current.wanted !== about) {
          return null;
        }
        now.current.reviewInFlight = false;
        clearSoftTimer();
        setReview({
          phase: "fallback",
          result: null,
          about,
          appliedReviewId: null,
          appliedCount: 0,
          canUndo: false,
          note: null,
        });
        return null;
      }
    },
    [cancelInFlight, clearSoftTimer, softBudgetOverride, take],
  );

  const skipAiReview = useCallback(() => {
    const about = now.current.wanted;
    cancelInFlight();
    setReview({
      phase: "skipped",
      result: null,
      about,
      appliedReviewId: null,
      appliedCount: 0,
      canUndo: false,
      note: null,
    });
  }, [cancelInFlight]);

  const decide = useCallback(
    async (decision: AiReviewDecideRequest): Promise<string | null> => {
      const done = () => {
        now.current.saving -= 1;
        setSaving(now.current.saving);
      };
      now.current.saving += 1;
      setSaving(now.current.saving);
      try {
        const reply = await sessionAiReviewDecide(decision);
        done();
        setError(null);
        const extraNote = reply.notes && reply.notes.length > 0 ? reply.notes.join(" ") : null;
        take(reply.state);
        if (decision.action === "apply") {
          setReview((cur) => ({
            ...cur,
            phase: "applied",
            appliedReviewId: decision.reviewId,
            appliedCount: decision.acceptedKeys.length,
            canUndo: decision.acceptedKeys.length > 0 || decision.pinKeys.length > 0,
            note: extraNote,
          }));
        } else if (decision.action === "undo") {
          setReview((cur) => ({
            ...cur,
            phase: cur.result ? "proposals" : "idle",
            appliedReviewId: null,
            appliedCount: 0,
            canUndo: false,
            note: extraNote,
          }));
        } else if (extraNote) {
          setReview((cur) => ({ ...cur, note: extraNote }));
        }
        return null;
      } catch (err) {
        done();
        const text = errorText(err);
        setReview((cur) => ({ ...cur, note: text }));
        return text;
      }
    },
    [take],
  );

  const currentReview = review.about === wanted ? review : IDLE_REVIEW;

  return {
    session,
    /** Whether `session` is about what the tab shows now. */
    current: session !== null && saving === 0 && synced === wanted,
    /** Whether the app knows what is picked now, so a tune works on that. */
    synced: session !== null && wanted !== null && synced === wanted,
    /** The app didn't take in what is picked now, so it measures nothing for it. */
    refused: wanted !== null && refused === wanted,
    notes,
    error,
    /** What the last Auto-Tune did, until something else is picked. */
    tuned: tuned?.about === wanted ? tuned.report : null,
    tuning,
    flushSync,
    tune: useCallback((goal: TuneGoal) => {
      const about = now.current.wanted;
      invalidateAiReview();
      setTuning(true);
      const pending = now.current.synced !== about ? flushSync() : Promise.resolve();
      return start(() =>
        pending
          .then(() => sessionTune(goal))
          .then((reply) => {
            if (reply.tuned) setTuned({ report: reply.tuned, about });
            return reply;
          })
          .finally(() => setTuning(false)),
      );
    }, [start, flushSync, invalidateAiReview]),
    pin: useCallback(
      (key: string, value: SettingValue | null) => {
        invalidateAiReview();
        send(() => sessionEdit({ [key]: value }, key));
      },
      [send, invalidateAiReview],
    ),
    edit: useCallback(
      (edits: Record<string, SettingValue | null>) => {
        invalidateAiReview();
        send(() => sessionEdit(edits));
      },
      [send, invalidateAiReview],
    ),
    revert: useCallback(
      (keys: string[] | null, to: "ai" | "preset") => {
        invalidateAiReview();
        send(() => sessionRevert(keys, to));
      },
      [send, invalidateAiReview],
    ),
    fix: useCallback(
      (rule: string) => {
        invalidateAiReview();
        send(() => sessionFix(rule));
      },
      [send, invalidateAiReview],
    ),
    reviewStatus: currentReview.phase,
    reviewResult: currentReview.result,
    canUndoReview: currentReview.canUndo,
    lastAppliedReviewId: currentReview.appliedReviewId,
    appliedReviewCount: currentReview.appliedCount,
    reviewNote: currentReview.note,
    startAiReview,
    skipAiReview,
    invalidateAiReview,
    applyAiReviewDecisions: useCallback(
      (payload: Extract<AiReviewDecideRequest, { action: "apply" }>) => decide(payload),
      [decide],
    ),
    undoAiReview: useCallback(() => decide({ action: "undo" }), [decide]),
    revertReviewSetting: useCallback((key: string) => decide({ action: "revertOne", key }), [decide]),
    pinSetting: useCallback(
      (key: string, value: SettingValue, reviewId?: string) =>
        decide({ action: "pin", key, value, ...(reviewId ? { reviewId } : {}) }),
      [decide],
    ),
    unpinSetting: useCallback((key: string) => decide({ action: "unpin", key }), [decide]),
  };
}
