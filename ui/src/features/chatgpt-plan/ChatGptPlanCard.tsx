import { useCallback, useEffect, useState } from "react";
import {
  allowChatGptPlan,
  chatgptPlanStatus,
  chatgptSignInStatus,
  signOutChatGptPlan,
  startChatGptSignIn,
  stopChatGptSignIn,
  waitChatGptSignIn,
  type ChatGptPlanStatus,
  type ChatGptSignIn,
} from "../../api";
import { copyText } from "../clipboard/copyText";
import { openExternal } from "../../external";

export const CHATGPT_NOTE =
  "Use your own ChatGPT plan. Nyx keeps its own tools and calls OpenAI directly. Tokens stay in the keyring.";
export const CHATGPT_WAIT = "Waiting for ChatGPT. Finish signing in in your browser.";
export const CHATGPT_ALLOW =
  "Allow sends your chats to OpenAI on your ChatGPT plan until you revoke it in Settings → Permissions.";
export const USAGE_URL = "https://chatgpt.com/settings/usage";

export function ChatGptPlanCard() {
  const [plan, setPlan] = useState<ChatGptPlanStatus | null>(null);
  const [signIn, setSignIn] = useState<ChatGptSignIn | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(true);

  const read = useCallback(
    () =>
      chatgptPlanStatus().then(
        (next) => {
          setPlan(next);
          setError(null);
        },
        (err) => setError(String(err)),
      ),
    [],
  );

  useEffect(() => {
    void read().then(() => setBusy(false));
    void chatgptSignInStatus().then(
      (found) => {
        if (found.waiting) setSignIn(found.waiting);
      },
      () => undefined,
    );
  }, [read]);

  async function start() {
    setBusy(true);
    setError(null);
    try {
      const started = await startChatGptSignIn();
      setSignIn(started);
      const next = await waitChatGptSignIn();
      setPlan(next);
      setSignIn(null);
    } catch (err) {
      const text = String(err);
      if (!text.includes("stopped") && !text.includes("moved to a newer page")) {
        setError(text);
      }
      setSignIn(null);
    } finally {
      setBusy(false);
    }
  }

  async function stop() {
    await stopChatGptSignIn().catch(() => undefined);
    setSignIn(null);
    setBusy(false);
  }

  async function allow() {
    setBusy(true);
    try {
      setPlan(await allowChatGptPlan());
      setError(null);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function signOut() {
    setBusy(true);
    try {
      setPlan(await signOutChatGptPlan());
      setError(null);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  const signed = plan?.signedIn ?? false;
  return (
    <div className="card" aria-label="ChatGPT plan">
      <div className="card-title">Continue with ChatGPT</div>
      <p className="note">{CHATGPT_NOTE}</p>
      <div className="card-status">
        {plan === null
          ? error
            ? null
            : "Checking…"
          : signed
            ? plan.email
              ? `Signed in as ${plan.email}.`
              : "Signed in with ChatGPT."
            : "Not signed in."}
      </div>
      {signed && plan && plan.models.length > 0 && (
        <ul aria-label="ChatGPT plan models">
          {plan.models.map((m) => (
            <li key={m.slug}>{m.displayName}</li>
          ))}
        </ul>
      )}
      {signed && !plan?.allowed && <p className="note">{CHATGPT_ALLOW}</p>}
      {error && (
        <p className="status status--error" role="alert">
          {error}
        </p>
      )}
      {signIn && <p className="note">{CHATGPT_WAIT}</p>}
      {signIn && signIn.url && (
        <div className="card-buttons">
          <input
            readOnly
            aria-label="ChatGPT sign-in link"
            value={signIn.url}
            onFocus={(e) => e.target.select()}
          />
          <button type="button" className="quiet" onClick={() => void copyText(signIn.url)}>
            Copy link
          </button>
        </div>
      )}
      <div className="card-buttons">
        {!signed && (
          <button type="button" disabled={busy || signIn !== null} onClick={() => void start()}>
            Continue with ChatGPT
          </button>
        )}
        {signIn && (
          <button type="button" className="quiet" onClick={() => void stop()}>
            Stop signing in
          </button>
        )}
        {signed && !plan?.allowed && (
          <button type="button" disabled={busy} onClick={() => void allow()}>
            Allow OpenAI
          </button>
        )}
        {signed && (
          <button type="button" className="quiet" disabled={busy} onClick={() => void signOut()}>
            Sign out of ChatGPT
          </button>
        )}
        <button
          type="button"
          className="quiet"
          onClick={() => void openExternal(USAGE_URL)}
        >
          ChatGPT usage
        </button>
      </div>
    </div>
  );
}
