// Small shared pieces for the shell's pages: pop-up menus that close like
// menus, windows that keep the keyboard inside, a status line that reads as an
// error when it is one, an inline "are you sure" row for destructive actions,
// outside links that open in the browser, and the title that opens a page.
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from "react";
import { errorText } from "./errorText";
import { externalUrlOk, openExternal } from "./external";

/** Close a pop-up on Escape or on a press outside `ref`. Only listens while open. */
export function useDismiss<T extends HTMLElement>(
  open: boolean,
  close: (reason?: "escape" | "outside") => void,
): RefObject<T | null> {
  const ref = useRef<T | null>(null);
  const closeRef = useRef(close);
  useEffect(() => {
    closeRef.current = close;
  });
  useEffect(() => {
    if (!open) return;
    function onKey(event: KeyboardEvent) {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      closeRef.current("escape");
    }
    function onDown(event: PointerEvent | globalThis.MouseEvent) {
      const el = ref.current;
      if (el && event.target instanceof Node && !el.contains(event.target)) closeRef.current("outside");
    }
    document.addEventListener("keydown", onKey);
    // Capture: the title bar's drag script stops a press on the bar before it
    // bubbles, and a press there should still close the pop-up.
    document.addEventListener("mousedown", onDown, true);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("mousedown", onDown, true);
    };
  }, [open]);
  return ref;
}

/** Tells the owner while a pop-up is open, and that it closed when it closes
 * or leaves the page. A layout effect, so whatever the owner hides for it is
 * gone before the pop-up is first painted. */
export function useReportOpen(open: boolean, onOpenChange?: (open: boolean) => void): void {
  useLayoutEffect(() => {
    if (!open || !onOpenChange) return;
    onOpenChange(true);
    return () => onOpenChange(false);
  }, [open, onOpenChange]);
}

const TABBABLE =
  'a[href], button, input, select, textarea, summary, audio[controls], video[controls], [contenteditable]:not([contenteditable="false"]), [tabindex]';
/** The open windows, newest last. Only the newest one on screen holds the keyboard. */
const modals: RefObject<HTMLElement | null>[] = [];
/** Inert marks from the last sync; cleared on the next. */
let inerted: HTMLElement[] = [];

function setInert(el: HTMLElement, on: boolean) {
  el.inert = on;
  el.toggleAttribute("inert", on);
}

function shownModals() {
  return modals.filter((m) => m.current && !m.current.closest("[hidden]"));
}

function syncModalInert() {
  for (const el of inerted) setInert(el, false);
  inerted = [];
  const shown = shownModals();
  const top = shown[shown.length - 1];
  const topEl = top?.current;
  const root =
    document.querySelector<HTMLElement>("[data-app-root]") ?? document.getElementById("root");
  // Only inert the app root when the top window sits beside it (not under it).
  if (root && topEl && !root.contains(topEl)) {
    setInert(root, true);
    inerted.push(root);
  }
  for (const m of modals) {
    const el = m.current;
    if (!el || !shown.includes(m) || m === top) continue;
    setInert(el, true);
    inerted.push(el);
  }
}

/** Focusable stops inside a window, including summary / audio / contenteditable. */
export function modalTabStops(el: HTMLElement): HTMLElement[] {
  return [...el.querySelectorAll<HTMLElement>(TABBABLE)].filter(
    (s) =>
      !s.matches(":disabled") &&
      (s.tabIndex >= 0 || s.matches('audio[controls], [contenteditable]:not([contenteditable="false"])')),
  );
}

/** Keep the keyboard in the window `box` holds while `open`: Tab wraps from its
 * last control to its first, Escape may close via `onEscape`, and closing gives
 * focus back to where it was unless `canRestore` returns false (for navigation picks). */
export function useModalFocus(
  box: RefObject<HTMLElement | null>,
  open = true,
  canRestore?: () => boolean,
  onEscape?: () => void,
) {
  const escapeRef = useRef(onEscape);
  useEffect(() => {
    escapeRef.current = onEscape;
  });
  // A layout effect, so the opener is read before the window's own effect moves focus inside.
  useLayoutEffect(() => {
    if (!open) return;
    const opener = document.activeElement;
    modals.push(box);
    syncModalInert();
    function onKey(event: KeyboardEvent) {
      const el = box.current;
      if (!el) return;
      // A window left open on a page that is now hidden holds nothing.
      const shown = shownModals();
      if (shown[shown.length - 1] !== box) return;
      if (event.key === "Escape") {
        const close = escapeRef.current;
        if (!close) return;
        event.preventDefault();
        close();
        return;
      }
      if (event.key !== "Tab") return;
      const stops = modalTabStops(el);
      const at = document.activeElement;
      const outside = !el.contains(at);
      const edge = event.shiftKey ? stops[0] : stops[stops.length - 1];
      // Shift+Tab from the window itself (focused, but not a stop) would also leave it.
      if (stops.length > 0 && !outside && at !== edge && !(event.shiftKey && at === el)) return;
      event.preventDefault();
      (event.shiftKey ? stops[stops.length - 1] : stops[0])?.focus();
    }
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
      modals.splice(modals.indexOf(box), 1);
      syncModalInert();
      // The opener may be far off screen (a shortcut opened the window): don't scroll to it.
      if ((!canRestore || canRestore()) && opener instanceof HTMLElement && opener.isConnected) {
        opener.focus({ preventScroll: true });
      }
    };
  }, [box, open, canRestore]);
}

/** A ref for the safe button (Cancel, Keep editing) of a confirm card that
 * shows in the page: the button takes focus when the card appears, so the
 * keyboard and a screen reader land on the question. `card` is what the card
 * shows, falsy while there is none; a hidden page that shows again with the
 * same card open does not move focus. */
export function useCardFocus<T extends HTMLElement>(card: unknown): RefObject<T | null> {
  const ref = useRef<T | null>(null);
  const seen = useRef<unknown>(null);
  useEffect(() => {
    if (card && seen.current !== card) ref.current?.focus();
    seen.current = card;
  }, [card]);
  return ref;
}

/** A page's one-line result: `ok` after something worked, `error` after it didn't. */
export type Note = { text: string; error: boolean } | null;

export function useNote() {
  const [note, setNote] = useState<Note>(null);
  // The same functions every render, so an effect can list them as deps and still run once.
  const set = useMemo(
    () => ({
      ok: (text: string | null | undefined) => setNote(text ? { text, error: false } : null),
      fail: (err: unknown) => setNote({ text: errorText(err), error: true }),
      clear: () => setNote(null),
    }),
    [],
  );
  return { note, ...set };
}

/** The title that opens a page, with an optional one-line lede under it. */
export function PageHead({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <header className="page-head">
      <h2>{title}</h2>
      {children && <p className="page-lede">{children}</p>}
    </header>
  );
}

/** The note under a page's buttons, in the error colour when it is one.
 * `errorRole="alert"` has a screen reader say a failure at once. */
export function StatusLine({
  note,
  className = "status",
  errorRole = "status",
}: {
  note: Note;
  className?: string;
  errorRole?: "status" | "alert";
}) {
  if (!note) return null;
  return (
    <p className={`${className} ${note.error ? "status--error" : "status--ok"}`} role={note.error ? errorRole : "status"}>
      {note.text}
    </p>
  );
}

/** Ask before a destructive action: the question, then the action and Keep (or custom cancelLabel). */
export function ConfirmRow({
  question,
  detail,
  action,
  cancelLabel = "Keep",
  busy = false,
  onConfirm,
  onCancel,
}: {
  question: string;
  detail?: ReactNode;
  action: string;
  cancelLabel?: string;
  busy?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <div className="card-buttons confirm-row" role="group" aria-label={question}>
      <span>
        {question}
        {detail ? <> {detail}</> : null}
      </span>
      <button type="button" className="danger" disabled={busy} onClick={onConfirm}>
        {action}
      </button>
      <button type="button" className="quiet" onClick={onCancel}>
        {cancelLabel}
      </button>
    </div>
  );
}

/** Chat errors that Settings can fix: no key, a rejected key or sign-in, no
 * keychain. Tool failures and network trouble don't get the Settings link. */
export function needsSettings(error: string): boolean {
  return /api key|sign in|sign-in|signed in|keychain|HTTP 40[13]\b/i.test(error);
}

/** A link to a web page outside the app: the system browser opens it. */
export function ExternalLink({ href, children }: { href: string; children: ReactNode }) {
  function open(event: MouseEvent<HTMLAnchorElement>) {
    event.preventDefault();
    void openExternal(href).catch(() => {});
  }
  // A middle click or "open in new tab" follows the address itself, so only a
  // web page is a link. Anything else is its text, with nothing to press.
  if (!externalUrlOk(href)) return <>{children}</>;
  return (
    <a href={href} target="_blank" rel="noopener noreferrer" onClick={open}>
      {children}
    </a>
  );
}
