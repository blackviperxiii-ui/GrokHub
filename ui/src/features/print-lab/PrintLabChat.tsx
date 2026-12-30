import { useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { PRODUCT_NAME } from "../../brand";
import { ElicitCard } from "../../Modes";
import { ChatTail } from "../chat/ChatTail";
import { printLabChat, type PrintLabChatStore } from "./chatStore";

export const PRINT_LAB_CHAT_ID = "print-lab-chat";

type Chip = { label: string; ask: (model: string) => string; needsModel: boolean };

const CHIPS: Chip[] = [
  {
    label: "Check this model",
    needsModel: true,
    ask: (model) =>
      `Check ${model} for printing on my printer: size, watertight mesh, thin walls and overhangs. Tell me what to fix, and don't change the file.`,
  },
  {
    label: "Tune settings",
    needsModel: true,
    ask: (model) =>
      `Tune the Slicer tab's settings for ${model} on my printer, each with its reason. Keep what I set myself.`,
  },
  {
    label: "Slice it",
    needsModel: true,
    ask: (model) =>
      `Slice ${model} with the Slicer tab's settings and tell me the print time and filament it needs. Don't upload it or start a print.`,
  },
  {
    label: "Which slot?",
    needsModel: false,
    ask: (model) =>
      model
        ? `Which CFS slot should ${model} use? Read what is loaded now.`
        : "What is loaded in each CFS slot now, and which would you use for a plain PLA print?",
  },
  {
    label: "Split it",
    needsModel: true,
    ask: (model) => `Split ${model} into parts that fit my printer, with connectors, and keep the original file.`,
  },
  {
    label: "How's the print?",
    needsModel: false,
    ask: () => "How's the print going? Tell me the progress, time left, temperatures and anything that looks wrong.",
  },
];

export function waitingAsks(asks: ReturnType<PrintLabChatStore["get"]>["asks"]): number {
  return asks.filter(({ item }) => !item.answer).length;
}

/** Opens and closes the drawer. Closed, it still says when a question waits. */
export function PrintLabChatToggle({ store = printLabChat }: { store?: PrintLabChatStore }) {
  const { open, asks } = useSyncExternalStore(store.subscribe, store.get);
  return (
    <button
      type="button"
      className="print-lab-chat-toggle"
      aria-expanded={open}
      aria-controls={open ? PRINT_LAB_CHAT_ID : undefined}
      onClick={() => store.setOpen(!open)}
    >
      {open ? "Close chat" : `Ask ${PRODUCT_NAME}`}
      {!open && waitingAsks(asks) > 0 && " · needs your answer"}
    </button>
  );
}

/** The shortest the panel gets beside the tabs; under that the page scrolls to it. */
const PANEL_MIN = 480;

/** Beside the tabs, the panel takes the page's height from its top down, so
 * its composer is in view and only its conversation scrolls. */
function usePanelHeight(fits: boolean) {
  const panel = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const el = panel.current;
    const page = el?.closest<HTMLElement>(".page-shell");
    const body = el?.parentElement;
    if (!fits || !el || !page || !body) return;
    const fit = () => {
      const top = body.getBoundingClientRect().top - page.getBoundingClientRect().top + page.scrollTop;
      const gutter = Number.parseFloat(getComputedStyle(page).paddingBottom) || 0;
      const room = Math.max(Math.min(PANEL_MIN, page.clientHeight - gutter), page.clientHeight - top - gutter);
      el.style.height = `${Math.floor(room)}px`;
    };
    fit();
    if (typeof ResizeObserver === "undefined") return;
    const watch = new ResizeObserver(fit);
    watch.observe(page);
    for (const above of page.children) if (above !== body) watch.observe(above);
    return () => watch.disconnect();
  }, [fits]);
  return panel;
}

/** Print Lab's chat beside its tabs. A question the chat asks, a print's
 * approval card too, shows here as it does in Chat. */
export function PrintLabChat({
  model,
  onOpenChat,
  store = printLabChat,
  inRail = false,
}: {
  /** The model picked on Viewport; empty for the sample cube. */
  model: string;
  onOpenChat?: (chat: string) => void;
  store?: PrintLabChatStore;
  /** Fills a tab of the Slicer's inspector instead of standing beside the tabs. */
  inRail?: boolean;
}) {
  const { open, chat, lines, said, reply, turn, asks, draft, error } = useSyncExternalStore(
    store.subscribe,
    store.get,
  );
  const running = turn !== "none";
  const waiting = waitingAsks(asks) > 0;
  const panel = usePanelHeight(open && !inRail);
  if (!open) return null;
  return (
    <aside ref={panel} id={PRINT_LAB_CHAT_ID} className="print-lab-chat" data-rail={inRail || undefined} aria-label="Print Lab chat">
      <div className="print-lab-chat-head">
        <h2>{PRODUCT_NAME}</h2>
        {onOpenChat && chat && (
          // Chat can't draw a turn it didn't start, so this waits for the end.
          <button type="button" className="quiet" disabled={turn === "here"} onClick={() => onOpenChat(chat)}>
            Open in Chat
          </button>
        )}
      </div>
      <div className="print-lab-chat-chips" role="group" aria-label="Quick asks">
        {CHIPS.map(({ label, needsModel, ask }) => (
          <button
            key={label}
            type="button"
            className="chip"
            disabled={running || (needsModel && !model)}
            onClick={() => void store.say(ask(model), model.includes("@") ? [model] : [])}
          >
            {label}
          </button>
        ))}
      </div>
      {!model && <p className="note print-lab-chat-note">Pick a model on Viewport to use every quick ask.</p>}
      <ChatTail
        label="Conversation"
        inputLabel={`Message ${PRODUCT_NAME} about this print`}
        placeholder="Ask about a model, a slice or a print…"
        lines={lines}
        said={said}
        reply={reply}
        running={running}
        waiting={waiting}
        draft={draft}
        onDraft={store.setDraft}
        canSend={Boolean(draft.trim())}
        onSend={() => void store.say(draft)}
        canStop={Boolean(chat)}
        onStop={() => void store.stop()}
        follow
      >
        {turn === "chat" && <p className="note card-status">This reply was started in Chat. If it asks something, answer there.</p>}
        {waiting && <p className="card-status" role="status">{PRODUCT_NAME} waits for your answer.</p>}
        {asks.map(({ item, tries }) => (
          <ElicitCard
            key={`${item.id}:${tries}`}
            item={item}
            onAnswer={(action, value, field) => void store.answer(item, action, value, field)}
          />
        ))}
        {error && <p className="error" role="alert">{error}</p>}
      </ChatTail>
    </aside>
  );
}
