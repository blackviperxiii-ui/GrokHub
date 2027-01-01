import { useEffect, useRef, useState } from "react";
import { PanelCard } from "../../PanelCard";
import type { ElicitItem } from "../../Modes";
import type { ElicitAction, PanelSpec } from "../../api";
import type { PrinterControlCard } from "./printerControlsApi";
import type { SendApprovalCard, SendFilament } from "./sendApi";

/** Only the native printer elicitation is restyled. A model-authored show_panel
 * can never manufacture a printer permit, even if its action has this name. */
export function isPrintPreflight(item: ElicitItem): boolean {
  return item.server === "3D printer" && item.mode === "form" &&
    item.message.startsWith("Start printing ") &&
    item.options?.length === 2 && item.options[0]?.label === "Start print" &&
    item.options[1]?.label === "Not now";
}

export function printPreflightSpec(message: string, pending: boolean): PanelSpec {
  const [heading, ...rest] = message.split("\n");
  // Keep every receipt line, including filament quantity/slot, human plate
  // confirmation, and calibration. They are data, never interpreted commands.
  const rows = rest.filter((line) => line.trim()).map((line) => line.replace(/^•\s*/, ""));
  const elements: PanelSpec["elements"] = [
    { type: "heading", level: 2, text: heading ?? "Print pre-flight" },
    { type: "list", ordered: false, items: rows },
  ];
  if (pending) elements.push(
    { type: "button", label: "Start print", action: "start_print" },
    { type: "button", label: "Not now", action: "not_now" },
  );
  return { title: "Print pre-flight approval", elements };
}

export function PrintApprovalPanel({ item, onAnswer }: {
  item: ElicitItem;
  onAnswer: (action: ElicitAction, value: string, field?: string) => void;
}) {
  const sent = useRef(false);
  const [picked, setPicked] = useState<string | null>(null);
  const pending = !item.answer && !picked;
  function answer(action: string) {
    if (item.answer || sent.current) return;
    if (action !== "start_print" && action !== "not_now") return;
    sent.current = true;
    const starts = action === "start_print";
    setPicked(starts ? "Start print" : "Not now");
    // Reply to exactly this ElicitAsk via the existing Chat handler. The
    // backend consumes the receipt, validates the tap, and probes again.
    onAnswer(starts ? "accept" : "decline", starts ? "Start print" : "", "answer");
  }
  const spec = printPreflightSpec(item.message, pending);
  if (!pending) return <section className="card elicit" aria-label="Print pre-flight approval">
    <div className="card-title">Print pre-flight approval</div>
    <p className="card-detail-line plain elicit-message">{item.message}</p>
    <p role="status">{picked ? `You chose: ${picked}` : item.answer === "accept" ? "Approval sent." : "Not approved."}</p>
  </section>;
  return <PanelCard id={item.id} spec={spec} onAction={answer} onDismiss={() => answer("not_now")} />;
}

/** Asks before a control that can't be undone, such as canceling a print. The
 * backend spends the stored card on the first approval. */
export function PrinterControlApproval({ card, sending, disabled, onApprove, onDecline }: {
  card: PrinterControlCard;
  sending: boolean;
  disabled: boolean;
  onApprove: () => void;
  onDecline: () => void;
}) {
  const heading = useRef<HTMLDivElement>(null);
  useEffect(() => {
    heading.current?.focus();
  }, [card.id]);

  return (
    <div
      ref={heading}
      className="printer-control-approval"
      role="group"
      aria-label={`Approve printer control for ${card.printer}`}
      tabIndex={-1}
    >
      <h4>{card.title}</h4>
      <p>{card.printer} ({card.address})</p>
      <ul>
        {card.details.map((detail, index) => <li key={index}>{detail}</li>)}
      </ul>
      <div className="printer-controls-row">
        <button type="button" disabled={sending || disabled} onClick={onApprove}>
          {sending ? "Sending…" : `Approve: ${card.confirm}`}
        </button>
        <button type="button" className="quiet" disabled={sending} onClick={onDecline}>
          Not now
        </button>
      </div>
    </div>
  );
}

/** Shared pre-flight approval card for both SendPanel and PlateQueue.
 * Every physical print start passes through this card and consumes a one-shot receipt. */
export function PrintStartApprovalPanel({
  card,
  filaments = [],
  approving,
  requireBedClearCheck = false,
  onApprove,
  onDiscard,
}: {
  card: SendApprovalCard;
  filaments?: SendFilament[];
  approving: boolean;
  requireBedClearCheck?: boolean;
  onApprove: () => void;
  onDiscard: () => void;
}) {
  const groupRef = useRef<HTMLDivElement>(null);
  const [bedCleared, setBedCleared] = useState(false);

  useEffect(() => {
    groupRef.current?.scrollIntoView?.({ block: "nearest" });
    groupRef.current?.focus({ preventScroll: true });
  }, [card.cardId]);

  const canApprove = card.canStart && !approving && (!requireBedClearCheck || bedCleared);

  return (
    <div
      ref={groupRef}
      tabIndex={-1}
      className="send-approval"
      role="group"
      aria-label="Approve print start"
    >
      <h4>Confirm print start: {card.file}</h4>
      <p className="send-muted">{card.printer}</p>
      {card.mappings.length > 0 && (
        <ul>
          {card.mappings.map((m) => (
            <li key={m.tool}>
              Filament {filaments.find((f) => f.tool === m.tool)?.index ?? m.tool + 1} (T{m.tool}) → Slot {m.slotLabel}
            </li>
          ))}
        </ul>
      )}
      <ul>
        {card.checks.map((c, idx) => (
          <li
            key={idx}
            className={
              c.verdict === "fail"
                ? "send-check-fail"
                : c.verdict === "confirm"
                  ? "send-check-confirm"
                  : "send-check-pass"
            }
          >
            <strong>{c.what}:</strong> {c.detail}
          </li>
        ))}
      </ul>
      {card.wasteNotes.length > 0 && (
        <p className="send-muted">{card.wasteNotes.join(" · ")}</p>
      )}
      {card.lowFilament && (
        <p className="send-muted" role="status">
          {card.lowFilament}
        </p>
      )}
      {requireBedClearCheck && (
        <label className="send-bed-confirm">
          <input
            type="checkbox"
            checked={bedCleared}
            disabled={approving}
            onChange={(event) => setBedCleared(event.target.checked)}
          />
          <span>I confirmed the build plate is clear and empty</span>
        </label>
      )}
      <div className="send-actions">
        <button
          type="button"
          disabled={!canApprove}
          onClick={onApprove}
        >
          {approving ? "Starting…" : "Approve & start print"}
        </button>
        <button
          type="button"
          disabled={approving}
          onClick={onDiscard}
        >
          Not now
        </button>
      </div>
    </div>
  );
}
