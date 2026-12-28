import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { PRODUCT_NAME } from "../../brand";
import { errorText } from "../../errorText";
import { inShell } from "../../transport";
import {
  actCreative,
  CREATIVE_CHANGED,
  loadCreative,
  onCreativePicture,
  saveCreativeCaps,
  type CreativeAction,
  type CreativePicture,
  type CreativeView,
} from "./api";
import "./creative-moments.css";

function money(cents: number): string {
  return `$${(cents / 100).toFixed(2)}`;
}

export function CreativeMoments({
  conversationId,
  onOpen,
}: {
  conversationId?: string;
  onOpen?: (id: string) => void;
}) {
  const id = useId();
  const [view, setView] = useState<CreativeView | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [daily, setDaily] = useState("");
  const [monthly, setMonthly] = useState("");
  const [fresh, setFresh] = useState<CreativePicture | null>(null);
  const acting = useRef(false);

  useEffect(() => {
    if (!inShell()) return;
    let live = true;
    let sequence = 0;
    function refresh() {
      const n = ++sequence;
      loadCreative().then(
        (next) => {
          if (live && n === sequence && !acting.current) setView(next);
        },
        () => {
          // Phones and older desktop builds do not offer Creative Moments.
        },
      );
    }
    function sync(event: Event) {
      sequence += 1;
      setView((event as CustomEvent<CreativeView>).detail);
    }
    refresh();
    const stop = onCreativePicture((picture) => {
      setFresh(picture);
      refresh();
    });
    window.addEventListener(CREATIVE_CHANGED, sync);
    window.addEventListener("focus", refresh);
    return () => {
      live = false;
      stop();
      window.removeEventListener(CREATIVE_CHANGED, sync);
      window.removeEventListener("focus", refresh);
    };
  }, []);

  const snoozedUntil = view?.snoozedUntil ?? 0;
  useEffect(() => {
    if (!snoozedUntil) return;
    let live = true;
    const timer = window.setTimeout(
      () => {
        loadCreative().then(
          (next) => {
            if (live && next && !acting.current) setView(next);
          },
          () => {},
        );
      },
      Math.max(0, snoozedUntil - Date.now()) + 100,
    );
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [snoozedUntil]);

  if (!view) return null;
  // The desktop app returns zero once a snooze has ended.
  const snoozed = view.enabled && view.snoozedUntil > 0;

  async function run(work: () => Promise<CreativeView>) {
    if (acting.current) return;
    acting.current = true;
    setBusy(true);
    setError(null);
    try {
      setView(await work());
    } catch (err) {
      setError(errorText(err));
    } finally {
      acting.current = false;
      setBusy(false);
    }
  }

  function act(action: CreativeAction) {
    if (action === "snooze" || action === "mute") setFresh(null);
    void run(() => actCreative(action));
  }

  function toggle() {
    if (!expanded && view) {
      setDaily((view.dailyCapCents / 100).toFixed(2));
      setMonthly((view.monthlyCapCents / 100).toFixed(2));
    }
    setExpanded(!expanded);
  }

  function saveCaps(event: FormEvent) {
    event.preventDefault();
    event.stopPropagation();
    const d = Number(daily);
    const m = Number(monthly);
    if (daily.trim() === "" || monthly.trim() === "" || !Number.isFinite(d) || !Number.isFinite(m) || d < 0 || m < 0) {
      setError("Enter daily and monthly limits in dollars.");
      return;
    }
    void run(() => saveCreativeCaps(Math.round(d * 100), Math.round(m * 100)));
  }

  const notice = fresh && onOpen && fresh.conversationId !== conversationId ? fresh : null;

  return (
    <section className="creative-moments" aria-label="Creative Moments">
      {notice && (
        <div className="creative-moments-row" role="status">
          <span>{PRODUCT_NAME} shared a new picture with you.</span>
          <button
            type="button"
            onClick={() => {
              setFresh(null);
              onOpen?.(notice.conversationId);
            }}
          >
            Open picture
          </button>
          <button type="button" onClick={() => setFresh(null)}>
            Dismiss
          </button>
        </div>
      )}
      <div className="creative-moments-row">
        <button type="button" className="creative-moments-toggle" aria-expanded={expanded} aria-controls={`${id}-panel`} onClick={toggle}>
          Creative Moments{snoozed ? " (snoozed)" : ""}
        </button>
        {view.enabled && !snoozed && (
          <button type="button" disabled={busy} onClick={() => act("snooze")}>
            Snooze 24 hours
          </button>
        )}
        {snoozed && (
          <button type="button" disabled={busy} onClick={() => act("resume")}>
            Resume
          </button>
        )}
        {view.enabled && (
          <button type="button" disabled={busy} onClick={() => act("mute")}>
            Mute
          </button>
        )}
      </div>
      <div id={`${id}-panel`} className="creative-moments-panel" hidden={!expanded}>
        {expanded && (
          <>
            <label className="creative-moments-check">
              <input
                type="checkbox"
                checked={view.enabled}
                disabled={busy}
                onChange={(e) => act(e.target.checked ? "enable" : "mute")}
              />
              Share surprise pictures inspired by my chats, games and interests
            </label>
            <p className="note">
              {PRODUCT_NAME} shares at most two pictures a day. Pictures are made while your computer is idle, plugged
              in and its graphics card is free.
              {snoozed && ` Snoozed until ${new Date(view.snoozedUntil).toLocaleString()}.`}
            </p>
            <label className="creative-moments-check">
              <input
                type="checkbox"
                checked={view.cloud}
                disabled={busy}
                onChange={(e) => act(e.target.checked ? "cloud_on" : "cloud_off")}
              />
              Use cloud pictures ({money(view.cloudImageCents)} each) when local pictures are unavailable
            </label>
            <p className="note">
              Cloud spending: {money(view.spentTodayCents)} of {money(view.dailyCapCents)} today,{" "}
              {money(view.spentMonthCents)} of {money(view.monthlyCapCents)} this month.
            </p>
            <form className="creative-moments-row" onSubmit={saveCaps}>
              <label>
                Daily limit ($)
                <input
                  type="number"
                  min="0"
                  max="10"
                  step="0.01"
                  value={daily}
                  disabled={busy}
                  onChange={(e) => setDaily(e.target.value)}
                />
              </label>
              <label>
                Monthly limit ($)
                <input
                  type="number"
                  min="0"
                  max="100"
                  step="0.01"
                  value={monthly}
                  disabled={busy}
                  onChange={(e) => setMonthly(e.target.value)}
                />
              </label>
              <button type="submit" disabled={busy}>
                Save limits
              </button>
            </form>
          </>
        )}
      </div>
      {error && (
        <p className="note warn" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
