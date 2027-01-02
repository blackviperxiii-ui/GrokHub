// Settings → Defaults: the one place the permission setting changes. No
// value asks: nothing waits for a person's OK.
import type { Approvals } from "./api";

/** The setting's name in Settings → Defaults. */
export const APPROVALS_LABEL = "When the AI wants to change things";

export const APPROVALS: Record<Approvals, { label: string; note: string }> = {
  auto: {
    label: "Skip risky steps",
    note: "In scheduled and background runs, a quick check runs routine steps and refuses risky ones. Chats you're in skip this check.",
  },
  always: {
    label: "Run everything",
    note: "Files change and commands run without asking, in chats and in background runs. Your deny rules, safety refusals, Undo and backups still apply.",
  },
};
