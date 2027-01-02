import { createContext, useContext, useState, useSyncExternalStore } from "react";

export interface SteerDraft {
  id: number;
  worker: string;
  text: string;
  /** A send is in flight, so it is not yet known whether the text arrived. */
  sending: boolean;
}

interface SteerDraftsState {
  draft: SteerDraft | null;
  unsent: readonly SteerDraft[];
}

export interface SteerDrafts {
  conversationId: string | undefined;
  get: () => SteerDraftsState;
  subscribe: (listener: () => void) => () => void;
  open: (worker: string | null) => void;
  edit: (text: string) => void;
  close: () => void;
  /** Closes the open draft when its helper is gone, keeping any typed text. */
  retire: (isLive: (worker: string) => boolean) => void;
  beginSend: (id: number) => void;
  settle: (id: number, delivered: boolean) => void;
  dismiss: (id: number) => void;
}

export function createSteerDrafts(conversationId: string | undefined): SteerDrafts {
  let state: SteerDraftsState = { draft: null, unsent: [] };
  let seq = 0;
  const listeners = new Set<() => void>();
  const set = (next: Partial<SteerDraftsState>) => {
    state = { ...state, ...next };
    for (const listener of listeners) listener();
  };
  const dismiss = (id: number) => set({ unsent: state.unsent.filter((d) => d.id !== id) });
  return {
    conversationId,
    get: () => state,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    open: (worker) => set({ draft: worker === null ? null : { id: ++seq, worker, text: "", sending: false } }),
    edit: (text) => {
      if (state.draft) set({ draft: { ...state.draft, text } });
    },
    close: () => set({ draft: null }),
    retire: (isLive) => {
      const { draft, unsent } = state;
      if (!draft || isLive(draft.worker)) return;
      set({ draft: null, unsent: draft.text.trim() ? [...unsent, draft] : unsent });
    },
    beginSend: (id) => {
      if (state.draft?.id === id) set({ draft: { ...state.draft, sending: true } });
    },
    settle: (id, delivered) => {
      const { draft, unsent } = state;
      if (draft?.id === id) set({ draft: delivered ? null : { ...draft, sending: false } });
      else if (!unsent.some((d) => d.id === id)) return;
      else if (delivered) dismiss(id);
      else set({ unsent: unsent.map((d) => (d.id === id ? { ...d, sending: false } : d)) });
    },
    dismiss,
  };
}

/** A fresh store for each chat shown, so drafts never follow the user to another chat. */
export function useChatSteerDrafts(conversationId: string | undefined): SteerDrafts {
  const [drafts, setDrafts] = useState(() => createSteerDrafts(conversationId));
  if (drafts.conversationId === conversationId) return drafts;
  const next = createSteerDrafts(conversationId);
  setDrafts(next);
  return next;
}

export const SteerDraftsContext = createContext<SteerDrafts | null>(null);

/** The host's drafts for this chat, or this view's own when no host shares any. */
export function useSteerDrafts(conversationId: string | undefined) {
  const shared = useContext(SteerDraftsContext);
  const own = useChatSteerDrafts(conversationId);
  const drafts = shared && shared.conversationId === conversationId ? shared : own;
  const { draft, unsent } = useSyncExternalStore(drafts.subscribe, drafts.get, drafts.get);
  return { drafts, draft, unsent: unsent.filter((d) => !d.sending) };
}
