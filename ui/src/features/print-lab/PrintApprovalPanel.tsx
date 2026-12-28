import { useEffect, useRef, useState } from "react";
import { PanelCard } from "../../PanelCard";
import type { ElicitItem } from "../../Modes";
import type { ElicitAction, PanelSpec } from "../../api";
import type { PrinterControlCard } from "./printerControlsApi";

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
    <pre className="card-detail plain">{item.message}</pre>
    <p role="status">{picked ? `You chose: ${picked}` : item.answer === "accept" ? "Approval sent." : "Not approved."}</p>
  </section>;
  return <PanelCard id={item.id} spec={spec} onAction={answer} onDismiss={() => answer("not_now")} />;
}

/** A control picked on the Printers tab. Only the backend's stored card can
 * send it, and this card answers once. */
export function PrinterControlApproval({ card, sending, disabled, onApprove, onDecline }: {
  card: PrinterControlCard;
  sending: boolean;
  disabled: boolean;
  onApprove: () => void;
  onDecline: () => void;
}) {
  const sent = useRef(false);
  const heading = useRef<HTMLDivElement>(null);
  useEffect(() => {
    heading.current?.focus();
  }, [card.id]);

  function answer(approve: boolean) {
    if (sent.current || sending) return;
    if (approve && disabled) return;
    sent.current = true;
    if (approve) onApprove();
    else onDecline();
  }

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
        <button type="button" disabled={sending || disabled} onClick={() => answer(true)}>
          {sending ? "Sending…" : `Approve: ${card.confirm}`}
        </button>
        <button type="button" className="quiet" disabled={sending} onClick={() => answer(false)}>
          Not now
        </button>
      </div>
    </div>
  );
}
