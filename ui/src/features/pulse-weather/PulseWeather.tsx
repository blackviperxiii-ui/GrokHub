import { useEffect, useState } from "react";
import {
  getPulseWeather,
  setPulseWeatherEnabled,
  setPulseWeatherUnits,
  type PulseWeather as View,
} from "../../api";
import { errorText } from "../../errorText";
import { Toggle } from "../../Toggle";
import "./pulse-weather.css";

export const WEATHER_TITLE = "Pulse Weather";
export const WEATHER_HELP =
  "Morning forecast from Open-Meteo and US weather alerts from the National Weather Service. No account and no model call.";
export const WEATHER_PLACE_LABEL = "Location";
export const WEATHER_OPEN_PERSONAL = "Change in Personal";
export const WEATHER_UNSET =
  "Add a location in Personal → Locations to get the daily forecast.";

/** Settings → Pulse: daily forecast and weather alerts. */
export function PulseWeather({ onOpenPersonal }: { onOpenPersonal?: () => void }) {
  const [view, setView] = useState<View | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    getPulseWeather().then(
      (next) => {
        setView(next);
      },
      (err) => setNote(errorText(err)),
    );
  }, []);

  async function save(change: () => Promise<View>) {
    setBusy(true);
    setNote(null);
    try {
      const next = await change();
      setView(next);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div role="group" aria-label={WEATHER_TITLE}>
      <h2>{WEATHER_TITLE}</h2>
      {view && (
        <>
          <Toggle
            checked={view.enabled}
            disabled={busy}
            onChange={(next) => void save(() => setPulseWeatherEnabled(next))}
          >
            Show forecast and alerts on Pulse
          </Toggle>
          <div className="pulse-weather-place">
            <span>{WEATHER_PLACE_LABEL}</span>
            {view.place ? (
              <p className="note">{view.place.label}</p>
            ) : (
              <p className="note">{WEATHER_UNSET}</p>
            )}
            {onOpenPersonal && (
              <button type="button" className="quiet" onClick={onOpenPersonal}>
                {WEATHER_OPEN_PERSONAL}
              </button>
            )}
          </div>
          <label>
            Units
            <select
              value={view.units}
              disabled={busy || !view.enabled}
              onChange={(e) => void save(() => setPulseWeatherUnits(e.target.value))}
            >
              <option value="fahrenheit">°F</option>
              <option value="celsius">°C</option>
            </select>
          </label>
        </>
      )}
      <p className="note">{WEATHER_HELP}</p>
      {(view?.note || note) && (
        <p className="note" role="status">
          {note || view?.note || WEATHER_UNSET}
        </p>
      )}
    </div>
  );
}
