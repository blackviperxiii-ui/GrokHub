import { useState } from "react";
import {
  getWorkboard,
  workboardAdd,
  workflowAttach,
  workflowTemplates,
  type BoardPage,
  type WorkflowTemplate,
} from "./api";

/** A chosen built-in workflow and its filled-in values; null for none. */
export type WorkflowPick = { template: string; vars: Record<string, string> } | null;

function ids(page: BoardPage | null): Set<string> {
  return new Set(page?.columns.flatMap((c) => c.cards.map((card) => card.id)) ?? []);
}

/** Add a card, then attach `pick` to it. The new card is the one id the
 * board did not have before. */
export async function addCard(
  before: BoardPage | null,
  title: string,
  detail: string,
  pick: WorkflowPick,
): Promise<BoardPage> {
  const had = ids(before);
  const page = await workboardAdd(title, detail);
  if (!pick) return page;
  const id = [...ids(page)].find((x) => !had.has(x));
  if (!id) throw new Error("Added the card, but could not find it to start the workflow.");
  await workflowAttach(id, pick.template, pick.vars);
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
    try {
      setTemplates(await workflowTemplates());
    } catch (err) {
      setError(String(err));
    }
  }

  if (!templates) {
    return (
      <span className="wf-picker">
        <button type="button" className="quiet" onClick={() => void open()}>
          Add a workflow
        </button>
        {error && <span className="card-status">{error}</span>}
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
