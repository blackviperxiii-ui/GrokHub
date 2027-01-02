import { useEffect, useState } from "react";
import { modsForgetKey, modsKeys, modsSaveKey, type KeyedSource, type ModKeys } from "./modKeysApi";

function valid(v: ModKeys | null | undefined): ModKeys | null {
  return v && typeof v.workshop === "boolean" && typeof v.nexus === "boolean" ? v : null;
}

export type ModKeysState = {
  /** Null until read, or when the shell can't say. */
  keys: ModKeys | null;
  save: (source: KeyedSource, key: string) => Promise<void>;
  forget: (source: KeyedSource) => Promise<void>;
};

/** Which source keys are saved. `onChange` runs after each save or forget. */
export function useModKeys(onChange: () => void): ModKeysState {
  const [keys, setKeys] = useState<ModKeys | null>(null);
  useEffect(() => {
    let live = true;
    modsKeys().then(
      (v) => {
        if (live) setKeys(valid(v));
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, []);

  async function apply(change: Promise<ModKeys>) {
    const next = valid(await change);
    if (next) setKeys(next);
    onChange();
  }
  return {
    keys,
    save: (source, key) => apply(modsSaveKey(source, key)),
    forget: (source) => apply(modsForgetKey(source)),
  };
}
