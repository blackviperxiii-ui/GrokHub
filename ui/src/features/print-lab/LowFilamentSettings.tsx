import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { Toggle } from "../../Toggle";
import { lowFilamentPrefs, setLowFilamentPrefs, type LowFilamentPrefs } from "./lowFilamentApi";

export function LowFilamentSettings() {
  const [prefs, setPrefs] = useState<LowFilamentPrefs | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    void lowFilamentPrefs().then(
      (loaded) => {
        if (!live) return;
        setPrefs(loaded);
        setError(null);
      },
      (err) => {
        if (live) setError(`Couldn't load low-filament settings: ${errorText(err)}`);
      },
    );
    return () => {
      live = false;
    };
  }, []);

  function handleToggle(enabled: boolean) {
    if (!prefs || saving) return;
    setSaving(true);
    setError(null);
    void setLowFilamentPrefs(enabled).then(
      (saved) => {
        setPrefs(saved);
        setSaving(false);
      },
      (err) => {
        setError(errorText(err));
        setSaving(false);
      },
    );
  }

  return (
    <section className="settings-group" aria-label="Low filament heads-up">
      <h2>Low filament</h2>
      <Toggle checked={prefs?.enabled === true} disabled={prefs === null || saving} onChange={handleToggle}>
        Warn before a print when a mapped spool looks short
      </Toggle>
      <p className="note">
        Compares the filament ledger to the slice&apos;s per-slot need. Creality Print 8.0 does not
        write remaining-spool lines into G-code, so this always uses the ledger.
      </p>
      {error && (
        <p className="print-lab-fault" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
