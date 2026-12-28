import { useState } from "react";
import {
  getWorkboard,
  workboardAdd,
  workflowAttach,
  workflowTemplates,
  type BoardPage,
  type WorkflowTemplate,
} from "./api";
import { errorText } from "./errorText";

/** A chosen built-in workflow and its filled-in values; null for none. */
export type WorkflowPick = { template: string; vars: Record<string, string> } | null;

/** The card was added but its workflow did not start. Offer Attach again
 * on `id`; adding again would make a second card. */
export class AttachFailed extends Error {
  readonly id: string;
  readonly page: BoardPage;
  constructor(id: string, page: BoardPage, cause: unknown) {
    super(`Added the card, but its workflow didn't start: ${errorText(cause)}`);
    this.name = "AttachFailed";
    this.id = id;
    this.page = page;
  }
}

/** Add a card, then attach `pick` to the card the add names as its own. */
export async function addCard(
  title: string,
  detail: string,
  pick: WorkflowPick,
): Promise<BoardPage> {
  const page = await workboardAdd(title, detail);
  if (!pick) return page;
  const id = page.added;
  if (!id) {
    throw new Error("Added the card, but could not tell which one it is. Add its workflow from the card.");
  }
  try {
    await workflowAttach(id, pick.template, pick.vars);
  } catch (err) {
    throw new AttachFailed(id, page, err);
  }
  return getWorkboard();
}

/** Attach `pick` to card `id`; nothing for none. */
export async function attachPick(id: string, pick: WorkflowPick): Promise<BoardPage | null> {
  if (!pick) return null;
  await workflowAttach(id, pick.template, pick.vars);
  return getWorkboard();
}

/** The built-in workflows, none chosen by default, with a box for each
 * value the chosen one asks for. The list loads when you open the picker. */
export function WorkflowPicker({
  value,
  onChange,
  noneLabel = "No workflow",
}: {
  value: WorkflowPick;
  onChange: (pick: WorkflowPick) => void;
  noneLabel?: string;
}) {
  const [templates, setTemplates] = useState<WorkflowTemplate[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function open() {
    setError(null);
    try {
      setTemplates(await workflowTemplates());
    } catch (err) {
      setError(errorText(err));
    }
  }

  if (!templates) {
    return (
      <span className="wf-picker">
        <button type="button" className="quiet" onClick={() => void open()}>
          Add a workflow
        </button>
        {error && (
          <span className="card-status status--error" role="alert">
            {error}
          </span>
        )}
      </span>
    );
  }
  const chosen = templates.find((t) => t.id === value?.template);
  return (
    <span className="wf-picker">
      <select
        aria-label="Workflow"
        value={value?.template ?? ""}
        onChange={(e) => onChange(e.target.value ? { template: e.target.value, vars: {} } : null)}
      >
        <option value="">{noneLabel}</option>
        {templates.map((t) => (
          <option key={t.id} value={t.id} title={t.summary}>
            {t.name}
          </option>
        ))}
      </select>
      {chosen &&
        value &&
        chosen.vars.map((name) => (
          <input
            key={name}
            aria-label={name.replace(/_/g, " ")}
            placeholder={name.replace(/_/g, " ")}
            value={value.vars[name] ?? ""}
            onChange={(e) => onChange({ ...value, vars: { ...value.vars, [name]: e.target.value } })}
          />
        ))}
    </span>
  );
}
