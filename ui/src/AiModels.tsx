import { useCallback, useEffect, useEffectEvent, useRef, useState } from "react";
import {
  addAiProvider,
  allowAiProvider,
  getAiModels,
  openRouterSignInStatus,
  removeAiProvider,
  saveBraveKey,
  saveWebSearch,
  startOpenRouterSignIn,
  stopOpenRouterSignIn,
  unbenchAiModel,
  waitOpenRouterSignIn,
  type AiModelsView,
  type AiWebSearch,
  type OpenRouterSignIn,
  type OpenRouterSignInStatus,
} from "./api";
import { copyText } from "./features/clipboard/copyText";
import { ConfirmRow, StatusLine, useNote } from "./ui";
import { ClaudePlanCard } from "./ClaudePlan";
import { ChatGptPlanCard } from "./features/chatgpt-plan/ChatGptPlanCard";
import { PRODUCT_NAME } from "./brand";

export const AUTO_NOTE = `${PRODUCT_NAME} picks the model for you. Add your own provider only if you want to.`;
export const ADD_NOTE = "Have an API key from another AI service? Paste the address its docs give for the API, then the key.";
export const SEARCH_JUST_WORKS = "Web search works with no setup. Change it only if you run your own search server or have a search key.";
export const SEARXNG_HIDDEN = "Web search can't use your SearXNG server. Open Advanced to fix it.";
export const KEY_NOTE = "Add provider saves the key to your keyring. It is never shown again.";
export const ALLOW_NOTE =
  "Allow sends your chats and memory to that provider until you revoke it in Settings → Permissions.";
export const LOCAL_NOTE = "Models that run on this PC, and whether each task gets its own model, are set in Local AI.";
export const BENCHED_NONE = "None. You can tell chat to stop using a model or provider at any time.";
export const WEB_SEARCH_NOTE =
  "Direct providers use their own built-in web search first (xAI Grok web/X search, Claude web search, OpenAI Responses search, and Gemini Google Search). OpenRouter and local models use this free keyless chain by default (DuckDuckGo, then Brave, Startpage, Mojeek, Bing, public SearXNG).";
export const OPENROUTER_WEB_OPT_IN_NOTE =
  "Optional OpenRouter native web plugin (bills your OpenRouter key: $0.005 per search + $0.0125 per result, about $0.0675 per 5-result request). Leave off to use the free local search chain.";
export const BACKEND_HINT =
  "Default stays free with several keyless fallbacks. SearXNG needs your instance URL. A Brave API key in your keyring is used when present.";
export const SEARXNG_NOTE =
  "Your SearXNG server can be on the internet, this computer (http://localhost:8888) or your own network (http://192.168.1.5:8888). It must allow JSON results (?format=json).";
export const BRAVE_SET = "A Brave Search key is in your keyring. Paste a new one to replace it, or remove it.";
export const OPENROUTER_NOTE = "No key to paste: sign in on OpenRouter's page and it hands over a new key.";
export const OPENROUTER_WAIT = "Waiting for OpenRouter. Finish signing in in your browser.";
export const OPENROUTER_BY_HAND = "Your browser didn't open. Open this link to sign in:";
export const OPENROUTER_REOPEN = "No OpenRouter tab, or closed it? Open this link:";
export const OPENROUTER_STOPPED = "Sign-in stopped. Nothing was saved.";
/** The shell's wait ends with these when the page stopped it, or a newer page took it over. */
const STOPPED = "OpenRouter sign-in stopped";
const WAITED_ELSEWHERE = "This sign-in moved to a newer page.";
export const BRAVE_UNSET = "Paste a Brave Search API key. It stays in your keyring, never in app.json.";

/** Settings → AI models → Web search: the backend, a SearXNG URL, a Brave key. */
function WebSearch({
  search,
  busy,
  run,
}: {
  search: AiWebSearch;
  busy: boolean;
  run: (step: () => Promise<AiModelsView>) => Promise<boolean>;
}) {
  const [url, setUrl] = useState(search.searxngUrl);
  const [braveKey, setBraveKey] = useState("");
  const [removingKey, setRemovingKey] = useState(false);

  async function saveUrl() {
    const sent = url.trim();
    if (await run(() => saveWebSearch("searxng", sent))) setUrl(sent);
  }

  function saveKey() {
    const sent = braveKey;
    // The field is empty the moment the key leaves it, win or lose.
    setBraveKey("");
    void run(() => saveBraveKey(sent));
  }

  return (
    <>
      <h3>Web search</h3>
      <p className="note">{SEARCH_JUST_WORKS}</p>
      <p className="note">{WEB_SEARCH_NOTE}</p>
      <div className="card-buttons">
        <label>
          Search order
          <select
            aria-label="Search order"
            value={search.backend}
            disabled={busy}
            onChange={(e) => {
              setRemovingKey(false);
              void run(() => saveWebSearch(e.target.value, search.searxngUrl));
            }}
          >
            {search.backends.map((b) => (
              <option key={b.id} value={b.id}>
                {b.label}
              </option>
            ))}
          </select>
        </label>
      </div>
      <p className="note">{BACKEND_HINT}</p>
      <div className="card-buttons">
        <label>
          <input
            type="checkbox"
            aria-label="OpenRouter native web search"
            checked={Boolean(search.openrouterWebSearch)}
            disabled={busy}
            onChange={(e) => {
              void run(() => saveWebSearch(search.backend, search.searxngUrl, e.target.checked));
            }}
          />
          Use OpenRouter native web search plugin
        </label>
      </div>
      <p className="note">{OPENROUTER_WEB_OPT_IN_NOTE}</p>
      {search.backend === "searxng" && (
        <>
          <form
            className="card-buttons"
            onSubmit={(e) => {
              e.preventDefault();
              void saveUrl();
            }}
          >
            <input
              aria-label="SearXNG URL"
              placeholder="https://searx.example"
              value={url}
              disabled={busy}
              onChange={(e) => setUrl(e.target.value)}
            />
            <button type="submit" disabled={busy || url.trim() === search.searxngUrl}>
              Save URL
            </button>
          </form>
          {search.searxngProblem && <p className="note warn">{search.searxngProblem}</p>}
          <p className="note">{SEARXNG_NOTE}</p>
        </>
      )}
      {search.backend === "brave" && (
        <>
          <form
            className="card-buttons"
            onSubmit={(e) => {
              e.preventDefault();
              saveKey();
            }}
          >
            <input
              type="password"
              autoComplete="off"
              aria-label="Brave API key"
              placeholder="API key"
              value={braveKey}
              onChange={(e) => setBraveKey(e.target.value)}
            />
            <button type="submit" disabled={busy || !braveKey.trim()}>
              Save key
            </button>
            {search.braveKeySet && (
              <button type="button" className="quiet" disabled={busy} onClick={() => setRemovingKey(true)}>
                Remove key
              </button>
            )}
          </form>
          {removingKey && (
            <ConfirmRow
              question="Remove the Brave Search key?"
              detail="It leaves the keyring. Brave searches stop until you paste a key again."
              action="Remove"
              busy={busy}
              onConfirm={() => {
                setRemovingKey(false);
                void run(() => saveBraveKey(""));
              }}
              onCancel={() => setRemovingKey(false)}
            />
          )}
          <p className="note">{search.braveKeySet ? BRAVE_SET : BRAVE_UNSET}</p>
        </>
      )}
    </>
  );
}

function quality(q: number | null): string {
  return q === null ? "unscored" : `${Math.round(q * 100)}%`;
}

/** Provider rows say on or off in words; the host stays named because Allow sends chats there. */
function providerLine(p: AiModelsView["providers"][number]): string {
  if (p.ready) return `On. Chats can go to ${p.dest}.`;
  if (p.hasKey) return "Off until you allow it.";
  return "Off. Its key is missing.";
}

/** Settings → AI models: providers up front; web search, benched models and routing under Advanced. */
export function AiModels() {
  const [view, setView] = useState<AiModelsView | null>(null);
  const [baseUrl, setBaseUrl] = useState("");
  const [key, setKey] = useState("");
  const [removing, setRemoving] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [signIn, setSignIn] = useState<OpenRouterSignIn | null>(null);
  const { note, ok, fail } = useNote();
  // A browser sign-in this page waits for.
  const signingIn = useRef(false);
  // The newest follow(): only it may end the waiting state on this page.
  const followed = useRef(0);
  const gone = useRef(false);

  // Settings unmounts this page when another section is picked. Leaving stops
  // a sign-in, so no key is saved for a page nobody sees.
  useEffect(() => {
    gone.current = false;
    return () => {
      gone.current = true;
      if (signingIn.current) {
        signingIn.current = false;
        stopOpenRouterSignIn().catch(() => undefined);
      }
    };
  }, []);

  const apply = useCallback(
    (next: AiModelsView) => {
      setView(next);
      ok(next.status);
    },
    [ok],
  );

  const load = useCallback(() => {
    ok(null);
    return getAiModels().then(
      (next) => {
        if (!gone.current) setView(next);
      },
      (err) => {
        if (!gone.current) fail(err);
      },
    );
  }, [ok, fail]);

  useEffect(() => {
    void load();
  }, [load]);

  /** True when the step went through. */
  async function run(step: () => Promise<AiModelsView>): Promise<boolean> {
    setBusy(true);
    try {
      apply(await step());
      return true;
    } catch (err) {
      fail(err);
      return false;
    } finally {
      setBusy(false);
    }
  }

  async function startAdd() {
    const sent = key;
    // The field is empty the moment the key leaves it, win or lose.
    setKey("");
    // A key that wasn't saved keeps its address, so only the key is pasted again.
    if (await run(() => addAiProvider(baseUrl, sent))) setBaseUrl("");
  }

  async function startSignIn() {
    setBusy(true);
    let started: OpenRouterSignIn;
    try {
      started = await startOpenRouterSignIn();
    } catch (err) {
      fail(err);
      return;
    } finally {
      setBusy(false);
    }
    await follow(started);
  }

  /** Wait for a sign-in that reached the browser, then show the saved provider. */
  async function follow(started: OpenRouterSignIn) {
    if (gone.current) {
      stopOpenRouterSignIn().catch(() => undefined);
      return;
    }
    const me = ++followed.current;
    signingIn.current = true;
    setSignIn(started);
    ok(null);
    let next: AiModelsView;
    try {
      next = await waitOpenRouterSignIn();
    } catch (err) {
      // A newer wait on this page has the sign-in now, and keeps its state.
      if (me !== followed.current) return;
      signingIn.current = false;
      if (gone.current) return;
      setSignIn(null);
      // Another page has it now: nothing to say here.
      if (String(err) === WAITED_ELSEWHERE) return;
      if (String(err) === STOPPED) ok(OPENROUTER_STOPPED);
      else fail(err);
      return;
    }
    if (me !== followed.current) return;
    signingIn.current = false;
    if (gone.current) return;
    setSignIn(null);
    apply(next);
  }

  function stopSignIn() {
    stopOpenRouterSignIn().catch(fail);
  }

  // A page that was reloaded mid sign-in picks up the sign-in that still waits.
  const pickUp = useEffectEvent((found: OpenRouterSignInStatus) => {
    if (found.waiting) void follow(found.waiting);
  });
  useEffect(() => {
    let live = true;
    openRouterSignInStatus().then(
      (found) => {
        if (live) pickUp(found);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, []);

  async function copyLink(url: string) {
    if (await copyText(url)) {
      ok("Link copied.");
    } else {
      fail("Couldn't copy. Select the link and copy it.");
    }
  }


  if (!view) {
    return (
      <section className="ai-models" aria-label="AI models">
        {note ? (
          <>
            <StatusLine note={note} />
            <div className="card-buttons">
              <button type="button" className="quiet" onClick={() => void load()}>
                Try again
              </button>
            </div>
          </>
        ) : (
          <p className="note settings-loading" role="status">
            Loading AI models…
          </p>
        )}
      </section>
    );
  }

  return (
    <section className="ai-models" aria-label="AI models">
      <StatusLine note={note} />
      {view.locked && <p className="status status--error">{view.locked}</p>}
      <p className="note">{AUTO_NOTE}</p>
      <p className="note">{LOCAL_NOTE}</p>
      {view.webSearch.backend === "searxng" && view.webSearch.searxngProblem && (
        <p className="note warn">{SEARXNG_HIDDEN}</p>
      )}

      <div className="settings-cards">
        <ClaudePlanCard />
        <ChatGptPlanCard />
        <div className="settings-group">
          <h3>Other AI providers</h3>
          <p className="note">
            Bring your own key for OpenRouter, Anthropic or another provider. A provider stays off until you add its key and allow where chats go.
          </p>
          <p className="note">
            {KEY_NOTE} {ALLOW_NOTE}
          </p>
          <ul className="rows" aria-label="Providers">
            {view.providers.length === 0 && <li className="empty">No other providers yet.</li>}
            {view.providers.map((p) => (
              <li key={p.id} className="card" aria-label={p.id}>
                <div className="card-head">
                  <div className="card-title">{p.dest}</div>
                  <span className="badge">{p.ready ? "On" : "Off"}</span>
                </div>
                <div className="card-status">{providerLine(p)}</div>
                <div className="card-buttons">
                  {p.hasKey && !p.ready && (
                    <button type="button" disabled={busy || signIn !== null} onClick={() => void run(() => allowAiProvider(p.id))}>
                      Allow {p.dest}
                    </button>
                  )}
                  <button type="button" className="quiet" disabled={busy} onClick={() => setRemoving(p.id)}>
                    Remove
                  </button>
                </div>
                {removing === p.id && (
                  <ConfirmRow
                    question={`Remove ${p.id}?`}
                    detail="Its key leaves the keyring. Its permission stays until you revoke it in Settings → Permissions."
                    action="Remove"
                    busy={busy}
                    onConfirm={() => {
                      setRemoving(null);
                      void run(() => removeAiProvider(p.id));
                    }}
                    onCancel={() => setRemoving(null)}
                  />
                )}
              </li>
            ))}
          </ul>
          <div className="card-buttons">
            <button
              type="button"
              className={view.providers.some((p) => p.id === "openrouter") ? "quiet" : undefined}
              disabled={busy || signIn !== null}
              onClick={() => void startSignIn()}
            >
              {view.providers.some((p) => p.id === "openrouter") ? "Sign in to OpenRouter again" : "Sign in with OpenRouter"}
            </button>
            <span className="note">{OPENROUTER_NOTE}</span>
          </div>
          {signIn && (
            <div className="card-buttons">
              <span>{OPENROUTER_WAIT}</span>
              <button type="button" className="quiet" onClick={stopSignIn}>
                Stop signing in
              </button>
            </div>
          )}
          {signIn && signIn.url && (
            <div className="card-buttons" role="group" aria-label="Open OpenRouter by hand">
              <span>
                {signIn.opened ? OPENROUTER_REOPEN : OPENROUTER_BY_HAND}
                {!signIn.opened && signIn.why ? ` (${signIn.why})` : ""}
              </span>
              <input readOnly aria-label="OpenRouter sign-in link" value={signIn.url} onFocus={(e) => e.target.select()} />
              <button type="button" className="quiet" onClick={() => void copyLink(signIn.url)}>
                Copy link
              </button>
            </div>
          )}
          <p className="note">{ADD_NOTE}</p>
          <form
            className="card-buttons"
            onSubmit={(e) => {
              e.preventDefault();
              if (busy || signIn !== null || !baseUrl.trim() || !key.trim()) return;
              void startAdd();
            }}
          >
            <input
              aria-label="Provider address"
              placeholder="https://openrouter.ai/api/v1"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
            />
            <input
              type="password"
              autoComplete="off"
              aria-label="Provider API key"
              placeholder="API key"
              value={key}
              onChange={(e) => setKey(e.target.value)}
            />
            <button type="submit" disabled={busy || signIn !== null || !baseUrl.trim() || !key.trim()}>
              Add provider
            </button>
          </form>
        </div>
      </div>

      <details className="settings-advanced">
        <summary>Advanced</summary>
        <WebSearch search={view.webSearch} busy={busy} run={run} />

        <h3>Benched models</h3>
        <ul className="rows" aria-label="Benched models">
          {view.benched.length === 0 && <li className="empty">{BENCHED_NONE}</li>}
          {view.benched.map((b) => (
            <li key={b.id} className="card" aria-label={b.label}>
              <div className="card-title">{b.label}</div>
              <div className="card-buttons">
                <button type="button" className="quiet" disabled={busy} onClick={() => void run(() => unbenchAiModel(b.id))}>
                  Unbench
                </button>
              </div>
            </li>
          ))}
        </ul>

        <h3>Routing table</h3>
        {view.table.length === 0 ? (
          <p className="empty">No routing table yet. It builds after the first few chats.</p>
        ) : (
          view.table.map((c) => (
            <div key={c.class} className="card" aria-label={`${c.class} routing`}>
              <div className="card-title">{c.class}</div>
              <ol className="routing-list">
                {c.rows.map((r) => (
                  <li key={r.model}>
                    {r.model}
                    {r.effort ? ` (${r.effort})` : ""} · quality {quality(r.quality)}
                    {r.why ? ` · ${r.why}` : ""}
                  </li>
                ))}
              </ol>
            </div>
          ))
        )}
      </details>
    </section>
  );
}
