import { useEffect, useEffectEvent, useRef, useState } from "react";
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
import { errorText } from "../../errorText";
import { openExternal } from "../../external";
import { StatusLine, useNote } from "../../ui";
import { copyText } from "../clipboard/copyText";

export const CHATGPT_NOTE =
  "Use your own ChatGPT plan. Nyx keeps its own tools and calls OpenAI directly. Tokens stay in the keyring.";
export const CHATGPT_WAIT = "Waiting for ChatGPT. Finish signing in in your browser.";
export const CHATGPT_ALLOW =
  "Allow sends your chats to OpenAI on your ChatGPT plan until you revoke it in Settings → Permissions.";
export const USAGE_URL = "https://chatgpt.com/settings/usage";
/** How the shell's wait ends when it was stopped, a newer page took it over, or its answer was already collected. */
const STOPPED = "ChatGPT sign-in stopped";
const WAITED_ELSEWHERE = "This sign-in moved to a newer page.";
const NO_SIGN_IN = "Start signing in first.";

interface CardRead {
  plan: ChatGptPlanStatus | null;
  error: string | null;
  waiting: ChatGptSignIn | null;
}

/** Never rejects. The sign-in is read first: once it has ended, the plan read after it is up to date. */
async function readCard(): Promise<CardRead> {
  const waiting = await chatgptSignInStatus().then(
    (found) => found.waiting,
    () => null,
  );
  try {
    return { plan: await chatgptPlanStatus(), error: null, waiting };
  } catch (err) {
    return { plan: null, error: errorText(err), waiting };
  }
}

export function ChatGptPlanCard() {
  const [plan, setPlan] = useState<ChatGptPlanStatus | null>(null);
  const [signIn, setSignIn] = useState<ChatGptSignIn | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(true);
  // Bumped to read the card again.
  const [reads, setReads] = useState(0);
  const { note, ok, fail, clear } = useNote();
  // Leaving the page or starting a newer read or sign-in moves this on, so a late answer is dropped.
  const round = useRef(0);

  function retry() {
    setBusy(true);
    setError(null);
    setReads((n) => n + 1);
  }

  async function start() {
    const me = ++round.current;
    setBusy(true);
    setError(null);
    let started: ChatGptSignIn;
    try {
      started = await startChatGptSignIn();
    } catch (err) {
      if (me !== round.current) return;
      setError(errorText(err));
      setBusy(false);
      return;
    }
    if (me !== round.current) return;
    setBusy(false);
    await follow(started);
  }

  /** Waits for a sign-in that reached the browser, then shows the plan. */
  async function follow(started: ChatGptSignIn) {
    const me = ++round.current;
    setSignIn(started);
    clear();
    try {
      const next = await waitChatGptSignIn();
      if (me !== round.current) return;
      setPlan(next);
      setError(null);
    } catch (err) {
      if (me !== round.current) return;
      const text = errorText(err);
      if (text === NO_SIGN_IN) retry();
      else if (text !== STOPPED && text !== WAITED_ELSEWHERE) setError(text);
    }
    setSignIn(null);
    clear();
  }

  const show = useEffectEvent((got: CardRead) => {
    if (got.plan) setPlan(got.plan);
    setError(got.error);
    setBusy(false);
    if (got.waiting) void follow(got.waiting);
    else setSignIn(null);
  });
  // Hiding Settings runs the cleanup and showing it reads again, so a sign-in left waiting is picked up.
  useEffect(() => {
    const me = ++round.current;
    void readCard().then((got) => {
      if (me === round.current) show(got);
    });
    return () => {
      round.current += 1;
    };
  }, [reads]);

  async function stop() {
    await stopChatGptSignIn().catch(() => undefined);
    setSignIn(null);
  }

  async function copyLink(url: string) {
    if (await copyText(url)) ok("Link copied.");
    else fail("Couldn't copy. Select the link and copy it.");
  }

  async function openUsage() {
    clear();
    try {
      await openExternal(USAGE_URL);
    } catch (err) {
      fail(err);
    }
  }

  async function allow() {
    setBusy(true);
    try {
      setPlan(await allowChatGptPlan());
      setError(null);
    } catch (err) {
      setError(errorText(err));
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
      setError(errorText(err));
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
          <button type="button" className="quiet" onClick={() => void copyLink(signIn.url)}>
            Copy link
          </button>
        </div>
      )}
      <StatusLine note={note} />
      <div className="card-buttons">
        {plan === null && error && (
          <button type="button" className="quiet" onClick={retry}>
            Try again
          </button>
        )}
        {plan !== null && !signed && (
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
        <button type="button" className="quiet" onClick={() => void openUsage()}>
          ChatGPT usage
        </button>
      </div>
    </div>
  );
}
