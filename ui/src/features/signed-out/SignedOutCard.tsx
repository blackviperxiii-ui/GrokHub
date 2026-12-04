import { useCallback, useEffect, useState, type ReactNode } from "react";
import { getLocalAi, type LocalAiView } from "../../api";
import { PRODUCT_NAME } from "../../brand";
import { localOffer } from "./localOffer";

export const SIGNED_OUT =
  `${PRODUCT_NAME} chats with your xAI API key. It's kept in this device's keychain, never in a file.`;
export const SIGNED_OUT_GROK =
  `Sign in with your Grok account, or add an xAI API key. Either one is kept in this device's keychain, never in a file.`;
export const SIGNED_OUT_KEY_HINT = "No key yet? Make one at console.x.ai.";
export const SIGNED_OUT_REMOTE =
  `${PRODUCT_NAME} on your computer isn't signed in yet. Sign in there, then chat here.`;
export const LOCAL_FIRST_NOTE = "No account needed. It runs on this computer and stays private.";

export const DISMISSED_KEY = "grokhub.localFirstSuggestion.dismissed";

function readDismissed(): boolean {
  try {
    return localStorage.getItem(DISMISSED_KEY) === "1";
  } catch {
    return false;
  }
}

function saveDismissed() {
  try {
    localStorage.setItem(DISMISSED_KEY, "1");
  } catch {
    // A blocked store only means the card can come back next start.
  }
}

/** The one card a chat with no model shows, or `null` when nothing should
 * nag: a local model is set up (chat works), its state is still being read,
 * or the person dismissed the suggestion. The web app signs in on the
 * computer, so it only says so. */
export function useSignedOutCard({
  active,
  remote,
  grok,
  onSignIn,
  onOpenLocalAi,
}: {
  /** The chat is empty and no account or key is set. */
  active: boolean;
  remote: boolean;
  /** This device offers Sign in with Grok. */
  grok: boolean;
  onSignIn: () => void;
  onOpenLocalAi: () => void;
}): ReactNode {
  const [view, setView] = useState<LocalAiView | null | undefined>(undefined);
  const [dismissed, setDismissed] = useState(readDismissed);
  const watching = active && !remote;

  const read = useCallback(() => {
    getLocalAi().then(
      (v) => setView(v),
      () => setView(null),
    );
  }, []);

  useEffect(() => {
    if (!watching) return;
    read();
    window.addEventListener("focus", read);
    return () => window.removeEventListener("focus", read);
  }, [watching, read]);

  if (!active) return null;
  if (remote) return <p className="empty">{SIGNED_OUT_REMOTE}</p>;
  const offer = localOffer(view);
  switch (offer.kind) {
    case "checking":
    case "ready":
      return null;
    case "unavailable":
      return <SignInCard grok={grok} onSignIn={onSignIn} />;
    case "offer":
      if (dismissed) return null;
      return (
        <LocalFirstCard
          model={offer.model}
          size={offer.size}
          grok={grok}
          onSetUp={onOpenLocalAi}
          onSignIn={onSignIn}
          onDismiss={() => {
            saveDismissed();
            setDismissed(true);
          }}
        />
      );
    default: {
      const never: never = offer;
      return never;
    }
  }
}

/** Where this device has no Local AI: one primary sign-in button and one hint. */
function SignInCard({ grok, onSignIn }: { grok: boolean; onSignIn: () => void }) {
  return (
    <div className="signed-out" role="region" aria-label="Sign in">
      <h2>Sign in to start</h2>
      <p>{grok ? SIGNED_OUT_GROK : SIGNED_OUT}</p>
      <button type="button" onClick={onSignIn}>
        {grok ? "Sign in with Grok" : "Add your API key"}
      </button>
      <p className="note">{SIGNED_OUT_KEY_HINT}</p>
    </div>
  );
}

/** Nothing can answer yet, so a model on this computer comes first; a Grok
 * sign-in or an API key are the quieter second choices. */
function LocalFirstCard({
  model,
  size,
  grok,
  onSetUp,
  onSignIn,
  onDismiss,
}: {
  model: string | null;
  size: string | null;
  grok: boolean;
  onSetUp: () => void;
  onSignIn: () => void;
  onDismiss: () => void;
}) {
  const pick = model ? `${model}${size ? ` (${size})` : ""}` : null;
  return (
    <div className="signed-out" role="region" aria-label="Get started">
      <h2>Chat with a model on this computer</h2>
      <p>
        {pick
          ? `${PRODUCT_NAME} can set up ${pick}, picked to fit this computer. ${LOCAL_FIRST_NOTE}`
          : `${PRODUCT_NAME} can set up a model that fits this computer. ${LOCAL_FIRST_NOTE}`}
      </p>
      <button type="button" onClick={onSetUp}>
        Set up a local model
      </button>
      <p className="note">
        Or{" "}
        <button type="button" className="link" onClick={onSignIn}>
          {grok ? "sign in with Grok" : "add an API key"}
        </button>
        {grok && (
          <>
            {" "}or{" "}
            <button type="button" className="link" onClick={onSignIn}>
              add an API key
            </button>
          </>
        )}
        .
      </p>
      <button type="button" className="link" onClick={onDismiss}>
        Not now
      </button>
    </div>
  );
}
