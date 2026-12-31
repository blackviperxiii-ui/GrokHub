import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import {
  onSessionChange, sessionEdit, sessionFix, sessionRevert, sessionSync, sessionTune,
  type SessionReply, type SessionSelection, type SettingValue, type SlicerSession, type TuneGoal, type TuneReport,
} from "./sessionApi";

/** Dragging a model on the plate changes the selection many times a second. */
const SETTLE_MS = 200;

/** The live setup the Slicer tab shares with Print Lab Chat. `session` stays
 * null where the app can't share one, and the tab then works on its own.
 * `onAdopt` gets each state that already knows what the tab shows. */
export function useSlicerSession(selection: SessionSelection | null, onAdopt: (state: SlicerSession) => void) {
  const [session, setSession] = useState<SlicerSession | null>(null);
  const [notes, setNotes] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [synced, setSynced] = useState<string | null>(null);
  // The pick the app refused to take in.
  const [refused, setRefused] = useState<string | null>(null);
  const [saving, setSaving] = useState(0);
  const [tuned, setTuned] = useState<{ report: TuneReport; about: string | null } | null>(null);
  const [tuning, setTuning] = useState(false);
  const wanted = selection === null ? null : JSON.stringify(selection);
  const now = useRef({
    latest: null as SlicerSession | null, saving: 0, synced: null as string | null, wanted, onAdopt,
    /** Changes made before there was a session to change. */
    early: [] as (() => void)[],
  });
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const syncingRef = useRef<{ wanted: string; promise: Promise<void> } | null>(null);
  useEffect(() => {
    now.current.wanted = wanted;
    now.current.onAdopt = onAdopt;
  });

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

  const flushSync = useCallback((): Promise<void> => {
    const target = now.current.wanted;
    if (target === null || now.current.synced === target) return Promise.resolve();
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    return performSync(target);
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
  const start = useCallback((change: () => Promise<SessionReply>): Promise<string | null> => {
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
        take(reply.state);
        return null;
      },
      (err) => {
        done();
        setError(errorText(err));
        return errorText(err);
      },
    );
  }, [take]);

  const send = useCallback((change: () => Promise<SessionReply>) => {
    if (now.current.latest === null) {
      now.current.early.push(() => void start(change));
      return;
    }
    void start(change);
  }, [start]);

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
    tune: useCallback((goal: TuneGoal) => {
      const about = now.current.wanted;
      setTuning(true);
      const pending = now.current.synced !== about ? flushSync() : Promise.resolve();
      return start(() => pending.then(() => sessionTune(goal)).then((reply) => {
        if (reply.tuned) setTuned({ report: reply.tuned, about });
        return reply;
      }).finally(() => setTuning(false)));
    }, [start, flushSync]),
    pin: useCallback((key: string, value: SettingValue | null) => send(() => sessionEdit({ [key]: value }, key)), [send]),
    edit: useCallback((edits: Record<string, SettingValue | null>) => send(() => sessionEdit(edits)), [send]),
    revert: useCallback((keys: string[] | null, to: "ai" | "preset") => send(() => sessionRevert(keys, to)), [send]),
    fix: useCallback((rule: string) => send(() => sessionFix(rule)), [send]),
  };
}
