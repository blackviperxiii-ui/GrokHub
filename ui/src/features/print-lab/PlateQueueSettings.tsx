import { useEffect, useId, useState, type FormEvent } from "react";
import { errorText } from "../../errorText";
import { Toggle } from "../../Toggle";
import {
  queueGetCooldownPrefs,
  queueSetCooldownPrefs,
  type CooldownPrefs,
} from "./plateQueueApi";

const MIN_COOLDOWN_C = 10;
const MAX_COOLDOWN_C = 100;
const DEFAULT_COOLDOWN_C = 30;

export function PlateQueueSettings() {
  const inputId = useId();
  const hintId = useId();
  const [prefs, setPrefs] = useState<CooldownPrefs | null>(null);
  const [tempInput, setTempInput] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    void queueGetCooldownPrefs().then(
      (loaded) => {
        if (!live) return;
        setPrefs(loaded);
        setTempInput(loaded.thresholdC !== null ? String(Math.round(loaded.thresholdC)) : "");
        setError(null);
      },
      (err) => {
        if (live) setError(`Couldn't load plate queue settings: ${errorText(err)}`);
      },
    );
    return () => {
      live = false;
    };
  }, []);

  async function savePrefs(next: CooldownPrefs) {
    setSaving(true);
    setError(null);
    try {
      const saved = await queueSetCooldownPrefs(next);
      setPrefs(saved);
      setTempInput(saved.thresholdC !== null ? String(Math.round(saved.thresholdC)) : "");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setSaving(false);
    }
  }

  function handleToggle(enabled: boolean) {
    if (!prefs || saving) return;
    void savePrefs({
      enabled,
      thresholdC: enabled ? (prefs.thresholdC ?? DEFAULT_COOLDOWN_C) : prefs.thresholdC,
    });
  }

  function handleSubmit(event: FormEvent) {
    event.preventDefault();
    if (!prefs || saving) return;
    const raw = tempInput.trim();
    if (!raw) {
      void savePrefs({ enabled: prefs.enabled, thresholdC: null });
      return;
    }
    const parsed = Number(raw);
    if (!Number.isFinite(parsed) || parsed < MIN_COOLDOWN_C || parsed > MAX_COOLDOWN_C) {
      setError(`Enter a temperature between ${MIN_COOLDOWN_C} and ${MAX_COOLDOWN_C} °C, or leave blank.`);
      return;
    }
    void savePrefs({ enabled: prefs.enabled, thresholdC: Math.round(parsed) });
  }

  return (
    <section className="settings-group" aria-label="Plate queue cool-down">
      <h2>Plate queue</h2>
      <Toggle
        checked={prefs?.enabled === true}
        disabled={prefs === null || saving}
        onChange={handleToggle}
      >
        Alert when bed cools for the next queued plate
      </Toggle>
      {prefs?.enabled && (
        <form className="plate-queue-settings-form" onSubmit={handleSubmit}>
          <label htmlFor={inputId}>Bed cool-down temperature (°C)</label>
          <p id={hintId} className="note">
            Leave blank to skip cool-down waiting and mark the next plate ready when a print finishes.
          </p>
          <div className="plate-queue-settings-row">
            <input
              id={inputId}
              type="number"
              min={MIN_COOLDOWN_C}
              max={MAX_COOLDOWN_C}
              step={1}
              placeholder="e.g. 30"
              value={tempInput}
              disabled={saving}
              aria-describedby={hintId}
              onChange={(event) => setTempInput(event.target.value)}
            />
            <button type="submit" disabled={saving}>
              {saving ? "Saving…" : "Save"}
            </button>
          </div>
        </form>
      )}
      {error && (
        <p className="print-lab-fault" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
