import { errorText } from "./errorText";
import { useEffect, useEffectEvent, useRef, useState, type FormEvent } from "react";
import { App } from "./App";
import { GpuFallbackToast } from "./features/gpu-fallback/GpuFallback";
import * as transport from "./transport";
import { inShell, onPairChange, pair, paired } from "./transport";
import { LOGO_MARK_URL, PRODUCT_NAME } from "./brand";

export const PAIR_HELP =
  `Open ${PRODUCT_NAME} on your computer, turn on Settings → Web access, and enter the pairing code it shows.`;

/**
 * Takes `#code=…` off the address (GrokHub's pairing link) so the code
 * doesn't stay in the address bar or the history.
 */
export function takeCodeFromLink(): string {
  const match = /(?:^#|&)code=([^&]*)/.exec(window.location.hash);
  if (!match) return "";
  const { pathname, search } = window.location;
  window.history.replaceState(null, "", pathname + search);
  return decoded(match[1]);
}

/** A mangled link (`#code=%zz`) carries no code: pair by hand instead of a blank page. */
function decoded(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return "";
  }
}

/** Whether the address carries a pairing link's code (read only; `takeCodeFromLink` takes it). */
function linkHasCode(): boolean {
  const match = /(?:^#|&)code=([^&]*)/.exec(window.location.hash);
  return match !== null && decoded(match[1]) !== "";
}

function savedToken(): string {
  return "loadRememberedToken" in transport && typeof transport.loadRememberedToken === "function"
    ? transport.loadRememberedToken()
    : "";
}

function hasSavedToken(): boolean {
  return savedToken().length > 0;
}

/** The web app's first screen: pair this browser with the desktop. */
export function Pair({ onPaired }: { onPaired: () => void }) {
  const [code, setCode] = useState("");
  // A pairing link or saved phone token starts connecting as the screen opens, so it starts busy.
  const [busy, setBusy] = useState(() => linkHasCode() || hasSavedToken());
  const [remember, setRemember] = useState(true);
  const busyRef = useRef(busy);
  const rememberRef = useRef(remember);
  useEffect(() => {
    busyRef.current = busy;
  }, [busy]);
  useEffect(() => {
    rememberRef.current = remember;
  }, [remember]);
  const [note, setNote] = useState<string | null>(null);

  function attempt(value: string, allowRemember = true): Promise<void> {
    return pair(value)
      .then(async () => {
        if (
          allowRemember &&
          rememberRef.current &&
          "rememberPhone" in transport &&
          typeof transport.rememberPhone === "function"
        ) {
          await transport.rememberPhone().catch(() => false);
        }
        onPaired();
      })
      .catch((err: unknown) => setNote(errorText(err)))
      .finally(() => setBusy(false));
  }

  function connect(value: string) {
    setBusy(true);
    setNote(null);
    void attempt(value, true);
  }

  // On mount and on same-tab `#code=` navigation: the link's code is gone after it is taken.
  const pairFromLink = useEffectEvent((value: string, allowRemember: boolean) => void attempt(value, allowRemember));
  const reconnectFromLink = useEffectEvent((value: string) => {
    if (!busyRef.current) connect(value);
  });
  useEffect(() => {
    const fromLink = takeCodeFromLink();
    if (fromLink) {
      pairFromLink(fromLink, true);
    } else {
      const saved = savedToken();
      if (saved) pairFromLink(saved, false);
    }
    function onHashChange() {
      const next = takeCodeFromLink();
      if (next) reconnectFromLink(next);
    }
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  function submit(event: FormEvent) {
    event.preventDefault();
    const trimmed = code.trim();
    if (busy || !trimmed) return;
    connect(trimmed);
  }

  return (
    <section className="pair" aria-label="Pair">
      <h1 className="brand-lockup">
        <img src={LOGO_MARK_URL} alt="" />
        {PRODUCT_NAME}
      </h1>
      <p>{PAIR_HELP}</p>
      <form onSubmit={submit}>
        <label>
          Pairing code
          <input
            type="password"
            autoComplete="off"
            value={code}
            onChange={(e) => setCode(e.target.value)}
          />
        </label>
        <label className="pair-remember">
          <input
            type="checkbox"
            checked={remember}
            onChange={(e) => setRemember(e.target.checked)}
          />
          <span>Remember this phone</span>
        </label>
        <button type="submit" disabled={busy || !code.trim()}>
          {busy ? "Connecting…" : "Connect"}
        </button>
      </form>
      {note && (
        <p className="error" role="alert">
          {note}
        </p>
      )}
    </section>
  );
}

/** The shell opens the app; a browser pairs first, and again if dropped. */
export function Root() {
  const [linked, setLinked] = useState(() => inShell() || paired());
  useEffect(() => (inShell() ? undefined : onPairChange(setLinked)), []);
  return linked ? (
    <>
      <App />
      <GpuFallbackToast />
    </>
  ) : (
    <Pair onPaired={() => setLinked(true)} />
  );
}
