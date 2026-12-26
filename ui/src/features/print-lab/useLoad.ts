import { useEffect, useState } from "react";
import { errorText } from "../../errorText";

export type Load<T> = { kind: "loading" } | { kind: "failed"; text: string } | { kind: "ready"; value: T };

/** Runs `load` on mount and again on `reload`, dropping answers that come
 * after the next run or after unmount. Pass a stable function. */
export function useLoad<T>(load: () => Promise<T>): { state: Load<T>; reload: () => void } {
  const [state, setState] = useState<Load<T>>({ kind: "loading" });
  const [run, setRun] = useState(0);

  useEffect(() => {
    let live = true;
    load().then(
      (value) => {
        if (live) setState({ kind: "ready", value });
      },
      (err) => {
        if (live) setState({ kind: "failed", text: errorText(err) });
      },
    );
    return () => {
      live = false;
    };
  }, [load, run]);

  const reload = () => {
    setState({ kind: "loading" });
    setRun((n) => n + 1);
  };
  return { state, reload };
}
