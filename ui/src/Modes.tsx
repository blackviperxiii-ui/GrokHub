import { Check } from "lucide-react";
import { useState, type FormEvent } from "react";
import type { ElicitAction, ElicitChoice, ReplyChipData } from "./api";
import { externalUrlOk } from "./external";
import { PRODUCT_NAME } from "./brand";
import { ExternalLink } from "./ui";
import { ReplyChips } from "./ReplyChips";
import { isPrintPreflight, PrintApprovalPanel } from "./features/print-lab/PrintApprovalPanel";

export type ElicitItem = {
  kind: "elicit";
  id: string;
  server: string;
  message: string;
  mode: "form" | "url";
  url: string;
  fieldName: string | null;
  fieldTitle: string;
  secret: boolean;
  options?: ElicitChoice[];
  /** Predicted replies for this card, ranked by past picks (Order 733). */
  chips?: ReplyChipData[];
  /** "ended": the turn stopped before anyone answered; "halted": Halt stopped it. */
  answer: ElicitAction | "ended" | "halted" | null;
  /** The option picked, where the page keeps it past the card's own state. */
  chose?: string;
  /** A helper asked; it waits past the end of the reply. */
  helper?: boolean;
};

const ANSWERS: Record<ElicitAction | "ended" | "halted", string> = {
  accept: "Sent.",
  decline: "Declined.",
  cancel: "Cancelled.",
  ended: "Not answered: the turn ended.",
  halted: "Not answered: halted.",
};

/** The agent's question, or a connector's form or link. Nothing here
 * approves a plan: a plan is recorded and built with no card. */
export function ElicitCard({
  item,
  onAnswer,
  onChipPick,
}: {
  item: ElicitItem;
  /** `field` names the answer when it is not the card's own field. */
  onAnswer: (action: ElicitAction, value: string, field?: string) => void;
  /** A reply chip was picked; the shell remembers it for the next card. */
  onChipPick?: (key: string) => void;
}) {
  const [value, setValue] = useState("");
  const [picked, setPicked] = useState<string | null>(null);
  const chosen = picked ?? item.chose ?? null;
  const options = item.options ?? [];
  const chips = item.chips ?? [];

  /** One predicted reply: Send answers the card with its text, Prefill
   * puts its text in this card's box to finish, Dismiss declines. */
  function pickChip(chip: ReplyChipData) {
    onChipPick?.(chip.key);
    if (chip.act === "send") {
      setPicked(chip.text);
      onAnswer("accept", chip.text);
    } else if (chip.act === "prefill") {
      setValue(chip.text);
    } else {
      onAnswer("decline", "");
    }
  }
  // The message lists the options as text for the cabin; here they are buttons.
  const message = options.length
    ? item.message
        .split("\n")
        .filter((line) => !line.startsWith("- ") && line !== "Reply with the option label.")
        .join("\n")
        .trim()
    : item.message;
  const title = item.server === "Question" ? `${PRODUCT_NAME} asks` : `${item.server} needs something from you`;

  function send(event: FormEvent) {
    event.preventDefault();
    if (item.fieldName && !value.trim()) return;
    onAnswer("accept", value);
  }

  if (isPrintPreflight(item)) return <PrintApprovalPanel key={item.id} item={item} onAnswer={onAnswer} />;

  return (
    <div className="card elicit" role="group" aria-label={title}>
      <div className="card-title">{title}</div>
      <p className="card-detail-line plain elicit-message">{message}</p>
      {item.mode === "url" && item.url && (
        <p className="card-detail-line">
          {externalUrlOk(item.url) ? (
            <ExternalLink href={item.url}>Open {item.url}</ExternalLink>
          ) : (
            <code>{item.url}</code>
          )}
        </p>
      )}
      {item.answer ? (
        item.answer === "accept" && chosen ? (
          <div className="elicit-chosen">
            <Check className="elicit-check" size={16} strokeWidth={2} aria-hidden />
            <p className="card-answer">{`You chose: ${chosen}`}</p>
          </div>
        ) : (
          <p className="card-answer">{ANSWERS[item.answer]}</p>
        )
      ) : (
        <>
          {chips.length > 0 ? (
            <ReplyChips chips={chips} onPick={pickChip} />
          ) : options.length > 0 ? (
            <div className="answer-options" role="group" aria-label="Options">
              {options.map((option) => (
                <button
                  key={option.label}
                  type="button"
                  className={option.recommended ? "choice" : "choice quiet"}
                  onClick={() => {
                    setPicked(option.label);
                    onAnswer("accept", option.label);
                  }}
                >
                  <span className="choice-label">
                    {option.label}
                    {option.recommended && (
                      <>
                        {" "}
                        <span className="badge">Recommended</span>
                      </>
                    )}
                  </span>
                  {option.description && (
                    <span className="choice-detail">{option.description}</span>
                  )}
                </button>
              ))}
            </div>
          ) : null}
          <form className="card-buttons" onSubmit={send}>
            {item.fieldName && (
              <input
                aria-label={item.fieldTitle || "Answer"}
                placeholder={options.length ? "Or type your own answer" : item.fieldTitle || "Answer"}
                type={item.secret ? "password" : "text"}
                autoComplete="off"
                value={value}
                onChange={(e) => setValue(e.target.value)}
              />
            )}
            <button type="submit" disabled={Boolean(item.fieldName) && !value.trim()}>
              {item.mode === "url" ? "I've finished" : "Send"}
            </button>
            <button type="button" className="quiet" onClick={() => onAnswer("decline", "")}>
              Decline
            </button>
          </form>
        </>
      )}
    </div>
  );
}
