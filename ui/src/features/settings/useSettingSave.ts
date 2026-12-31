import { useCallback, useState } from "react";
import { errorText } from "../../errorText";
import { NO_NOTICES, pushToastOnly, type NoticeAction, type NoticeKind, type Notices } from "../../notices";

export type SettingToast = (kind: NoticeKind, text: string, action?: NoticeAction, from?: string) => void;

/**
 * Shared Settings save helper: emits a named toast through the existing toast stack
 * on success and surfaces an inline error message on failure. A null label saves
 * without a toast, for a control that already shows its new state.
 */
export function useSettingSave<S extends string = string>(onToast?: SettingToast) {
  const [error, setError] = useState<string | null>(null);
  const [errorScope, setErrorScope] = useState<S | undefined>(undefined);
  const [localNotices, setLocalNotices] = useState<Notices>(NO_NOTICES);

  const clearError = useCallback(() => {
    setError(null);
    setErrorScope(undefined);
  }, []);

  const notifySaved = useCallback(
    (label: string) => {
      if (onToast) {
        onToast("success", label, undefined, "Settings");
      } else {
        setLocalNotices((now) => pushToastOnly(now, "success", label, Date.now(), { from: "Settings" }));
      }
    },
    [onToast],
  );

  const runSave = useCallback(
    async <T,>(label: string | null, work: () => Promise<T>, scope?: S): Promise<T | undefined> => {
      try {
        const result = await work();
        setError(null);
        setErrorScope(undefined);
        if (label !== null) notifySaved(label);
        return result;
      } catch (err) {
        setError(errorText(err));
        setErrorScope(scope);
        return undefined;
      }
    },
    [notifySaved],
  );

  return { error, errorScope, clearError, localNotices, notifySaved, runSave };
}
