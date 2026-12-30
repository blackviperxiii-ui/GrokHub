import { useEffect, useInsertionEffect, useRef } from "react";
import { releaseDirtySource, setDirtySource, type EditorCloseHandlers } from "./editorDirty";

/** Whether an editor holds text worth asking about: not blank, and not what it opened with. */
export function hasUnsavedText(now: string, base = ""): boolean {
  return now.trim() !== "" && now.trim() !== base.trim();
}

/** Marks this component's unsaved edits for the window-close prompt while
 * `label` is set. `save` throws when it can't save, so the prompt says why
 * and the window stays open.
 *
 * A page hidden by <Activity> keeps its edits, so it keeps its mark: only a
 * real unmount clears it. Insertion effects tell the two apart, since hiding
 * runs the cleanup of every other kind of effect. */
export function useDirtySource(id: string, label: string | null, handlers: EditorCloseHandlers): void {
  const latest = useRef(handlers);
  const registered = useRef<EditorCloseHandlers | null>(null);

  useInsertionEffect(() => {
    latest.current = handlers;
  });

  useEffect(() => {
    registered.current ??= {
      save: async () => {
        await latest.current.save();
        setDirtySource(id, null);
      },
      discard: () => latest.current.discard(),
    };
    setDirtySource(id, label, label === null ? null : registered.current);
  }, [id, label]);

  useInsertionEffect(
    () => () => {
      const mine = registered.current;
      // An insertion effect may not set state, and clearing the mark tells the prompt.
      if (mine) queueMicrotask(() => releaseDirtySource(id, mine));
    },
    [id],
  );
}
