import { MoreHorizontal } from "lucide-react";
import { useEffect, useEffectEvent, useId, useState, type ReactNode } from "react";
import {
  allowAiProvider,
  checkOpenRouter,
  clearSavedAnswers,
  connectOpenRouterKey,
  finishOpenRouterCodeSignIn,
  getAiModels,
  pickOpenRouterModel,
  refreshOpenRouterModels,
  setFreeCloud,
  setOpenRouterRetain,
  setReuseSavedAnswers,
  type AiModelsView,
  type OpenRouterSignIn,
  type OpenRouterView,
} from "../../api";
import { Menu, MenuItem } from "../../Menu";
import { ExternalLink, StatusLine, useDismiss } from "../../ui";
import { copyText } from "../clipboard/copyText";
import { Efficiency } from "../openrouter-free/Efficiency";
import { FreeMeter } from "../openrouter-free/FreeMeter";
import { startPoll } from "../poll/startPoll";
import { FreeRoster } from "../openrouter-free/FreeRoster";
import { choiceOf, pickedName } from "../openrouter-free/labels";
import * as copy from "./copy";
import "./OpenRouterSection.css";
import { useOpenRouter } from "./useOpenRouter";

/** How often the page looks for the free models of a new connection, and when it says they are late. */
export const MODELS_POLL_MS = 3000;
export const MODELS_LATE_MS = 60_000;
/** How often the page looks at today's count and whether a pause is over. */
export const PAUSE_POLL_MS = 15_000;

const BADGES: Record<OpenRouterView["connection"], string> = {
  disconnected: "Not connected",
  notAllowed: "Off",
  connected: "Connected",
  reconnect: "Reconnect needed",
  keychainOff: "Keychain unavailable",
};

function badge(view: OpenRouterView, waiting: boolean): string {
  if (waiting) return "Waiting";
  if (view.connection !== "connected") return BADGES[view.connection];
  if (view.offline) return "Offline";
  return view.pause ? "Paused" : BADGES.connected;
}

/** OpenRouter's card, in Settings → AI models and on the first-run welcome
 * (`welcome`, which shows only what connecting takes). `onView` gets the whole
 * AI models page after each change; `reload` reads it again. */
export function OpenRouterSection({
  view,
  welcome = false,
  onView,
  reload,
}: {
  view: OpenRouterView;
  welcome?: boolean;
  onView: (next: AiModelsView) => void;
  reload: () => void;
}) {
  const or = useOpenRouter({ onView, reload });
  const [menu, setMenu] = useState(false);
  const [left, setLeft] = useState(false);
  const menuBox = useDismiss<HTMLDivElement>(menu, () => setMenu(false));
  const title = useId();
  const { connection } = view;
  const connected = connection === "connected";
  const saved = connection !== "disconnected";
  const signingIn = or.step.at === "browser" || or.step.at === "code";

  // An account read long ago is read again once as the card opens.
  const refresh = useEffectEvent(() => {
    if (!view.offline) void or.run(checkOpenRouter);
  });
  const stale = connected && view.stale && !welcome;
  useEffect(() => {
    if (stale) refresh();
  }, [stale]);

  // The models of a new connection load in the background, and a pause ends on
  // its own. Each look only reads what this computer knows.
  const live = connected && !view.offline;
  const lookMs = live && view.freeModels === 0 ? MODELS_POLL_MS : live && (view.pause || view.today) ? PAUSE_POLL_MS : null;
  const again = useEffectEvent(reload);
  useEffect(() => {
    if (lookMs === null) return;
    return startPoll(() => again(), { intervalMs: lookMs });
  }, [lookMs]);

  function pick(act: () => void) {
    setMenu(false);
    act();
  }

  async function disconnect() {
    setLeft(false);
    if (await or.disconnect()) setLeft(true);
  }

  const saves = (
    <div className="openrouter-saves">
      <label className="switch">
        <span>{copy.FREE_CLOUD}</span>
        <input
          type="checkbox"
          role="switch"
          checked={view.freeCloud}
          disabled={or.busy}
          onChange={(e) => {
            const on = e.target.checked;
            void or.run(() => setFreeCloud(on));
          }}
        />
      </label>
      <p className="note">{connected ? copy.FREE_CLOUD_NOTE : `${copy.FREE_CLOUD_NOTE} ${copy.FREE_CLOUD_OFF_LINE}`}</p>
    </div>
  );

  return (
    <section className="openrouter" aria-labelledby={title}>
      <div className="openrouter-head">
        <h3 id={title}>OpenRouter</h3>
        <span className={connection === "reconnect" ? "badge warn" : "badge"}>{badge(view, signingIn)}</span>
        {saved && !welcome && (
          <div className="openrouter-menu" ref={menuBox}>
            <button
              type="button"
              className="quiet"
              aria-label="OpenRouter options"
              title="OpenRouter options"
              aria-haspopup="menu"
              aria-expanded={menu}
              onClick={() => setMenu((open) => !open)}
            >
              <MoreHorizontal size={16} strokeWidth={1.8} aria-hidden />
            </button>
            {menu && (
              <Menu className="feed-menu" aria-label="OpenRouter options" onClose={() => setMenu(false)}>
                {(connected || connection === "reconnect") && !view.offline && (
                  <MenuItem disabled={or.busy} onClick={() => pick(() => void or.run(checkOpenRouter))}>
                    Check now
                  </MenuItem>
                )}
                {!view.offline && (
                  <MenuItem disabled={or.busy || signingIn} onClick={() => pick(or.connect)}>
                    Reconnect
                  </MenuItem>
                )}
                <MenuItem disabled={or.busy} onClick={() => pick(() => void disconnect())}>
                  Disconnect
                </MenuItem>
              </Menu>
            )}
          </div>
        )}
      </div>

      {or.step.at === "browser" ? (
        <Waiting link={or.step.link} line={copy.WAIT}>
          <button type="button" className="quiet" disabled={or.busy} onClick={or.useCode}>
            {copy.USE_CODE}
          </button>
          <button type="button" className="quiet" onClick={or.cancel}>
            Cancel
          </button>
        </Waiting>
      ) : or.step.at === "code" ? (
        <Waiting link={or.step.link} line={copy.CODE_STEPS}>
          <Paste
            label="Code from OpenRouter"
            busy={or.busy}
            onSend={(code) => void or.finish(() => finishOpenRouterCodeSignIn(code))}
            onCancel={or.cancel}
          />
        </Waiting>
      ) : or.step.at === "key" ? (
        <>
          <p className="note">{copy.KEY_NOTE}</p>
          <Paste
            label="OpenRouter API key"
            busy={or.busy}
            onSend={(key) => void or.finish(() => connectOpenRouterKey(key))}
            onCancel={or.cancel}
          />
        </>
      ) : (
        <State view={view} welcome={welcome} or={or} reload={reload} saves={saves} />
      )}
      {!welcome && !connected && saves}
      <StatusLine note={or.note} errorRole="alert" />
      {left && connection === "disconnected" && or.step.at === "idle" && (
        <p className="note">
          {copy.DISCONNECTED} <ExternalLink href={view.keysPage}>{copy.KEYS_LINK}</ExternalLink>
        </p>
      )}
    </section>
  );
}

/** What the card says and offers while no way in is open. */
function State({
  view,
  welcome,
  or,
  reload,
  saves,
}: {
  view: OpenRouterView;
  welcome: boolean;
  or: ReturnType<typeof useOpenRouter>;
  reload: () => void;
  /** The free cloud switch, which stands under the models here. */
  saves: ReactNode;
}) {
  switch (view.connection) {
    case "connected":
      return (
        <div className="openrouter-columns">
          <div>
            <Account view={view} />
            {view.today && !view.offline && view.pause !== "noCredit" && <FreeMeter today={view.today} />}
            {!welcome && (
              <>
                <Models view={view} busy={or.busy} onPick={(choice) => void or.run(() => pickOpenRouterModel(choice))} />
                {saves}
              </>
            )}
          </div>
          {!welcome && (
            <>
              <FreeRoster
                view={view}
                busy={or.busy}
                onRefresh={() => void or.run(() => refreshOpenRouterModels(false))}
                onRetain={(on) => void or.run(() => setOpenRouterRetain(on))}
              />
              <Efficiency
                saved={view.savedAnswers}
                busy={or.busy}
                onReuse={(on) => void or.run(() => setReuseSavedAnswers(on))}
                onClear={() => void or.run(clearSavedAnswers)}
              />
            </>
          )}
        </div>
      );
    case "notAllowed":
      return (
        <>
          <p>{copy.NOT_ALLOWED}</p>
          <button type="button" className="primary" disabled={or.busy} onClick={() => void or.run(() => allowAiProvider("openrouter"))}>
            {copy.TURN_ON}
          </button>
          <p className="note">{copy.CONNECT_NOTE}</p>
        </>
      );
    case "keychainOff":
      return (
        <>
          <p className="note warn">{view.keychainHelp}</p>
          <button type="button" onClick={reload}>
            Try again
          </button>
        </>
      );
    case "disconnected":
    case "reconnect": {
      const again = view.connection === "reconnect";
      const off = or.busy || view.offline;
      return (
        <>
          {again && <p className="note warn">{copy.RECONNECT_NEEDED}</p>}
          {view.offline && <p className="note warn">{copy.OFFLINE}</p>}
          <button type="button" className="primary" disabled={off} onClick={or.connect}>
            {or.note?.error ? "Try again" : again ? "Reconnect" : copy.CONNECT}
          </button>
          <p className="note">{copy.CONNECT_NOTE}</p>
          {!welcome && (
            <div className="openrouter-row">
              <button type="button" className="quiet" disabled={off} onClick={or.useCode}>
                {copy.USE_CODE}
              </button>
              <button type="button" className="quiet" disabled={off} onClick={or.useKey}>
                {copy.USE_KEY}
              </button>
            </div>
          )}
        </>
      );
    }
  }
}

/** Where a connected account stands. */
function Account({ view }: { view: OpenRouterView }) {
  if (view.offline) return <p className="note warn">{copy.OFFLINE}</p>;
  switch (view.pause) {
    case "rateLimited":
      return <p className="note warn">{copy.RATE_LIMITED}</p>;
    case "dailyCap":
      return <p className="note warn">{copy.dailyCapLine(view.freeLimit, new Date())}</p>;
    case "noCredit":
      return (
        <p className="note warn">
          {copy.NO_CREDIT} <ExternalLink href={copy.CREDITS_PAGE}>Open OpenRouter credits</ExternalLink>
        </p>
      );
    case null:
      return view.freeModels === 0 ? <ModelsLoading /> : <p>{copy.readyLine(view.freeModels, view.today ? null : view.freeRemaining, view.freeLimit)}</p>;
  }
}

function ModelsLoading() {
  const [late, setLate] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setLate(true), MODELS_LATE_MS);
    return () => window.clearTimeout(timer);
  }, []);
  return <p role="status">{late ? copy.MODELS_LATE : copy.LOADING_MODELS}</p>;
}

function Models({ view, busy, onPick }: { view: OpenRouterView; busy: boolean; onPick: (choice: string) => void }) {
  const picked = choiceOf(view);
  return (
    <>
      <label className="openrouter-models">
        Models
        <select value={picked} disabled={busy} onChange={(e) => onPick(e.target.value)}>
          <option value="free">{copy.FREE}</option>
          <option value="auto">{copy.FREE_AND_PAID}</option>
          {picked !== "free" && picked !== "auto" && <option value={picked}>{pickedName(view)}</option>}
        </select>
      </label>
      <p className="note">
        {!view.freeOnly && `${copy.PAID_NOTE} `}
        {copy.policyLine(view)}
      </p>
    </>
  );
}

/** The browser has the sign-in page; its link is here for when it doesn't. */
function Waiting({ link, line, children }: { link: OpenRouterSignIn; line: string; children: ReactNode }) {
  const [copied, setCopied] = useState("");
  return (
    <>
      <p role="status">{line}</p>
      <div className="openrouter-row" role="group" aria-label="Open OpenRouter by hand">
        <span className="note">
          {link.opened ? copy.REOPEN : copy.BY_HAND}
          {!link.opened && link.why ? ` (${link.why})` : ""}
        </span>
        <input readOnly aria-label="OpenRouter sign-in link" value={link.url} onFocus={(e) => e.target.select()} />
        <button
          type="button"
          className="quiet"
          onClick={() =>
            void copyText(link.url).then((ok) => setCopied(ok ? "Link copied." : "Couldn't copy. Select the link and copy it."))
          }
        >
          Copy link
        </button>
        {copied && (
          <span className="note" role="status">
            {copied}
          </span>
        )}
      </div>
      <div className="openrouter-row">{children}</div>
    </>
  );
}

/** A code or a key on its way in. It is never shown, and the field is empty the moment it is sent. */
function Paste({
  label,
  busy,
  onSend,
  onCancel,
}: {
  label: string;
  busy: boolean;
  onSend: (secret: string) => void;
  onCancel: () => void;
}) {
  const [secret, setSecret] = useState("");
  return (
    <form
      className="openrouter-row"
      onSubmit={(e) => {
        e.preventDefault();
        if (busy || !secret.trim()) return;
        const sent = secret;
        setSecret("");
        onSend(sent);
      }}
    >
      <input
        type="password"
        autoComplete="off"
        aria-label={label}
        placeholder={label}
        value={secret}
        onChange={(e) => setSecret(e.target.value)}
      />
      <button type="submit" className="primary" disabled={busy || !secret.trim()}>
        {busy ? "Connecting…" : "Connect"}
      </button>
      <button type="button" className="quiet" onClick={onCancel}>
        Cancel
      </button>
    </form>
  );
}

/** The section on the first-run welcome, which reads its own state. It stays
 * out of the way until that is known. */
export function OpenRouterWelcome() {
  const [view, setView] = useState<OpenRouterView | null>(null);
  const read = useEffectEvent(() => {
    getAiModels().then(
      (next) => setView(next.openrouter),
      () => undefined,
    );
  });
  const [reads, setReads] = useState(0);
  useEffect(() => read(), [reads]);
  if (!view) return null;
  return (
    <OpenRouterSection welcome view={view} onView={(next) => setView(next.openrouter)} reload={() => setReads((n) => n + 1)} />
  );
}
