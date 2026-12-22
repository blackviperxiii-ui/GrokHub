import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import {
  addPersonalLocation,
  getPersonalLocations,
  removePersonalLocation,
  searchPersonalLocations,
  setActivePersonalLocation,
  type LocationHit,
  type PersonalLocations,
  type SavedLocation,
} from "./api";
import "./locations.css";

export const LOCATIONS_TITLE = "Locations";
export const SEARCH_DEBOUNCE_MS = 300;
export const SEARCH_LABEL = "Search city, ZIP, or address";
export const LABEL_FIELD = "Optional label";

function hitLine(hit: LocationHit): string {
  const region = hit.region ? `, ${hit.region}` : "";
  const country = hit.country ? `, ${hit.country}` : "";
  return `${hit.city}${region}${country}`;
}

function savedTitle(row: SavedLocation): string {
  if ((row.label ?? "").trim()) return row.label;
  const region = row.region ? `, ${row.region}` : "";
  return `${row.city}${region}`;
}

function coords(lat: number, lon: number): string {
  return `${lat.toFixed(4)}, ${lon.toFixed(4)}`;
}

/** Personal tab: search-to-fill saved locations, one active. */
export function Locations() {
  const [view, setView] = useState<PersonalLocations | null>(null);
  const [query, setQuery] = useState("");
  const [label, setLabel] = useState("");
  const [hits, setHits] = useState<LocationHit[]>([]);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    getPersonalLocations().then(setView, (err) => setNote(errorText(err)));
  }, []);

  useEffect(() => {
    const trimmed = query.trim();
    if (trimmed.length < 2) {
      setHits([]);
      return;
    }
    const timer = window.setTimeout(() => {
      searchPersonalLocations(trimmed).then(setHits, (err) => setNote(errorText(err)));
    }, SEARCH_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [query]);

  async function save(change: () => Promise<PersonalLocations>) {
    setBusy(true);
    setNote(null);
    try {
      setView(await change());
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function pick(hit: LocationHit) {
    await save(() => addPersonalLocation(hit, label));
    setQuery("");
    setHits([]);
    setLabel("");
  }

  return (
    <section className="personal-locations" aria-label={LOCATIONS_TITLE}>
      <h2>{LOCATIONS_TITLE}</h2>
      <p className="note">
        Saved places Pulse Weather and other location tools use. Search, pick a match, and switch the
        active one.
      </p>
      <label className="personal-locations-search">
        {SEARCH_LABEL}
        <input
          value={query}
          disabled={busy}
          onChange={(e) => setQuery(e.target.value)}
          autoComplete="off"
        />
      </label>
      <label>
        {LABEL_FIELD}
        <input
          value={label}
          disabled={busy}
          placeholder="Home, Work, Travel"
          onChange={(e) => setLabel(e.target.value)}
        />
      </label>
      {hits.length > 0 && (
        <ul className="personal-locations-hits" aria-label="Location search results">
          {hits.map((hit) => (
            <li key={`${hit.lat},${hit.lon},${hit.city}`}>
              <button type="button" disabled={busy} onClick={() => void pick(hit)}>
                <span>{hitLine(hit)}</span>
                <span className="note">
                  {coords(hit.lat, hit.lon)}
                  {hit.timezone ? ` · ${hit.timezone}` : ""}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {view && view.locations.length > 0 && (
        <ul className="personal-locations-saved" aria-label="Saved locations">
          {view.locations.map((row) => {
            const active = view.activeId === row.id;
            return (
              <li key={row.id} aria-label={savedTitle(row)}>
                <div>
                  <strong>{savedTitle(row)}</strong>
                  {active && <span className="personal-locations-active">Active</span>}
                  <p className="note">
                    {hitLine({
                      city: row.city,
                      region: row.region,
                      country: row.country,
                      countryCode: row.countryCode,
                      lat: row.lat,
                      lon: row.lon,
                      timezone: row.timezone,
                    })}
                    {` · ${coords(row.lat, row.lon)}`}
                    {row.timezone ? ` · ${row.timezone}` : ""}
                  </p>
                </div>
                <div className="personal-locations-actions">
                  {!active && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void save(() => setActivePersonalLocation(row.id))}
                    >
                      Use this
                    </button>
                  )}
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy}
                    onClick={() => void save(() => removePersonalLocation(row.id))}
                  >
                    Remove
                  </button>
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
    </section>
  );
}
