import { useCallback, useEffect, useEffectEvent, useRef, useState } from "react";
import {
  disconnectOpenRouter,
  openRouterSignInStatus,
  startOpenRouterCodeSignIn,
  startOpenRouterSignIn,
  stopOpenRouterSignIn,
  waitOpenRouterSignIn,
  type AiModelsView,
  type OpenRouterSignIn,
  type OpenRouterSignInStatus,
} from "../../api";
import { errorText } from "../../errorText";
import { useNote } from "../../ui";
import { announceProviders } from "./providersChanged";

/** How the shell's wait ends when it was stopped, a newer page took it over, or its answer was already collected. */
const STOPPED = "OpenRouter sign-in stopped";
const WAITED_ELSEWHERE = "This sign-in moved to a newer page.";
const NO_SIGN_IN = "Start signing in first.";
const QUIET = [STOPPED, WAITED_ELSEWHERE, NO_SIGN_IN];

/** The one way in that is open: none, the browser, a code to paste, or a key to paste. */
export type Step =
  | { at: "idle" }
  | { at: "browser"; link: OpenRouterSignIn }
  | { at: "code"; link: OpenRouterSignIn }
  | { at: "key" };

const IDLE: Step = { at: "idle" };

/** Signing in to OpenRouter. A sign-in goes on when the page is left, and the
 * page picks it up again when it comes back. */
export function useOpenRouter({ onView, reload }: { onView: (next: AiModelsView) => void; reload: () => void }) {
  const [step, setStep] = useState<Step>(IDLE);
  const [busy, setBusy] = useState(false);
  const { note, ok, fail, clear } = useNote();
  // Another way in, Cancel or Disconnect moves this on, so a late answer is
  // dropped. Hiding the page doesn't: what comes of it shows when it is back.
  const round = useRef(0);

  /** Runs one step. True when it went through and nothing took its place. */
  const run = useCallback(
    async (act: () => Promise<AiModelsView>): Promise<boolean> => {
      const me = round.current;
      setBusy(true);
      clear();
      try {
        const next = await act();
        announceProviders();
        if (me !== round.current) return false;
        onView(next);
        return true;
      } catch (err) {
        if (me === round.current) {
          if (!QUIET.includes(errorText(err))) fail(err);
          // It may have gone part of the way, so show where things stand.
          reload();
        }
        return false;
      } finally {
        if (me === round.current) setBusy(false);
      }
    },
    [clear, fail, onView, reload],
  );

  /** Waits for a sign-in that reached the browser, then shows it connected. */
  const follow = useCallback(
    async (link: OpenRouterSignIn) => {
      const me = ++round.current;
      setStep({ at: "browser", link });
      clear();
      try {
        const next = await waitOpenRouterSignIn();
        // Said even when nobody looks at this page any more: a chat may be waiting for it.
        announceProviders();
        if (me !== round.current) return;
        onView(next);
      } catch (err) {
        if (me !== round.current) return;
        const why = errorText(err);
        if (!QUIET.includes(why)) fail(err);
        reload();
      }
      setStep(IDLE);
    },
    [clear, fail, onView, reload],
  );

  const open = useCallback(
    async (start: () => Promise<OpenRouterSignIn>, then: (link: OpenRouterSignIn) => void) => {
      const me = ++round.current;
      setBusy(true);
      clear();
      try {
        const link = await start();
        if (me !== round.current) return;
        setBusy(false);
        then(link);
      } catch (err) {
        if (me !== round.current) return;
        setBusy(false);
        setStep(IDLE);
        fail(err);
      }
    },
    [clear, fail],
  );

  const pickUp = useEffectEvent((found: OpenRouterSignInStatus) => {
    if (found.waiting) void follow(found.waiting);
    else if (found.code) setStep({ at: "code", link: found.code });
    else if (step.at === "code" && !busy) {
      // The code was used or ran out while nobody looked.
      setStep(IDLE);
      reload();
    }
  });
  // Runs again each time Settings is shown.
  useEffect(() => {
    let here = true;
    const me = round.current;
    openRouterSignInStatus().then(
      (found) => {
        if (here && me === round.current) pickUp(found);
      },
      () => undefined,
    );
    return () => {
      here = false;
    };
  }, []);

  /** Closes the way in that is open; its answer no longer counts. */
  function close() {
    round.current += 1;
    setStep(IDLE);
    setBusy(false);
    clear();
  }

  return {
    step,
    busy,
    note,
    ok,
    fail,
    run,
    connect: () => void open(startOpenRouterSignIn, (link) => void follow(link)),
    useCode: () => void open(startOpenRouterCodeSignIn, (link) => setStep({ at: "code", link })),
    useKey: () => {
      clear();
      setStep({ at: "key" });
    },
    /** A pasted code or key: the way in closes once it connects. */
    finish: async (act: () => Promise<AiModelsView>) => {
      if (await run(act)) setStep(IDLE);
    },
    cancel: () => {
      close();
      // It may have connected just before.
      stopOpenRouterSignIn().then(reload, fail);
    },
    disconnect: () => {
      close();
      return run(disconnectOpenRouter);
    },
  };
}
