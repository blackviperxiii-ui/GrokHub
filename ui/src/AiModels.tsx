import { useCallback, useEffect, useRef, useState } from "react";
import {
  addAiProvider,
  allowAiProvider,
  getAiModels,
  removeAiProvider,
  saveBraveKey,
  saveWebSearch,
  unbenchAiModel,
  type AiModelsView,
  type AiWebSearch,
} from "./api";
import { ConfirmRow, StatusLine, useNote } from "./ui";
import { ClaudePlanCard } from "./ClaudePlan";
import { ChatGptPlanCard } from "./features/chatgpt-plan/ChatGptPlanCard";
import { OpenRouterSection } from "./features/openrouter/OpenRouterSection";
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

/** USD per 1M tokens. */
export interface CloudRates {
  input: number;
  cached: number | null;
  output: number;
}

export interface CloudPrices {
  rates: CloudRates;
  /** What every token costs once a prompt reaches `longThreshold` tokens. */
  longRates: CloudRates | null;
  longThreshold: number | null;
}

export type CloudModelState = "available" | "unavailable" | "signed_out" | "checking";

/** One direct xAI model (`CloudModelRow` in src-tauri/src/ai_models.rs). */
export interface CloudModelRow {
  id: string;
  name: string;
  state: CloudModelState;
  reason: string;
  context: number | null;
  efforts: string[];
  prices: CloudPrices | null;
  priceSource: "account" | "list";
  betaPrices: CloudPrices | null;
}

export const CLOUD_NOTE = "xAI models Auto can pick from. Prices are per 1M tokens.";
export const CLOUD_BETA_LABEL = "Beta price, 50% off list";
/** While the first catalog loads, read the saved list again this often, this many times. */
export const CLOUD_RECHECK_MS = 10_000;
const CLOUD_RECHECKS = 12;

/** The rows ride on the same view the page already reads. */
function cloudRows(view: AiModelsView | null): CloudModelRow[] {
  return (view as (AiModelsView & { cloudModels?: CloudModelRow[] }) | null)?.cloudModels ?? [];
}

function cloudState(state: CloudModelState): string {
  switch (state) {
    case "available":
      return "Available";
    case "unavailable":
      return "Not available";
    case "signed_out":
      return "Not signed in";
    case "checking":
      return "Checking…";
    default: {
      const never: never = state;
      return never;
    }
  }
}

function tokens(n: number): string {
  if (n >= 1_000_000) return `${Number((n / 1_000_000).toFixed(2))}M`;
  if (n >= 1_000) return `${Number((n / 1_000).toFixed(1))}k`;
  return String(n);
}

function usd(n: number): string {
  return `$${n.toFixed(Number.isInteger(Math.round(n * 10_000) / 100) ? 2 : 4)}`;
}

function ratesLine(r: CloudRates): string {
  const cached = r.cached === null ? "" : ` · ${usd(r.cached)} cached`;
  return `${usd(r.input)} input${cached} · ${usd(r.output)} output`;
}

function CloudPriceLine({ label, prices }: { label: string; prices: CloudPrices }) {
  return (
    <div className="cloud-model-price">
      <span className="cloud-model-label">{label}</span>
      <span>{ratesLine(prices.rates)}</span>
      {prices.longRates && prices.longThreshold !== null && (
        <span className="cloud-model-long">
          {tokens(prices.longThreshold)}+ prompt: {ratesLine(prices.longRates)}
        </span>
      )}
    </div>
  );
}

/** Settings → AI models → Advanced: the xAI models Auto knows. Display only. */
function CloudModels({ rows }: { rows: CloudModelRow[] }) {
  if (rows.length === 0) return null;
  return (
    <>
      <h3>Cloud models</h3>
      <p className="note">{CLOUD_NOTE}</p>
      <ul className="rows cloud-models" aria-label="Cloud models">
        {rows.map((m) => {
          const off = m.state === "unavailable" || m.state === "signed_out";
          return (
            <li
              key={m.id}
              className={`card cloud-model${off ? " cloud-model--off" : ""}`}
              aria-label={m.name}
              aria-disabled={off || undefined}
            >
              <div className="cloud-model-line">
                <span className="cloud-model-name">
                  <span className="card-title">{m.name}</span>
                  <span className={`badge${m.state === "available" ? " cloud-model-on" : ""}`}>
                    {cloudState(m.state)}
                  </span>
                </span>
                <span className="cloud-model-facts">
                  {m.context !== null && <span>{tokens(m.context)} context</span>}
                  <span>{m.efforts.length > 0 ? `Reasoning: ${m.efforts.join(", ")}` : "No reasoning levels"}</span>
                </span>
                <div className="cloud-model-prices">
                  {m.prices ? (
                    <CloudPriceLine
                      label={m.priceSource === "account" ? "From your xAI account" : "List price"}
                      prices={m.prices}
                    />
                  ) : (
                    <span className="cloud-model-long">Price unknown</span>
                  )}
                  {m.betaPrices && <CloudPriceLine label={CLOUD_BETA_LABEL} prices={m.betaPrices} />}
                </div>
                {m.reason && <div className="card-status cloud-model-reason">{m.reason}</div>}
              </div>
            </li>
          );
        })}
      </ul>
    </>
  );
}

/** Settings → AI models: providers up front; web search, benched models and routing under Advanced. */
export function AiModels() {
  const [view, setView] = useState<AiModelsView | null>(null);
  const [baseUrl, setBaseUrl] = useState("");
  const [key, setKey] = useState("");
  const [removing, setRemoving] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { note, ok, fail } = useNote();
  const gone = useRef(false);

  useEffect(() => {
    gone.current = false;
    return () => {
      gone.current = true;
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

  const cloud = cloudRows(view);
  const checking = cloud.some((m) => m.state === "checking");
  useEffect(() => {
    if (!checking) return;
    let left = CLOUD_RECHECKS;
    const timer = setInterval(() => {
      left -= 1;
      if (left <= 0) clearInterval(timer);
      getAiModels().then(
        (next) => {
          if (!gone.current && !cloudRows(next).some((m) => m.state === "checking")) setView(next);
        },
        () => {},
      );
    }, CLOUD_RECHECK_MS);
    return () => clearInterval(timer);
  }, [checking]);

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

  // OpenRouter has its own section.
  const others = view.providers.filter((p) => p.id !== "openrouter");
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
        <OpenRouterSection view={view.openrouter} onView={setView} reload={() => void load()} />
        <ClaudePlanCard />
        <ChatGptPlanCard />
        <div className="settings-group">
          <h3>Other AI providers</h3>
          <p className="note">
            Bring your own key for Anthropic or another provider. A provider stays off until you add its key and allow where chats go.
          </p>
          <p className="note">
            {KEY_NOTE} {ALLOW_NOTE}
          </p>
          <ul className="rows" aria-label="Providers">
            {others.length === 0 && <li className="empty">No other providers yet.</li>}
            {others.map((p) => (
              <li key={p.id} className="card" aria-label={p.id}>
                <div className="card-head">
                  <div className="card-title">{p.dest}</div>
                  <span className="badge">{p.ready ? "On" : "Off"}</span>
                </div>
                <div className="card-status">{providerLine(p)}</div>
                <div className="card-buttons">
                  {p.hasKey && !p.ready && (
                    <button type="button" disabled={busy} onClick={() => void run(() => allowAiProvider(p.id))}>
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
          <p className="note">{ADD_NOTE}</p>
          <form
            className="card-buttons"
            onSubmit={(e) => {
              e.preventDefault();
              if (busy || !baseUrl.trim() || !key.trim()) return;
              void startAdd();
            }}
          >
            <input
              aria-label="Provider address"
              placeholder="https://api.anthropic.com"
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
            <button type="submit" disabled={busy || !baseUrl.trim() || !key.trim()}>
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

        <CloudModels rows={cloud} />
      </details>
    </section>
  );
}
