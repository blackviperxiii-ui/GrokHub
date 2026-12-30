import { ChevronDown } from "lucide-react";
import { useEffect, useEffectEvent, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import {
  getAiModels,
  pickOpenRouterModel,
  refreshOpenRouterModels,
  type OpenRouterFreeModel,
  type OpenRouterView,
} from "../../api";
import { useDismiss } from "../../ui";
import { errorText } from "../../errorText";
import { announceProviders, PROVIDERS_CHANGED } from "../openrouter/providersChanged";
import { FreeCount } from "./FreeCount";
import * as labels from "./labels";
import "./openrouter-free.css";

/** The composer's model selector. It is there once OpenRouter is connected;
 * before that Auto is all there is to pick. */
export function ModelPicker({ active, chat, busy }: { active: boolean; chat: string; busy: boolean }) {
  const [view, setView] = useState<OpenRouterView | null>(null);
  const [open, setOpen] = useState(false);
  const [why, setWhy] = useState("");
  const [filter, setFilter] = useState("");
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const names = useId();
  const countId = useId();
  const box = useDismiss<HTMLDivElement>(open, (reason) => close(reason === "escape"));

  function close(refocus: boolean) {
    setOpen(false);
    setFilter("");
    setWhy("");
    if (refocus) trigger.current?.focus();
  }

  const read = useEffectEvent(() => {
    getAiModels().then(
      (next) => setView(next.openrouter),
      () => undefined,
    );
  });
  // The shell reads OpenRouter's list only when the saved one is four hours old.
  const readIfOld = useEffectEvent(() => {
    if (view?.connection !== "connected" || view.offline) return;
    refreshOpenRouterModels(true).then(
      (next) => setView(next.openrouter),
      () => undefined,
    );
  });
  useEffect(() => {
    if (!active) return;
    const onChange = () => read();
    const onBack = () => readIfOld();
    onChange();
    window.addEventListener(PROVIDERS_CHANGED, onChange);
    window.addEventListener("focus", onBack);
    window.addEventListener("online", onBack);
    return () => {
      window.removeEventListener(PROVIDERS_CHANGED, onChange);
      window.removeEventListener("focus", onBack);
      window.removeEventListener("online", onBack);
    };
  }, [active]);

  // Opens on what is picked, so the arrows start there.
  useLayoutEffect(() => {
    if (open) panel.current?.querySelector<HTMLElement>('[aria-pressed="true"]')?.focus();
  }, [open]);

  // It hangs from the button's right edge, and a narrow chat column would cut
  // off its left: slide it in as far as the composer goes.
  useLayoutEffect(() => {
    if (!open) return;
    function place() {
      const el = panel.current;
      const column = el?.closest(".composer");
      if (!el || !column) return;
      el.style.translate = "";
      const past = column.getBoundingClientRect().left - el.getBoundingClientRect().left;
      if (past > 0) el.style.translate = `${past}px 0`;
    }
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [open]);

  if (view?.connection !== "connected") return null;
  const now = labels.choiceOf(view);

  async function pick(choice: string) {
    try {
      const next = await pickOpenRouterModel(choice);
      setView(next.openrouter);
      close(true);
      announceProviders();
    } catch (err) {
      setWhy(errorText(err));
    }
  }

  function onArrow(event: KeyboardEvent<HTMLDivElement>) {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    // A closed group hides its rows, which can't take the focus.
    const stops = [...event.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled), summary, input")].filter(
      (el) => el.tagName === "SUMMARY" || !el.closest("details:not([open])"),
    );
    const at = stops.indexOf(document.activeElement as HTMLElement);
    stops[(at + step + stops.length) % stops.length]?.focus();
  }

  const option = (id: string, name: string, detail: string, off = false) => (
    <button
      key={id}
      type="button"
      className="model-option"
      aria-pressed={now === id}
      disabled={off}
      onClick={() => void pick(id)}
    >
      <span className="model-name">{name}</span>
      <span className="model-detail">{detail}</span>
    </button>
  );
  const free = (m: OpenRouterFreeModel) => {
    const note = labels.noteOf(m);
    return option(m.id, m.name, [...labels.badges(m), ...(note ? [note] : [])].join(" · "), labels.blocked(m));
  };
  const others = view.roster.filter((m) => m.place === null);
  const words = filter.trim().toLowerCase();
  const paid = view.paid.filter((m) => m.id.toLowerCase().includes(words));

  return (
    <div className="model-picker" ref={box}>
      <button
        ref={trigger}
        type="button"
        className="quiet model-trigger"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Model: ${labels.pickedName(view)}`}
        aria-describedby={countId}
        title="Choose which model answers"
        onClick={() => (open ? close(false) : setOpen(true))}
      >
        <span>{now === "free" ? labels.FREE_SHORT : labels.pickedName(view)}</span>
        {active && <FreeCount key={now} id={countId} chat={chat} busy={busy} />}
        <ChevronDown size={14} aria-hidden="true" />
      </button>
      {open && (
        <div ref={panel} className="model-panel" role="dialog" aria-label="Choose a model" onKeyDown={onArrow}>
          {why && (
            <p className="status status--error" role="alert">
              {why}
            </p>
          )}
          {option("auto", labels.AUTO, labels.AUTO_HINT)}
          <div role="group" aria-labelledby={`${names}-free`}>
            <h4 id={`${names}-free`}>OpenRouter Free</h4>
            {option("free", labels.FREE_AUTO, labels.FREE_AUTO_HINT)}
            {view.roster.filter((m) => m.place !== null).map(free)}
          </div>
          {others.length > 0 && (
            <details open={others.some((m) => m.id === now) || undefined}>
              <summary>Other free models ({others.length})</summary>
              {others.map(free)}
            </details>
          )}
          {view.paid.length > 0 && (
            <details open={view.paid.some((m) => m.id === now) || undefined}>
              <summary>Paid ({view.paid.length})</summary>
              {!view.paidReady && <p className="note">{labels.NEEDS_CREDIT}</p>}
              <input
                type="search"
                aria-label="Find a paid model"
                placeholder="Find a paid model"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
              />
              {paid.map((m) => option(m.id, m.id, labels.priceOf(m), !view.paidReady))}
              {paid.length === 0 && <p className="note">No paid model matches.</p>}
            </details>
          )}
        </div>
      )}
    </div>
  );
}
