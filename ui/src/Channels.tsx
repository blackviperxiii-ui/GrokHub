import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  addChannelWebhook,
  allowEmailSender,
  approveChannelCode,
  connectChannel,
  disconnectChannel,
  getChannels,
  removeChannelWebhook,
  setChannelAsks,
  signalLinkFinish,
  signalLinkStart,
  telegramQr,
  unpairChannelSender,
  type ChannelKind,
  type ChannelState,
  type Channels as Shape,
  type LinkQr,
  type StartQr,
} from "./channelsApi";
import { PRODUCT_NAME } from "./brand";
import { StatusLine, useNote } from "./ui";

export const CHANNELS_NOTE = `Message ${PRODUCT_NAME} from your phone through a bot you made. Anyone else who messages the bot gets a pairing code and nothing more, until you enter that code here.`;

export const WEBHOOKS_NOTE = `A service you use (a deploy, a form, a store) can trigger ${PRODUCT_NAME} with a signed POST. It sends X-Webhook-Timestamp (Unix seconds) and X-Webhook-Signature: sha256= then the HMAC-SHA256 of "timestamp.body" with the secret. The hub listens while this computer is shared on the Devices page.`;

export const QR_NOTE =
  "Scan it with your phone's camera. Telegram opens the bot and pairs that phone, with no code to type. It works once, for 10 minutes, and showing a new one turns this one off.";

export const EMAIL_NOTE =
  "Use an app password from your mail account's security settings, not your sign-in password. Mail is read from when you connect, nothing is marked read, and mail from anyone you haven't allowed is dropped without an answer.";

export const SIGNAL_QR_NOTE =
  "In Signal on your phone, open Settings, then Linked devices, tap the plus and scan this. Waiting for your phone for up to three minutes.";

function statusOf(ch: ChannelState): string {
  if (!ch.live) return "Coming next";
  if (!ch.connected) return "Not connected";
  return ch.running ? "Listening for messages" : "Connected, not listening";
}

/** Connectors → Phone and chat apps. Hidden in the web app. */
export function Channels({ focusTrigger = 0 }: { focusTrigger?: number } = {}) {
  const [shown, setShown] = useState<Shape | null>(null);
  const [tokens, setTokens] = useState<Partial<Record<ChannelKind, string>>>({});
  const [code, setCode] = useState("");
  const [appPassword, setAppPassword] = useState("");
  const [sender, setSender] = useState("");
  const [hookName, setHookName] = useState("");
  const [secret, setSecret] = useState<string | null>(null);
  const [qr, setQr] = useState<StartQr | null>(null);
  const [signalQr, setSignalQr] = useState<LinkQr | null>(null);
  const [busy, setBusy] = useState(false);
  const [developerOpen, setDeveloperOpen] = useState(false);
  const sectionRef = useRef<HTMLElement>(null);
  const { note, ok, fail } = useNote();

  useEffect(() => {
    getChannels().then(setShown, () => setShown(null));
  }, []);

  useEffect(() => {
    if (!focusTrigger || !shown) return;
    sectionRef.current?.scrollIntoView?.({ block: "start" });
    sectionRef.current?.focus({ preventScroll: true });
  }, [focusTrigger, shown]);

  if (!shown) return null;
  // Names come from the shell's channel table, so a new kind needs no code here.
  const names = new Map(shown.channels.map((ch) => [ch.kind, ch.name]));
  const nameOf = (kind: ChannelKind) => names.get(kind) ?? kind;

  async function act(step: () => Promise<Shape | null>): Promise<boolean> {
    setBusy(true);
    try {
      const next = await step();
      if (!next) return false;
      setShown(next);
      setSecret(next.newSecret);
      ok(next.status);
      return true;
    } catch (err) {
      fail(err);
      return false;
    } finally {
      setBusy(false);
    }
  }

  async function showQr() {
    setBusy(true);
    try {
      setQr(await telegramQr());
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  // The number stays in the box: it is not a secret, and the link is for it.
  async function linkSignal() {
    const number = (tokens.signal ?? "").trim();
    setBusy(true);
    let shownQr: LinkQr | null = null;
    try {
      shownQr = await signalLinkStart(number);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
    if (!shownQr) return;
    setSignalQr(shownQr);
    if (await act(() => signalLinkFinish())) setTokens((t) => ({ ...t, signal: "" }));
    setSignalQr(null);
  }

  async function connect(event: FormEvent, kind: ChannelKind) {
    event.preventDefault();
    const typed = (tokens[kind] ?? "").trim();
    // Email's setup is the address (and any servers), then the app password.
    const token = kind === "email" ? `${typed} ${appPassword.trim()}` : typed;
    // The token leaves the page's state as soon as it is sent; the address
    // stays, since it isn't a secret.
    if (kind === "email") setAppPassword("");
    else setTokens((t) => ({ ...t, [kind]: "" }));
    if (typed && (await act(() => connectChannel(kind, token))) && kind === "email") {
      setTokens((t) => ({ ...t, email: "" }));
    }
  }

  async function allowSender(event: FormEvent) {
    event.preventDefault();
    if (await act(() => allowEmailSender(sender.trim()))) setSender("");
  }

  async function addHook(event: FormEvent) {
    event.preventDefault();
    if (await act(() => addChannelWebhook(hookName.trim()))) setHookName("");
  }

  async function approve(event: FormEvent) {
    event.preventDefault();
    if (await act(() => approveChannelCode(code.trim()))) setCode("");
  }

  const telegram = shown.channels.find((ch) => ch.kind === "telegram") ?? null;
  const otherChannels = shown.channels.filter((ch) => ch.kind !== "telegram");

  function renderChannel(ch: ChannelState, guided = false) {
    return (
      <li
        key={ch.kind}
        className={guided ? "card channel-easiest" : "card"}
        aria-label={ch.name}
      >
        <div className="channel-card-head">
          <div className="card-title">{ch.name}</div>
          {guided && <span className="channel-easiest-badge">Easiest: Telegram</span>}
        </div>
        <div className="card-status">{statusOf(ch)}</div>
        {guided &&
          (ch.connected ? (
            <p className="note">
              Click <strong>Pair a phone with a QR code</strong> and scan it with your phone to start messaging.
            </p>
          ) : (
            <ol className="channel-steps">
              <li>
                Open <code>@BotFather</code> in Telegram, send <code>/newbot</code>, and copy the bot token.
              </li>
              <li>Paste the token below and click Connect.</li>
              <li>Click Pair a phone with a QR code and scan it to link your phone.</li>
            </ol>
          ))}
        {ch.problem && <div className="card-health">{ch.problem}</div>}
        {!ch.live ? null : ch.connected ? (
          <>
            <div className="card-buttons">
              {ch.kind === "telegram" && (
                <button type="button" disabled={busy} onClick={() => void showQr()}>
                  {qr ? "Show a new QR code" : "Pair a phone with a QR code"}
                </button>
              )}
              <button
                type="button"
                className="quiet danger"
                disabled={busy}
                onClick={() => {
                  setQr(null);
                  void act(() => disconnectChannel(ch.kind));
                }}
              >
                Disconnect
              </button>
            </div>
            {ch.kind === "email" && (
              <form className="card-buttons" onSubmit={(e) => void allowSender(e)}>
                <label>
                  Allow a sender
                  <input
                    type="text"
                    inputMode="email"
                    autoComplete="off"
                    spellCheck={false}
                    value={sender}
                    placeholder="name@example.com"
                    onChange={(e) => setSender(e.target.value)}
                  />
                </label>
                <button type="submit" disabled={busy || !sender.trim()}>
                  Allow
                </button>
              </form>
            )}
            {ch.kind === "telegram" && qr && (
              <figure className="channel-qr" aria-label="Telegram pairing QR code">
                <img
                  src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(qr.svg)}`}
                  alt="QR code that opens the bot in Telegram and pairs your phone"
                  width={240}
                  height={240}
                />
                <figcaption className="note">
                  {QR_NOTE} On the phone itself, open <code>{qr.link}</code>
                </figcaption>
                <button type="button" className="quiet" onClick={() => setQr(null)}>
                  Hide QR code
                </button>
              </figure>
            )}
          </>
        ) : (
          <form className="card-buttons" onSubmit={(e) => void connect(e, ch.kind)}>
            <label>
              {ch.setupLabel}
              <input
                type={ch.kind === "signal" ? "tel" : ch.kind === "email" ? "text" : "password"}
                autoComplete="off"
                spellCheck={false}
                value={tokens[ch.kind] ?? ""}
                placeholder={ch.setupHint}
                onChange={(e) => setTokens((t) => ({ ...t, [ch.kind]: e.target.value }))}
              />
            </label>
            {ch.kind === "email" && (
              <label>
                App password
                <input
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  value={appPassword}
                  onChange={(e) => setAppPassword(e.target.value)}
                />
              </label>
            )}
            <button
              type="submit"
              disabled={busy || !(tokens[ch.kind] ?? "").trim() || (ch.kind === "email" && !appPassword.trim())}
            >
              Connect
            </button>
            {ch.kind === "email" && <p className="note">{EMAIL_NOTE}</p>}
            {ch.kind === "signal" && (
              <button
                type="button"
                disabled={busy || !(tokens.signal ?? "").trim()}
                onClick={() => void linkSignal()}
              >
                Link with a QR code
              </button>
            )}
            {ch.kind === "signal" && signalQr && (
              <figure className="channel-qr" aria-label="Signal link QR code">
                <img
                  src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(signalQr.svg)}`}
                  alt={`QR code that links this computer to Signal for ${signalQr.account}`}
                  width={240}
                  height={240}
                />
                <figcaption className="note">{SIGNAL_QR_NOTE}</figcaption>
              </figure>
            )}
          </form>
        )}
      </li>
    );
  }

  return (
    <section
      id="channels"
      ref={sectionRef}
      tabIndex={-1}
      className="channels"
      aria-label="Phone and chat apps"
    >
      <h2>Phone and chat apps</h2>
      <p className="note">{CHANNELS_NOTE}</p>
      {telegram && (
        <ul className="rows" aria-label="Easiest: Telegram">
          {renderChannel(telegram, true)}
        </ul>
      )}
      {otherChannels.length > 0 && (
        <>
          <h3>Other chat apps</h3>
          <ul className="rows" aria-label="Other chat apps">
            {otherChannels.map((ch) => renderChannel(ch))}
          </ul>
        </>
      )}
      {shown.pending.length > 0 && (
        <ul className="rows" aria-label="Waiting to pair">
          {shown.pending.map((p) => (
            <li key={`${p.channel}-${p.code}`} className="card-status">
              {p.label || "Someone"} on {nameOf(p.channel)} was sent a code
            </li>
          ))}
        </ul>
      )}
      <form className="card-buttons" onSubmit={(e) => void approve(e)}>
        <label>
          Pairing code
          <input value={code} onChange={(e) => setCode(e.target.value)} spellCheck={false} autoComplete="off" />
        </label>
        <button type="submit" disabled={busy || !code.trim()}>
          Pair
        </button>
      </form>
      {shown.paired.length > 0 && (
        <ul className="rows" aria-label="Paired senders">
          {shown.paired.map((p) => (
            <li key={`${p.channel}-${p.sender}`} className="card-buttons">
              <span>
                {nameOf(p.channel)} {p.sender}
                {p.asks && !p.reachable && <span className="note"> · asks start once they write to the bot</span>}
              </span>
              <button
                type="button"
                className="quiet"
                disabled={busy}
                aria-pressed={p.asks}
                aria-label={`Approval asks for ${p.sender} on ${nameOf(p.channel)}`}
                onClick={() => void act(() => setChannelAsks(p.channel, p.sender, !p.asks))}
              >
                {p.asks ? "Stop approval asks" : "Send approval asks"}
              </button>
              <button
                type="button"
                className="quiet"
                disabled={busy}
                aria-label={`Unpair ${p.sender} on ${nameOf(p.channel)}`}
                onClick={() => void act(() => unpairChannelSender(p.channel, p.sender))}
              >
                Unpair
              </button>
            </li>
          ))}
        </ul>
      )}
      <details className="channels-developer" open={developerOpen}>
        <summary
          onClick={(e) => {
            e.preventDefault();
            setDeveloperOpen((open) => !open);
          }}
        >
          Developer
        </summary>
        {developerOpen && (
          <div className="channels-developer-body">
            <h3>Webhooks</h3>
            <p className="note">{WEBHOOKS_NOTE}</p>
            {shown.webhooks.length > 0 && (
              <ul className="rows" aria-label="Webhooks">
                {shown.webhooks.map((h) => (
                  <li key={h.name} className="card-buttons">
                    <span>
                      {h.name} <code>POST {h.path}</code>
                    </span>
                    <button
                      type="button"
                      className="quiet danger"
                      disabled={busy}
                      aria-label={`Remove webhook ${h.name}`}
                      onClick={() => void act(() => removeChannelWebhook(h.name))}
                    >
                      Remove
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {secret && (
              <p className="note warn" role="group" aria-label="New webhook secret">
                Secret: <code>{secret}</code>
              </p>
            )}
            <form className="card-buttons" onSubmit={(e) => void addHook(e)}>
              <label>
                Webhook name
                <input
                  value={hookName}
                  onChange={(e) => setHookName(e.target.value)}
                  placeholder="deploys"
                  spellCheck={false}
                  autoComplete="off"
                />
              </label>
              <button type="submit" disabled={busy || !hookName.trim()}>
                Add webhook
              </button>
            </form>
          </div>
        )}
      </details>
      {shown.recent.length > 0 && (
        <>
          <h3>Recent answers</h3>
          <ul className="rows" aria-label="Recent answers">
            {shown.recent.map((r) => (
              <li key={`${r.doneMs}-${r.source}-${r.from}`}>
                <strong>
                  {r.source} · {r.from}
                </strong>
                {r.text && <p className="note">{r.text}</p>}
                {r.problem ? <p className="note warn">{r.problem}</p> : <p>{r.answer}</p>}
              </li>
            ))}
          </ul>
        </>
      )}
      <StatusLine note={note} />
    </section>
  );
}
