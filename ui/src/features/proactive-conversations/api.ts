import { call } from "../../transport";

export type ProactiveDial = "off" | "digest_only" | "balanced" | "proactive";

export interface ProactiveConversation {
  conversationId: string;
  title: string;
  text: string;
  provenance: string;
  createdMs: number;
  notify: boolean;
}

export interface ProactiveView {
  dial: ProactiveDial;
  pending: ProactiveConversation[];
}

export const PROACTIVE_EVENT = "proactive-conversations";
export const DIAL_CHANGED = "proactive-conversations-dial";

export const DIALS: readonly { value: ProactiveDial; label: string; note: string }[] = [
  { value: "off", label: "Off", note: "Never start a conversation or send proactive notifications." },
  {
    value: "digest_only",
    label: "Digest only",
    note: "Save up to one silent digest chat a day, with no notifications.",
  },
  {
    value: "balanced",
    label: "Balanced",
    note: "Start up to two conversations a day, at least four hours apart.",
  },
  {
    value: "proactive",
    label: "Proactive",
    note: "Start up to three conversations a day, at least two hours apart. Any beyond two notifications are silent.",
  },
];

export async function loadProactive(): Promise<ProactiveView | null> {
  const view = await call<ProactiveView | null>("proactive_conversations");
  if (!view || !Array.isArray(view.pending)) return null;
  if (view.dial === "off" || view.dial === "digest_only") return { ...view, pending: [] };
  return view;
}

export function getDial(): Promise<ProactiveDial> {
  return call<ProactiveDial>("proactive_conversations_dial", { dial: null });
}

export async function saveDial(dial: ProactiveDial): Promise<ProactiveDial> {
  const saved = await call<ProactiveDial>("proactive_conversations_dial", { dial });
  window.dispatchEvent(new Event(DIAL_CHANGED));
  return saved;
}

export function actOnProactive(id: string, action: "open" | "dismiss"): Promise<void> {
  return call<void>("proactive_conversations_action", { id, action });
}
